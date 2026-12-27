//! Dual anti-MITM & anti-brute-force LAN pairing (Section 5.1, Invariant 4).
//!
//! Supports two complementary pairing flows sharing one ephemeral pairing window:
//! - **Flow A (Visual/manual, 70%):** 8-character unambiguous code (`XXXX-XXXX`, OS CSPRNG via
//!   `getrandom` with rejection sampling) + RFC 5705 TLS 1.3 exporter SAS verification
//!   (`speedia-router-pair-sas-v1` + sorted peer certificate fingerprints) confirmed on both sides.
//! - **Flow B (1-line CLI token, 30%):** single-use `spdr-pair-v1:<base64url>` token carrying
//!   `ip:port`, full SHA-256 certificate pin, and 128-bit CSPRNG secret. Out-of-band pinning
//!   aborts any MITM during the TLS 1.3 handshake before the secret is transmitted.
//!
//! Security properties:
//! - Pairing window is closed by default, expires after 120 seconds, and locks out after 5
//!   failed attempts (driven by an injectable [`Clock`] for deterministic CI tests).
//! - All secret wrappers (`PairingCode`, `PairingToken`, `PairingSecret`) redact their values
//!   in `Debug` and zeroize key material on drop so secrets never leak into logs.

mod client;
mod codes;
mod server;
mod state;
mod tls;

use std::net::SocketAddr;
use std::time::Duration;

use speedia_router_protocol::{NETWORK_VERSION, PairedPeerV1, PeerRole};

use crate::lan_filter::LanPolicy;

pub use client::{pair_join_cli_token, pair_join_manual};
pub use codes::{PairingCode, PairingSecret, PairingToken, ParsedPairingToken, derive_pairing_sas};
pub use server::PairingServer;
pub use state::{OpenedPairingWindow, PairingStateMachine};

/// Pairing window lifetime in seconds (2 minutes).
pub const PAIRING_WINDOW_TTL_SECS: u64 = 120;

/// Pairing window lifetime in milliseconds.
pub const PAIRING_WINDOW_TTL_MS: u64 = PAIRING_WINDOW_TTL_SECS * 1_000;

/// Maximum failed attempts before triggering temporary lockout.
pub const PAIRING_MAX_FAILED_ATTEMPTS: u8 = 5;

/// Temporary lockout duration in seconds after reaching [`PAIRING_MAX_FAILED_ATTEMPTS`].
pub const PAIRING_LOCKOUT_SECS: u64 = 60;

/// Temporary lockout duration in milliseconds.
pub const PAIRING_LOCKOUT_MS: u64 = PAIRING_LOCKOUT_SECS * 1_000;

/// Unambiguous 31-character alphabet (omits `0`/`O` and `1`/`I`/`L`) for manual pairing codes.
pub const PAIRING_CODE_ALPHABET: &[u8; 31] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

/// Length of the raw manual pairing code (excluding the display hyphen).
pub const PAIRING_CODE_RAW_LEN: usize = 8;

/// Prefix of one-line CLI pairing tokens (Flow B).
pub const PAIRING_TOKEN_PREFIX: &str = "spdr-pair-v1:";

/// Maximum accepted encoded length for a CLI pairing token (bytes).
pub const MAX_PAIRING_TOKEN_LEN: usize = 1_024;

/// Unique RFC 5705 TLS 1.3 keying material exporter label for pairing SAS derivation.
pub const PAIRING_SAS_EXPORTER_LABEL: &[u8] = b"speedia-router-pair-sas-v1";

/// Maximum size of a JSON pairing handshake frame (4 KiB).
pub const MAX_PAIRING_FRAME_BYTES: usize = 4_096;

/// Default maximum concurrent pairing handshakes accepted simultaneously.
pub const DEFAULT_MAX_CONCURRENT_PAIRING_CONNS: usize = 4;

/// Which pairing flow succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingFlow {
    ManualSas,
    CliToken,
}

/// Information shown to the user during Flow A SAS confirmation on both PCs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SasPromptContext {
    pub peer_node_id: String,
    pub peer_display_name: String,
    pub peer_role: PeerRole,
    pub peer_addr: SocketAddr,
    pub sas_code: String,
}

/// Outcome returned when a node completes pairing and atomically pins the remote peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingOutcome {
    pub peer: PairedPeerV1,
    pub flow: PairingFlow,
    pub sas_code: Option<String>,
}

/// Returns the default allowed remote peer roles for a node pairing with `local_role`.
pub fn default_allowed_peer_roles(local_role: PeerRole) -> &'static [PeerRole] {
    match local_role {
        PeerRole::Worker => &[PeerRole::Coordinator],
        PeerRole::Coordinator => &[PeerRole::Worker],
        PeerRole::Observer | PeerRole::Controller => &[],
    }
}

/// Configuration for pairing servers and clients.
#[derive(Debug, Clone)]
pub struct PairingConfig {
    pub lan_policy: LanPolicy,
    pub handshake_timeout: Duration,
    pub confirmation_timeout: Duration,
    pub max_concurrent_attempts: usize,
    pub local_network_version: String,
    /// Optional explicit allowlist of peer roles permitted to pair. When empty, falls back to
    /// [`default_allowed_peer_roles`] for the local node role.
    pub allowed_peer_roles: Vec<PeerRole>,
}

impl Default for PairingConfig {
    fn default() -> Self {
        Self {
            lan_policy: LanPolicy::strict_private_lan(),
            handshake_timeout: Duration::from_secs(5),
            confirmation_timeout: Duration::from_secs(90),
            max_concurrent_attempts: DEFAULT_MAX_CONCURRENT_PAIRING_CONNS,
            local_network_version: NETWORK_VERSION.to_owned(),
            allowed_peer_roles: Vec::new(),
        }
    }
}

impl PairingConfig {
    /// Returns the effective peer role allowlist for `local_role`.
    pub fn effective_allowed_peer_roles(&self, local_role: PeerRole) -> &[PeerRole] {
        if self.allowed_peer_roles.is_empty() {
            default_allowed_peer_roles(local_role)
        } else {
            &self.allowed_peer_roles
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::{ManualClock, NetError};

    use super::*;

    #[test]
    fn generated_codes_use_unambiguous_alphabet_and_redact_debug() {
        for _ in 0..64 {
            let code = PairingCode::generate().expect("generate code");
            let formatted = code.expose_formatted();
            assert_eq!(formatted.len(), 9);
            assert_eq!(formatted.as_bytes()[4], b'-');
            for (idx, b) in formatted.bytes().enumerate() {
                if idx == 4 {
                    continue;
                }
                assert!(PAIRING_CODE_ALPHABET.contains(&b));
                assert!(!matches!(b, b'0' | b'O' | b'1' | b'I' | b'L'));
            }
            assert_eq!(format!("{code:?}"), "PairingCode([REDACTED])");
            let reparsed =
                PairingCode::parse_normalized(&formatted.to_lowercase()).expect("reparse code");
            assert!(code.ct_eq_code(&reparsed));
        }
    }

    #[test]
    fn state_machine_enforces_lockout_after_five_failures_and_120s_expiry() {
        let clock = Arc::new(ManualClock::new(1_766_800_000_000));
        let mut sm = PairingStateMachine::new(clock.clone());
        let addr: SocketAddr = "192.168.1.20:4668".parse().expect("addr");
        let fp = "a".repeat(64);

        // Closed by default.
        assert!(!sm.is_open());
        assert!(matches!(
            sm.verify_manual_code("AAAA-AAAA"),
            Err(NetError::PairingWindowClosed)
        ));

        // 5 wrong attempts trigger lockout; 6th attempt fails even with the real code.
        let opened = sm.open_window(addr, &fp).expect("open window");
        let real_code = opened.manual_code.expose_formatted();
        let wrong_code = if real_code == "2222-2222" {
            "3333-3333"
        } else {
            "2222-2222"
        };

        for attempt in 1..=4 {
            let err = sm
                .verify_manual_code(wrong_code)
                .expect_err("wrong code must fail");
            assert!(matches!(
                err,
                NetError::InvalidPairingCode { attempts_remaining }
                    if attempts_remaining == PAIRING_MAX_FAILED_ATTEMPTS - attempt
            ));
        }
        assert!(matches!(
            sm.verify_manual_code(wrong_code),
            Err(NetError::PairingLockedOut { .. })
        ));
        assert!(matches!(
            sm.verify_manual_code(&real_code),
            Err(NetError::PairingLockedOut { .. })
        ));

        // Advance past lockout, reopen, and verify 121s expiration.
        clock.advance_secs(PAIRING_LOCKOUT_SECS + 1);
        let opened2 = sm.open_window(addr, &fp).expect("reopen after lockout");
        let real_code2 = opened2.manual_code.expose_formatted();
        clock.advance_secs(121);
        assert!(matches!(
            sm.verify_manual_code(&real_code2),
            Err(NetError::PairingWindowExpired)
        ));
    }

    #[test]
    fn cli_token_round_trip_and_single_use_consumption() {
        let clock = Arc::new(ManualClock::new(1_766_800_000_000));
        let mut sm = PairingStateMachine::new(clock);
        let addr: SocketAddr = "192.168.1.25:4668".parse().expect("addr");
        let fp = "b".repeat(64);

        let opened = sm.open_window(addr, &fp).expect("open window");
        assert_eq!(
            format!("{:?}", opened.cli_token),
            "PairingToken([REDACTED])"
        );

        let parsed =
            ParsedPairingToken::parse(opened.cli_token.expose_token_str()).expect("parse token");
        assert_eq!(parsed.addr, addr);
        assert_eq!(parsed.cert_sha256_hex, fp);

        // First use succeeds; second use fails as already consumed.
        sm.verify_and_consume_cli_secret(&parsed.secret.0)
            .expect("first token use must succeed");
        assert!(matches!(
            sm.verify_and_consume_cli_secret(&parsed.secret.0),
            Err(NetError::PairingTokenAlreadyUsed)
        ));
    }
}
