//! Strictly loopback (`127.0.0.1`) passive connectors for `llama-server` and `ollama serve`.
//!
//! Security invariants enforced here:
//! - Every engine connection is pinned strictly to `127.0.0.1:<port>` (`Ipv4Addr::LOCALHOST`).
//! - Never launches, stops, or modifies local engine processes.
//! - Never logs prompt bodies (`body_json`) or streamed model output chunks.
//! - Aborts the underlying loopback TCP connection immediately when `cancel_rx` fires so the
//!   engine releases VRAM/slots without waiting for remaining tokens.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderValue, Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use speedia_router_protocol::{
    EngineKind, InferenceChunk, InferenceEnd, InferenceKind, InferenceResponseStart,
    MAX_CONTENT_TYPE_LEN, MAX_INFERENCE_CHUNK_BYTES, ModelCapabilityOverride, ModelDescriptor,
    NodeRuntimeState, WireError, WireErrorCode, WireMessage,
};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::NetError;

/// Maximum metadata JSON response size accepted from local engine probes (1 MiB).
pub const MAX_ENGINE_PROBE_BYTES: usize = 1_048_576;

/// Maximum number of fresh `/api/show` lookups performed during a single Ollama probe.
pub const MAX_OLLAMA_SHOW_PER_PROBE: usize = 16;

/// Validates that an engine socket address strictly targets IPv4 loopback `127.0.0.1:<port>`.
pub fn validate_loopback_engine_addr(addr: SocketAddr) -> Result<u16, NetError> {
    if addr.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
        return Err(NetError::DisallowedIp {
            ip: addr.ip(),
            direction: "outbound",
        });
    }
    if addr.port() == 0 {
        return Err(NetError::InvalidAddress(
            "local engine port must be in 1..=65535".to_owned(),
        ));
    }
    Ok(addr.port())
}

/// Validated `127.0.0.1:<port>` endpoint for a local inference engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopbackEngineEndpoint {
    port: u16,
}

impl LoopbackEngineEndpoint {
    /// Creates an endpoint targeting `127.0.0.1:<port>`, rejecting port `0`.
    pub fn new(port: u16) -> Result<Self, NetError> {
        if port == 0 {
            return Err(NetError::InvalidAddress(
                "local engine port must be in 1..=65535".to_owned(),
            ));
        }
        Ok(Self { port })
    }

    /// Creates an endpoint from a full `SocketAddr`, rejecting any address other than `127.0.0.1`.
    pub fn from_addr(addr: SocketAddr) -> Result<Self, NetError> {
        let port = validate_loopback_engine_addr(addr)?;
        Ok(Self { port })
    }

    /// Returns the configured TCP port on `127.0.0.1`.
    pub fn port(self) -> u16 {
        self.port
    }

    /// Returns the strictly loopback `SocketAddr` (`127.0.0.1:<port>`).
    pub fn socket_addr(self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.port))
    }
}

/// Result of probing a single local engine on `127.0.0.1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineProbeReport {
    pub engine: EngineKind,
    pub port: u16,
    pub state: NodeRuntimeState,
    pub models: Vec<ModelDescriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots_total: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots_busy: Option<u32>,
    #[serde(default)]
    pub auth_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Completion summary returned by a streaming inference forward call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamOutcome {
    pub chunks_sent: u64,
    pub cancelled: bool,
    pub status: Option<u16>,
    pub auth_rejected: bool,
}

/// Cached capabilities extracted from Ollama's `POST /api/show`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OllamaShowCaps {
    pub supports_tools: bool,
    pub supports_embeddings: bool,
    pub context_length: Option<u32>,
}

/// Returns `true` if a chat completion request JSON requires tool-calling support.
pub fn request_requires_tools(body_json: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(body_json) else {
        return false;
    };
    let Some(obj) = value.as_object() else {
        return false;
    };

    let choice = obj.get("tool_choice");
    let choice_is_none = choice
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("none"));
    if choice_is_none {
        return false;
    }

    if let Some(tools) = obj.get("tools").and_then(Value::as_array)
        && !tools.is_empty()
    {
        return true;
    }

    match choice {
        Some(Value::Object(_)) => true,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("required") => true,
        _ => false,
    }
}

/// Incremental UTF-8 decoder and chunker ensuring multi-byte sequences split across TCP reads
/// are never corrupted or dropped, while keeping every chunk `<= MAX_INFERENCE_CHUNK_BYTES`.
#[derive(Debug, Default)]
pub struct Utf8StreamBuffer {
    pending: Vec<u8>,
}

impl Utf8StreamBuffer {
    /// Creates an empty UTF-8 stream buffer.
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    /// Appends raw upstream bytes and returns zero or more valid UTF-8 chunks capped at
    /// `max_chunk_bytes` (clamped to [`MAX_INFERENCE_CHUNK_BYTES`]).
    pub fn push(&mut self, bytes: &[u8], max_chunk_bytes: usize) -> Vec<String> {
        let cap = max_chunk_bytes.clamp(4, MAX_INFERENCE_CHUNK_BYTES);
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();

        loop {
            if self.pending.is_empty() {
                break;
            }
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    push_bounded_utf8_chunks(valid, cap, &mut out);
                    self.pending.clear();
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(prefix) = std::str::from_utf8(&self.pending[..valid_up_to]) {
                            push_bounded_utf8_chunks(prefix, cap, &mut out);
                        }
                        self.pending.drain(..valid_up_to);
                    }
                    if let Some(error_len) = err.error_len() {
                        // Replace malformed upstream byte sequence cleanly instead of stalling.
                        out.push("\u{FFFD}".to_owned());
                        self.pending.drain(..error_len);
                    } else {
                        // Incomplete multi-byte UTF-8 character at end of buffer; wait for more bytes.
                        break;
                    }
                }
            }
        }

        out
    }

    /// Flushes any trailing incomplete bytes at end-of-stream using lossy replacement.
    pub fn finish(self) -> Option<String> {
        if self.pending.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&self.pending).into_owned())
        }
    }
}

fn push_bounded_utf8_chunks(text: &str, max_bytes: usize, out: &mut Vec<String>) {
    let mut rest = text;
    while !rest.is_empty() {
        if rest.len() <= max_bytes {
            out.push(rest.to_owned());
            break;
        }
        let mut split = max_bytes;
        while split > 0 && !rest.is_char_boundary(split) {
            split -= 1;
        }
        if split == 0 {
            let Some(ch) = rest.chars().next() else {
                break;
            };
            split = ch.len_utf8();
        }
        out.push(rest[..split].to_owned());
        rest = &rest[split..];
    }
}

#[derive(Debug)]
enum EngineCallError {
    Connect(String),
    Timeout,
    Http(String),
    TooLarge,
}

fn build_bearer_header_value(bearer_token: &str) -> Result<HeaderValue, EngineCallError> {
    if bearer_token.is_empty() || !bearer_token.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(EngineCallError::Http(
            "invalid local authorization header format".to_owned(),
        ));
    }
    let header_str = Zeroizing::new(format!("Bearer {bearer_token}"));
    let mut hv = HeaderValue::from_str(&header_str).map_err(|_| {
        EngineCallError::Http("invalid local authorization header format".to_owned())
    })?;
    hv.set_sensitive(true);
    Ok(hv)
}

#[allow(clippy::too_many_arguments)]
async fn loopback_json_request(
    endpoint: LoopbackEngineEndpoint,
    method: Method,
    path: &str,
    body_json: Option<&str>,
    bearer_token: Option<&str>,
    req_timeout: Duration,
    max_response_bytes: usize,
) -> Result<(StatusCode, String), EngineCallError> {
    let auth_header = match bearer_token {
        Some(tok) => Some(build_bearer_header_value(tok)?),
        None => None,
    };
    let addr = endpoint.socket_addr();
    let deadline = tokio::time::Instant::now() + req_timeout;
    // Distinguish a closed/unresponsive loopback TCP port (Offline / NoEngineRunning — notably
    // on Windows where closed-port loopback connect waits ~2.04s) from a listening engine that
    // hangs after accepting TCP (Timeout / EngineDegraded).
    let tcp = match timeout(req_timeout, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(err)) => return Err(EngineCallError::Connect(err.to_string())),
        Err(_) => {
            return Err(EngineCallError::Connect(
                "local engine TCP connect timed out".to_owned(),
            ));
        }
    };
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let result = timeout(remaining, async move {
        let _ = tcp.set_nodelay(true);

        let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
            .await
            .map_err(|err| EngineCallError::Http(err.to_string()))?;

        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });

        let host = format!("127.0.0.1:{}", endpoint.port());
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host)
            .header(header::CONNECTION, "close");

        if let Some(hv) = auth_header {
            builder = builder.header(header::AUTHORIZATION, hv);
        }

        let body_bytes = if let Some(json) = body_json {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Bytes::copy_from_slice(json.as_bytes())
        } else {
            Bytes::new()
        };

        let req = builder
            .body(Full::new(body_bytes))
            .map_err(|err| EngineCallError::Http(err.to_string()))?;

        let mut resp = sender
            .send_request(req)
            .await
            .map_err(|err| EngineCallError::Http(err.to_string()))?;

        let status = resp.status();
        let mut collected = Vec::new();
        while let Some(frame_res) = resp.frame().await {
            let frame = frame_res.map_err(|err| EngineCallError::Http(err.to_string()))?;
            if let Some(chunk) = frame.data_ref() {
                if collected.len().saturating_add(chunk.len()) > max_response_bytes {
                    conn_task.abort();
                    return Err(EngineCallError::TooLarge);
                }
                collected.extend_from_slice(chunk);
            }
        }

        conn_task.abort();
        let text = String::from_utf8_lossy(&collected).into_owned();
        Ok((status, text))
    })
    .await;

    match result {
        Ok(inner) => inner,
        Err(_) => Err(EngineCallError::Timeout),
    }
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    loop {
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if *cancel_rx.borrow() {
            return;
        }
    }
}

async fn send_stream_error(
    outbound_tx: &mpsc::Sender<WireMessage>,
    request_id: &str,
    code: WireErrorCode,
    message: String,
    retryable: bool,
) {
    let _ = outbound_tx
        .send(WireMessage::Error(WireError {
            code,
            message: sanitize_error_message(&message),
            request_id: Some(request_id.to_owned()),
            retryable,
        }))
        .await;
}

fn sanitize_error_message(msg: &str) -> String {
    let cleaned: String = speedia_router_protocol::strip_control_chars(msg)
        .chars()
        .filter(|&c| !speedia_router_protocol::is_bidi_control(c))
        .collect();
    let trimmed = cleaned.trim();
    let truncated: String = trimmed.chars().take(240).collect();
    if truncated.is_empty() {
        "Local engine error".to_owned()
    } else {
        truncated
    }
}

fn sanitize_content_type(raw: Option<&str>) -> String {
    let fallback = "application/json";
    let Some(val) = raw else {
        return fallback.to_owned();
    };
    let cleaned: String = speedia_router_protocol::strip_control_chars(val)
        .chars()
        .filter(|&c| !speedia_router_protocol::is_bidi_control(c))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CONTENT_TYPE_LEN {
        return fallback.to_owned();
    }
    trimmed.to_owned()
}

fn inference_path(kind: InferenceKind) -> &'static str {
    match kind {
        InferenceKind::ChatCompletions => "/v1/chat/completions",
        InferenceKind::Embeddings => "/v1/embeddings",
    }
}

/// Forwards an inference request strictly to `127.0.0.1:<port>` and streams chunks over `outbound_tx`.
///
/// Racing every async stage against `cancel_rx` guarantees immediate teardown of the loopback TCP
/// socket when cancelled by the Coordinator or when the mTLS session drops.
#[allow(clippy::too_many_arguments)]
pub async fn loopback_stream_inference(
    endpoint: LoopbackEngineEndpoint,
    kind: InferenceKind,
    request_id: &str,
    body_json: &str,
    bearer_token: Option<&str>,
    req_timeout: Duration,
    mut cancel_rx: watch::Receiver<bool>,
    outbound_tx: mpsc::Sender<WireMessage>,
) -> Result<StreamOutcome, NetError> {
    let auth_header = match bearer_token {
        Some(tok) => match build_bearer_header_value(tok) {
            Ok(hv) => Some(hv),
            Err(_) => {
                send_stream_error(
                    &outbound_tx,
                    request_id,
                    WireErrorCode::InternalError,
                    "Invalid local engine authorization header format".to_owned(),
                    false,
                )
                .await;
                return Ok(StreamOutcome {
                    chunks_sent: 0,
                    cancelled: false,
                    status: None,
                    auth_rejected: false,
                });
            }
        },
        None => None,
    };
    let path = inference_path(kind);
    let addr = endpoint.socket_addr();
    let deadline = tokio::time::Instant::now() + req_timeout;

    // 1. Connect strictly to 127.0.0.1:<port>.
    let tcp = tokio::select! {
        biased;
        () = wait_for_cancel(&mut cancel_rx) => {
            return Ok(StreamOutcome { chunks_sent: 0, cancelled: true, status: None, auth_rejected: false });
        }
        res = timeout(req_timeout, TcpStream::connect(addr)) => {
            match res {
                Ok(Ok(stream)) => stream,
                Ok(Err(err)) => {
                    send_stream_error(
                        &outbound_tx,
                        request_id,
                        WireErrorCode::InternalError,
                        format!("Failed to connect to local engine on 127.0.0.1:{}: {err}", endpoint.port()),
                        true,
                    ).await;
                    return Ok(StreamOutcome { chunks_sent: 0, cancelled: false, status: None, auth_rejected: false });
                }
                Err(_) => {
                    send_stream_error(
                        &outbound_tx,
                        request_id,
                        WireErrorCode::Timeout,
                        format!("Timed out connecting to local engine on 127.0.0.1:{}", endpoint.port()),
                        true,
                    ).await;
                    return Ok(StreamOutcome { chunks_sent: 0, cancelled: false, status: None, auth_rejected: false });
                }
            }
        }
    };
    let _ = tcp.set_nodelay(true);

    // 2. HTTP/1.1 handshake.
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let (mut sender, conn) = tokio::select! {
        biased;
        () = wait_for_cancel(&mut cancel_rx) => {
            return Ok(StreamOutcome { chunks_sent: 0, cancelled: true, status: None, auth_rejected: false });
        }
        res = timeout(remaining, http1::handshake(TokioIo::new(tcp))) => {
            match res {
                Ok(Ok(pair)) => pair,
                Ok(Err(err)) => {
                    send_stream_error(
                        &outbound_tx,
                        request_id,
                        WireErrorCode::InternalError,
                        format!("Local engine HTTP handshake failed: {err}"),
                        true,
                    ).await;
                    return Ok(StreamOutcome { chunks_sent: 0, cancelled: false, status: None, auth_rejected: false });
                }
                Err(_) => {
                    send_stream_error(
                        &outbound_tx,
                        request_id,
                        WireErrorCode::Timeout,
                        "Local engine HTTP handshake timed out".to_owned(),
                        true,
                    ).await;
                    return Ok(StreamOutcome { chunks_sent: 0, cancelled: false, status: None, auth_rejected: false });
                }
            }
        }
    };

    let conn_handle = tokio::spawn(async move {
        let _ = conn.await;
    });

    // Helper closure via macro to guarantee immediate TCP abort on cancellation/error.
    let host = format!("127.0.0.1:{}", endpoint.port());
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, host)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONNECTION, "close");
    if let Some(hv) = auth_header {
        builder = builder.header(header::AUTHORIZATION, hv);
    }
    let req = builder
        .body(Full::new(Bytes::copy_from_slice(body_json.as_bytes())))
        .map_err(|err| {
            conn_handle.abort();
            NetError::Io(format!("failed to build loopback request: {err}"))
        })?;

    // 3. Send request and await response headers (abortable on cancel).
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let mut resp = tokio::select! {
        biased;
        () = wait_for_cancel(&mut cancel_rx) => {
            drop(sender);
            conn_handle.abort();
            return Ok(StreamOutcome { chunks_sent: 0, cancelled: true, status: None, auth_rejected: false });
        }
        res = timeout(remaining, sender.send_request(req)) => {
            match res {
                Ok(Ok(r)) => r,
                Ok(Err(err)) => {
                    drop(sender);
                    conn_handle.abort();
                    send_stream_error(
                        &outbound_tx,
                        request_id,
                        WireErrorCode::InternalError,
                        format!("Local engine request failed: {err}"),
                        true,
                    ).await;
                    return Ok(StreamOutcome { chunks_sent: 0, cancelled: false, status: None, auth_rejected: false });
                }
                Err(_) => {
                    drop(sender);
                    conn_handle.abort();
                    send_stream_error(
                        &outbound_tx,
                        request_id,
                        WireErrorCode::Timeout,
                        "Timed out waiting for local engine response headers".to_owned(),
                        true,
                    ).await;
                    return Ok(StreamOutcome { chunks_sent: 0, cancelled: false, status: None, auth_rejected: false });
                }
            }
        }
    };

    if resp.status() == StatusCode::UNAUTHORIZED {
        drop(resp);
        drop(sender);
        conn_handle.abort();
        return Ok(StreamOutcome {
            chunks_sent: 0,
            cancelled: false,
            status: Some(StatusCode::UNAUTHORIZED.as_u16()),
            auth_rejected: true,
        });
    }

    let raw_status = resp.status().as_u16();
    let status = if (100..=599).contains(&raw_status) {
        raw_status
    } else {
        502
    };
    let content_type = sanitize_content_type(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
    );
    let is_stream = content_type
        .to_ascii_lowercase()
        .contains("text/event-stream");

    if outbound_tx
        .send(WireMessage::InferenceResponseStart(
            InferenceResponseStart {
                request_id: request_id.to_owned(),
                status,
                content_type,
                is_stream,
            },
        ))
        .await
        .is_err()
    {
        drop(resp);
        drop(sender);
        conn_handle.abort();
        return Ok(StreamOutcome {
            chunks_sent: 0,
            cancelled: true,
            status: Some(status),
            auth_rejected: false,
        });
    }

    // 4. Stream response body chunks while racing every frame against cancel_rx.
    let mut utf8_buf = Utf8StreamBuffer::new();
    let mut seq: u64 = 0;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            drop(resp);
            drop(sender);
            conn_handle.abort();
            send_stream_error(
                &outbound_tx,
                request_id,
                WireErrorCode::Timeout,
                "Local engine response timed out mid-stream".to_owned(),
                false,
            )
            .await;
            return Ok(StreamOutcome {
                chunks_sent: seq,
                cancelled: false,
                status: Some(status),
                auth_rejected: false,
            });
        }

        let next_frame = tokio::select! {
            biased;
            () = wait_for_cancel(&mut cancel_rx) => {
                drop(resp);
                drop(sender);
                conn_handle.abort();
                let _ = outbound_tx.send(WireMessage::InferenceEnd(InferenceEnd {
                    request_id: request_id.to_owned(),
                    total_chunks: seq,
                    cancelled: true,
                })).await;
                return Ok(StreamOutcome {
                    chunks_sent: seq,
                    cancelled: true,
                    status: Some(status),
                    auth_rejected: false,
                });
            }
            res = timeout(remaining, resp.frame()) => res,
        };

        match next_frame {
            Ok(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref()
                    && !data.is_empty()
                {
                    let chunks = utf8_buf.push(data, MAX_INFERENCE_CHUNK_BYTES);
                    for chunk_text in chunks {
                        let msg = WireMessage::InferenceChunk(InferenceChunk {
                            request_id: request_id.to_owned(),
                            seq,
                            data: chunk_text,
                        });
                        if outbound_tx.send(msg).await.is_err() {
                            drop(resp);
                            drop(sender);
                            conn_handle.abort();
                            return Ok(StreamOutcome {
                                chunks_sent: seq,
                                cancelled: true,
                                status: Some(status),
                                auth_rejected: false,
                            });
                        }
                        seq = seq.saturating_add(1);
                    }
                }
            }
            Ok(Some(Err(err))) => {
                drop(resp);
                drop(sender);
                conn_handle.abort();
                send_stream_error(
                    &outbound_tx,
                    request_id,
                    WireErrorCode::InternalError,
                    format!("Local engine stream error: {err}"),
                    false,
                )
                .await;
                return Ok(StreamOutcome {
                    chunks_sent: seq,
                    cancelled: false,
                    status: Some(status),
                    auth_rejected: false,
                });
            }
            Ok(None) => {
                break;
            }
            Err(_) => {
                drop(resp);
                drop(sender);
                conn_handle.abort();
                send_stream_error(
                    &outbound_tx,
                    request_id,
                    WireErrorCode::Timeout,
                    "Local engine response timed out mid-stream".to_owned(),
                    false,
                )
                .await;
                return Ok(StreamOutcome {
                    chunks_sent: seq,
                    cancelled: false,
                    status: Some(status),
                    auth_rejected: false,
                });
            }
        }
    }

    if let Some(tail) = utf8_buf.finish()
        && !tail.is_empty()
    {
        let _ = outbound_tx
            .send(WireMessage::InferenceChunk(InferenceChunk {
                request_id: request_id.to_owned(),
                seq,
                data: tail,
            }))
            .await;
        seq = seq.saturating_add(1);
    }

    drop(resp);
    drop(sender);
    conn_handle.abort();

    let _ = outbound_tx
        .send(WireMessage::InferenceEnd(InferenceEnd {
            request_id: request_id.to_owned(),
            total_chunks: seq,
            cancelled: false,
        }))
        .await;

    Ok(StreamOutcome {
        chunks_sent: seq,
        cancelled: false,
        status: Some(status),
        auth_rejected: false,
    })
}

fn apply_override(
    desc: &mut ModelDescriptor,
    overrides: &BTreeMap<String, ModelCapabilityOverride>,
) {
    if let Some(ov) = overrides.get(&desc.id) {
        if let Some(tools) = ov.supports_tools {
            desc.supports_tools = tools;
        }
        if let Some(embeddings) = ov.supports_embeddings {
            desc.supports_embeddings = embeddings;
        }
        if let Some(ctx) = ov.context_length {
            desc.context_length = Some(ctx);
        }
    }
}

fn is_valid_wire_model_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= speedia_router_protocol::MAX_MODEL_ID_LEN
        && !trimmed.chars().any(char::is_whitespace)
        && !speedia_router_protocol::contains_unsafe_text_chars(trimmed)
}

fn looks_like_embedding_model(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    lower.contains("embed") || lower.contains("bge-") || lower.contains("e5-")
}

// ---------------------------------------------------------------------------
// llama-server passive loopback connector
// ---------------------------------------------------------------------------

/// Passive loopback (`127.0.0.1`) client for `llama.cpp`'s `llama-server`.
#[derive(Clone)]
pub struct LlamaServerClient {
    endpoint: LoopbackEngineEndpoint,
    probe_timeout: Duration,
    request_timeout: Duration,
    bearer_token: Option<Zeroizing<String>>,
}

impl fmt::Debug for LlamaServerClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlamaServerClient")
            .field("endpoint", &self.endpoint)
            .field("probe_timeout", &self.probe_timeout)
            .field("request_timeout", &self.request_timeout)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl LlamaServerClient {
    /// Creates a new `llama-server` client strictly pinned to `127.0.0.1:<port>`.
    pub fn new(
        port: u16,
        probe_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Self, NetError> {
        Ok(Self {
            endpoint: LoopbackEngineEndpoint::new(port)?,
            probe_timeout,
            request_timeout,
            bearer_token: None,
        })
    }

    /// Attaches an optional loopback `Authorization: Bearer` token (`Zeroizing<String>`).
    pub fn with_bearer_token(mut self, bearer_token: Option<Zeroizing<String>>) -> Self {
        self.bearer_token = bearer_token;
        self
    }

    /// Returns the configured loopback port.
    pub fn port(&self) -> u16 {
        self.endpoint.port()
    }

    /// Probes `/health`, optional `/props`, optional `/slots`, and `/v1/models` on `127.0.0.1`.
    pub async fn probe(
        &self,
        overrides: &BTreeMap<String, ModelCapabilityOverride>,
    ) -> EngineProbeReport {
        let mut report = EngineProbeReport {
            engine: EngineKind::LlamaCpp,
            port: self.endpoint.port(),
            state: NodeRuntimeState::Offline,
            models: Vec::new(),
            slots_total: None,
            slots_busy: None,
            auth_required: false,
            error: None,
        };
        let token = self.bearer_token.as_deref().map(String::as_str);

        // 1. /health
        let (health_status, health_body) = match loopback_json_request(
            self.endpoint,
            Method::GET,
            "/health",
            None,
            token,
            self.probe_timeout,
            MAX_ENGINE_PROBE_BYTES,
        )
        .await
        {
            Ok(pair) => pair,
            Err(EngineCallError::Connect(msg)) => {
                report.error = Some(msg);
                return report;
            }
            Err(EngineCallError::Timeout) => {
                report.state = NodeRuntimeState::Degraded;
                report.error = Some("llama-server /health timed out".to_owned());
                return report;
            }
            Err(EngineCallError::Http(msg)) => {
                report.state = NodeRuntimeState::Degraded;
                report.error = Some(msg);
                return report;
            }
            Err(EngineCallError::TooLarge) => {
                report.state = NodeRuntimeState::Degraded;
                report.error = Some("llama-server /health response exceeded size cap".to_owned());
                return report;
            }
        };

        if health_status == StatusCode::UNAUTHORIZED {
            report.auth_required = true;
            report.state = NodeRuntimeState::Degraded;
            report.error = Some("llama-server requires an API key (HTTP 401)".to_owned());
            return report;
        }

        let health_lower = health_body.to_ascii_lowercase();
        report.state = if health_status == StatusCode::OK {
            if health_lower.contains("loading") {
                NodeRuntimeState::Loading
            } else {
                NodeRuntimeState::Ready
            }
        } else if health_status == StatusCode::SERVICE_UNAVAILABLE
            || health_lower.contains("loading")
        {
            NodeRuntimeState::Loading
        } else {
            report.error = Some(format!(
                "llama-server /health returned HTTP {health_status}"
            ));
            NodeRuntimeState::Degraded
        };

        // 2. Optional /props
        let mut saw_unauthorized = false;
        let mut default_n_ctx: Option<u32> = None;
        let mut props_model_id: Option<String> = None;
        let mut props_supports_tools = false;
        let mut props_supports_embeddings = false;
        match loopback_json_request(
            self.endpoint,
            Method::GET,
            "/props",
            None,
            token,
            self.probe_timeout,
            MAX_ENGINE_PROBE_BYTES,
        )
        .await
        {
            Ok((StatusCode::UNAUTHORIZED, _)) => {
                saw_unauthorized = true;
            }
            Ok((StatusCode::OK, props_raw)) => {
                if let Ok(props) = serde_json::from_str::<Value>(&props_raw) {
                    default_n_ctx = props
                        .pointer("/default_generation_settings/n_ctx")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .filter(|&v| v > 0);
                    report.slots_total = props
                        .get("total_slots")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok());
                    props_model_id = props
                        .get("model_alias")
                        .and_then(Value::as_str)
                        .or_else(|| props.get("model_path").and_then(Value::as_str))
                        .map(|raw| {
                            raw.rsplit(['/', '\\'])
                                .next()
                                .unwrap_or(raw)
                                .trim()
                                .to_owned()
                        })
                        .filter(|s| is_valid_wire_model_id(s));

                    if let Some(cap_tools) = props
                        .pointer("/chat_template_caps/supports_tools")
                        .and_then(Value::as_bool)
                    {
                        props_supports_tools = cap_tools;
                    } else if let Some(tmpl) = props.get("chat_template").and_then(Value::as_str) {
                        props_supports_tools = tmpl.contains("tools");
                    }
                    if props.get("embedding").and_then(Value::as_bool) == Some(true) {
                        props_supports_embeddings = true;
                    }
                }
            }
            _ => {}
        }

        // 3. Optional /slots
        if !saw_unauthorized {
            match loopback_json_request(
                self.endpoint,
                Method::GET,
                "/slots",
                None,
                token,
                self.probe_timeout,
                MAX_ENGINE_PROBE_BYTES,
            )
            .await
            {
                Ok((StatusCode::UNAUTHORIZED, _)) => {
                    saw_unauthorized = true;
                }
                Ok((StatusCode::OK, slots_raw)) => {
                    if let Ok(Value::Array(slots)) = serde_json::from_str::<Value>(&slots_raw) {
                        let total = u32::try_from(slots.len()).ok();
                        let busy = slots
                            .iter()
                            .filter(|s| {
                                s.get("is_processing").and_then(Value::as_bool) == Some(true)
                            })
                            .count();
                        if let Some(t) = total {
                            report.slots_total = Some(t);
                        }
                        report.slots_busy = u32::try_from(busy).ok();
                        if default_n_ctx.is_none() {
                            default_n_ctx = slots.iter().find_map(|s| {
                                s.get("n_ctx")
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u32::try_from(v).ok())
                                    .filter(|&v| v > 0)
                            });
                        }
                    }
                }
                _ => {}
            }
        }

        // 4. /v1/models
        match loopback_json_request(
            self.endpoint,
            Method::GET,
            "/v1/models",
            None,
            token,
            self.probe_timeout,
            MAX_ENGINE_PROBE_BYTES,
        )
        .await
        {
            Ok((StatusCode::UNAUTHORIZED, _)) => {
                saw_unauthorized = true;
            }
            Ok((StatusCode::OK, models_raw)) => {
                if let Ok(models_val) = serde_json::from_str::<Value>(&models_raw) {
                    let entries = models_val
                        .get("data")
                        .and_then(Value::as_array)
                        .or_else(|| models_val.get("models").and_then(Value::as_array));

                    if let Some(list) = entries {
                        for item in list {
                            let Some(raw_id) = item
                                .get("id")
                                .and_then(Value::as_str)
                                .or_else(|| item.get("name").and_then(Value::as_str))
                            else {
                                continue;
                            };
                            if !is_valid_wire_model_id(raw_id) {
                                continue;
                            }
                            let model_n_ctx = item
                                .pointer("/meta/n_ctx_train")
                                .and_then(Value::as_u64)
                                .or_else(|| item.get("context_length").and_then(Value::as_u64))
                                .and_then(|v| u32::try_from(v).ok())
                                .filter(|&v| v > 0)
                                .or(default_n_ctx);

                            let item_tools = item
                                .pointer("/capabilities/tools")
                                .and_then(Value::as_bool)
                                .unwrap_or(props_supports_tools);
                            let item_embeddings = item
                                .pointer("/capabilities/embeddings")
                                .and_then(Value::as_bool)
                                .unwrap_or(
                                    props_supports_embeddings || looks_like_embedding_model(raw_id),
                                );

                            let mut desc = ModelDescriptor {
                                id: raw_id.to_owned(),
                                engine: EngineKind::LlamaCpp,
                                supports_tools: item_tools,
                                supports_embeddings: item_embeddings,
                                loaded: report.state == NodeRuntimeState::Ready,
                                context_length: model_n_ctx,
                            };
                            apply_override(&mut desc, overrides);
                            report.models.push(desc);
                        }
                    }
                }
            }
            _ => {}
        }

        if saw_unauthorized {
            report.auth_required = true;
            report.state = NodeRuntimeState::Degraded;
            report.models.clear();
            report.error = Some("llama-server requires an API key (HTTP 401)".to_owned());
            return report;
        }

        // Fallback to /props model alias when /v1/models returned empty.
        if report.models.is_empty()
            && let Some(model_id) = props_model_id
        {
            let mut desc = ModelDescriptor {
                id: model_id.clone(),
                engine: EngineKind::LlamaCpp,
                supports_tools: props_supports_tools,
                supports_embeddings: props_supports_embeddings
                    || looks_like_embedding_model(&model_id),
                loaded: report.state == NodeRuntimeState::Ready,
                context_length: default_n_ctx,
            };
            apply_override(&mut desc, overrides);
            report.models.push(desc);
        }

        report
    }

    /// Forwards an inference request to `llama-server` on `127.0.0.1` with immediate cancel abort.
    pub async fn execute_inference(
        &self,
        kind: InferenceKind,
        request_id: &str,
        body_json: &str,
        cancel_rx: watch::Receiver<bool>,
        outbound_tx: mpsc::Sender<WireMessage>,
    ) -> Result<StreamOutcome, NetError> {
        loopback_stream_inference(
            self.endpoint,
            kind,
            request_id,
            body_json,
            self.bearer_token.as_deref().map(String::as_str),
            self.request_timeout,
            cancel_rx,
            outbound_tx,
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// ollama serve passive loopback connector
// ---------------------------------------------------------------------------

/// Passive loopback (`127.0.0.1`) client for `ollama serve`.
#[derive(Debug, Clone)]
pub struct OllamaClient {
    endpoint: LoopbackEngineEndpoint,
    probe_timeout: Duration,
    request_timeout: Duration,
}

impl OllamaClient {
    /// Creates a new Ollama client strictly pinned to `127.0.0.1:<port>`.
    pub fn new(
        port: u16,
        probe_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Self, NetError> {
        Ok(Self {
            endpoint: LoopbackEngineEndpoint::new(port)?,
            probe_timeout,
            request_timeout,
        })
    }

    /// Returns the configured loopback port.
    pub fn port(&self) -> u16 {
        self.endpoint.port()
    }

    /// Probes `/api/tags`, optional `/api/ps`, and cached `/api/show` on `127.0.0.1`.
    pub async fn probe(
        &self,
        overrides: &BTreeMap<String, ModelCapabilityOverride>,
        show_cache: &Mutex<HashMap<String, OllamaShowCaps>>,
    ) -> EngineProbeReport {
        let mut report = EngineProbeReport {
            engine: EngineKind::Ollama,
            port: self.endpoint.port(),
            state: NodeRuntimeState::Offline,
            models: Vec::new(),
            slots_total: None,
            slots_busy: None,
            auth_required: false,
            error: None,
        };

        // 1. /api/tags (required health & installed models list)
        let (tags_status, tags_body) = match loopback_json_request(
            self.endpoint,
            Method::GET,
            "/api/tags",
            None,
            None,
            self.probe_timeout,
            MAX_ENGINE_PROBE_BYTES,
        )
        .await
        {
            Ok(pair) => pair,
            Err(EngineCallError::Connect(msg)) => {
                report.error = Some(msg);
                return report;
            }
            Err(EngineCallError::Timeout) => {
                report.state = NodeRuntimeState::Degraded;
                report.error = Some("ollama /api/tags timed out".to_owned());
                return report;
            }
            Err(EngineCallError::Http(msg)) => {
                report.state = NodeRuntimeState::Degraded;
                report.error = Some(msg);
                return report;
            }
            Err(EngineCallError::TooLarge) => {
                report.state = NodeRuntimeState::Degraded;
                report.error = Some("ollama /api/tags response exceeded size cap".to_owned());
                return report;
            }
        };

        if tags_status != StatusCode::OK {
            report.state = NodeRuntimeState::Degraded;
            report.error = Some(format!("ollama /api/tags returned HTTP {tags_status}"));
            return report;
        }

        report.state = NodeRuntimeState::Ready;

        // 2. Optional /api/ps (currently loaded models in VRAM/RAM)
        let mut loaded_models: HashMap<String, Option<u32>> = HashMap::new();
        if let Ok((StatusCode::OK, ps_raw)) = loopback_json_request(
            self.endpoint,
            Method::GET,
            "/api/ps",
            None,
            None,
            self.probe_timeout,
            MAX_ENGINE_PROBE_BYTES,
        )
        .await
            && let Ok(ps_val) = serde_json::from_str::<Value>(&ps_raw)
            && let Some(models) = ps_val.get("models").and_then(Value::as_array)
        {
            for item in models {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| item.get("model").and_then(Value::as_str));
                if let Some(model_name) = name {
                    let ctx = item
                        .get("context_length")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .filter(|&v| v > 0);
                    loaded_models.insert(model_name.to_owned(), ctx);
                }
            }
        }

        // 3. Parse installed models from /api/tags and enrich with cached /api/show.
        let Ok(tags_val) = serde_json::from_str::<Value>(&tags_body) else {
            report.state = NodeRuntimeState::Degraded;
            report.error = Some("ollama /api/tags returned invalid JSON".to_owned());
            return report;
        };

        let Some(tag_models) = tags_val.get("models").and_then(Value::as_array) else {
            return report;
        };

        let mut show_fetches: usize = 0;
        for item in tag_models {
            let Some(raw_name) = item
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| item.get("model").and_then(Value::as_str))
            else {
                continue;
            };
            if !is_valid_wire_model_id(raw_name) {
                continue;
            }
            let digest = item.get("digest").and_then(Value::as_str).unwrap_or("");
            let cache_key = format!("{raw_name}|{digest}");

            let cached_caps = show_cache
                .lock()
                .ok()
                .and_then(|map| map.get(&cache_key).cloned());

            let caps = if let Some(hit) = cached_caps {
                hit
            } else if show_fetches < MAX_OLLAMA_SHOW_PER_PROBE {
                show_fetches += 1;
                let fetched = self.fetch_show_caps(raw_name).await;
                if let Ok(mut map) = show_cache.lock() {
                    if map.len() > 256 {
                        map.clear();
                    }
                    map.insert(cache_key, fetched.clone());
                }
                fetched
            } else {
                OllamaShowCaps {
                    supports_tools: false,
                    supports_embeddings: looks_like_embedding_model(raw_name),
                    context_length: None,
                }
            };

            let loaded_ctx = loaded_models.get(raw_name).copied();
            let loaded = loaded_ctx.is_some();
            let context_length = loaded_ctx.flatten().or(caps.context_length);

            let mut desc = ModelDescriptor {
                id: raw_name.to_owned(),
                engine: EngineKind::Ollama,
                supports_tools: caps.supports_tools,
                supports_embeddings: caps.supports_embeddings
                    || looks_like_embedding_model(raw_name),
                loaded,
                context_length,
            };
            apply_override(&mut desc, overrides);
            report.models.push(desc);
        }

        report
    }

    async fn fetch_show_caps(&self, model_name: &str) -> OllamaShowCaps {
        let payload = serde_json::json!({ "model": model_name }).to_string();
        let Ok((StatusCode::OK, raw)) = loopback_json_request(
            self.endpoint,
            Method::POST,
            "/api/show",
            Some(&payload),
            None,
            self.probe_timeout,
            MAX_ENGINE_PROBE_BYTES,
        )
        .await
        else {
            return OllamaShowCaps {
                supports_tools: false,
                supports_embeddings: looks_like_embedding_model(model_name),
                context_length: None,
            };
        };

        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            return OllamaShowCaps::default();
        };

        let mut supports_tools = false;
        let mut supports_embeddings = looks_like_embedding_model(model_name);
        if let Some(caps_arr) = val.get("capabilities").and_then(Value::as_array) {
            for cap in caps_arr.iter().filter_map(Value::as_str) {
                if cap.eq_ignore_ascii_case("tools") {
                    supports_tools = true;
                }
                if cap.eq_ignore_ascii_case("embedding") || cap.eq_ignore_ascii_case("embeddings") {
                    supports_embeddings = true;
                }
            }
        } else if let Some(tmpl) = val.get("template").and_then(Value::as_str)
            && tmpl.contains(".Tools")
        {
            supports_tools = true;
        }

        let context_length = val
            .get("model_info")
            .and_then(Value::as_object)
            .and_then(|info| {
                info.iter().find_map(|(k, v)| {
                    if k.ends_with(".context_length") {
                        v.as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .filter(|&n| n > 0)
                    } else {
                        None
                    }
                })
            });

        OllamaShowCaps {
            supports_tools,
            supports_embeddings,
            context_length,
        }
    }

    /// Forwards an inference request to `ollama serve` on `127.0.0.1` with immediate cancel abort.
    pub async fn execute_inference(
        &self,
        kind: InferenceKind,
        request_id: &str,
        body_json: &str,
        cancel_rx: watch::Receiver<bool>,
        outbound_tx: mpsc::Sender<WireMessage>,
    ) -> Result<StreamOutcome, NetError> {
        loopback_stream_inference(
            self.endpoint,
            kind,
            request_id,
            body_json,
            None,
            self.request_timeout,
            cancel_rx,
            outbound_tx,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_strict_ipv4_loopback_engine_addresses() {
        assert_eq!(
            validate_loopback_engine_addr("127.0.0.1:8080".parse().expect("addr"))
                .expect("loopback ok"),
            8080
        );
        assert_eq!(
            validate_loopback_engine_addr("127.0.0.1:11434".parse().expect("addr"))
                .expect("loopback ok"),
            11434
        );

        for disallowed in [
            "192.168.1.5:8080",
            "10.0.0.1:8080",
            "8.8.8.8:8080",
            "0.0.0.0:8080",
            "[::1]:8080",
            "127.0.0.2:8080",
        ] {
            assert!(
                validate_loopback_engine_addr(disallowed.parse().expect("addr")).is_err(),
                "expected {disallowed} to be rejected"
            );
        }

        assert!(validate_loopback_engine_addr("127.0.0.1:0".parse().expect("addr")).is_err());
    }

    #[test]
    fn utf8_stream_buffer_reassembles_split_multibyte_chars_and_bounds_chunks() {
        let mut buf = Utf8StreamBuffer::new();
        let text = "Hola café 🚀 mundo!";
        let bytes = text.as_bytes();
        let mut rebuilt = String::new();
        for byte in bytes {
            for chunk in buf.push(std::slice::from_ref(byte), 8) {
                assert!(chunk.len() <= 8);
                rebuilt.push_str(&chunk);
            }
        }
        assert!(buf.finish().is_none());
        assert_eq!(rebuilt, text);
    }

    #[test]
    fn detects_tool_calling_requirements_accurately() {
        assert!(request_requires_tools(
            r#"{"model":"m","tools":[{"type":"function","function":{"name":"ping"}}]}"#
        ));
        assert!(!request_requires_tools(
            r#"{"model":"m","tools":[{"type":"function","function":{"name":"ping"}}],"tool_choice":"none"}"#
        ));
        assert!(request_requires_tools(
            r#"{"model":"m","tool_choice":"required"}"#
        ));
        assert!(request_requires_tools(
            r#"{"model":"m","tool_choice":{"type":"function","function":{"name":"ping"}}}"#
        ));
        assert!(!request_requires_tools(r#"{"model":"m","messages":[]}"#));
        assert!(!request_requires_tools(r#"{"model":"m","tools":[]}"#));
        assert!(!request_requires_tools("not json"));
    }
}
