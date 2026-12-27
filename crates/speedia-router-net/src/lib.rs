//! Private-LAN transport and local loopback networking layer for SpeedIA Router.
//!
//! Stage 0 provides the minimal crate skeleton and enforces the Windows MSVC build
//! rule: `rustls` uses strictly the `ring` cryptographic provider (never `aws-lc-rs`)
//! and targets TLS 1.3. Full mTLS, LAN IP filtering, and pairing are implemented in Stage 1.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::sync::Arc;

use thiserror::Error;

/// Cryptographic backend mandated for `rustls` across all platforms (no `cmake`/`nasm`).
pub const TLS_CRYPTO_PROVIDER_NAME: &str = "ring";

/// Minimum and only supported TLS protocol version for SpeedIA Router LAN links.
pub const REQUIRED_TLS_VERSION: &str = "TLS 1.3";

/// Networking errors surfaced by `speedia-router-net`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NetError {
    /// Failed to initialize the `ring` TLS cryptographic provider.
    #[error("TLS crypto provider error: {0}")]
    CryptoProvider(String),

    /// Feature belongs to a later milestone stage.
    #[error("transport operation not yet implemented: {0}")]
    NotImplemented(&'static str),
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
