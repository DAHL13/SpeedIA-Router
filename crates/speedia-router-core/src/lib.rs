//! Core domain, path resolution, and hardened atomic persistence for SpeedIA Router.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod desktop;
pub mod error;
pub mod paths;
pub mod peer_store;
pub mod storage;

pub use desktop::{DesktopEnginePorts, DesktopSnapshot, parse_desktop_engine_ports};
pub use error::CoreError;
pub use paths::{
    DESKTOP_APP_NAME, DesktopReadOnlyPaths, PORTABLE_FLAG_FILE, ROUTER_APP_NAME, ROUTER_APP_ORG,
    ROUTER_APP_QUALIFIER, RouterPaths,
};
pub use peer_store::{PeerStore, decode_sha256_hex, encode_sha256_hex};
#[cfg(target_os = "windows")]
pub use storage::has_protected_windows_dacl;
pub use storage::{
    StateFileSchemaStatus, StateLoadOutcome, backup_legacy_schema_file, ensure_private_dir,
    ensure_private_dir_with_warning, ensure_writable_schema, format_newer_schema_notice,
    inspect_state_file_schema, is_newer_schema_file, is_nonfatal_unix_chmod_error,
    load_versioned_json, now_unix_ms, quarantine_corrupt_file, read_bounded_utf8_file,
    restrict_file_permissions, save_versioned_json, write_atomic_unique,
};
