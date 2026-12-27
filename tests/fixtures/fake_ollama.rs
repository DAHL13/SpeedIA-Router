//! Deterministic loopback mock for `ollama serve`.
//!
//! Simulates `/api/tags`, dynamic `/api/ps`, `/api/show`, cold-load latency on `/v1/chat/completions`,
//! and `/v1/embeddings`.

use std::collections::HashSet;
use std::convert::Infallible;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

type MockBody = BoxBody<Bytes, Infallible>;

/// Model metadata served by [`FakeOllama`].
#[derive(Debug, Clone)]
pub struct FakeOllamaModel {
    pub name: String,
    pub digest: String,
    pub supports_tools: bool,
    pub supports_embeddings: bool,
    pub context_length: u32,
    pub loaded_initially: bool,
}

/// Configuration for [`FakeOllama`].
#[derive(Debug, Clone)]
pub struct FakeOllamaConfig {
    pub models: Vec<FakeOllamaModel>,
    pub cold_load_delay: Duration,
    pub token_text_prefix: String,
}

impl Default for FakeOllamaConfig {
    fn default() -> Self {
        Self {
            models: vec![
                FakeOllamaModel {
                    name: "llama3.2:3b".to_owned(),
                    digest: "sha256:fake1111".to_owned(),
                    supports_tools: true,
                    supports_embeddings: false,
                    context_length: 8192,
                    loaded_initially: false,
                },
                FakeOllamaModel {
                    name: "nomic-embed-text:latest".to_owned(),
                    digest: "sha256:fake2222".to_owned(),
                    supports_tools: false,
                    supports_embeddings: true,
                    context_length: 2048,
                    loaded_initially: false,
                },
            ],
            cold_load_delay: Duration::from_millis(60),
            token_text_prefix: "oll-".to_owned(),
        }
    }
}

struct FakeOllamaState {
    config: FakeOllamaConfig,
    loaded_models: Mutex<HashSet<String>>,
}

/// Running loopback `fake_ollama` test fixture.
pub struct FakeOllama {
    port: u16,
    state: Arc<FakeOllamaState>,
    server_task: JoinHandle<()>,
}

impl FakeOllama {
    /// Spawns a new `fake_ollama` server on `127.0.0.1:0`.
    pub async fn spawn(config: FakeOllamaConfig) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind fake_ollama on 127.0.0.1:0");
        let port = listener.local_addr().expect("local addr").port();

        let loaded_initially: HashSet<String> = config
            .models
            .iter()
            .filter(|m| m.loaded_initially)
            .map(|m| m.name.clone())
            .collect();

        let state = Arc::new(FakeOllamaState {
            config,
            loaded_models: Mutex::new(loaded_initially),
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

    pub fn is_model_loaded(&self, name: &str) -> bool {
        self.state
            .loaded_models
            .lock()
            .ok()
            .is_some_and(|set| set.contains(name))
    }
}

impl Drop for FakeOllama {
    fn drop(&mut self) {
        self.server_task.abort();
    }
}

fn json_response(status: StatusCode, value: &Value) -> Response<MockBody> {
    let body = serde_json::to_vec(value).expect("serialize ollama mock json");
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)).boxed())
        .expect("build ollama json response")
}

async fn handle_request(
    req: Request<Incoming>,
    state: Arc<FakeOllamaState>,
) -> Result<Response<MockBody>, Infallible> {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();

    match (method, path.as_str()) {
        (Method::GET, "/api/tags") => {
            let models: Vec<Value> = state
                .config
                .models
                .iter()
                .map(|m| {
                    json!({
                        "name": m.name,
                        "model": m.name,
                        "digest": m.digest
                    })
                })
                .collect();
            Ok(json_response(StatusCode::OK, &json!({ "models": models })))
        }
        (Method::GET, "/api/ps") => {
            let loaded = state.loaded_models.lock().expect("lock loaded");
            let models: Vec<Value> = state
                .config
                .models
                .iter()
                .filter(|m| loaded.contains(&m.name))
                .map(|m| {
                    json!({
                        "name": m.name,
                        "model": m.name,
                        "digest": m.digest,
                        "context_length": m.context_length
                    })
                })
                .collect();
            Ok(json_response(StatusCode::OK, &json!({ "models": models })))
        }
        (Method::POST, "/api/show") => {
            let body_bytes = req
                .into_body()
                .collect()
                .await
                .map(|b| b.to_bytes())
                .unwrap_or_default();
            let parsed: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
            let target = parsed
                .get("model")
                .or_else(|| parsed.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Some(model) = state.config.models.iter().find(|m| m.name == target) {
                let mut caps = vec!["completion"];
                if model.supports_tools {
                    caps.push("tools");
                }
                if model.supports_embeddings {
                    caps.push("embedding");
                }
                Ok(json_response(
                    StatusCode::OK,
                    &json!({
                        "capabilities": caps,
                        "model_info": {
                            "general.context_length": model.context_length
                        }
                    }),
                ))
            } else {
                Ok(json_response(
                    StatusCode::NOT_FOUND,
                    &json!({ "error": "model not found" }),
                ))
            }
        }
        (Method::POST, "/v1/chat/completions") => {
            let body_bytes = req
                .into_body()
                .collect()
                .await
                .map(|b| b.to_bytes())
                .unwrap_or_default();
            let parsed: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
            let model_name = parsed
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("llama3.2:3b")
                .to_owned();
            let stream = parsed
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let needs_load = state
                .loaded_models
                .lock()
                .ok()
                .is_some_and(|set| !set.contains(&model_name));
            if needs_load {
                if !state.config.cold_load_delay.is_zero() {
                    tokio::time::sleep(state.config.cold_load_delay).await;
                }
                if let Ok(mut set) = state.loaded_models.lock() {
                    set.insert(model_name.clone());
                }
            }

            if stream {
                let prefix = &state.config.token_text_prefix;
                let mut sse = String::new();
                for idx in 0..2 {
                    let chunk = json!({
                        "id": "chatcmpl-fake-ollama",
                        "object": "chat.completion.chunk",
                        "model": model_name,
                        "choices": [{
                            "index": 0,
                            "delta": { "content": format!("{prefix}{idx} ") },
                            "finish_reason": Value::Null
                        }]
                    });
                    sse.push_str(&format!("data: {chunk}\n\n"));
                }
                sse.push_str("data: [DONE]\n\n");
                return Ok(Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
                    .body(Full::new(Bytes::from(sse)).boxed())
                    .expect("build ollama sse response"));
            }

            Ok(json_response(
                StatusCode::OK,
                &json!({
                    "id": "chatcmpl-fake-ollama",
                    "object": "chat.completion",
                    "model": model_name,
                    "choices": [{
                        "index": 0,
                        "message": {
                            "role": "assistant",
                            "content": format!("{}ok", state.config.token_text_prefix)
                        },
                        "finish_reason": "stop"
                    }]
                }),
            ))
        }
        (Method::POST, "/v1/embeddings") => {
            let body_bytes = req
                .into_body()
                .collect()
                .await
                .map(|b| b.to_bytes())
                .unwrap_or_default();
            let parsed: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
            let model_name = parsed
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("nomic-embed-text:latest");
            Ok(json_response(
                StatusCode::OK,
                &json!({
                    "object": "list",
                    "model": model_name,
                    "data": [{ "object": "embedding", "index": 0, "embedding": [0.4, 0.5, 0.6] }]
                }),
            ))
        }
        _ => Ok(json_response(
            StatusCode::NOT_FOUND,
            &json!({ "error": "not found" }),
        )),
    }
}
