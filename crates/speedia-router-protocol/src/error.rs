//! Error types for the pure `speedia-router-protocol` crate.

use thiserror::Error;

/// Errors produced when parsing or validating SpeedIA Router protocol schemas and wire messages.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProtocolError {
    /// Input payload exceeds the strict byte limit configured for the contract or frame.
    #[error("payload exceeds maximum allowed size of {max_bytes} bytes (got {actual_bytes} bytes)")]
    PayloadTooLarge {
        max_bytes: usize,
        actual_bytes: usize,
    },

    /// Input is not syntactically valid JSON or violates the expected JSON structure.
    #[error("invalid JSON payload: {0}")]
    InvalidJson(String),

    /// Document schema identifier does not match the expected contract version.
    #[error("invalid schema identifier: expected '{expected}', found '{found}'")]
    InvalidSchema { expected: String, found: String },

    /// One or more semantic validation rules failed.
    #[error("validation error: {0}")]
    Validation(String),
}
