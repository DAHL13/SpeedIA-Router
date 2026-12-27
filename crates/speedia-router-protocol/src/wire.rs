//! Typed wire protocol messages exchanged over mTLS between Coordinator and Worker nodes.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    HwProfileV1, MAX_MODEL_ID_LEN, PeerRole, ProtocolError, contains_unsafe_text_chars,
    from_bounded_json_str, is_valid_node_id, validate_display_name, validate_identifier_text,
};

/// Strict upper bound for JSON control/metadata wire frames (256 KiB).
pub const MAX_WIRE_FRAME_BYTES: usize = 262_144;

/// Strict upper bound for forwarded inference request JSON bodies (224 KiB).
///
/// Leaves typical headroom inside [`MAX_WIRE_FRAME_BYTES`]; however, heavy JSON escaping
/// (`\"`, `\\`, `\n`) inside `InferenceRequest.body_json` can still push the serialized
/// `WireMessage` envelope past [`MAX_WIRE_FRAME_BYTES`]. Callers must pre-validate framed size
/// via [`WireMessage::validate_framed_size`] or [`WireMessage::to_bounded_json`].
pub const MAX_INFERENCE_BODY_BYTES: usize = 229_376;

/// Strict upper bound for a single streamed inference response chunk (32 KiB).
pub const MAX_INFERENCE_CHUNK_BYTES: usize = 32_768;

/// Strict upper bound for raw incompressible payload bytes in an active LAN benchmark frame (240 KiB).
pub const MAX_NET_BENCH_PAYLOAD_BYTES: usize = 245_760;

/// Maximum number of bulk frames allowed in a single active LAN benchmark run.
pub const MAX_NET_BENCH_CHUNKS: u32 = 16_384;

/// Maximum number of RTT probe samples allowed in a single active LAN benchmark run.
pub const MAX_NET_BENCH_PROBES: u16 = 200;

/// Maximum length in characters for HTTP `Content-Type` headers forwarded over mTLS.
pub const MAX_CONTENT_TYPE_LEN: usize = 128;

/// Maximum number of capabilities listed in a handshake message.
pub const MAX_CAPABILITIES_PER_HELLO: usize = 32;

/// Maximum number of models announced in a single worker inventory update.
pub const MAX_MODELS_PER_INVENTORY: usize = 128;

/// Local inference backend running on `127.0.0.1` on a Worker node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    LlamaCpp,
    Ollama,
}

/// Live operational state reported by a Worker node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRuntimeState {
    Ready,
    Loading,
    Paused,
    Degraded,
    Offline,
}

/// Model capabilities advertised by a Worker to the Coordinator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDescriptor {
    pub id: String,
    pub engine: EngineKind,
    pub supports_tools: bool,
    pub supports_embeddings: bool,
    pub loaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
}

/// Initial capability handshake exchanged immediately after mTLS authentication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelloHandshake {
    pub network_version: String,
    pub node_id: String,
    pub display_name: String,
    pub role: PeerRole,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Worker model inventory and optional privacy-safe hardware profile summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerInventory {
    pub node_id: String,
    pub state: NodeRuntimeState,
    pub in_flight: u16,
    #[serde(default)]
    pub models: Vec<ModelDescriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hw_profile: Option<HwProfileV1>,
}

/// Transparent wait reason surfaced to the user instead of silent stalls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitingReason {
    Queued,
    LoadingModel,
    FailoverRetry,
    WorkerPaused,
}

/// Structured wait-state notification for an in-flight request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitingStatus {
    pub request_id: String,
    pub reason: WaitingReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

/// Reason a Coordinator asks a Worker to abort an in-flight request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelReason {
    ClientDisconnected,
    Timeout,
    Shutdown,
    Failover,
}

/// Explicit request cancellation frame so the Worker immediately aborts its loopback upstream call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelRequest {
    pub request_id: String,
    pub reason: CancelReason,
}

/// Manual pause/resume command ("Pause node" / graceful drain, Decision R8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauseControl {
    pub paused: bool,
}

/// Machine-readable wire error categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireErrorCode {
    IncompatibleNetworkVersion,
    Unauthorized,
    PeerRevoked,
    WorkerPaused,
    WorkerBusy,
    ModelNotFound,
    ToolsUnsupported,
    InvalidMessage,
    PayloadTooLarge,
    Timeout,
    InternalError,
}

/// Structured wire-level error payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireError {
    pub code: WireErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub retryable: bool,
}

/// Inference endpoint forwarded over mTLS to a Worker's loopback engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceKind {
    ChatCompletions,
    Embeddings,
}

/// Forwarded inference request payload (`body_json` is redacted in `Debug` to protect prompts).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceRequest {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<EngineKind>,
    pub model: String,
    pub kind: InferenceKind,
    pub stream: bool,
    pub body_json: String,
}

impl fmt::Debug for InferenceRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InferenceRequest")
            .field("request_id", &self.request_id)
            .field("engine", &self.engine)
            .field("model", &self.model)
            .field("kind", &self.kind)
            .field("stream", &self.stream)
            .field("body_json", &"[REDACTED]")
            .finish()
    }
}

/// Initial response headers sent by a Worker before streaming inference body chunks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceResponseStart {
    pub request_id: String,
    pub status: u16,
    pub content_type: String,
    pub is_stream: bool,
}

/// Single chunk of an inference response body (`data` is redacted in `Debug` to protect output).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceChunk {
    pub request_id: String,
    pub seq: u64,
    pub data: String,
}

impl fmt::Debug for InferenceChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InferenceChunk")
            .field("request_id", &self.request_id)
            .field("seq", &self.seq)
            .field("data", &"[REDACTED]")
            .finish()
    }
}

/// Terminal frame ending a streamed or non-streamed inference response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceEnd {
    pub request_id: String,
    pub total_chunks: u64,
    pub cancelled: bool,
}

/// Starts an active synthetic LAN benchmark session over the existing mTLS link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchStart {
    pub bench_id: String,
    pub expected_probes: u16,
    pub chunk_payload_bytes: u32,
}

/// Confirms a Worker is idle and ready to serve an active LAN benchmark session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchReady {
    pub bench_id: String,
}

/// Short RTT probe sent during an active LAN benchmark session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchProbe {
    pub bench_id: String,
    pub seq: u32,
    pub sent_unix_ms: u64,
}

/// Echo reply for an active LAN benchmark RTT probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchProbeAck {
    pub bench_id: String,
    pub seq: u32,
    pub echoed_unix_ms: u64,
}

/// Incompressible raw random payload frame sent over mTLS to measure real encrypted throughput.
///
/// Transported using a compact binary frame tag (`0x01`) inside `speedia-router-net::mtls` to
/// avoid JSON escaping and base64 overhead. Custom `Debug` logs only `payload_bytes`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchBulk {
    pub bench_id: String,
    pub seq: u32,
    pub payload: Vec<u8>,
}

impl fmt::Debug for NetBenchBulk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetBenchBulk")
            .field("bench_id", &self.bench_id)
            .field("seq", &self.seq)
            .field("payload_bytes", &self.payload.len())
            .finish()
    }
}

/// Periodic sliding-window acknowledgement during bulk LAN benchmark transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchWindowAck {
    pub bench_id: String,
    pub last_seq: u32,
    pub received_chunks: u32,
}

/// Signals completion of bulk transfer in an active LAN benchmark session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchFinish {
    pub bench_id: String,
    pub expected_chunks: u32,
}

/// Worker summary of received bulk benchmark chunks and bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchResult {
    pub bench_id: String,
    pub received_chunks: u32,
    pub received_bytes: u64,
}

/// Top-level tagged wire message envelope exchanged over mTLS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireMessage {
    Hello(HelloHandshake),
    HelloAck(HelloHandshake),
    RequestInventory,
    InventoryUpdate(WorkerInventory),
    Waiting(WaitingStatus),
    Cancel(CancelRequest),
    SetPaused(PauseControl),
    InferenceRequest(InferenceRequest),
    InferenceResponseStart(InferenceResponseStart),
    InferenceChunk(InferenceChunk),
    InferenceEnd(InferenceEnd),
    NetBenchStart(NetBenchStart),
    NetBenchReady(NetBenchReady),
    NetBenchProbe(NetBenchProbe),
    NetBenchProbeAck(NetBenchProbeAck),
    NetBenchBulk(NetBenchBulk),
    NetBenchWindowAck(NetBenchWindowAck),
    NetBenchFinish(NetBenchFinish),
    NetBenchResult(NetBenchResult),
    Ping { seq: u64, sent_unix_ms: u64 },
    Pong { seq: u64, echoed_unix_ms: u64 },
    Error(WireError),
}

/// Parses a strict `MAJOR.MINOR.PATCH` semantic version tuple.
fn parse_semver_triple(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Checks wire protocol compatibility between two `NETWORK_VERSION` strings.
///
/// Follows SemVer compatibility rules:
/// - For `0.x.y`, both sides must match `0.x` (minor version).
/// - For `>= 1.x.y`, both sides must match the major version.
pub fn is_network_version_compatible(local: &str, remote: &str) -> bool {
    let Some((l_maj, l_min, _)) = parse_semver_triple(local) else {
        return false;
    };
    let Some((r_maj, r_min, _)) = parse_semver_triple(remote) else {
        return false;
    };
    if l_maj == 0 || r_maj == 0 {
        l_maj == r_maj && l_min == r_min
    } else {
        l_maj == r_maj
    }
}

impl WireMessage {
    /// Deserializes and validates a [`WireMessage`] under [`MAX_WIRE_FRAME_BYTES`].
    pub fn from_bounded_json(raw: &str) -> Result<Self, ProtocolError> {
        let msg: Self = from_bounded_json_str(raw, MAX_WIRE_FRAME_BYTES)?;
        msg.validate()?;
        Ok(msg)
    }

    /// Validates and serializes a [`WireMessage`], ensuring the output fits within [`MAX_WIRE_FRAME_BYTES`].
    pub fn to_bounded_json(&self) -> Result<String, ProtocolError> {
        self.validate()?;
        let encoded = serde_json::to_string(self)
            .map_err(|err| ProtocolError::InvalidJson(err.to_string()))?;
        if encoded.len() > MAX_WIRE_FRAME_BYTES {
            return Err(ProtocolError::PayloadTooLarge {
                max_bytes: MAX_WIRE_FRAME_BYTES,
                actual_bytes: encoded.len(),
            });
        }
        Ok(encoded)
    }

    /// Validates that the fully serialized JSON-escaped wire envelope fits within
    /// [`MAX_WIRE_FRAME_BYTES`], returning its exact encoded length in bytes.
    pub fn validate_framed_size(&self) -> Result<usize, ProtocolError> {
        self.to_bounded_json().map(|encoded| encoded.len())
    }

    /// Validates every field and nested invariant of the wire message.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Hello(h) | Self::HelloAck(h) => validate_hello(h),
            Self::RequestInventory | Self::SetPaused(_) | Self::Ping { .. } | Self::Pong { .. } => {
                Ok(())
            }
            Self::InventoryUpdate(inv) => validate_inventory(inv),
            Self::Waiting(wait) => validate_waiting(wait),
            Self::Cancel(cancel) => {
                validate_identifier_text("cancel.request_id", &cancel.request_id, 64, false)
            }
            Self::InferenceRequest(req) => validate_inference_request(req),
            Self::InferenceResponseStart(start) => validate_inference_response_start(start),
            Self::InferenceChunk(chunk) => validate_inference_chunk(chunk),
            Self::InferenceEnd(end) => {
                validate_identifier_text("inference_end.request_id", &end.request_id, 64, false)
            }
            Self::NetBenchStart(start) => validate_net_bench_start(start),
            Self::NetBenchReady(ready) => {
                validate_identifier_text("net_bench_ready.bench_id", &ready.bench_id, 64, false)
            }
            Self::NetBenchProbe(probe) => {
                validate_identifier_text("net_bench_probe.bench_id", &probe.bench_id, 64, false)
            }
            Self::NetBenchProbeAck(ack) => {
                validate_identifier_text("net_bench_probe_ack.bench_id", &ack.bench_id, 64, false)
            }
            Self::NetBenchBulk(bulk) => validate_net_bench_bulk(bulk),
            Self::NetBenchWindowAck(ack) => {
                validate_identifier_text("net_bench_window_ack.bench_id", &ack.bench_id, 64, false)
            }
            Self::NetBenchFinish(fin) => validate_net_bench_finish(fin),
            Self::NetBenchResult(res) => {
                validate_identifier_text("net_bench_result.bench_id", &res.bench_id, 64, false)
            }
            Self::Error(err) => validate_wire_error(err),
        }
    }
}

fn validate_hello(hello: &HelloHandshake) -> Result<(), ProtocolError> {
    if parse_semver_triple(&hello.network_version).is_none() {
        return Err(ProtocolError::Validation(
            "hello.network_version must use MAJOR.MINOR.PATCH format".to_owned(),
        ));
    }
    if !is_valid_node_id(&hello.node_id) {
        return Err(ProtocolError::Validation(
            "hello.node_id must be a valid node identifier".to_owned(),
        ));
    }
    validate_display_name("hello.display_name", &hello.display_name)?;
    if hello.capabilities.len() > MAX_CAPABILITIES_PER_HELLO {
        return Err(ProtocolError::Validation(format!(
            "hello.capabilities exceeds maximum of {MAX_CAPABILITIES_PER_HELLO}"
        )));
    }
    for cap in &hello.capabilities {
        validate_identifier_text("hello.capabilities[]", cap, 48, false)?;
    }
    Ok(())
}

fn validate_inventory(inv: &WorkerInventory) -> Result<(), ProtocolError> {
    if !is_valid_node_id(&inv.node_id) {
        return Err(ProtocolError::Validation(
            "inventory.node_id must be a valid node identifier".to_owned(),
        ));
    }
    if inv.models.len() > MAX_MODELS_PER_INVENTORY {
        return Err(ProtocolError::Validation(format!(
            "inventory.models exceeds maximum of {MAX_MODELS_PER_INVENTORY}"
        )));
    }
    for model in &inv.models {
        validate_identifier_text("inventory.models[].id", &model.id, MAX_MODEL_ID_LEN, false)?;
        if let Some(ctx) = model.context_length
            && ctx == 0
        {
            return Err(ProtocolError::Validation(
                "inventory.models[].context_length must be > 0 when present".to_owned(),
            ));
        }
    }
    if let Some(hw) = &inv.hw_profile
        && let Err(errs) = hw.validate()
    {
        let summary = errs
            .into_iter()
            .map(|e| e.message)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ProtocolError::Validation(format!(
            "inventory.hw_profile is invalid: {summary}"
        )));
    }
    Ok(())
}

fn validate_waiting(wait: &WaitingStatus) -> Result<(), ProtocolError> {
    validate_identifier_text("waiting.request_id", &wait.request_id, 64, false)?;
    if let Some(node_id) = &wait.node_id
        && !is_valid_node_id(node_id)
    {
        return Err(ProtocolError::Validation(
            "waiting.node_id must be a valid node identifier".to_owned(),
        ));
    }
    Ok(())
}

fn validate_inference_request(req: &InferenceRequest) -> Result<(), ProtocolError> {
    validate_identifier_text("inference_request.request_id", &req.request_id, 64, false)?;
    validate_identifier_text(
        "inference_request.model",
        &req.model,
        MAX_MODEL_ID_LEN,
        false,
    )?;
    if req.body_json.trim().is_empty() {
        return Err(ProtocolError::Validation(
            "inference_request.body_json must not be empty".to_owned(),
        ));
    }
    if req.body_json.len() > MAX_INFERENCE_BODY_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            max_bytes: MAX_INFERENCE_BODY_BYTES,
            actual_bytes: req.body_json.len(),
        });
    }
    Ok(())
}

fn validate_inference_response_start(start: &InferenceResponseStart) -> Result<(), ProtocolError> {
    validate_identifier_text(
        "inference_response_start.request_id",
        &start.request_id,
        64,
        false,
    )?;
    if !(100..=599).contains(&start.status) {
        return Err(ProtocolError::Validation(
            "inference_response_start.status must be a valid HTTP status in 100..=599".to_owned(),
        ));
    }
    validate_identifier_text(
        "inference_response_start.content_type",
        &start.content_type,
        MAX_CONTENT_TYPE_LEN,
        true,
    )?;
    Ok(())
}

fn validate_inference_chunk(chunk: &InferenceChunk) -> Result<(), ProtocolError> {
    validate_identifier_text("inference_chunk.request_id", &chunk.request_id, 64, false)?;
    if chunk.data.is_empty() {
        return Err(ProtocolError::Validation(
            "inference_chunk.data must not be empty".to_owned(),
        ));
    }
    if chunk.data.len() > MAX_INFERENCE_CHUNK_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            max_bytes: MAX_INFERENCE_CHUNK_BYTES,
            actual_bytes: chunk.data.len(),
        });
    }
    Ok(())
}

fn validate_net_bench_start(start: &NetBenchStart) -> Result<(), ProtocolError> {
    validate_identifier_text("net_bench_start.bench_id", &start.bench_id, 64, false)?;
    if !(1..=MAX_NET_BENCH_PROBES).contains(&start.expected_probes) {
        return Err(ProtocolError::Validation(format!(
            "net_bench_start.expected_probes must be in 1..={MAX_NET_BENCH_PROBES}"
        )));
    }
    let payload_bytes = start.chunk_payload_bytes as usize;
    if payload_bytes == 0 || payload_bytes > MAX_NET_BENCH_PAYLOAD_BYTES {
        return Err(ProtocolError::Validation(format!(
            "net_bench_start.chunk_payload_bytes must be in 1..={MAX_NET_BENCH_PAYLOAD_BYTES}"
        )));
    }
    Ok(())
}

fn validate_net_bench_bulk(bulk: &NetBenchBulk) -> Result<(), ProtocolError> {
    validate_identifier_text("net_bench_bulk.bench_id", &bulk.bench_id, 64, false)?;
    if bulk.payload.is_empty() {
        return Err(ProtocolError::Validation(
            "net_bench_bulk.payload must not be empty".to_owned(),
        ));
    }
    if bulk.payload.len() > MAX_NET_BENCH_PAYLOAD_BYTES {
        return Err(ProtocolError::PayloadTooLarge {
            max_bytes: MAX_NET_BENCH_PAYLOAD_BYTES,
            actual_bytes: bulk.payload.len(),
        });
    }
    Ok(())
}

fn validate_net_bench_finish(fin: &NetBenchFinish) -> Result<(), ProtocolError> {
    validate_identifier_text("net_bench_finish.bench_id", &fin.bench_id, 64, false)?;
    if fin.expected_chunks > MAX_NET_BENCH_CHUNKS {
        return Err(ProtocolError::Validation(format!(
            "net_bench_finish.expected_chunks must be <= {MAX_NET_BENCH_CHUNKS}"
        )));
    }
    Ok(())
}

fn validate_wire_error(err: &WireError) -> Result<(), ProtocolError> {
    if contains_unsafe_text_chars(&err.message) {
        return Err(ProtocolError::Validation(
            "error.message must not contain control or bidirectional override characters"
                .to_owned(),
        ));
    }
    let trimmed_len = err.message.trim().chars().count();
    if trimmed_len == 0 || trimmed_len > 256 {
        return Err(ProtocolError::Validation(
            "error.message must be between 1 and 256 characters".to_owned(),
        ));
    }
    if let Some(request_id) = &err.request_id {
        validate_identifier_text("error.request_id", request_id, 64, false)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NETWORK_VERSION;

    #[test]
    fn round_trips_hello_waiting_cancel_and_error_messages() {
        let messages = [
            WireMessage::Hello(HelloHandshake {
                network_version: NETWORK_VERSION.to_owned(),
                node_id: "coord01".to_owned(),
                display_name: "Main Desktop".to_owned(),
                role: PeerRole::Coordinator,
                capabilities: vec!["chat".to_owned(), "net_bench".to_owned()],
            }),
            WireMessage::Waiting(WaitingStatus {
                request_id: "req-123".to_owned(),
                reason: WaitingReason::LoadingModel,
                node_id: Some("worker01".to_owned()),
                queue_position: Some(1),
                elapsed_ms: Some(450),
            }),
            WireMessage::Cancel(CancelRequest {
                request_id: "req-123".to_owned(),
                reason: CancelReason::ClientDisconnected,
            }),
            WireMessage::Error(WireError {
                code: WireErrorCode::ToolsUnsupported,
                message: "No paired node supports tool calling for this request.".to_owned(),
                request_id: Some("req-123".to_owned()),
                retryable: false,
            }),
        ];

        for msg in messages {
            let encoded = msg.to_bounded_json().expect("encode wire message");
            let decoded = WireMessage::from_bounded_json(&encoded).expect("decode wire message");
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn rejects_unknown_fields_and_oversized_wire_frames() {
        let raw = r#"{"type":"cancel","request_id":"req-1","reason":"timeout","extra":123}"#;
        assert!(WireMessage::from_bounded_json(raw).is_err());

        let huge = " ".repeat(MAX_WIRE_FRAME_BYTES + 1);
        assert!(matches!(
            WireMessage::from_bounded_json(&huge),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));
    }

    #[test]
    fn validates_embedded_hw_profile_in_inventory() {
        let inv = WireMessage::InventoryUpdate(WorkerInventory {
            node_id: "worker01".to_owned(),
            state: NodeRuntimeState::Ready,
            in_flight: 0,
            models: vec![ModelDescriptor {
                id: "qwen3-8b".to_owned(),
                engine: EngineKind::LlamaCpp,
                supports_tools: true,
                supports_embeddings: false,
                loaded: true,
                context_length: Some(8192),
            }],
            hw_profile: Some(HwProfileV1 {
                schema: crate::HW_PROFILE_SCHEMA_ID.to_owned(),
                schema_version: 1,
                ram_gb: 32.0,
                ram_type: Some(crate::RamType::Ddr5),
                gpu_memory_type: crate::GpuMemoryType::Dedicated,
                vram_gb: Some(0.0), // invalid: dedicated requires vram > 0
                cpu_vendor: None,
                cpu_cores: None,
                cpu_model: None,
            }),
        });
        assert!(inv.validate().is_err());
    }

    #[test]
    fn round_trips_inference_frames_and_redacts_prompt_and_response_debug() {
        let prompt_sentinel = "SECRET_PROMPT_DO_NOT_LOG_1234";
        let reply_sentinel = "SECRET_REPLY_DO_NOT_LOG_5678";

        let messages = [
            WireMessage::RequestInventory,
            WireMessage::InferenceRequest(InferenceRequest {
                request_id: "req-42".to_owned(),
                engine: Some(EngineKind::LlamaCpp),
                model: "qwen3-8b".to_owned(),
                kind: InferenceKind::ChatCompletions,
                stream: true,
                body_json: format!(
                    r#"{{"model":"qwen3-8b","messages":[{{"role":"user","content":"{prompt_sentinel}"}}]}}"#
                ),
            }),
            WireMessage::InferenceResponseStart(InferenceResponseStart {
                request_id: "req-42".to_owned(),
                status: 200,
                content_type: "text/event-stream; charset=utf-8".to_owned(),
                is_stream: true,
            }),
            WireMessage::InferenceChunk(InferenceChunk {
                request_id: "req-42".to_owned(),
                seq: 0,
                data: format!("data: {reply_sentinel}\n\n"),
            }),
            WireMessage::InferenceEnd(InferenceEnd {
                request_id: "req-42".to_owned(),
                total_chunks: 1,
                cancelled: false,
            }),
        ];

        for msg in &messages {
            let debug_text = format!("{msg:?}");
            assert!(
                !debug_text.contains(prompt_sentinel),
                "InferenceRequest Debug leaked prompt: {debug_text}"
            );
            assert!(
                !debug_text.contains(reply_sentinel),
                "InferenceChunk Debug leaked reply: {debug_text}"
            );
            let encoded = msg.to_bounded_json().expect("encode message");
            let decoded = WireMessage::from_bounded_json(&encoded).expect("decode message");
            assert_eq!(&decoded, msg);
        }

        // Reject oversized body_json and chunk data.
        let big_req = WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-big".to_owned(),
            engine: None,
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: false,
            body_json: "a".repeat(MAX_INFERENCE_BODY_BYTES + 1),
        });
        assert!(matches!(
            big_req.validate(),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));

        let big_chunk = WireMessage::InferenceChunk(InferenceChunk {
            request_id: "req-big".to_owned(),
            seq: 0,
            data: "b".repeat(MAX_INFERENCE_CHUNK_BYTES + 1),
        });
        assert!(matches!(
            big_chunk.validate(),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));

        let bad_status = WireMessage::InferenceResponseStart(InferenceResponseStart {
            request_id: "req-bad".to_owned(),
            status: 99,
            content_type: "application/json".to_owned(),
            is_stream: false,
        });
        assert!(bad_status.validate().is_err());

        let empty_chunk = WireMessage::InferenceChunk(InferenceChunk {
            request_id: "req-bad".to_owned(),
            seq: 0,
            data: String::new(),
        });
        assert!(empty_chunk.validate().is_err());
    }

    #[test]
    fn validate_framed_size_rejects_escaped_body_overflowing_wire_frame() {
        let content = "\"x\"".repeat(40_000);
        let body_json = serde_json::json!({
            "model": "qwen3-8b",
            "stream": false,
            "messages": [{ "role": "user", "content": content }]
        })
        .to_string();

        assert!(
            body_json.len() <= MAX_INFERENCE_BODY_BYTES,
            "expected raw body_json ({}) to fit within MAX_INFERENCE_BODY_BYTES ({})",
            body_json.len(),
            MAX_INFERENCE_BODY_BYTES
        );

        let msg = WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-escaped-overflow".to_owned(),
            engine: Some(EngineKind::LlamaCpp),
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: false,
            body_json,
        });

        // Field-level validate() passes, but framed JSON-in-JSON size exceeds MAX_WIRE_FRAME_BYTES.
        msg.validate().expect("raw body_json is under 224 KiB");
        assert!(matches!(
            msg.validate_framed_size(),
            Err(ProtocolError::PayloadTooLarge {
                max_bytes: MAX_WIRE_FRAME_BYTES,
                ..
            })
        ));
    }

    #[test]
    fn round_trips_net_bench_frames_validates_bounds_and_redacts_bulk_debug() {
        let bulk_payload = vec![0xAB_u8; 64];
        let frames = [
            WireMessage::NetBenchStart(NetBenchStart {
                bench_id: "bench-1".to_owned(),
                expected_probes: 20,
                chunk_payload_bytes: 128_000,
            }),
            WireMessage::NetBenchReady(NetBenchReady {
                bench_id: "bench-1".to_owned(),
            }),
            WireMessage::NetBenchProbe(NetBenchProbe {
                bench_id: "bench-1".to_owned(),
                seq: 1,
                sent_unix_ms: 1_766_800_000_000,
            }),
            WireMessage::NetBenchProbeAck(NetBenchProbeAck {
                bench_id: "bench-1".to_owned(),
                seq: 1,
                echoed_unix_ms: 1_766_800_000_000,
            }),
            WireMessage::NetBenchBulk(NetBenchBulk {
                bench_id: "bench-1".to_owned(),
                seq: 0,
                payload: bulk_payload,
            }),
            WireMessage::NetBenchWindowAck(NetBenchWindowAck {
                bench_id: "bench-1".to_owned(),
                last_seq: 3,
                received_chunks: 4,
            }),
            WireMessage::NetBenchFinish(NetBenchFinish {
                bench_id: "bench-1".to_owned(),
                expected_chunks: 4,
            }),
            WireMessage::NetBenchResult(NetBenchResult {
                bench_id: "bench-1".to_owned(),
                received_chunks: 4,
                received_bytes: 256,
            }),
        ];

        for frame in &frames {
            let encoded = frame.to_bounded_json().expect("encode net bench frame");
            let decoded = WireMessage::from_bounded_json(&encoded).expect("decode net bench frame");
            assert_eq!(&decoded, frame);
        }

        let bulk_debug = format!("{:?}", frames[4]);
        assert!(bulk_debug.contains("payload_bytes: 64"));
        assert!(!bulk_debug.contains("171"));

        let oversized_bulk = WireMessage::NetBenchBulk(NetBenchBulk {
            bench_id: "bench-1".to_owned(),
            seq: 0,
            payload: vec![0xCD_u8; MAX_NET_BENCH_PAYLOAD_BYTES + 1],
        });
        assert!(matches!(
            oversized_bulk.validate(),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));

        let bad_id = WireMessage::NetBenchReady(NetBenchReady {
            bench_id: "bad id with spaces".to_owned(),
        });
        assert!(bad_id.validate().is_err());

        let empty_bulk = WireMessage::NetBenchBulk(NetBenchBulk {
            bench_id: "bench-1".to_owned(),
            seq: 0,
            payload: Vec::new(),
        });
        assert!(empty_bulk.validate().is_err());

        let bad_start = WireMessage::NetBenchStart(NetBenchStart {
            bench_id: "bench-1".to_owned(),
            expected_probes: 0,
            chunk_payload_bytes: 1024,
        });
        assert!(bad_start.validate().is_err());

        let bad_finish = WireMessage::NetBenchFinish(NetBenchFinish {
            bench_id: "bench-1".to_owned(),
            expected_chunks: MAX_NET_BENCH_CHUNKS + 1,
        });
        assert!(bad_finish.validate().is_err());
    }
}
