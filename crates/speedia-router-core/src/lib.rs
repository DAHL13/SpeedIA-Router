//! Core domain, path resolution, and hardened atomic persistence for SpeedIA Router.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod agent_store;
pub mod browser;
pub mod config_store;
pub mod desktop;
pub mod error;
pub mod instance_lock;
pub mod metrics;
pub mod net_bench;
pub mod paths;
pub mod peer_store;
pub mod routing;
pub mod storage;

pub use agent_store::{AgentApiKey, AgentStore, apply_agent_policy_to_chat_body, hash_agent_key};
pub use browser::{is_safe_bootstrap_url, open_loopback_panel_in_browser};
pub use config_store::{load_router_config, save_router_config, validate_desktop_config_dir};
pub use desktop::{
    DesktopEnginePorts, DesktopEngineSession, DesktopSnapshot, ENGINE_SESSION_SCHEMA_KIND,
    ENGINE_SESSION_SCHEMA_V1, ENGINE_SESSION_SCHEMA_VERSION, parse_desktop_engine_ports,
    parse_desktop_engine_session,
};
pub use error::CoreError;
pub use instance_lock::{
    InstanceLock, MAX_PAUSE_CONTROL_BYTES, MAX_RUNTIME_STATE_BYTES, PauseControlState,
    RuntimeStateSnapshot, read_pause_control, read_runtime_state, remove_runtime_state,
    take_app_focus_signal, write_app_focus_signal, write_pause_control, write_runtime_state,
};
pub use metrics::{
    ActivityOutcome, ActivityRecord, AgentLiveMetrics, LiveMetricsSnapshot, MAX_RECENT_ACTIVITY,
    MetricsRegistry, NodeLiveMetrics, SseTokenStats, compute_tokens_per_sec,
    count_sse_chunk_tokens, estimate_buffered_completion_tokens,
};
pub use net_bench::{
    GREEN_MAX_JITTER_MS, GREEN_MAX_RTT_P95_MS, GREEN_MIN_BANDWIDTH_MBPS, NetBenchInput,
    NetBenchStore, NetBenchVerdictDecision, NetVerdictExplanation, RED_MIN_JITTER_MS,
    RED_MIN_RTT_P95_MS, RttStats, build_bench_sample, classify_net_bench, compute_rtt_stats,
    explain_net_verdict, skipped_busy_sample,
};
pub use paths::{
    APP_FOCUS_SIGNAL_FILE, APP_INSTANCE_LOCK_FILE, DESKTOP_APP_NAME, DesktopReadOnlyPaths,
    INSTANCE_LOCK_FILE, MAX_DESKTOP_ENGINE_SESSION_BYTES, PAUSE_CONTROL_FILE, PORTABLE_FLAG_FILE,
    ROUTER_APP_NAME, ROUTER_APP_ORG, ROUTER_APP_QUALIFIER, RUNTIME_STATE_FILE, RouterPaths,
};
pub use peer_store::{PeerStore, decode_sha256_hex, encode_sha256_hex};
pub use routing::{
    AUTO_MODEL_ALIAS, AffinityTable, DEFAULT_AFFINITY_MAX_ENTRIES, DEFAULT_AFFINITY_TTL_MS,
    DEFAULT_HEAVY_CHARS_THRESHOLD, DEFAULT_HEAVY_MESSAGES_THRESHOLD,
    DEFAULT_SHORT_MAX_TOKENS_THRESHOLD, DEFAULT_TTFT_SATURATION_MS, FAST_MODEL_ALIAS,
    HEAVY_MODEL_ALIAS, NodeMetrics, NodeSnapshot, RequestShape, RequestWeight, RouteCandidate,
    RoutingEngine, RoutingError, RoutingPlan, classify_request_weight, json_requires_tools,
};
#[cfg(target_os = "windows")]
pub use storage::has_protected_windows_dacl;
pub use storage::{
    StateFileSchemaStatus, StateLoadOutcome, backup_legacy_schema_file, ensure_private_dir,
    ensure_private_dir_with_warning, ensure_writable_schema, format_newer_schema_notice,
    inspect_state_file_schema, is_newer_schema_file, is_nonfatal_unix_chmod_error,
    is_symlink_or_junction, load_versioned_json, now_unix_ms, quarantine_corrupt_file,
    read_bounded_utf8_file, restrict_file_permissions, save_versioned_json, write_atomic_unique,
};
