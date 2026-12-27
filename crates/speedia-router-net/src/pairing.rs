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

use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::server::NoServerSessionStorage;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, ClientConfig, ConnectionCommon, DigitallySignedStruct, DistinguishedName,
    ProtocolVersion, ServerConfig, SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use speedia_router_core::{PeerStore, decode_sha256_hex, encode_sha256_hex};
use speedia_router_protocol::{
    NETWORK_VERSION, PairedPeerV1, PeerRole, PeerStatus, is_lower_hex_sha256,
    is_network_version_compatible, is_valid_node_id, validate_display_name,
};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use zeroize::Zeroize;

use crate::identity::{
    NODE_CERT_DNS_SAN, NodeIdentity, cert_der_sha256, derive_node_id_from_der,
    derive_node_id_from_sha256_hex,
};
use crate::lan_filter::LanPolicy;
use crate::mtls::{read_bounded_frame, verify_ed25519_tls13_sig, write_bounded_frame};
use crate::{Clock, NetError, ring_crypto_provider, tls13_only_versions};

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

// ---------------------------------------------------------------------------
// Redacted & zeroized secret newtypes
// ---------------------------------------------------------------------------

/// Ephemeral 8-character unambiguous pairing code (`XXXX-XXXX`).
///
/// Always redacts its value in `Debug` and zeroizes memory on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode {
    raw: [u8; PAIRING_CODE_RAW_LEN],
}

impl Drop for PairingCode {
    fn drop(&mut self) {
        self.raw.zeroize();
    }
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingCode([REDACTED])")
    }
}

impl PairingCode {
    /// Generates a uniform random 8-character code using OS CSPRNG (`getrandom`) with rejection
    /// sampling so every character in the 31-symbol alphabet has exact uniform probability.
    pub fn generate() -> Result<Self, NetError> {
        // Largest multiple of 31 strictly <= 256 is 31 * 8 = 248.
        const REJECTION_LIMIT: u8 = 248;

        let mut raw = [0_u8; PAIRING_CODE_RAW_LEN];
        let mut produced = 0_usize;
        let mut entropy = [0_u8; 32];

        while produced < PAIRING_CODE_RAW_LEN {
            getrandom::getrandom(&mut entropy)
                .map_err(|err| NetError::CryptoProvider(format!("OS RNG failure: {err}")))?;
            for &byte in &entropy {
                if byte < REJECTION_LIMIT {
                    raw[produced] = PAIRING_CODE_ALPHABET[(byte % 31) as usize];
                    produced += 1;
                    if produced == PAIRING_CODE_RAW_LEN {
                        break;
                    }
                }
            }
        }
        entropy.zeroize();
        Ok(Self { raw })
    }

    /// Parses and normalizes user-entered manual pairing code (`K7P4-M9X2` or `k7p4m9x2`).
    pub fn parse_normalized(input: &str) -> Option<Self> {
        let mut raw = [0_u8; PAIRING_CODE_RAW_LEN];
        let mut len = 0_usize;
        for b in input.trim().bytes() {
            if b == b'-' || b == b' ' {
                continue;
            }
            if len >= PAIRING_CODE_RAW_LEN {
                return None;
            }
            let upper = b.to_ascii_uppercase();
            if !PAIRING_CODE_ALPHABET.contains(&upper) {
                return None;
            }
            raw[len] = upper;
            len += 1;
        }
        if len == PAIRING_CODE_RAW_LEN {
            Some(Self { raw })
        } else {
            None
        }
    }

    /// Formats the code as `XXXX-XXXX` explicitly for interactive user display (never logs).
    pub fn expose_formatted(&self) -> String {
        let mut out = String::with_capacity(PAIRING_CODE_RAW_LEN + 1);
        for (idx, &b) in self.raw.iter().enumerate() {
            if idx == 4 {
                out.push('-');
            }
            out.push(b as char);
        }
        out
    }

    /// Compares two pairing codes in constant time via `subtle::ConstantTimeEq`.
    pub fn ct_eq_code(&self, other: &Self) -> bool {
        bool::from(self.raw.ct_eq(&other.raw))
    }
}

/// 128-bit single-use random secret embedded inside a Flow B CLI token.
#[derive(Clone)]
pub struct PairingSecret([u8; 16]);

impl Drop for PairingSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingSecret([REDACTED])")
    }
}

impl PairingSecret {
    /// Generates 128 bits of random entropy from OS CSPRNG (`getrandom`).
    pub fn generate() -> Result<Self, NetError> {
        let mut bytes = [0_u8; 16];
        getrandom::getrandom(&mut bytes)
            .map_err(|err| NetError::CryptoProvider(format!("OS RNG failure: {err}")))?;
        Ok(Self(bytes))
    }

    fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    fn expose_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    fn ct_eq_bytes(&self, other: &[u8; 16]) -> bool {
        bool::from(self.0.ct_eq(other))
    }
}

/// One-line single-use CLI pairing token (`spdr-pair-v1:<base64url>`).
///
/// Always redacts its value in `Debug` and zeroizes its backing string on drop.
#[derive(Clone)]
pub struct PairingToken {
    encoded: String,
}

impl Drop for PairingToken {
    fn drop(&mut self) {
        self.encoded.zeroize();
    }
}

impl fmt::Debug for PairingToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingToken([REDACTED])")
    }
}

impl PairingToken {
    /// Exposes the encoded `spdr-pair-v1:...` token explicitly for CLI output (never logs).
    pub fn expose_token_str(&self) -> &str {
        &self.encoded
    }
}

/// Validated parsed fields of a Flow B CLI pairing token.
pub struct ParsedPairingToken {
    pub addr: SocketAddr,
    pub cert_sha256_hex: String,
    pub cert_sha256_bytes: [u8; 32],
    pub expires_at_unix_ms: u64,
    secret: PairingSecret,
}

impl fmt::Debug for ParsedPairingToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedPairingToken")
            .field("addr", &self.addr)
            .field("cert_sha256_hex", &self.cert_sha256_hex)
            .field("expires_at_unix_ms", &self.expires_at_unix_ms)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingTokenWirePayload {
    v: u8,
    addr: String,
    fp: String,
    s: String,
    exp: u64,
}

impl ParsedPairingToken {
    /// Parses and validates a `spdr-pair-v1:<base64url>` CLI token string.
    pub fn parse(raw: &str) -> Result<Self, NetError> {
        let trimmed = raw.trim();
        if trimmed.len() > MAX_PAIRING_TOKEN_LEN {
            return Err(NetError::InvalidPairingToken(
                "pairing token exceeds maximum allowed length".to_owned(),
            ));
        }
        let Some(b64_part) = trimmed.strip_prefix(PAIRING_TOKEN_PREFIX) else {
            return Err(NetError::InvalidPairingToken(format!(
                "pairing token must start with '{PAIRING_TOKEN_PREFIX}'"
            )));
        };
        let mut json_bytes = URL_SAFE_NO_PAD
            .decode(b64_part)
            .map_err(|_| NetError::InvalidPairingToken("invalid base64url payload".to_owned()))?;
        let payload: Result<PairingTokenWirePayload, NetError> =
            serde_json::from_slice(&json_bytes).map_err(|_| {
                NetError::InvalidPairingToken("invalid JSON token payload".to_owned())
            });
        json_bytes.zeroize();
        let payload = payload?;

        if payload.v != 1 {
            return Err(NetError::InvalidPairingToken(format!(
                "unsupported pairing token version {}",
                payload.v
            )));
        }
        let addr: SocketAddr = payload
            .addr
            .parse()
            .map_err(|_| NetError::InvalidPairingToken("invalid target ip:port".to_owned()))?;
        if !is_lower_hex_sha256(&payload.fp) {
            return Err(NetError::InvalidPairingToken(
                "token fingerprint must be 64 lowercase hex characters".to_owned(),
            ));
        }
        let cert_sha256_bytes = decode_sha256_hex(&payload.fp)?;

        let mut secret_vec = URL_SAFE_NO_PAD
            .decode(&payload.s)
            .map_err(|_| NetError::InvalidPairingToken("invalid secret encoding".to_owned()))?;
        if secret_vec.len() != 16 {
            secret_vec.zeroize();
            return Err(NetError::InvalidPairingToken(
                "token secret must be exactly 128 bits (16 bytes)".to_owned(),
            ));
        }
        let mut secret_arr = [0_u8; 16];
        secret_arr.copy_from_slice(&secret_vec);
        secret_vec.zeroize();

        Ok(Self {
            addr,
            cert_sha256_hex: payload.fp,
            cert_sha256_bytes,
            expires_at_unix_ms: payload.exp,
            secret: PairingSecret::from_bytes(secret_arr),
        })
    }

    fn encode(
        addr: SocketAddr,
        cert_sha256_hex: &str,
        secret: &PairingSecret,
        expires_at_unix_ms: u64,
    ) -> Result<PairingToken, NetError> {
        let payload = PairingTokenWirePayload {
            v: 1,
            addr: addr.to_string(),
            fp: cert_sha256_hex.to_owned(),
            s: secret.expose_b64(),
            exp: expires_at_unix_ms,
        };
        let mut json = serde_json::to_vec(&payload).map_err(|err| {
            NetError::InvalidPairingToken(format!("failed to encode pairing token: {err}"))
        })?;
        let mut encoded = String::from(PAIRING_TOKEN_PREFIX);
        encoded.push_str(&URL_SAFE_NO_PAD.encode(&json));
        json.zeroize();
        Ok(PairingToken { encoded })
    }
}

// ---------------------------------------------------------------------------
// Deterministic pairing state machine with injectable Clock
// ---------------------------------------------------------------------------

/// Active pairing credentials returned when a Worker opens a pairing window.
#[derive(Debug, Clone)]
pub struct OpenedPairingWindow {
    pub manual_code: PairingCode,
    pub cli_token: PairingToken,
    pub advertise_addr: SocketAddr,
    pub expires_at_unix_ms: u64,
}

struct ActiveWindow {
    manual_code: PairingCode,
    cli_secret: PairingSecret,
    expires_at_unix_ms: u64,
    failed_attempts: u8,
    consumed: bool,
    sas_in_progress: bool,
}

/// Deterministic pairing window state machine enforcing 120s TTL, 5-attempt lockout,
/// and single-use consumption using an injectable [`Clock`].
pub struct PairingStateMachine {
    clock: Arc<dyn Clock>,
    active: Option<ActiveWindow>,
    locked_until_unix_ms: Option<u64>,
    last_consumed: bool,
}

impl PairingStateMachine {
    /// Creates a new state machine with the pairing window closed by default.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            active: None,
            locked_until_unix_ms: None,
            last_consumed: false,
        }
    }

    /// Returns `true` if a pairing window is currently open, unconsumed, unexpired, and unlocked.
    pub fn is_open(&self) -> bool {
        let now = self.clock.now_unix_ms();
        if self.locked_until_unix_ms.is_some_and(|until| now < until) {
            return false;
        }
        matches!(
            &self.active,
            Some(win) if !win.consumed && now <= win.expires_at_unix_ms
        )
    }

    /// Explicitly opens a 120-second pairing window, generating both Flow A and Flow B credentials.
    pub fn open_window(
        &mut self,
        advertise_addr: SocketAddr,
        worker_cert_sha256_hex: &str,
    ) -> Result<OpenedPairingWindow, NetError> {
        if !is_lower_hex_sha256(worker_cert_sha256_hex) {
            return Err(NetError::Identity(
                "worker certificate SHA-256 fingerprint is invalid".to_owned(),
            ));
        }

        let now = self.clock.now_unix_ms();
        if let Some(until) = self.locked_until_unix_ms {
            if now < until {
                let remaining_secs = until.saturating_sub(now).div_ceil(1_000);
                return Err(NetError::PairingLockedOut { remaining_secs });
            }
            self.locked_until_unix_ms = None;
        }

        let manual_code = PairingCode::generate()?;
        let cli_secret = PairingSecret::generate()?;
        let expires_at_unix_ms = now.saturating_add(PAIRING_WINDOW_TTL_MS);
        let cli_token = ParsedPairingToken::encode(
            advertise_addr,
            worker_cert_sha256_hex,
            &cli_secret,
            expires_at_unix_ms,
        )?;

        self.active = Some(ActiveWindow {
            manual_code: manual_code.clone(),
            cli_secret,
            expires_at_unix_ms,
            failed_attempts: 0,
            consumed: false,
            sas_in_progress: false,
        });
        self.last_consumed = false;

        Ok(OpenedPairingWindow {
            manual_code,
            cli_token,
            advertise_addr,
            expires_at_unix_ms,
        })
    }

    /// Closes any active pairing window immediately.
    pub fn close_window(&mut self) {
        self.active = None;
    }

    /// Validates a Flow A manual code against the open window in constant time.
    ///
    /// Increments the failed-attempt counter on mismatch and locks out on the 5th failure.
    pub fn verify_manual_code(&mut self, submitted: &str) -> Result<(), NetError> {
        let now = self.clock.now_unix_ms();
        self.check_gate(now)?;

        let normalized = PairingCode::parse_normalized(submitted);
        let matched = match (&self.active, &normalized) {
            (Some(win), Some(candidate)) => win.manual_code.ct_eq_code(candidate),
            _ => false,
        };

        if matched {
            if let Some(win) = &mut self.active {
                if win.sas_in_progress {
                    return Err(NetError::Handshake(
                        "another manual pairing SAS confirmation is already in progress".to_owned(),
                    ));
                }
                win.sas_in_progress = true;
            }
            Ok(())
        } else {
            Err(self.record_failed_attempt(now, true))
        }
    }

    /// Clears the in-progress SAS flag if sending `AwaitingSasConfirmation` failed before prompting.
    pub fn cancel_sas_in_progress(&mut self) {
        if let Some(win) = &mut self.active {
            win.sas_in_progress = false;
        }
    }

    /// Validates a Flow B 128-bit CLI secret in constant time and atomically consumes it
    /// (single-use) on match.
    pub fn verify_and_consume_cli_secret(
        &mut self,
        submitted_secret: &[u8; 16],
    ) -> Result<(), NetError> {
        let now = self.clock.now_unix_ms();
        self.check_gate(now)?;

        let matched = match &self.active {
            Some(win) => win.cli_secret.ct_eq_bytes(submitted_secret),
            None => false,
        };

        if matched {
            if let Some(win) = &mut self.active {
                win.consumed = true;
            }
            self.last_consumed = true;
            Ok(())
        } else {
            Err(self.record_failed_attempt(now, false))
        }
    }

    /// Marks the active Flow A pairing window as consumed after mutual SAS confirmation succeeds.
    pub fn complete_manual_pairing(&mut self) -> Result<(), NetError> {
        let now = self.clock.now_unix_ms();
        self.check_gate(now)?;
        if let Some(win) = &mut self.active {
            win.consumed = true;
        }
        self.last_consumed = true;
        Ok(())
    }

    fn check_gate(&mut self, now: u64) -> Result<(), NetError> {
        if let Some(until) = self.locked_until_unix_ms {
            if now < until {
                let remaining_secs = until.saturating_sub(now).div_ceil(1_000);
                return Err(NetError::PairingLockedOut { remaining_secs });
            }
            self.locked_until_unix_ms = None;
        }

        let Some(win) = &self.active else {
            if self.last_consumed {
                return Err(NetError::PairingTokenAlreadyUsed);
            }
            return Err(NetError::PairingWindowClosed);
        };

        if win.consumed {
            return Err(NetError::PairingTokenAlreadyUsed);
        }

        if now > win.expires_at_unix_ms {
            self.active = None;
            return Err(NetError::PairingWindowExpired);
        }

        Ok(())
    }

    fn record_failed_attempt(&mut self, now: u64, is_manual_code: bool) -> NetError {
        if let Some(win) = &mut self.active {
            win.failed_attempts = win.failed_attempts.saturating_add(1);
            if win.failed_attempts >= PAIRING_MAX_FAILED_ATTEMPTS {
                self.locked_until_unix_ms = Some(now.saturating_add(PAIRING_LOCKOUT_MS));
                self.active = None;
                return NetError::PairingLockedOut {
                    remaining_secs: PAIRING_LOCKOUT_SECS,
                };
            }
            let attempts_remaining =
                PAIRING_MAX_FAILED_ATTEMPTS.saturating_sub(win.failed_attempts);
            if is_manual_code {
                return NetError::InvalidPairingCode { attempts_remaining };
            }
            return NetError::InvalidPairingSecret { attempts_remaining };
        }
        NetError::PairingWindowClosed
    }
}

// ---------------------------------------------------------------------------
// RFC 5705 TLS 1.3 Exporter SAS derivation
// ---------------------------------------------------------------------------

/// Derives the human-verifiable Short Authentication String (`XXXX-XXXX` uppercase hex, 32 bits)
/// bound to the live TLS 1.3 handshake via RFC 5705 `export_keying_material` with label
/// `speedia-router-pair-sas-v1` and lexicographically sorted peer certificate SHA-256 digests.
pub fn derive_pairing_sas<C>(
    conn: &ConnectionCommon<C>,
    local_cert_sha256: &[u8; 32],
    peer_cert_sha256: &[u8; 32],
) -> Result<String, NetError> {
    let mut context = [0_u8; 64];
    if local_cert_sha256 <= peer_cert_sha256 {
        context[..32].copy_from_slice(local_cert_sha256);
        context[32..].copy_from_slice(peer_cert_sha256);
    } else {
        context[..32].copy_from_slice(peer_cert_sha256);
        context[32..].copy_from_slice(local_cert_sha256);
    }

    let exported = conn
        .export_keying_material([0_u8; 4], PAIRING_SAS_EXPORTER_LABEL, Some(&context))
        .map_err(|err| NetError::Tls(format!("TLS 1.3 exporter failed: {err}")))?;

    Ok(format_sas_bytes(&exported))
}

fn format_sas_bytes(bytes: &[u8; 4]) -> String {
    format!(
        "{:02X}{:02X}-{:02X}{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3]
    )
}

// ---------------------------------------------------------------------------
// Custom rustls TLS 1.3 verifiers for pairing handshakes
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct PairingAcceptAnyEd25519ClientVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ClientCertVerifier for PairingAcceptAnyEd25519ClientVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        if end_entity.is_empty() || !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        }
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General(
            "TLS 1.2 is forbidden by SpeedIA Router".to_owned(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_ed25519_tls13_sig(message, cert, dss, &self.provider)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// Flow A server verifier: verifies Ed25519 TLS 1.3 proof-of-possession; MITM protection
/// comes from out-of-band confirmation of the RFC 5705 exporter SAS before pinning.
#[derive(Debug)]
struct PairingFlowAUnpinnedServerVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PairingFlowAUnpinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if end_entity.is_empty() || !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General(
            "TLS 1.2 is forbidden by SpeedIA Router".to_owned(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_ed25519_tls13_sig(message, cert, dss, &self.provider)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// Flow B server verifier: pins the exact SHA-256 fingerprint embedded in `spdr-pair-v1:...`
/// using constant-time equality before any secret leaves the Coordinator.
#[derive(Debug)]
struct PairingFlowBPinnedServerVerifier {
    expected_sha256: [u8; 32],
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PairingFlowBPinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if end_entity.is_empty() || !intermediates.is_empty() {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        }
        let actual = cert_der_sha256(end_entity.as_ref());
        if bool::from(actual.ct_eq(&self.expected_sha256)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::BadSignature,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General(
            "TLS 1.2 is forbidden by SpeedIA Router".to_owned(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_ed25519_tls13_sig(message, cert, dss, &self.provider)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

fn build_pairing_server_tls_config(identity: &NodeIdentity) -> Result<Arc<ServerConfig>, NetError> {
    let provider = ring_crypto_provider();
    let verifier = Arc::new(PairingAcceptAnyEd25519ClientVerifier {
        provider: Arc::clone(&provider),
    });
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(tls13_only_versions())
        .map_err(|err| NetError::Tls(format!("failed to build pairing server config: {err}")))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert_der()], identity.private_key_der())
        .map_err(|err| NetError::Tls(format!("failed to attach pairing server identity: {err}")))?;
    cfg.send_tls13_tickets = 0;
    cfg.session_storage = Arc::new(NoServerSessionStorage {});
    Ok(Arc::new(cfg))
}

fn build_pairing_client_tls_config(
    identity: &NodeIdentity,
    pinned_server_sha256: Option<[u8; 32]>,
) -> Result<Arc<ClientConfig>, NetError> {
    let provider = ring_crypto_provider();
    let verifier: Arc<dyn ServerCertVerifier> = match pinned_server_sha256 {
        Some(expected_sha256) => Arc::new(PairingFlowBPinnedServerVerifier {
            expected_sha256,
            provider: Arc::clone(&provider),
        }),
        None => Arc::new(PairingFlowAUnpinnedServerVerifier {
            provider: Arc::clone(&provider),
        }),
    };
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(tls13_only_versions())
        .map_err(|err| NetError::Tls(format!("failed to build pairing client config: {err}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert_der()], identity.private_key_der())
        .map_err(|err| NetError::Tls(format!("failed to attach pairing client identity: {err}")))?;
    cfg.resumption = Resumption::disabled();
    Ok(Arc::new(cfg))
}

// ---------------------------------------------------------------------------
// Pairing wire messages (strictly bounded, never logged)
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum PairingClientMessage {
    ManualCode {
        network_version: String,
        node_id: String,
        display_name: String,
        role: PeerRole,
        code: String,
    },
    ManualConfirm {
        approved: bool,
    },
    CliToken {
        network_version: String,
        node_id: String,
        display_name: String,
        role: PeerRole,
        secret_b64: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PairingRejectCode {
    WindowClosed,
    WindowExpired,
    LockedOut,
    InvalidCode,
    InvalidSecret,
    TokenAlreadyUsed,
    SasRejected,
    IncompatibleNetworkVersion,
    Unauthorized,
    InvalidRequest,
    TrustStoreFailClosed,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum PairingServerMessage {
    AwaitingSasConfirmation {
        network_version: String,
        node_id: String,
        display_name: String,
        role: PeerRole,
    },
    Approved {
        network_version: String,
        node_id: String,
        display_name: String,
        role: PeerRole,
    },
    Rejected {
        code: PairingRejectCode,
        message: String,
    },
}

async fn write_pairing_msg<S: AsyncWrite + Unpin, T: Serialize>(
    stream: &mut S,
    msg: &T,
) -> Result<(), NetError> {
    let mut encoded =
        serde_json::to_vec(msg).map_err(|err| NetError::Handshake(err.to_string()))?;
    let res = write_bounded_frame(stream, &encoded, MAX_PAIRING_FRAME_BYTES).await;
    encoded.zeroize();
    res
}

async fn read_pairing_msg<S: AsyncRead + Unpin, T: serde::de::DeserializeOwned>(
    stream: &mut S,
) -> Result<T, NetError> {
    let mut raw = read_bounded_frame(stream, MAX_PAIRING_FRAME_BYTES).await?;
    let res = serde_json::from_slice(&raw)
        .map_err(|_| NetError::Handshake("invalid pairing protocol message".to_owned()));
    raw.zeroize();
    res
}

// ---------------------------------------------------------------------------
// Public Pairing Server & Client APIs
// ---------------------------------------------------------------------------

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

type BoxSasConfirm =
    Box<dyn FnOnce(SasPromptContext) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send>;

struct PendingPairingAttempt {
    tcp: TcpStream,
    peer_addr: SocketAddr,
    _permit: OwnedSemaphorePermit,
    acceptor: TlsAcceptor,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    role: PeerRole,
    clock: Arc<dyn Clock>,
    state: Arc<Mutex<PairingStateMachine>>,
    config: PairingConfig,
}

impl PendingPairingAttempt {
    async fn run(
        self,
        sas_confirmer: Arc<AsyncMutex<Option<BoxSasConfirm>>>,
    ) -> Result<PairingOutcome, NetError> {
        let PendingPairingAttempt {
            tcp,
            peer_addr,
            _permit,
            acceptor,
            identity,
            peers,
            role: local_role,
            clock,
            state,
            config,
        } = self;
        let hs_timeout = config.handshake_timeout;

        let mut tls_stream = timeout(hs_timeout, acceptor.accept(tcp))
            .await
            .map_err(|_| NetError::Timeout("pairing TLS handshake timed out"))?
            .map_err(|err| NetError::Tls(format!("pairing server TLS handshake failed: {err}")))?;

        let (_, conn) = tls_stream.get_ref();
        if conn.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
            return Err(NetError::Tls(
                "pairing peer did not negotiate TLS 1.3".to_owned(),
            ));
        }

        let client_cert = conn
            .peer_certificates()
            .and_then(|chain| chain.first())
            .ok_or_else(|| NetError::Tls("pairing client presented no certificate".to_owned()))?;
        let client_fp = cert_der_sha256(client_cert.as_ref());
        let client_fp_hex = encode_sha256_hex(&client_fp);
        let expected_client_node_id = derive_node_id_from_der(client_cert.as_ref());
        let sas_code = derive_pairing_sas(conn, identity.cert_sha256_bytes(), &client_fp)?;

        let first_msg: PairingClientMessage =
            timeout(hs_timeout, read_pairing_msg(&mut tls_stream))
                .await
                .map_err(|_| NetError::Timeout("reading pairing request timed out"))??;

        match first_msg {
            PairingClientMessage::ManualCode {
                network_version,
                node_id,
                display_name,
                role,
                mut code,
            } => {
                if let Err(err) = validate_client_metadata(
                    &config,
                    local_role,
                    &network_version,
                    &node_id,
                    &expected_client_node_id,
                    &display_name,
                    role,
                ) {
                    code.zeroize();
                    let _ =
                        send_rejection(&config, &mut tls_stream, reject_code_for_error(&err), &err)
                            .await;
                    return Err(err);
                }

                let verify_res = {
                    let mut guard = state
                        .lock()
                        .map_err(|_| NetError::Io("pairing state lock poisoned".to_owned()))?;
                    guard.verify_manual_code(&code)
                };
                code.zeroize();

                if let Err(err) = verify_res {
                    tracing::warn!(
                        peer_node_id = %expected_client_node_id,
                        %peer_addr,
                        "rejected manual pairing attempt"
                    );
                    let _ =
                        send_rejection(&config, &mut tls_stream, reject_code_for_error(&err), &err)
                            .await;
                    return Err(err);
                }

                // Notify client that manual code succeeded; never transmit SAS over the wire.
                let awaiting = PairingServerMessage::AwaitingSasConfirmation {
                    network_version: config.local_network_version.clone(),
                    node_id: identity.node_id().to_owned(),
                    display_name: identity.display_name().to_owned(),
                    role: local_role,
                };
                if let Err(err) = timeout(hs_timeout, write_pairing_msg(&mut tls_stream, &awaiting))
                    .await
                    .map_err(|_| NetError::Timeout("sending AwaitingSasConfirmation timed out"))
                    .and_then(|res| res)
                {
                    if let Ok(mut guard) = state.lock() {
                        guard.cancel_sas_in_progress();
                    }
                    return Err(err);
                }

                let prompt_ctx = SasPromptContext {
                    peer_node_id: expected_client_node_id.clone(),
                    peer_display_name: display_name.clone(),
                    peer_role: role,
                    peer_addr,
                    sas_code: sas_code.clone(),
                };

                let confirm_fn = sas_confirmer.lock().await.take();

                // Run local SAS confirmation and remote confirmation read concurrently so both
                // screens display the SAS code simultaneously without deadlocking.
                let confirm_timeout = config.confirmation_timeout;
                let (local_approved, remote_msg_res) = tokio::join!(
                    async {
                        match confirm_fn {
                            Some(confirm_sas) => timeout(confirm_timeout, confirm_sas(prompt_ctx))
                                .await
                                .unwrap_or(false),
                            None => false,
                        }
                    },
                    async {
                        timeout(
                            confirm_timeout,
                            read_pairing_msg::<_, PairingClientMessage>(&mut tls_stream),
                        )
                        .await
                    }
                );

                let remote_approved = match remote_msg_res {
                    Ok(Ok(PairingClientMessage::ManualConfirm { approved })) => approved,
                    Ok(Ok(_)) => false,
                    Ok(Err(_)) | Err(_) => false,
                };

                if !(local_approved && remote_approved) {
                    // Burn the manual pairing window immediately on SAS rejection (anti-MITM).
                    if let Ok(mut guard) = state.lock() {
                        guard.close_window();
                    }
                    let err = NetError::PairingSasRejected;
                    tracing::warn!(
                        peer_node_id = %expected_client_node_id,
                        %peer_addr,
                        "manual pairing aborted because SAS verification was not approved by both sides; window closed"
                    );
                    let _ = send_rejection(
                        &config,
                        &mut tls_stream,
                        PairingRejectCode::SasRejected,
                        &err,
                    )
                    .await;
                    let _ = tls_stream.shutdown().await;
                    return Err(err);
                }

                // Finalize window consumption under lock before pinning (drop lock before awaiting I/O).
                let complete_res = {
                    let mut guard = state
                        .lock()
                        .map_err(|_| NetError::Io("pairing state lock poisoned".to_owned()))?;
                    guard.complete_manual_pairing()
                };
                if let Err(err) = complete_res {
                    let _ =
                        send_rejection(&config, &mut tls_stream, reject_code_for_error(&err), &err)
                            .await;
                    return Err(err);
                }

                let peer = PairedPeerV1 {
                    node_id: expected_client_node_id,
                    display_name,
                    role,
                    cert_sha256: client_fp_hex,
                    last_lan_addr: Some(peer_addr.to_string()),
                    status: PeerStatus::Active,
                    paired_at_unix_ms: clock.now_unix_ms(),
                    revoked_at_unix_ms: None,
                };
                peers.upsert_active_peer(peer.clone())?;

                let approved_msg = PairingServerMessage::Approved {
                    network_version: config.local_network_version.clone(),
                    node_id: identity.node_id().to_owned(),
                    display_name: identity.display_name().to_owned(),
                    role: local_role,
                };
                timeout(
                    hs_timeout,
                    write_pairing_msg(&mut tls_stream, &approved_msg),
                )
                .await
                .map_err(|_| NetError::Timeout("sending pairing approval timed out"))??;
                let _ = tls_stream.shutdown().await;

                tracing::info!(
                    peer_node_id = %peer.node_id,
                    %peer_addr,
                    flow = "manual_sas",
                    "completed mutual peer pairing"
                );
                Ok(PairingOutcome {
                    peer,
                    flow: PairingFlow::ManualSas,
                    sas_code: Some(sas_code),
                })
            }

            PairingClientMessage::CliToken {
                network_version,
                node_id,
                display_name,
                role,
                mut secret_b64,
            } => {
                if let Err(err) = validate_client_metadata(
                    &config,
                    local_role,
                    &network_version,
                    &node_id,
                    &expected_client_node_id,
                    &display_name,
                    role,
                ) {
                    secret_b64.zeroize();
                    let _ =
                        send_rejection(&config, &mut tls_stream, reject_code_for_error(&err), &err)
                            .await;
                    return Err(err);
                }

                let decoded = URL_SAFE_NO_PAD.decode(&secret_b64);
                secret_b64.zeroize();
                let mut secret_bytes = match decoded {
                    Ok(mut vec) if vec.len() == 16 => {
                        let mut arr = [0_u8; 16];
                        arr.copy_from_slice(&vec);
                        vec.zeroize();
                        arr
                    }
                    Ok(mut vec) => {
                        vec.zeroize();
                        let err = NetError::InvalidPairingToken(
                            "submitted CLI token secret must be 128 bits".to_owned(),
                        );
                        let _ = send_rejection(
                            &config,
                            &mut tls_stream,
                            PairingRejectCode::InvalidSecret,
                            &err,
                        )
                        .await;
                        return Err(err);
                    }
                    Err(_) => {
                        let err = NetError::InvalidPairingToken(
                            "submitted CLI token secret is malformed".to_owned(),
                        );
                        let _ = send_rejection(
                            &config,
                            &mut tls_stream,
                            PairingRejectCode::InvalidSecret,
                            &err,
                        )
                        .await;
                        return Err(err);
                    }
                };

                let verify_res = {
                    let mut guard = state
                        .lock()
                        .map_err(|_| NetError::Io("pairing state lock poisoned".to_owned()))?;
                    guard.verify_and_consume_cli_secret(&secret_bytes)
                };
                secret_bytes.zeroize();

                if let Err(err) = verify_res {
                    tracing::warn!(
                        peer_node_id = %expected_client_node_id,
                        %peer_addr,
                        "rejected CLI token pairing attempt"
                    );
                    let _ =
                        send_rejection(&config, &mut tls_stream, reject_code_for_error(&err), &err)
                            .await;
                    let _ = tls_stream.shutdown().await;
                    return Err(err);
                }

                let peer = PairedPeerV1 {
                    node_id: expected_client_node_id,
                    display_name,
                    role,
                    cert_sha256: client_fp_hex,
                    last_lan_addr: Some(peer_addr.to_string()),
                    status: PeerStatus::Active,
                    paired_at_unix_ms: clock.now_unix_ms(),
                    revoked_at_unix_ms: None,
                };
                peers.upsert_active_peer(peer.clone())?;

                let approved_msg = PairingServerMessage::Approved {
                    network_version: config.local_network_version.clone(),
                    node_id: identity.node_id().to_owned(),
                    display_name: identity.display_name().to_owned(),
                    role: local_role,
                };
                timeout(
                    hs_timeout,
                    write_pairing_msg(&mut tls_stream, &approved_msg),
                )
                .await
                .map_err(|_| NetError::Timeout("sending CLI pairing approval timed out"))??;
                let _ = tls_stream.shutdown().await;

                tracing::info!(
                    peer_node_id = %peer.node_id,
                    %peer_addr,
                    flow = "cli_token",
                    "completed mutual peer pairing"
                );
                Ok(PairingOutcome {
                    peer,
                    flow: PairingFlow::CliToken,
                    sas_code: None,
                })
            }

            PairingClientMessage::ManualConfirm { .. } => {
                let err = NetError::Handshake(
                    "unexpected ManualConfirm as initial pairing message".to_owned(),
                );
                let _ = send_rejection(
                    &config,
                    &mut tls_stream,
                    PairingRejectCode::InvalidRequest,
                    &err,
                )
                .await;
                Err(err)
            }
        }
    }
}

fn validate_client_metadata(
    config: &PairingConfig,
    local_role: PeerRole,
    remote_version: &str,
    claimed_node_id: &str,
    cert_node_id: &str,
    display_name: &str,
    claimed_role: PeerRole,
) -> Result<(), NetError> {
    if !is_network_version_compatible(&config.local_network_version, remote_version) {
        return Err(NetError::IncompatibleNetworkVersion {
            local: config.local_network_version.clone(),
            remote: remote_version.to_owned(),
        });
    }
    if !is_valid_node_id(claimed_node_id) || claimed_node_id != cert_node_id {
        return Err(NetError::Unauthorized(
            "pairing node_id does not match presented certificate".to_owned(),
        ));
    }
    validate_display_name("display_name", display_name)?;
    if !config
        .effective_allowed_peer_roles(local_role)
        .contains(&claimed_role)
    {
        return Err(NetError::Unauthorized(format!(
            "peer role '{claimed_role:?}' is not allowed to pair with local role '{local_role:?}'"
        )));
    }
    Ok(())
}

async fn send_rejection<S: AsyncWrite + Unpin>(
    config: &PairingConfig,
    stream: &mut S,
    code: PairingRejectCode,
    err: &NetError,
) -> Result<(), NetError> {
    let msg = PairingServerMessage::Rejected {
        code,
        message: err.to_string(),
    };
    let _ = timeout(config.handshake_timeout, write_pairing_msg(stream, &msg)).await;
    Ok(())
}

/// Ephemeral TLS 1.3 pairing server supporting Flow A (manual + SAS) and Flow B (CLI token).
pub struct PairingServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    acceptor: TlsAcceptor,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    role: PeerRole,
    clock: Arc<dyn Clock>,
    state: Arc<Mutex<PairingStateMachine>>,
    config: PairingConfig,
    attempt_semaphore: Arc<Semaphore>,
    sas_confirmer: Arc<AsyncMutex<Option<BoxSasConfirm>>>,
    in_flight_attempts: AsyncMutex<JoinSet<Result<PairingOutcome, NetError>>>,
}

impl PairingServer {
    /// Binds a pairing listener on `bind_addr` with the pairing window initially **closed**.
    pub async fn bind(
        bind_addr: SocketAddr,
        identity: Arc<NodeIdentity>,
        peers: Arc<PeerStore>,
        role: PeerRole,
        clock: Arc<dyn Clock>,
        config: PairingConfig,
    ) -> Result<Self, NetError> {
        config.lan_policy.validate_bind_addr(bind_addr)?;
        if peers.is_fail_closed() {
            return Err(NetError::TrustStoreFailClosed);
        }

        let tls_cfg = build_pairing_server_tls_config(&identity)?;
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|err| NetError::Io(format!("failed to bind {bind_addr}: {err}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| NetError::Io(err.to_string()))?;

        let max_attempts = config.max_concurrent_attempts.max(1);
        tracing::info!(
            node_id = %identity.node_id(),
            %local_addr,
            "pairing listener bound (window closed until opened)"
        );

        Ok(Self {
            listener,
            local_addr,
            acceptor: TlsAcceptor::from(tls_cfg),
            identity,
            peers,
            role,
            state: Arc::new(Mutex::new(PairingStateMachine::new(Arc::clone(&clock)))),
            clock,
            config,
            attempt_semaphore: Arc::new(Semaphore::new(max_attempts)),
            sas_confirmer: Arc::new(AsyncMutex::new(None)),
            in_flight_attempts: AsyncMutex::new(JoinSet::new()),
        })
    }

    /// Returns the actual bound address of the pairing listener.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Opens an ephemeral 120-second pairing window, returning Flow A and Flow B credentials.
    pub fn open_window(&self, advertise_addr: SocketAddr) -> Result<OpenedPairingWindow, NetError> {
        self.config
            .lan_policy
            .validate_connect_addr(advertise_addr)?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| NetError::Io("pairing state lock poisoned".to_owned()))?;
        let opened = guard.open_window(advertise_addr, self.identity.cert_sha256_hex())?;
        tracing::info!(
            node_id = %self.identity.node_id(),
            %advertise_addr,
            ttl_secs = PAIRING_WINDOW_TTL_SECS,
            "opened ephemeral pairing window"
        );
        Ok(opened)
    }

    /// Returns `true` if the pairing window is currently open and valid.
    pub fn is_window_open(&self) -> bool {
        self.state.lock().map(|g| g.is_open()).unwrap_or(false)
    }

    async fn accept_pending_attempt(&self) -> Result<PendingPairingAttempt, NetError> {
        let (tcp, peer_addr) = self
            .listener
            .accept()
            .await
            .map_err(|err| NetError::Io(err.to_string()))?;

        self.config.lan_policy.validate_peer_addr(peer_addr)?;
        if self.peers.is_fail_closed() {
            return Err(NetError::TrustStoreFailClosed);
        }

        let permit = self
            .attempt_semaphore
            .clone()
            .try_acquire_owned()
            .map_err(|_| NetError::TooManyConnections {
                limit: self.config.max_concurrent_attempts.max(1),
            })?;

        let _ = tcp.set_nodelay(true);
        Ok(PendingPairingAttempt {
            tcp,
            peer_addr,
            _permit: permit,
            acceptor: self.acceptor.clone(),
            identity: Arc::clone(&self.identity),
            peers: Arc::clone(&self.peers),
            role: self.role,
            clock: Arc::clone(&self.clock),
            state: Arc::clone(&self.state),
            config: self.config.clone(),
        })
    }

    /// Accepts and processes the next completed pairing attempt while running handshakes
    /// concurrently under `attempt_semaphore` so a silent TCP client cannot block a valid peer.
    ///
    /// For Flow A, `confirm_sas` is invoked concurrently while awaiting the Coordinator's own
    /// confirmation so both screens show the TLS 1.3 exporter SAS simultaneously.
    pub async fn accept_one_attempt<F, Fut>(
        &self,
        confirm_sas: F,
    ) -> Result<PairingOutcome, NetError>
    where
        F: FnOnce(SasPromptContext) -> Fut + Send + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        *self.sas_confirmer.lock().await = Some(Box::new(move |ctx| Box::pin(confirm_sas(ctx))));
        let mut attempts = self.in_flight_attempts.lock().await;

        loop {
            tokio::select! {
                accepted = self.accept_pending_attempt() => {
                    let pending = accepted?;
                    let confirmer = Arc::clone(&self.sas_confirmer);
                    attempts.spawn(async move { pending.run(confirmer).await });
                }
                Some(join_res) = attempts.join_next(), if !attempts.is_empty() => {
                    match join_res {
                        Ok(Ok(outcome)) => {
                            attempts.abort_all();
                            return Ok(outcome);
                        }
                        Ok(Err(err)) => {
                            return Err(err);
                        }
                        Err(join_err) => {
                            return Err(NetError::Io(format!(
                                "pairing handshake task aborted: {join_err}"
                            )));
                        }
                    }
                }
            }
        }
    }
}

/// Flow A (Visual/Manual) pairing client: connects over TLS 1.3, submits the manual code,
/// computes the RFC 5705 exporter SAS, waits for user confirmation, and mutually pins on approval.
#[allow(clippy::too_many_arguments)]
pub async fn pair_join_manual<F, Fut>(
    target_addr: SocketAddr,
    manual_code: &str,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    role: PeerRole,
    clock: Arc<dyn Clock>,
    config: PairingConfig,
    confirm_sas: F,
) -> Result<PairingOutcome, NetError>
where
    F: FnOnce(SasPromptContext) -> Fut,
    Fut: Future<Output = bool>,
{
    config.lan_policy.validate_connect_addr(target_addr)?;
    if peers.is_fail_closed() {
        return Err(NetError::TrustStoreFailClosed);
    }

    let tls_cfg = build_pairing_client_tls_config(&identity, None)?;
    let connector = TlsConnector::from(tls_cfg);
    let server_name = ServerName::try_from(NODE_CERT_DNS_SAN.to_owned())
        .map_err(|err| NetError::Tls(format!("invalid TLS SNI: {err}")))?;

    let hs_timeout = config.handshake_timeout;
    let tcp = timeout(hs_timeout, TcpStream::connect(target_addr))
        .await
        .map_err(|_| NetError::Timeout("TCP connect to pairing peer timed out"))?
        .map_err(|err| NetError::Io(format!("failed to connect to {target_addr}: {err}")))?;
    let _ = tcp.set_nodelay(true);

    let mut tls_stream = timeout(hs_timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| NetError::Timeout("pairing client TLS handshake timed out"))?
        .map_err(|err| NetError::Tls(format!("pairing client TLS handshake failed: {err}")))?;

    let (_, conn) = tls_stream.get_ref();
    if conn.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
        return Err(NetError::Tls(
            "pairing server did not negotiate TLS 1.3".to_owned(),
        ));
    }

    let server_cert = conn
        .peer_certificates()
        .and_then(|chain| chain.first())
        .ok_or_else(|| NetError::Tls("pairing server presented no certificate".to_owned()))?;
    let server_fp = cert_der_sha256(server_cert.as_ref());
    let server_fp_hex = encode_sha256_hex(&server_fp);
    let expected_server_node_id = derive_node_id_from_der(server_cert.as_ref());
    let sas_code = derive_pairing_sas(conn, identity.cert_sha256_bytes(), &server_fp)?;

    let mut req = PairingClientMessage::ManualCode {
        network_version: config.local_network_version.clone(),
        node_id: identity.node_id().to_owned(),
        display_name: identity.display_name().to_owned(),
        role,
        code: manual_code.trim().to_owned(),
    };
    let send_res = timeout(hs_timeout, write_pairing_msg(&mut tls_stream, &req)).await;
    if let PairingClientMessage::ManualCode { ref mut code, .. } = req {
        code.zeroize();
    }
    send_res.map_err(|_| NetError::Timeout("sending manual pairing code timed out"))??;

    let reply: PairingServerMessage = timeout(hs_timeout, read_pairing_msg(&mut tls_stream))
        .await
        .map_err(|_| NetError::Timeout("waiting for pairing response timed out"))??;

    let (worker_node_id, worker_display_name, worker_role) = match reply {
        PairingServerMessage::AwaitingSasConfirmation {
            network_version,
            node_id,
            display_name,
            role: server_role,
        } => {
            if !is_network_version_compatible(&config.local_network_version, &network_version) {
                return Err(NetError::IncompatibleNetworkVersion {
                    local: config.local_network_version,
                    remote: network_version,
                });
            }
            if node_id != expected_server_node_id {
                return Err(NetError::Unauthorized(
                    "worker node_id does not match presented certificate".to_owned(),
                ));
            }
            validate_display_name("display_name", &display_name)?;
            if !config
                .effective_allowed_peer_roles(role)
                .contains(&server_role)
            {
                return Err(NetError::Unauthorized(format!(
                    "peer role '{server_role:?}' is not allowed to pair with local role '{role:?}'"
                )));
            }
            (node_id, display_name, server_role)
        }
        PairingServerMessage::Rejected { code, message } => {
            return Err(error_from_rejection(code, message));
        }
        PairingServerMessage::Approved { .. } => {
            return Err(NetError::Handshake(
                "server skipped mandatory SAS confirmation in manual pairing flow".to_owned(),
            ));
        }
    };

    let prompt_ctx = SasPromptContext {
        peer_node_id: worker_node_id.clone(),
        peer_display_name: worker_display_name.clone(),
        peer_role: worker_role,
        peer_addr: target_addr,
        sas_code: sas_code.clone(),
    };

    let approved = timeout(config.confirmation_timeout, confirm_sas(prompt_ctx))
        .await
        .unwrap_or(false);

    let confirm_msg = PairingClientMessage::ManualConfirm { approved };
    timeout(hs_timeout, write_pairing_msg(&mut tls_stream, &confirm_msg))
        .await
        .map_err(|_| NetError::Timeout("sending SAS confirmation timed out"))??;

    if !approved {
        let _ = tls_stream.shutdown().await;
        return Err(NetError::PairingSasRejected);
    }

    let final_reply: PairingServerMessage = timeout(
        config.confirmation_timeout,
        read_pairing_msg(&mut tls_stream),
    )
    .await
    .map_err(|_| NetError::Timeout("waiting for worker SAS confirmation timed out"))??;

    let _ = tls_stream.shutdown().await;

    match final_reply {
        PairingServerMessage::Approved {
            network_version,
            node_id,
            display_name,
            role: server_role,
        } => {
            if !is_network_version_compatible(&config.local_network_version, &network_version) {
                return Err(NetError::IncompatibleNetworkVersion {
                    local: config.local_network_version,
                    remote: network_version,
                });
            }
            if node_id != expected_server_node_id {
                return Err(NetError::Unauthorized(
                    "worker final node_id mismatch with certificate".to_owned(),
                ));
            }
            validate_display_name("display_name", &display_name)?;
            if server_role != worker_role
                || !config
                    .effective_allowed_peer_roles(role)
                    .contains(&server_role)
            {
                return Err(NetError::Unauthorized(format!(
                    "worker final role '{server_role:?}' mismatch or not allowed"
                )));
            }

            let peer = PairedPeerV1 {
                node_id,
                display_name,
                role: server_role,
                cert_sha256: server_fp_hex,
                last_lan_addr: Some(target_addr.to_string()),
                status: PeerStatus::Active,
                paired_at_unix_ms: clock.now_unix_ms(),
                revoked_at_unix_ms: None,
            };
            peers.upsert_active_peer(peer.clone())?;
            tracing::info!(
                peer_node_id = %peer.node_id,
                %target_addr,
                flow = "manual_sas",
                "completed mutual peer pairing"
            );
            Ok(PairingOutcome {
                peer,
                flow: PairingFlow::ManualSas,
                sas_code: Some(sas_code),
            })
        }
        PairingServerMessage::Rejected { code, message } => {
            Err(error_from_rejection(code, message))
        }
        PairingServerMessage::AwaitingSasConfirmation { .. } => Err(NetError::Handshake(
            "unexpected duplicate AwaitingSasConfirmation from worker".to_owned(),
        )),
    }
}

/// Flow B (1-line CLI token) pairing client: pins the server's exact SHA-256 certificate
/// fingerprint during TLS 1.3 handshake (blocking any MITM immediately) and completes mutual
/// pinning in one step using the single-use 128-bit secret.
pub async fn pair_join_cli_token(
    token_str: &str,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    role: PeerRole,
    clock: Arc<dyn Clock>,
    config: PairingConfig,
) -> Result<PairingOutcome, NetError> {
    let parsed = ParsedPairingToken::parse(token_str)?;
    config.lan_policy.validate_connect_addr(parsed.addr)?;
    if peers.is_fail_closed() {
        return Err(NetError::TrustStoreFailClosed);
    }
    if clock.now_unix_ms() > parsed.expires_at_unix_ms {
        return Err(NetError::PairingWindowExpired);
    }

    let tls_cfg = build_pairing_client_tls_config(&identity, Some(parsed.cert_sha256_bytes))?;
    let connector = TlsConnector::from(tls_cfg);
    let server_name = ServerName::try_from(NODE_CERT_DNS_SAN.to_owned())
        .map_err(|err| NetError::Tls(format!("invalid TLS SNI: {err}")))?;

    let hs_timeout = config.handshake_timeout;
    let tcp = timeout(hs_timeout, TcpStream::connect(parsed.addr))
        .await
        .map_err(|_| NetError::Timeout("TCP connect to pairing peer timed out"))?
        .map_err(|err| NetError::Io(format!("failed to connect to {}: {err}", parsed.addr)))?;
    let _ = tcp.set_nodelay(true);

    // Pinned TLS 1.3 handshake: aborts immediately if a MITM presents a different certificate.
    let mut tls_stream = timeout(hs_timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| NetError::Timeout("pinned CLI pairing TLS handshake timed out"))?
        .map_err(|err| {
            NetError::Tls(format!(
                "pinned CLI pairing TLS handshake failed (certificate fingerprint mismatch or TLS error): {err}"
            ))
        })?;

    let (_, conn) = tls_stream.get_ref();
    if conn.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
        return Err(NetError::Tls(
            "pairing server did not negotiate TLS 1.3".to_owned(),
        ));
    }

    let expected_server_node_id = derive_node_id_from_sha256_hex(&parsed.cert_sha256_hex)?;
    let mut req = PairingClientMessage::CliToken {
        network_version: config.local_network_version.clone(),
        node_id: identity.node_id().to_owned(),
        display_name: identity.display_name().to_owned(),
        role,
        secret_b64: parsed.secret.expose_b64(),
    };
    let send_res = timeout(hs_timeout, write_pairing_msg(&mut tls_stream, &req)).await;
    if let PairingClientMessage::CliToken {
        ref mut secret_b64, ..
    } = req
    {
        secret_b64.zeroize();
    }
    send_res.map_err(|_| NetError::Timeout("sending CLI pairing token timed out"))??;

    let reply: PairingServerMessage = timeout(hs_timeout, read_pairing_msg(&mut tls_stream))
        .await
        .map_err(|_| NetError::Timeout("waiting for CLI pairing approval timed out"))??;
    let _ = tls_stream.shutdown().await;

    match reply {
        PairingServerMessage::Approved {
            network_version,
            node_id,
            display_name,
            role: server_role,
        } => {
            if !is_network_version_compatible(&config.local_network_version, &network_version) {
                return Err(NetError::IncompatibleNetworkVersion {
                    local: config.local_network_version,
                    remote: network_version,
                });
            }
            if node_id != expected_server_node_id {
                return Err(NetError::Unauthorized(
                    "worker node_id does not match pinned token fingerprint".to_owned(),
                ));
            }
            validate_display_name("display_name", &display_name)?;
            if !config
                .effective_allowed_peer_roles(role)
                .contains(&server_role)
            {
                return Err(NetError::Unauthorized(format!(
                    "peer role '{server_role:?}' is not allowed to pair with local role '{role:?}'"
                )));
            }

            let peer = PairedPeerV1 {
                node_id,
                display_name,
                role: server_role,
                cert_sha256: parsed.cert_sha256_hex,
                last_lan_addr: Some(parsed.addr.to_string()),
                status: PeerStatus::Active,
                paired_at_unix_ms: clock.now_unix_ms(),
                revoked_at_unix_ms: None,
            };
            peers.upsert_active_peer(peer.clone())?;
            tracing::info!(
                peer_node_id = %peer.node_id,
                target_addr = %parsed.addr,
                flow = "cli_token",
                "completed mutual peer pairing"
            );
            Ok(PairingOutcome {
                peer,
                flow: PairingFlow::CliToken,
                sas_code: None,
            })
        }
        PairingServerMessage::Rejected { code, message } => {
            Err(error_from_rejection(code, message))
        }
        PairingServerMessage::AwaitingSasConfirmation { .. } => Err(NetError::Handshake(
            "unexpected SAS challenge during pinned CLI token flow".to_owned(),
        )),
    }
}

fn reject_code_for_error(err: &NetError) -> PairingRejectCode {
    match err {
        NetError::PairingWindowClosed => PairingRejectCode::WindowClosed,
        NetError::PairingWindowExpired => PairingRejectCode::WindowExpired,
        NetError::PairingLockedOut { .. } => PairingRejectCode::LockedOut,
        NetError::InvalidPairingCode { .. } => PairingRejectCode::InvalidCode,
        NetError::InvalidPairingSecret { .. } | NetError::InvalidPairingToken(_) => {
            PairingRejectCode::InvalidSecret
        }
        NetError::PairingTokenAlreadyUsed => PairingRejectCode::TokenAlreadyUsed,
        NetError::PairingSasRejected => PairingRejectCode::SasRejected,
        NetError::IncompatibleNetworkVersion { .. } => {
            PairingRejectCode::IncompatibleNetworkVersion
        }
        NetError::Unauthorized(_) => PairingRejectCode::Unauthorized,
        NetError::TrustStoreFailClosed => PairingRejectCode::TrustStoreFailClosed,
        _ => PairingRejectCode::InvalidRequest,
    }
}

fn error_from_rejection(code: PairingRejectCode, message: String) -> NetError {
    match code {
        PairingRejectCode::WindowClosed => NetError::PairingWindowClosed,
        PairingRejectCode::WindowExpired => NetError::PairingWindowExpired,
        PairingRejectCode::LockedOut => NetError::PairingLockedOut {
            remaining_secs: PAIRING_LOCKOUT_SECS,
        },
        PairingRejectCode::InvalidCode => NetError::InvalidPairingCode {
            attempts_remaining: 0,
        },
        PairingRejectCode::InvalidSecret => NetError::InvalidPairingSecret {
            attempts_remaining: 0,
        },
        PairingRejectCode::TokenAlreadyUsed => NetError::PairingTokenAlreadyUsed,
        PairingRejectCode::SasRejected => NetError::PairingSasRejected,
        PairingRejectCode::IncompatibleNetworkVersion => NetError::IncompatibleNetworkVersion {
            local: NETWORK_VERSION.to_owned(),
            remote: message,
        },
        PairingRejectCode::Unauthorized => NetError::Unauthorized(message),
        PairingRejectCode::TrustStoreFailClosed => NetError::TrustStoreFailClosed,
        PairingRejectCode::InvalidRequest => NetError::Handshake(message),
    }
}

#[cfg(test)]
mod tests {
    use crate::ManualClock;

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
