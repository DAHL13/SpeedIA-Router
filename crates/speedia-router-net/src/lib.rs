//! Private-LAN cryptographic transport, node identity, IP filtering, and dual pairing for
//! SpeedIA Router.
//!
//! Enforces Context Rule 8 across all platforms: `rustls` uses strictly the `ring` cryptographic
//! provider (never `aws-lc-rs`) and restricts all LAN handshakes to TLS 1.3.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod coordinator;
pub mod doctor;
pub mod engines;
pub mod heartbeat;
pub mod identity;
pub mod lan_filter;
pub mod lan_interfaces;
pub mod local_api;
pub mod mdns;
pub mod mtls;
pub mod net_bench;
pub mod openai_api;
pub mod pairing;
pub mod worker;

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use speedia_router_core::{CoreError, now_unix_ms};
use speedia_router_protocol::ProtocolError;
use thiserror::Error;

pub use coordinator::{
    Coordinator, CoordinatorConfig, CoordinatorError, CoordinatorExecution,
    CoordinatorStatusSnapshot, DEFAULT_FIRST_TOKEN_TIMEOUT, DEFAULT_QUEUE_WAIT_TIMEOUT,
    DEFAULT_RECONNECT_INTERVAL, DEFAULT_STREAM_CHUNK_TIMEOUT, MAX_OPENAI_RESPONSE_BYTES,
    MAX_RECENT_WAITING_EVENTS, WorkerStatusSummary,
};
pub use doctor::{
    CheckStatus, DoctorOptions, DoctorReport, EngineCheckReport, PeerReachabilityReport,
    probe_peer_tcp, run_doctor,
};
pub use engines::{
    EngineProbeReport, LlamaServerClient, LoopbackEngineEndpoint, MAX_ENGINE_PROBE_BYTES,
    MAX_OLLAMA_SHOW_PER_PROBE, OllamaClient, OllamaShowCaps, StreamOutcome, Utf8StreamBuffer,
    loopback_stream_inference, request_requires_tools, validate_loopback_engine_addr,
};
pub use heartbeat::{
    DEFAULT_HEARTBEAT_INTERVAL, DEFAULT_HEARTBEAT_MAX_MISSED, DEFAULT_HEARTBEAT_TIMEOUT,
    HeartbeatConfig,
};
pub use identity::{
    DEFAULT_PRIVATE_KEY_FILE, MAX_PRIVATE_KEY_BYTES, NODE_CERT_DNS_SAN, NODE_ID_HEX_LEN,
    NodeIdentity, cert_der_sha256, cert_der_sha256_hex, derive_node_id_from_der,
    derive_node_id_from_sha256_hex,
};
pub use lan_filter::{LanPolicy, is_private_lan_ip};
pub use lan_interfaces::{
    EvaluatedInterface, InterfaceExclusionReason, LanInterfaceSelection, NetworkInterfaceCandidate,
    detect_default_route_lan_ips, enumerate_system_interfaces, is_virtual_adapter,
    select_lan_interfaces, select_system_lan_interfaces,
};
pub use local_api::{
    AUTH_FAILURE_WINDOW_MS, AUTH_LOCKOUT_MS, AUTH_MAX_FAILED_ATTEMPTS, AuthContext, AuthKind,
    AuthRejection, CSRF_HEADER_NAME, DEFAULT_LOCAL_API_BODY_READ_TIMEOUT,
    DEFAULT_LOCAL_API_HEADER_READ_TIMEOUT, DEFAULT_LOCAL_API_MAX_BODY_BYTES,
    DEFAULT_LOCAL_API_MAX_BUF_SIZE, DEFAULT_LOCAL_API_MAX_BUSY_CONNS, DEFAULT_LOCAL_API_MAX_CONNS,
    DEFAULT_LOCAL_API_MAX_HEADER_SIZE, DEFAULT_LOCAL_API_MAX_HEADERS,
    DEFAULT_LOCAL_API_WRITE_TIMEOUT, EmbeddedAsset, IssuedBrowserSession, LOCAL_API_CSP,
    LocalApiAuth, LocalApiConfig, LocalApiEvent, LocalApiHandle, LocalApiScope, LocalApiServer,
    LocalRevokeAttempt, LocalTokenFile, NATIVE_TOKEN_HEADER_NAME, NetworkConfigHook,
    SESSION_COOKIE_NAME, SESSION_MAX_AGE_SECS, read_local_token_file, remove_local_token_file,
    revoke_peer_via_local_api_or_fallback, try_query_local_api_port_alive,
    try_revoke_peer_via_local_api, try_set_node_paused_via_local_api, write_local_token_file,
};
pub use mdns::{
    DiscoveredLanNode, MDNS_SERVICE_TYPE, MdnsAnnouncer, MdnsConfig, browse_lan_nodes,
    parse_discovered_service,
};
pub use mtls::{
    DEFAULT_FRAME_READ_TIMEOUT, DEFAULT_FRAME_WRITE_TIMEOUT, DEFAULT_HANDSHAKE_TIMEOUT,
    DEFAULT_MAX_CONCURRENT_MTLS_CONNS, InboundSessionTerminator, MtlsConfig, MtlsServer,
    MtlsSession, MtlsSessionReader, MtlsSessionWriter, PendingMtlsHandshake,
    build_mtls_client_config, build_mtls_server_config, connect_mtls,
};
pub use net_bench::{
    BENCH_WINDOW_ACK_EVERY, BENCH_WINDOW_MAX_IN_FLIGHT, DEFAULT_BENCH_BULK_DURATION,
    DEFAULT_BENCH_CHUNK_RAW_BYTES, DEFAULT_BENCH_FINISH_TIMEOUT, DEFAULT_BENCH_MAX_BULK_BYTES,
    DEFAULT_BENCH_PROBE_TIMEOUT, DEFAULT_BENCH_PROBES, DEFAULT_HOURLY_BENCH_INTERVAL,
    NetBenchConfig, NetBenchReport, run_hourly_bench_cycle, run_net_bench_over_session,
    run_net_bench_to_addr, spawn_hourly_net_bench,
};
pub use openai_api::{
    DEFAULT_OPENAI_BODY_TIMEOUT, DEFAULT_OPENAI_HEADER_READ_TIMEOUT, DEFAULT_OPENAI_MAX_BUF_SIZE,
    DEFAULT_OPENAI_MAX_CONNS, DEFAULT_OPENAI_MAX_HEADERS, OpenAiApiServer, OpenAiServerConfig,
    is_valid_loopback_host,
};
pub use pairing::{
    DEFAULT_MAX_CONCURRENT_PAIRING_CONNS, MAX_PAIRING_FRAME_BYTES, MAX_PAIRING_TOKEN_LEN,
    OpenedPairingWindow, PAIRING_CODE_ALPHABET, PAIRING_CODE_RAW_LEN, PAIRING_LOCKOUT_MS,
    PAIRING_LOCKOUT_SECS, PAIRING_MAX_FAILED_ATTEMPTS, PAIRING_SAS_EXPORTER_LABEL,
    PAIRING_TOKEN_PREFIX, PAIRING_WINDOW_TTL_MS, PAIRING_WINDOW_TTL_SECS, PairingCode,
    PairingConfig, PairingFlow, PairingOutcome, PairingSecret, PairingServer, PairingStateMachine,
    PairingToken, ParsedPairingToken, SasPromptContext, default_allowed_peer_roles,
    derive_pairing_sas, pair_join_cli_token, pair_join_manual,
};
pub use worker::{
    DEFAULT_ENGINE_PROBE_TIMEOUT, DEFAULT_ENGINE_REQUEST_TIMEOUT,
    DEFAULT_INVENTORY_REFRESH_INTERVAL, DEFAULT_MAX_ACTIVE_WORKER_REQUESTS, LocalEngineHint,
    WorkerAgent, WorkerConfig,
};

/// Cryptographic backend mandated for `rustls` across all platforms (no `cmake`/`nasm`).
pub const TLS_CRYPTO_PROVIDER_NAME: &str = "ring";

/// Minimum and only supported TLS protocol version for SpeedIA Router LAN links.
pub const REQUIRED_TLS_VERSION: &str = "TLS 1.3";

/// Injectable wall-clock abstraction (enables 100% deterministic expiration/lockout CI tests).
pub trait Clock: Send + Sync {
    /// Returns current Unix epoch timestamp in milliseconds.
    fn now_unix_ms(&self) -> u64;
}

/// Production [`Clock`] backed by the operating system wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix_ms(&self) -> u64 {
        now_unix_ms()
    }
}

/// Deterministic controllable [`Clock`] for hermetic tests (no wall-clock sleeps).
#[derive(Debug)]
pub struct ManualClock {
    now_ms: AtomicU64,
}

impl ManualClock {
    /// Creates a manual clock initialized to `initial_unix_ms`.
    pub const fn new(initial_unix_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(initial_unix_ms),
        }
    }

    /// Advances the simulated clock by `delta_ms` milliseconds.
    pub fn advance_ms(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }

    /// Advances the simulated clock by `delta_secs` seconds.
    pub fn advance_secs(&self, delta_secs: u64) {
        self.advance_ms(delta_secs.saturating_mul(1_000));
    }
}

impl Clock for ManualClock {
    fn now_unix_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

/// Networking, identity, mTLS, and pairing errors surfaced by `speedia-router-net`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NetError {
    /// Core storage or trust-store error.
    #[error(transparent)]
    Core(#[from] CoreError),

    /// Protocol schema or wire validation error.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),

    /// Failed to initialize the `ring` TLS cryptographic provider or OS RNG.
    #[error("TLS crypto provider error: {0}")]
    CryptoProvider(String),

    /// Node identity generation, loading, or cryptographic verification error.
    #[error("node identity error: {0}")]
    Identity(String),

    /// Address rejected by the strict private-LAN IP filter.
    #[error("disallowed {direction} IP address '{ip}': only private LAN ranges are permitted")]
    DisallowedIp { ip: IpAddr, direction: &'static str },

    /// Invalid socket address or port.
    #[error("invalid network address: {0}")]
    InvalidAddress(String),

    /// Trust store is locked in fail-closed state (e.g., corrupt `paired_peers.json`).
    #[error("peer trust store is locked fail-closed; refusing all LAN connections until recovered")]
    TrustStoreFailClosed,

    /// TLS 1.3 handshake or certificate verification failure.
    #[error("TLS error: {0}")]
    Tls(String),

    /// Peer failed authentication or identity binding check.
    #[error("unauthorized peer: {0}")]
    Unauthorized(String),

    /// Peer has been explicitly revoked and its active sessions closed.
    #[error("peer '{node_id}' has been revoked")]
    PeerRevoked { node_id: String },

    /// Remote peer's `NETWORK_VERSION` is incompatible with this node.
    #[error("incompatible network_version: local '{local}', remote '{remote}'")]
    IncompatibleNetworkVersion { local: String, remote: String },

    /// Wire handshake or protocol framing violation.
    #[error("handshake error: {0}")]
    Handshake(String),

    /// Wire frame exceeds the configured byte limit.
    #[error(
        "wire frame exceeds maximum allowed size of {max_bytes} bytes (got {actual_bytes} bytes)"
    )]
    FrameTooLarge {
        max_bytes: usize,
        actual_bytes: usize,
    },

    /// Concurrent connection semaphore exhausted.
    #[error("concurrent connection limit reached ({limit})")]
    TooManyConnections { limit: usize },

    /// Operation timed out.
    #[error("operation timed out: {0}")]
    Timeout(&'static str),

    /// Clean EOF / peer closed connection.
    #[error("peer closed connection")]
    ConnectionClosed,

    /// Underlying socket or I/O error.
    #[error("network I/O error: {0}")]
    Io(String),

    /// Pairing window is not open.
    #[error("pairing window is closed")]
    PairingWindowClosed,

    /// Pairing window expired after 120 seconds.
    #[error("pairing window has expired")]
    PairingWindowExpired,

    /// Pairing is temporarily locked out after 5 failed attempts.
    #[error("pairing locked out after too many failed attempts (try again in {remaining_secs}s)")]
    PairingLockedOut { remaining_secs: u64 },

    /// Manual pairing code did not match.
    #[error("invalid pairing code ({attempts_remaining} attempts remaining)")]
    InvalidPairingCode { attempts_remaining: u8 },

    /// CLI token secret did not match.
    #[error("invalid CLI pairing token secret ({attempts_remaining} attempts remaining)")]
    InvalidPairingSecret { attempts_remaining: u8 },

    /// CLI pairing token format or payload is invalid.
    #[error("invalid pairing token: {0}")]
    InvalidPairingToken(String),

    /// Single-use pairing token or window was already consumed.
    #[error("pairing token has already been used")]
    PairingTokenAlreadyUsed,

    /// One or both sides rejected the TLS 1.3 exporter SAS verification code.
    #[error("pairing aborted: SAS verification code was rejected")]
    PairingSasRejected,
}

static TLS13_ONLY_VERSIONS: [&rustls::SupportedProtocolVersion; 1] = [&rustls::version::TLS13];

/// Builds the `rustls` `ring` cryptographic provider used by SpeedIA Router.
///
/// Always uses `rustls::crypto::ring::default_provider()` (never `aws-lc-rs`, which requires
/// `cmake`/`nasm` on Windows MSVC — Context Rule 8). `rustls >= 0.23.48` marks `ring::default_provider`
/// deprecated solely because `ring` does not include post-quantum KEMs; we intentionally allow that
/// deprecation here to preserve cmake/nasm-free Windows builds.
#[allow(deprecated)]
pub fn ring_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Returns the supported protocol versions slice restricted strictly to TLS 1.3.
pub fn tls13_only_versions() -> &'static [&'static rustls::SupportedProtocolVersion] {
    &TLS13_ONLY_VERSIONS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_provider_and_tls13_are_available() {
        let provider = ring_crypto_provider();
        assert!(
            !provider.cipher_suites.is_empty(),
            "ring provider must expose TLS 1.3 cipher suites"
        );
        let versions = tls13_only_versions();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].version, rustls::ProtocolVersion::TLSv1_3);
    }
}
