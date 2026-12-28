//! Error types for `speedia-router-core`.

use std::path::PathBuf;

use speedia_router_protocol::ProtocolError;
use thiserror::Error;

/// Core domain and storage errors for SpeedIA Router.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    /// Protocol-level schema or payload validation failed.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),

    /// Input or filesystem safety invariant was violated (e.g., symlink target, invalid bounds).
    #[error("validation error: {0}")]
    Validation(String),

    /// Filesystem I/O failure.
    #[error("I/O error: {0}")]
    Io(String),

    /// Safe per-user data directory could not be resolved (Decision D6: no `%TEMP%` fallback).
    #[error("path resolution error: {0}")]
    PathResolution(String),

    /// Persisted state file uses a newer schema version than this binary supports (Decision D18).
    #[error(
        "{file_name} uses newer schema '{found}' (expected '{expected}'); refusing to overwrite or modify it"
    )]
    NewerSchema {
        file_name: String,
        expected: String,
        found: String,
    },

    /// Security-critical store (such as `paired_peers.json` or `api_agents.json`) was corrupt
    /// and quarantined; access remains closed until recovery (fail-closed).
    #[error("security-critical state file '{file_name}' is corrupt ({reason}); fail-closed active")]
    FailClosedCorrupt {
        file_name: String,
        quarantine_path: Option<PathBuf>,
        reason: String,
    },

    /// Another `speedia-router` daemon already holds the single-instance lock for `config_dir`.
    #[error(
        "another SpeedIA Router instance is already running for configuration directory '{}'",
        config_dir.display()
    )]
    InstanceAlreadyRunning { config_dir: PathBuf },
}

impl From<std::io::Error> for CoreError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}
