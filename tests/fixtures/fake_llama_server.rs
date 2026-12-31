//! Deterministic loopback mock for `llama.cpp`'s `llama-server`.
//!
//! Tracks active, completed, and cancelled streaming requests so CI tests can verify real
//! end-to-end TCP cancellation propagation without flaky sleeps.

use std::convert::Infallible;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;

type MockBody = BoxBody<Bytes, Infallible>;

/// Configuration for [`FakeLlamaServer`].
#[derive(Debug, Clone)]
pub struct FakeLlamaConfig {
    pub model_id: String,
    pub n_ctx: u32,
    pub supports_tools: bool,
    pub supports_embeddings: bool,
    pub loading: bool,
    pub stream_tokens: usize,
    pub token_delay: Duration,
    pub token_text_prefix: String,
    pub api_key: Option<String>,
}

impl Default for FakeLlamaConfig {
    fn default() -> Self {
        Self {
            model_id: "qwen3-8b".to_owned(),
            n_ctx: 8192,
            supports_tools: true,
            supports_embeddings: true,
            loading: false,
            stream_tokens: 3,
            token_delay: Duration::ZERO,
            token_text_prefix: "tok-".to_owned(),
            api_key: None,
        }
    }
}

struct FakeLlamaState {
    config: Mutex<FakeLlamaConfig>,
    loading: AtomicBool,
    wait_gate: Mutex<Option<Arc<Notify>>>,
    prefill_gate: Mutex<Option<Arc<Notify>>>,
    requests_started: AtomicUsize,
    active_requests: AtomicUsize,
    completed_requests: AtomicUsize,
    cancelled_requests: AtomicUsize,
    tokens_sent_last_request: AtomicUsize,
    request_started_notify: Notify,
    cancel_notify: Notify,
    first_chunk_notify: Notify,
    last_request_body: Mutex<Option<String>>,
}

struct PrefillCancelGuard {
    state: Arc<FakeLlamaState>,
    armed: bool,
}

impl Drop for PrefillCancelGuard {
    fn drop(&mut self) {
        if self.armed {
            self.state.active_requests.fetch_sub(1, Ordering::AcqRel);
            self.state.cancelled_requests.fetch_add(1, Ordering::AcqRel);
            self.state.cancel_notify.notify_waiters();
        }
    }
}

struct StreamCancelGuard {
    state: Arc<FakeLlamaState>,
    completed: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Drop for StreamCancelGuard {
    fn drop(&mut self) {
        self.state.active_requests.fetch_sub(1, Ordering::AcqRel);
        if !self.completed.load(Ordering::Acquire) {
            self.state.cancelled_requests.fetch_add(1, Ordering::AcqRel);
            self.state.cancel_notify.notify_waiters();
            self.task.abort();
        }
    }
}

struct TrackedSseBody {
    rx: mpsc::Receiver<Bytes>,
    _guard: StreamCancelGuard,
}

impl Body for TrackedSseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match Pin::new(&mut self.rx).poll_recv(cx) {
            Poll::Ready(Some(bytes)) => Poll::Ready(Some(Ok(Frame::data(bytes)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Running loopback `fake_llama_server` test fixture.
pub struct FakeLlamaServer {
    port: u16,
    state: Arc<FakeLlamaState>,
    server_task: JoinHandle<()>,
}

impl FakeLlamaServer {
    /// Spawns a new `fake_llama_server` on `127.0.0.1:0`.
    pub async fn spawn(config: FakeLlamaConfig) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind fake_llama_server on 127.0.0.1:0");
        let port = listener.local_addr().expect("local addr").port();
        let loading = AtomicBool::new(config.loading);
        let state = Arc::new(FakeLlamaState {
            config: Mutex::new(config),
            loading,
            wait_gate: Mutex::new(None),
            prefill_gate: Mutex::new(None),
            requests_started: AtomicUsize::new(0),
            active_requests: AtomicUsize::new(0),
            completed_requests: AtomicUsize::new(0),
            cancelled_requests: AtomicUsize::new(0),
            tokens_sent_last_request: AtomicUsize::new(0),
            request_started_notify: Notify::new(),
            cancel_notify: Notify::new(),
            first_chunk_notify: Notify::new(),
            last_request_body: Mutex::new(None),
        });

        let state_ref = Arc::clone(&state);
        let server_task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                let _ = tcp.set_nodelay(true);
                let st = Arc::clone(&state_ref);
                tokio::spawn(async move {
                    let svc = service_fn(move |req| handle_request(req, Arc::clone(&st)));
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(tcp), svc)
                        .await;
                });
            }
        });

        Self {
            port,
            state,
            server_task,
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn set_loading(&self, loading: bool) {
        self.state.loading.store(loading, Ordering::Release);
    }

    pub fn set_api_key(&self, api_key: Option<String>) {
        if let Ok(mut cfg) = self.state.config.lock() {
            cfg.api_key = api_key;
        }
    }

    pub fn set_wait_gate(&self, gate: Option<Arc<Notify>>) {
        if let Ok(mut g) = self.state.wait_gate.lock() {
            *g = gate;
        }
    }

    pub fn set_prefill_gate(&self, gate: Option<Arc<Notify>>) {
        if let Ok(mut g) = self.state.prefill_gate.lock() {
            *g = gate;
        }
    }

    pub fn requests_started(&self) -> usize {
        self.state.requests_started.load(Ordering::Acquire)
    }

    pub async fn wait_for_request_start(&self, min_count: usize) {
        loop {
            let notified = self.state.request_started_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.requests_started() >= min_count {
                return;
            }
            notified.await;
        }
    }

    pub fn set_stream_tokens(&self, count: usize) {
        if let Ok(mut cfg) = self.state.config.lock() {
            cfg.stream_tokens = count;
        }
    }

    pub fn set_token_delay(&self, delay: Duration) {
        if let Ok(mut cfg) = self.state.config.lock() {
            cfg.token_delay = delay;
        }
    }

    pub fn completed_requests(&self) -> usize {
        self.state.completed_requests.load(Ordering::Acquire)
    }

    pub fn cancelled_requests(&self) -> usize {
        self.state.cancelled_requests.load(Ordering::Acquire)
    }

    pub fn tokens_sent_last_request(&self) -> usize {
        self.state.tokens_sent_last_request.load(Ordering::Acquire)
    }

    pub async fn wait_for_cancel(&self) {
        if self.cancelled_requests() > 0 {
            return;
        }
        self.state.cancel_notify.notified().await;
    }

    pub async fn wait_for_first_chunk(&self) {
        self.state.first_chunk_notify.notified().await;
    }

    pub fn last_request_body(&self) -> Option<String> {
        self.state
            .last_request_body
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }
}

impl Drop for FakeLlamaServer {
    fn drop(&mut self) {
        self.server_task.abort();
    }
}

fn json_response(status: StatusCode, value: &Value) -> Response<MockBody> {
    let body = serde_json::to_vec(value).expect("serialize mock json");
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)).boxed())
        .expect("build json response")
}

fn check_bearer_auth(req: &Request<Incoming>, expected_key: Option<&str>) -> bool {
    let Some(expected) = expected_key else {
        return true;
    };
    let Some(raw) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(token) = raw.strip_prefix("Bearer ") else {
        return false;
    };
    token == expected
}

fn unauthorized_response() -> Response<MockBody> {
    json_response(
        StatusCode::UNAUTHORIZED,
        &json!({ "error": { "code": 401, "message": "Invalid API Key" } }),
    )
}

async fn handle_request(
    req: Request<Incoming>,
    state: Arc<FakeLlamaState>,
) -> Result<Response<MockBody>, Infallible> {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let cfg = state.config.lock().expect("lock config").clone();

    if path != "/health" && !check_bearer_auth(&req, cfg.api_key.as_deref()) {
        return Ok(unauthorized_response());
    }

    match (method, path.as_str()) {
        (Method::GET, "/health") => {
            if state.loading.load(Ordering::Acquire) {
                Ok(json_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    &json!({ "error": { "code": 503, "message": "Loading model" } }),
                ))
            } else {
                Ok(json_response(StatusCode::OK, &json!({ "status": "ok" })))
            }
        }
        (Method::GET, "/props") => Ok(json_response(
            StatusCode::OK,
            &json!({
                "default_generation_settings": { "n_ctx": cfg.n_ctx },
                "total_slots": 1,
                "model_alias": cfg.model_id,
                "chat_template_caps": { "supports_tools": cfg.supports_tools },
                "embedding": cfg.supports_embeddings
            }),
        )),
        (Method::GET, "/slots") => {
            let busy = state.active_requests.load(Ordering::Acquire) > 0;
            Ok(json_response(
                StatusCode::OK,
                &json!([{ "id": 0, "n_ctx": cfg.n_ctx, "is_processing": busy }]),
            ))
        }
        (Method::GET, "/v1/models") => Ok(json_response(
            StatusCode::OK,
            &json!({
                "object": "list",
                "data": [{
                    "id": cfg.model_id,
                    "object": "model",
                    "owned_by": "fake-llama-server",
                    "meta": { "n_ctx_train": cfg.n_ctx },
                    "capabilities": {
                        "tools": cfg.supports_tools,
                        "embeddings": cfg.supports_embeddings
                    }
                }]
            }),
        )),
        (Method::POST, "/v1/chat/completions") => {
            let body_bytes = req
                .into_body()
                .collect()
                .await
                .map(|b| b.to_bytes())
                .unwrap_or_default();
            let raw = String::from_utf8_lossy(&body_bytes).into_owned();
            if let Ok(mut last) = state.last_request_body.lock() {
                *last = Some(raw.clone());
            }
            let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            let stream = parsed
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let has_tools = parsed
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());

            state.requests_started.fetch_add(1, Ordering::AcqRel);
            let prefill_gate = state.prefill_gate.lock().ok().and_then(|g| g.clone());
            if let Some(gate) = prefill_gate {
                state.active_requests.fetch_add(1, Ordering::AcqRel);
                let mut guard = PrefillCancelGuard {
                    state: Arc::clone(&state),
                    armed: true,
                };
                state.request_started_notify.notify_waiters();
                gate.notified().await;
                guard.armed = false;
                state.active_requests.fetch_sub(1, Ordering::AcqRel);
            } else {
                state.request_started_notify.notify_waiters();
            }

            if !stream {
                state.completed_requests.fetch_add(1, Ordering::AcqRel);
                let message = if has_tools {
                    let tool_name = parsed
                        .pointer("/tools/0/function/name")
                        .and_then(Value::as_str)
                        .unwrap_or("mock_tool");
                    json!({
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_mock_1",
                            "type": "function",
                            "function": { "name": tool_name, "arguments": "{}" }
                        }]
                    })
                } else {
                    json!({
                        "role": "assistant",
                        "content": format!("{}complete", cfg.token_text_prefix)
                    })
                };
                return Ok(json_response(
                    StatusCode::OK,
                    &json!({
                        "id": "chatcmpl-fake-llama",
                        "object": "chat.completion",
                        "model": cfg.model_id,
                        "choices": [{ "index": 0, "message": message, "finish_reason": "stop" }]
                    }),
                ));
            }

            // Streaming SSE with deterministic cancellation tracking.
            state.active_requests.fetch_add(1, Ordering::AcqRel);
            state.tokens_sent_last_request.store(0, Ordering::Release);
            let completed = Arc::new(AtomicBool::new(false));
            let completed_ref = Arc::clone(&completed);
            let state_ref = Arc::clone(&state);
            let gate = state.wait_gate.lock().ok().and_then(|g| g.clone());
            let (tx, rx) = mpsc::channel::<Bytes>(1);

            let task = tokio::spawn(async move {
                for idx in 0..cfg.stream_tokens {
                    let delta = if has_tools && idx == 0 {
                        let tool_name = parsed
                            .pointer("/tools/0/function/name")
                            .and_then(Value::as_str)
                            .unwrap_or("mock_tool");
                        json!({
                            "tool_calls": [{
                                "index": 0,
                                "id": "call_mock_1",
                                "type": "function",
                                "function": { "name": tool_name, "arguments": "{}" }
                            }]
                        })
                    } else {
                        json!({ "content": format!("{}{idx} ", cfg.token_text_prefix) })
                    };

                    let chunk = format!(
                        "data: {}\n\n",
                        json!({
                            "id": "chatcmpl-fake-llama",
                            "object": "chat.completion.chunk",
                            "model": cfg.model_id,
                            "choices": [{ "index": 0, "delta": delta, "finish_reason": Value::Null }]
                        })
                    );
                    if tx.send(Bytes::from(chunk)).await.is_err() {
                        return;
                    }
                    state_ref
                        .tokens_sent_last_request
                        .store(idx + 1, Ordering::Release);
                    if idx == 0 {
                        state_ref.first_chunk_notify.notify_waiters();
                        if let Some(ref notify) = gate {
                            notify.notified().await;
                        }
                    }
                    if !cfg.token_delay.is_zero() {
                        tokio::time::sleep(cfg.token_delay).await;
                    }
                }
                if tx
                    .send(Bytes::from_static(b"data: [DONE]\n\n"))
                    .await
                    .is_ok()
                {
                    completed_ref.store(true, Ordering::Release);
                    state_ref.completed_requests.fetch_add(1, Ordering::AcqRel);
                }
            });

            let body = TrackedSseBody {
                rx,
                _guard: StreamCancelGuard {
                    state,
                    completed,
                    task,
                },
            };

            Ok(Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
                .header(header::CACHE_CONTROL, "no-cache")
                .body(body.boxed())
                .expect("build sse response"))
        }
        (Method::POST, "/v1/embeddings") => {
            state.completed_requests.fetch_add(1, Ordering::AcqRel);
            Ok(json_response(
                StatusCode::OK,
                &json!({
                    "object": "list",
                    "model": cfg.model_id,
                    "data": [{ "object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3] }]
                }),
            ))
        }
        _ => Ok(json_response(
            StatusCode::NOT_FOUND,
            &json!({ "error": { "message": "not found" } }),
        )),
    }
}
