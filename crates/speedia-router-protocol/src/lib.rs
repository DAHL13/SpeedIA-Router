//! Pure, network- and filesystem-free protocol contracts for SpeedIA Router.
//!
//! This crate defines:
//! - [`NETWORK_VERSION`], decoupled from the application crate version in `Cargo.toml`.
//! - Persisted versioned JSON contracts (`speedia.router_*.v1`).
//! - The strict `speedia-hw-profile` v1 parser shared with SpeedIA Web and SpeedIA Desktop.
//! - Typed wire protocol messages exchanged over mTLS between Coordinator and Worker nodes.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod contracts;
pub mod error;
pub mod hw_profile;
pub mod wire;

pub use contracts::{
    API_AGENTS_SCHEMA_KIND, API_AGENTS_SCHEMA_V1, API_AGENTS_SCHEMA_VERSION, AgentStatus,
    AliasTarget, ApiAgentV1, ApiAgentsV1, LocalEnginesConfig, MAX_ALIAS_FALLBACK_TARGETS,
    MAX_API_AGENTS, MAX_API_AGENTS_BYTES, MAX_MODEL_ALIAS_RULES, MAX_NET_BENCH_BYTES,
    MAX_NET_BENCH_NODES, MAX_NET_BENCH_SAMPLES_PER_NODE, MAX_NODE_IDENTITY_BYTES, MAX_PAIRED_PEERS,
    MAX_PAIRED_PEERS_BYTES, MAX_ROUTER_CONFIG_BYTES, ModelAliasRule, ModelCapabilityOverride,
    NET_BENCH_SCHEMA_KIND, NET_BENCH_SCHEMA_V1, NET_BENCH_SCHEMA_VERSION,
    NODE_IDENTITY_SCHEMA_KIND, NODE_IDENTITY_SCHEMA_V1, NODE_IDENTITY_SCHEMA_VERSION,
    NetBenchHistoryV1, NetBenchSampleV1, NetVerdict, NetVerdictReason, NodeIdentityV1, NodeMode,
    NodeNetBenchHistoryV1, PAIRED_PEERS_SCHEMA_KIND, PAIRED_PEERS_SCHEMA_V1,
    PAIRED_PEERS_SCHEMA_VERSION, PairedPeerV1, PairedPeersV1, PeerRole, PeerStatus,
    ROUTER_CONFIG_SCHEMA_KIND, ROUTER_CONFIG_SCHEMA_V1, ROUTER_CONFIG_SCHEMA_VERSION,
    RouterConfigV1, RoutingPreset,
};
pub use error::ProtocolError;
pub use hw_profile::{
    CPU_VENDORS, CpuVendor, GPU_MEMORY_TYPES, GpuMemoryType, HW_PROFILE_SCHEMA_ID,
    HW_PROFILE_SCHEMA_VERSION, HwProfileError, HwProfileErrorCode, HwProfileV1,
    MAX_CPU_MODEL_LENGTH, MAX_HW_PROFILE_BYTES, RAM_TYPES, RamType, parse_hw_profile_json,
    sanitize_cpu_model,
};
pub use wire::{
    CancelReason, CancelRequest, EngineKind, HelloHandshake, InferenceChunk, InferenceEnd,
    InferenceKind, InferenceRequest, InferenceResponseStart, MAX_CAPABILITIES_PER_HELLO,
    MAX_CONTENT_TYPE_LEN, MAX_INFERENCE_BODY_BYTES, MAX_INFERENCE_CHUNK_BYTES,
    MAX_MODELS_PER_INVENTORY, MAX_NET_BENCH_CHUNKS, MAX_NET_BENCH_PAYLOAD_BYTES,
    MAX_NET_BENCH_PROBES, MAX_WIRE_FRAME_BYTES, ModelDescriptor, NetBenchBulk, NetBenchFinish,
    NetBenchProbe, NetBenchProbeAck, NetBenchReady, NetBenchResult, NetBenchStart,
    NetBenchWindowAck, NodeRuntimeState, PauseControl, WaitingReason, WaitingStatus, WireError,
    WireErrorCode, WireMessage, WorkerInventory, is_network_version_compatible,
};

use serde::de::DeserializeOwned;

/// Independent wire protocol version negotiated between Coordinator and Worker nodes.
///
/// Decoupled from `CARGO_PKG_VERSION` so UI or local bugfix releases do not break
/// compatibility between paired LAN nodes speaking the same wire protocol.
pub const NETWORK_VERSION: &str = "0.1.0";

/// Common schema prefix for SpeedIA versioned JSON files.
pub const SCHEMA_PREFIX: &str = "speedia";

/// Default loopback OpenAI-compatible API port (`127.0.0.1`).
pub const DEFAULT_OPENAI_API_PORT: u16 = 4667;

/// Default private-LAN mTLS port for Coordinator/Worker communication.
pub const DEFAULT_LAN_PORT: u16 = 4668;

/// Default loopback Local Web Panel & control API port (`127.0.0.1`).
pub const DEFAULT_WEB_PANEL_PORT: u16 = 4669;

/// Default loopback `llama-server` port (`127.0.0.1`).
pub const DEFAULT_LLAMA_SERVER_PORT: u16 = 8080;

/// Default loopback `ollama serve` port (`127.0.0.1`).
pub const DEFAULT_OLLAMA_PORT: u16 = 11434;

/// Maximum length in Unicode scalar values for sanitized node/agent display labels.
pub const MAX_DISPLAY_NAME_LEN: usize = 64;

/// Maximum length in Unicode scalar values for model identifiers.
pub const MAX_MODEL_ID_LEN: usize = 128;

/// Builds a versioned schema identifier in the form `speedia.<kind>.v<version>`.
pub fn schema_id(kind: &str, version: u32) -> String {
    format!("{SCHEMA_PREFIX}.{kind}.v{version}")
}

/// Parses the numeric version from a `speedia.<expected_kind>.v<N>` schema identifier.
pub fn parse_schema_version(actual: &str, expected_kind: &str) -> Option<u32> {
    let prefix = format!("{SCHEMA_PREFIX}.{expected_kind}.v");
    let ver_str = actual.strip_prefix(&prefix)?;
    if ver_str.is_empty() || !ver_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if ver_str.len() > 1 && ver_str.starts_with('0') {
        return None;
    }
    ver_str.parse::<u32>().ok()
}

/// Validates that an incoming schema string matches the expected identifier.
pub fn validate_schema(actual: &str, expected: &str) -> Result<(), ProtocolError> {
    if actual == expected {
        Ok(())
    } else {
        Err(ProtocolError::InvalidSchema {
            expected: expected.to_owned(),
            found: actual.to_owned(),
        })
    }
}

/// Returns `true` if `value` contains ASCII C0 (`0x00..=0x1F`), DEL (`0x7F`),
/// or C1 (`0x80..=0x9F`) control characters.
///
/// Matches `containsControlChars` in `SpeedIA-Web/src/schemas/common.ts`.
pub fn contains_control_chars(value: &str) -> bool {
    value
        .chars()
        .any(|c| matches!(c as u32, 0x00..=0x1F | 0x7F..=0x9F))
}

/// Strips ASCII C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`) control characters.
///
/// Matches `stripControlChars` in `SpeedIA-Web/src/schemas/common.ts`.
pub fn strip_control_chars(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(*c as u32, 0x00..=0x1F | 0x7F..=0x9F))
        .collect()
}

/// Returns `true` if `c` is a Unicode bidirectional override or isolate character.
pub fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Returns `true` if `value` contains C0/DEL/C1 control characters or BiDi overrides.
pub fn contains_unsafe_text_chars(value: &str) -> bool {
    contains_control_chars(value) || value.chars().any(is_bidi_control)
}

/// Returns `true` if `value` is a canonical 64-character lowercase hexadecimal SHA-256 digest.
pub fn is_lower_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Returns `true` if `value` is a safe node identifier (`4..=64` chars, `[a-z0-9][a-z0-9_-]*`).
pub fn is_valid_node_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 4 || bytes.len() > 64 {
        return false;
    }
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

/// Returns `true` if `value` is a safe lowercase slug (`1..=64` chars, `[a-z0-9][a-z0-9_-]*`).
pub fn is_valid_slug(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

/// Validates a human-readable display label (1..=64 chars after trim, no control/BiDi chars).
pub fn validate_display_name(field: &str, value: &str) -> Result<(), ProtocolError> {
    if contains_unsafe_text_chars(value) {
        return Err(ProtocolError::Validation(format!(
            "{field} must not contain control or bidirectional override characters"
        )));
    }
    let trimmed = value.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > MAX_DISPLAY_NAME_LEN {
        return Err(ProtocolError::Validation(format!(
            "{field} must be between 1 and {MAX_DISPLAY_NAME_LEN} characters"
        )));
    }
    Ok(())
}

/// Validates a model or alias identifier (1..=max_len chars, no control/BiDi chars).
pub fn validate_identifier_text(
    field: &str,
    value: &str,
    max_len: usize,
    allow_spaces: bool,
) -> Result<(), ProtocolError> {
    if contains_unsafe_text_chars(value) {
        return Err(ProtocolError::Validation(format!(
            "{field} must not contain control or bidirectional override characters"
        )));
    }
    if !allow_spaces && value.chars().any(char::is_whitespace) {
        return Err(ProtocolError::Validation(format!(
            "{field} must not contain whitespace"
        )));
    }
    let trimmed = value.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > max_len {
        return Err(ProtocolError::Validation(format!(
            "{field} must be between 1 and {max_len} characters"
        )));
    }
    Ok(())
}

/// Deserializes a JSON string while enforcing a strict UTF-8 byte cap before parsing.
pub fn from_bounded_json_str<T: DeserializeOwned>(
    raw: &str,
    max_bytes: usize,
) -> Result<T, ProtocolError> {
    if raw.len() > max_bytes {
        return Err(ProtocolError::PayloadTooLarge {
            max_bytes,
            actual_bytes: raw.len(),
        });
    }
    serde_json::from_str(raw).map_err(|err| ProtocolError::InvalidJson(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_id_and_version_parsing_work() {
        assert_eq!(schema_id("router_config", 1), "speedia.router_config.v1");
        assert_eq!(
            parse_schema_version("speedia.router_config.v1", "router_config"),
            Some(1)
        );
        assert_eq!(
            parse_schema_version("speedia.router_config.v12", "router_config"),
            Some(12)
        );
        assert_eq!(
            parse_schema_version("speedia.router_config.v01", "router_config"),
            None
        );
        assert_eq!(
            parse_schema_version("speedia.other.v1", "router_config"),
            None
        );
    }

    #[test]
    fn control_char_helpers_cover_c0_del_c1_and_bidi() {
        assert!(contains_control_chars("hello\x00world"));
        assert!(contains_control_chars("hello\nworld"));
        assert!(contains_control_chars("hello\x7fworld"));
        assert!(contains_control_chars("hello\u{0085}world"));
        assert!(!contains_control_chars("Ryzen 7 7800X3D"));
        assert_eq!(strip_control_chars("a\x07b\u{009f}c"), "abc");
        assert!(contains_unsafe_text_chars("gpu\u{202e}txt"));
    }

    #[test]
    fn network_version_is_valid_semver() {
        assert!(is_network_version_compatible(NETWORK_VERSION, "0.1.0"));
        assert!(is_network_version_compatible(NETWORK_VERSION, "0.1.5"));
        assert!(!is_network_version_compatible(NETWORK_VERSION, "0.2.0"));
        assert!(!is_network_version_compatible(NETWORK_VERSION, "1.0.0"));
    }
}
