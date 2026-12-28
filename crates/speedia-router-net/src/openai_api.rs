//! Strictly loopback (`127.0.0.1`) OpenAI-compatible HTTP API server built on `hyper 1.x`.
//!
//! Security invariants enforced here:
//! - Binds strictly to `127.0.0.1:<port>` (`Ipv4Addr::LOCALHOST`) — never exposes prompts over LAN.
//! - Rejects non-loopback `Host` headers (`403 Forbidden`) to prevent DNS rebinding.
//! - Emits zero CORS headers by default.
//! - Fail-closed when `api_agents.json` is corrupt or locked (`503 Service Unavailable`).
//! - Constant-time verification of `spdr-*` agent API keys via `AgentStore` (never logged).
//! - Bounded body reads, header/body timeouts, and connection concurrency semaphore.
//! - Immediate client-disconnect cancellation via `CoordinatorSseBody::drop`.

use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use speedia_router_core::{CoreError, RoutingError, now_unix_ms};
use speedia_router_protocol::{ApiAgentV1, MAX_INFERENCE_BODY_BYTES};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::NetError;
use crate::coordinator::{Coordinator, CoordinatorError, CoordinatorExecution};

type HttpBody = BoxBody<Bytes, Infallible>;

/// Default maximum concurrent local OpenAI HTTP connections.
pub const DEFAULT_OPENAI_MAX_CONNS: usize = 64;

/// Default timeout for reading request headers/body from a local client.
pub const DEFAULT_OPENAI_BODY_TIMEOUT: Duration = Duration::from_secs(15);

/// Default timeout for reading request headers from a local client.
pub const DEFAULT_OPENAI_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Default maximum number of HTTP/1.1 headers accepted per request.
pub const DEFAULT_OPENAI_MAX_HEADERS: usize = 64;

/// Default maximum HTTP/1.1 connection buffer size (32 KiB).
pub const DEFAULT_OPENAI_MAX_BUF_SIZE: usize = 32 * 1024;

/// Minimum buffer size enforced by `hyper::server::conn::http1::Builder::max_buf_size`.
const MIN_OPENAI_HTTP1_BUF_SIZE: usize = 8 * 1024;

/// Configuration for [`OpenAiApiServer`].
#[derive(Debug, Clone)]
pub struct OpenAiServerConfig {
    pub port: u16,
    pub require_agent_key: bool,
    pub max_concurrent_connections: usize,
    pub body_read_timeout: Duration,
    pub max_request_body_bytes: usize,
    pub header_read_timeout: Duration,
    pub max_headers: usize,
    pub max_buf_size: usize,
    pub keep_alive: bool,
}

impl Default for OpenAiServerConfig {
    fn default() -> Self {
        Self {
            port: speedia_router_protocol::DEFAULT_OPENAI_API_PORT,
            require_agent_key: true,
            max_concurrent_connections: DEFAULT_OPENAI_MAX_CONNS,
            body_read_timeout: DEFAULT_OPENAI_BODY_TIMEOUT,
            max_request_body_bytes: MAX_INFERENCE_BODY_BYTES,
            header_read_timeout: DEFAULT_OPENAI_HEADER_READ_TIMEOUT,
            max_headers: DEFAULT_OPENAI_MAX_HEADERS,
            max_buf_size: DEFAULT_OPENAI_MAX_BUF_SIZE,
            keep_alive: false,
        }
    }
}

/// SSE response body that immediately triggers upstream cancellation when dropped by `hyper`
/// (e.g., when a client closes its TCP socket mid-stream).
struct CoordinatorSseBody {
    rx: mpsc::Receiver<Bytes>,
    cancel_tx: watch::Sender<bool>,
}

impl Body for CoordinatorSseBody {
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

impl Drop for CoordinatorSseBody {
    fn drop(&mut self) {
        let _ = self.cancel_tx.send(true);
    }
}

/// Loopback-only (`127.0.0.1`) HTTP server exposing `/v1/models`, `/v1/chat/completions`, and
/// `/v1/embeddings`.
pub struct OpenAiApiServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    coordinator: Arc<Coordinator>,
    config: OpenAiServerConfig,
    conn_semaphore: Arc<Semaphore>,
}

impl OpenAiApiServer {
    /// Binds strictly on `127.0.0.1:<config.port>` (never binds on LAN or wildcard addresses).
    pub async fn bind(
        coordinator: Arc<Coordinator>,
        config: OpenAiServerConfig,
    ) -> Result<Self, NetError> {
        let bind_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, config.port));
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|err| NetError::Io(format!("failed to bind {bind_addr}: {err}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| NetError::Io(err.to_string()))?;

        tracing::info!(
            %local_addr,
            require_agent_key = config.require_agent_key,
            "OpenAI-compatible API server bound (strictly loopback 127.0.0.1)"
        );

        let max_conns = config.max_concurrent_connections.max(1);
        Ok(Self {
            listener,
            local_addr,
            coordinator,
            config,
            conn_semaphore: Arc::new(Semaphore::new(max_conns)),
        })
    }

    /// Returns the actual bound loopback `SocketAddr` (`127.0.0.1:<port>`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Serves incoming loopback HTTP requests until `shutdown_rx` becomes `true`.
    pub async fn serve(self, mut shutdown_rx: watch::Receiver<bool>) -> Result<(), NetError> {
        let coord = self.coordinator;
        let cfg = Arc::new(self.config);
        let bound_port = self.local_addr.port();
        let sem = self.conn_semaphore;

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = self.listener.accept() => {
                    let (tcp, _) = match accepted {
                        Ok(pair) => pair,
                        Err(err) => {
                            tracing::warn!(error = %err, "accept failed on OpenAI loopback server");
                            continue;
                        }
                    };
                    let Ok(permit) = sem.clone().try_acquire_owned() else {
                        drop(tcp);
                        continue;
                    };
                    let _ = tcp.set_nodelay(true);
                    let c = Arc::clone(&coord);
                    let cfg_ref = Arc::clone(&cfg);
                    let mut builder = http1::Builder::new();
                    builder
                        .timer(TokioTimer::new())
                        .header_read_timeout(cfg_ref.header_read_timeout)
                        .max_headers(cfg_ref.max_headers.max(1))
                        .max_buf_size(cfg_ref.max_buf_size.max(MIN_OPENAI_HTTP1_BUF_SIZE))
                        .keep_alive(cfg_ref.keep_alive);
                    tokio::spawn(async move {
                        let _permit: OwnedSemaphorePermit = permit;
                        let svc = service_fn(move |req| {
                            handle_openai_request(
                                req,
                                Arc::clone(&c),
                                Arc::clone(&cfg_ref),
                                bound_port,
                            )
                        });
                        let _ = builder.serve_connection(TokioIo::new(tcp), svc).await;
                    });
                }
            }
        }
        Ok(())
    }

    /// Spawns [`Self::serve`] onto the Tokio runtime and returns its handle.
    pub fn spawn(self, shutdown_rx: watch::Receiver<bool>) -> JoinHandle<Result<(), NetError>> {
        tokio::spawn(self.serve(shutdown_rx))
    }
}

const OPENAI_API_CSP: &str = "default-src 'none'; frame-ancestors 'none'";

fn json_response(status: StatusCode, value: &Value) -> Response<HttpBody> {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::X_FRAME_OPTIONS, "DENY")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CONTENT_SECURITY_POLICY, OPENAI_API_CSP)
        .body(Full::new(Bytes::from(bytes)).boxed())
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from_static(b"{}")).boxed()))
}

fn openai_error(
    status: StatusCode,
    err_type: &str,
    code: &str,
    message: &str,
) -> Response<HttpBody> {
    json_response(
        status,
        &json!({
            "error": {
                "message": message,
                "type": err_type,
                "code": code,
            }
        }),
    )
}

fn parse_loopback_host_and_port(host_header: &str) -> Option<(&str, Option<u16>)> {
    let trimmed = host_header.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host_only, port_opt) = if let Some(rest) = trimmed.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        let port = if after.is_empty() {
            None
        } else {
            let port_str = after.strip_prefix(':')?;
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let parsed = port_str.parse::<u16>().ok()?;
            if parsed == 0 {
                return None;
            }
            Some(parsed)
        };
        (inside, port)
    } else if let Some((h, port_str)) = trimmed.rsplit_once(':') {
        if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let parsed = port_str.parse::<u16>().ok()?;
        if parsed == 0 {
            return None;
        }
        (h, Some(parsed))
    } else {
        (trimmed, None)
    };

    if host_only == "127.0.0.1" || host_only == "::1" || host_only.eq_ignore_ascii_case("localhost")
    {
        Some((host_only, port_opt))
    } else {
        None
    }
}

/// Validates that the HTTP `Host` header strictly targets loopback with a valid non-zero port
/// when specified (prevents DNS rebinding).
pub fn is_valid_loopback_host(host_header: &str) -> bool {
    parse_loopback_host_and_port(host_header).is_some()
}

/// Validates that the HTTP `Host` header strictly targets loopback and matches `bound_port`.
pub fn is_valid_loopback_host_for_port(host_header: &str, bound_port: u16) -> bool {
    let Some((_, port_opt)) = parse_loopback_host_and_port(host_header) else {
        return false;
    };
    match port_opt {
        Some(port) => port == bound_port,
        None => bound_port == 80,
    }
}

fn single_header_str<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, ()> {
    let mut iter = headers.get_all(name).iter();
    let Some(first) = iter.next() else {
        return Ok(None);
    };
    if iter.next().is_some() {
        return Err(());
    }
    first.to_str().map(Some).map_err(|_| ())
}

fn extract_api_key(headers: &HeaderMap) -> Result<Option<Zeroizing<String>>, ()> {
    if let Some(auth) = single_header_str(headers, header::AUTHORIZATION.as_str())? {
        let trimmed = auth.trim();
        if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
            let key = trimmed[7..].trim();
            if !key.is_empty() {
                return Ok(Some(Zeroizing::new(key.to_owned())));
            }
        }
    }
    if let Some(api_key) = single_header_str(headers, "x-api-key")? {
        let key = api_key.trim();
        if !key.is_empty() {
            return Ok(Some(Zeroizing::new(key.to_owned())));
        }
    }
    Ok(None)
}

fn sanitize_openai_response_content_type(raw: &str, is_stream: bool) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if is_stream && lower.starts_with("text/event-stream") {
        return raw.trim().to_owned();
    }
    if !is_stream && lower.starts_with("application/json") {
        return raw.trim().to_owned();
    }
    if is_stream {
        "text/event-stream; charset=utf-8".to_owned()
    } else {
        "application/json; charset=utf-8".to_owned()
    }
}

async fn read_bounded_body(
    mut body: Incoming,
    max_bytes: usize,
    body_timeout: Duration,
) -> Result<Bytes, Response<HttpBody>> {
    let read_res = timeout(body_timeout, async move {
        let mut collected = Vec::new();
        while let Some(frame_res) = body.frame().await {
            let frame = frame_res.map_err(|_| {
                openai_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "invalid_body",
                    "Failed to read request body.",
                )
            })?;
            if let Some(chunk) = frame.data_ref() {
                if collected.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(openai_error(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "invalid_request_error",
                        "payload_too_large",
                        "Request body exceeds maximum allowed size.",
                    ));
                }
                collected.extend_from_slice(chunk);
            }
        }
        Ok(Bytes::from(collected))
    })
    .await;

    match read_res {
        Ok(inner) => inner,
        Err(_) => Err(openai_error(
            StatusCode::REQUEST_TIMEOUT,
            "invalid_request_error",
            "body_timeout",
            "Timed out reading request body.",
        )),
    }
}

fn map_coordinator_error(err: CoordinatorError) -> Response<HttpBody> {
    match err {
        CoordinatorError::Routing(RoutingError::ToolsUnsupported) => openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "tools_unsupported",
            "No available node/model supports tool calling for this request.",
        ),
        CoordinatorError::Routing(RoutingError::EmbeddingsUnsupported) => openai_error(
            StatusCode::NOT_IMPLEMENTED,
            "invalid_request_error",
            "embeddings_unsupported",
            "No available node/model offers embeddings.",
        ),
        CoordinatorError::Routing(RoutingError::ModelNotFound(model)) => openai_error(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "model_not_found",
            &format!("Model '{model}' is not available on any active node."),
        ),
        CoordinatorError::Routing(RoutingError::NoHealthyWorkers) => openai_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "no_healthy_workers",
            "No healthy active worker nodes are currently available.",
        ),
        CoordinatorError::BadRequest(msg) => openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "bad_request",
            &msg,
        ),
        CoordinatorError::PayloadTooLarge { .. } => openai_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request_error",
            "payload_too_large",
            "Request payload exceeds maximum allowed size.",
        ),
        CoordinatorError::Busy => openai_error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            "busy",
            "All candidate workers are currently busy and the queue is full or timed out.",
        ),
        CoordinatorError::UpstreamUnavailable(msg) => openai_error(
            StatusCode::BAD_GATEWAY,
            "server_error",
            "upstream_unavailable",
            &msg,
        ),
        CoordinatorError::UpstreamStatus { status, message } => {
            let http_status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            openai_error(http_status, "upstream_error", "upstream_error", &message)
        }
    }
}

fn execution_to_response(exec: CoordinatorExecution) -> Response<HttpBody> {
    match exec {
        CoordinatorExecution::Buffered {
            status,
            content_type,
            body,
        } => {
            let http_status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let safe_ct = sanitize_openai_response_content_type(&content_type, false);
            Response::builder()
                .status(http_status)
                .header(header::CONTENT_TYPE, safe_ct)
                .header(header::CACHE_CONTROL, "no-store")
                .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                .header(header::X_FRAME_OPTIONS, "DENY")
                .header(header::REFERRER_POLICY, "no-referrer")
                .header(header::CONTENT_SECURITY_POLICY, OPENAI_API_CSP)
                .body(Full::new(body).boxed())
                .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()))
        }
        CoordinatorExecution::Stream {
            status,
            content_type,
            rx,
            cancel_tx,
        } => {
            let http_status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let safe_ct = sanitize_openai_response_content_type(&content_type, true);
            let stream_body = CoordinatorSseBody { rx, cancel_tx };
            Response::builder()
                .status(http_status)
                .header(header::CONTENT_TYPE, safe_ct)
                .header(header::CACHE_CONTROL, "no-cache")
                .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                .header(header::X_FRAME_OPTIONS, "DENY")
                .header(header::REFERRER_POLICY, "no-referrer")
                .header(header::CONTENT_SECURITY_POLICY, OPENAI_API_CSP)
                .body(stream_body.boxed())
                .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()))
        }
    }
}

async fn handle_openai_request(
    req: Request<Incoming>,
    coordinator: Arc<Coordinator>,
    config: Arc<OpenAiServerConfig>,
    bound_port: u16,
) -> Result<Response<HttpBody>, Infallible> {
    // 1. Strict single loopback Host validation matching bound_port (anti-DNS-rebinding).
    let host_ok = match single_header_str(req.headers(), header::HOST.as_str()) {
        Ok(Some(host)) => is_valid_loopback_host_for_port(host, bound_port),
        _ => false,
    };
    if !host_ok {
        return Ok(openai_error(
            StatusCode::FORBIDDEN,
            "invalid_request_error",
            "invalid_host",
            "Host header must target localhost / 127.0.0.1 on the bound port.",
        ));
    }

    // 1b. Block browser cross-site / cross-origin simple requests (zero CORS policy).
    if req.headers().contains_key(header::ORIGIN) {
        return Ok(openai_error(
            StatusCode::FORBIDDEN,
            "invalid_request_error",
            "forbidden_origin",
            "Browser cross-origin requests are not permitted on the local OpenAI API.",
        ));
    }
    match single_header_str(req.headers(), "sec-fetch-site") {
        Ok(None) => {}
        Ok(Some(sfs)) if sfs.trim().eq_ignore_ascii_case("none") => {}
        _ => {
            return Ok(openai_error(
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                "forbidden_fetch_site",
                "Cross-site browser requests are not permitted on the local OpenAI API.",
            ));
        }
    }

    // 2. Fail-closed check for corrupt/locked api_agents.json (applies to every /v1/* endpoint).
    if coordinator.agents().is_fail_closed() {
        return Ok(openai_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "agent_store_fail_closed",
            "Agent API key store is corrupt or locked fail-closed; refusing access until recovered.",
        ));
    }

    // 3. Agent API key authentication (never log presented keys).
    let presented_key = match extract_api_key(req.headers()) {
        Ok(k) => k,
        Err(()) => {
            return Ok(openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "duplicate_auth_header",
                "Duplicate or invalid authentication header.",
            ));
        }
    };
    let agent: Option<ApiAgentV1> = match (config.require_agent_key, presented_key) {
        (_, Some(ref key)) => match coordinator.agents().verify_active_key(key) {
            Ok(Some(found)) => Some(found),
            Ok(None) => {
                return Ok(openai_error(
                    StatusCode::UNAUTHORIZED,
                    "authentication_error",
                    "invalid_api_key",
                    "Invalid or revoked SpeedIA Router API key.",
                ));
            }
            Err(CoreError::FailClosedCorrupt { .. }) | Err(CoreError::NewerSchema { .. }) => {
                return Ok(openai_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "server_error",
                    "agent_store_fail_closed",
                    "Agent API key store is locked fail-closed.",
                ));
            }
            Err(_) => {
                return Ok(openai_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    "auth_error",
                    "Failed to verify API key.",
                ));
            }
        },
        (true, None) => {
            return Ok(openai_error(
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "missing_api_key",
                "Missing SpeedIA Router API key (Authorization: Bearer spdr-...).",
            ));
        }
        (false, None) => None,
    };

    let method = req.method().clone();
    let path = req.uri().path().to_owned();

    match (method, path.as_str()) {
        (Method::GET, "/v1/models") => {
            let created = now_unix_ms() / 1_000;
            let data: Vec<Value> = coordinator
                .list_models()
                .into_iter()
                .map(|id| {
                    json!({
                        "id": id,
                        "object": "model",
                        "created": created,
                        "owned_by": "speedia-router"
                    })
                })
                .collect();
            Ok(json_response(
                StatusCode::OK,
                &json!({ "object": "list", "data": data }),
            ))
        }
        (Method::POST, "/v1/chat/completions") => {
            let raw = match read_bounded_body(
                req.into_body(),
                config.max_request_body_bytes,
                config.body_read_timeout,
            )
            .await
            {
                Ok(b) => b,
                Err(resp) => return Ok(resp),
            };
            let parsed: Value = match serde_json::from_slice(&raw) {
                Ok(v) => v,
                Err(_) => {
                    return Ok(openai_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request_error",
                        "invalid_json",
                        "Request body must be valid JSON.",
                    ));
                }
            };
            match coordinator.execute_chat(parsed, agent.as_ref()).await {
                Ok(exec) => Ok(execution_to_response(exec)),
                Err(err) => Ok(map_coordinator_error(err)),
            }
        }
        (Method::POST, "/v1/embeddings") => {
            let raw = match read_bounded_body(
                req.into_body(),
                config.max_request_body_bytes,
                config.body_read_timeout,
            )
            .await
            {
                Ok(b) => b,
                Err(resp) => return Ok(resp),
            };
            let parsed: Value = match serde_json::from_slice(&raw) {
                Ok(v) => v,
                Err(_) => {
                    return Ok(openai_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_request_error",
                        "invalid_json",
                        "Request body must be valid JSON.",
                    ));
                }
            };
            match coordinator.execute_embeddings(parsed, agent.as_ref()).await {
                Ok(exec) => Ok(execution_to_response(exec)),
                Err(err) => Ok(map_coordinator_error(err)),
            }
        }
        (_, "/v1/models" | "/v1/chat/completions" | "/v1/embeddings") => Ok(openai_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "invalid_request_error",
            "method_not_allowed",
            "HTTP method not allowed for this endpoint.",
        )),
        _ => Ok(openai_error(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "not_found",
            "Unknown OpenAI-compatible API endpoint.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_header_validation_allows_only_loopback() {
        assert!(is_valid_loopback_host("127.0.0.1"));
        assert!(is_valid_loopback_host("127.0.0.1:4667"));
        assert!(is_valid_loopback_host("localhost:4667"));
        assert!(is_valid_loopback_host("LOCALHOST"));
        assert!(is_valid_loopback_host("[::1]:4667"));
        assert!(is_valid_loopback_host("[::1]"));

        assert!(!is_valid_loopback_host(""));
        assert!(!is_valid_loopback_host("evil.example:4667"));
        assert!(!is_valid_loopback_host("192.168.1.10:4667"));
        assert!(!is_valid_loopback_host("127.0.0.1.evil.com:4667"));
        assert!(!is_valid_loopback_host("127.0.0.1:abc"));
    }
}
