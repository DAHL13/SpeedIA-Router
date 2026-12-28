//! Pairing secret wrappers, CLI token codec, RFC 5705 SAS derivation, and pairing wire frames.

use std::fmt;
use std::net::SocketAddr;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rustls::ConnectionCommon;
use serde::{Deserialize, Serialize};
use speedia_router_core::decode_sha256_hex;
use speedia_router_protocol::{
    NETWORK_VERSION, PeerRole, is_bidi_control, is_lower_hex_sha256, strip_control_chars,
};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncWrite};
use zeroize::Zeroize;

use crate::NetError;
use crate::mtls::{read_bounded_frame, write_bounded_frame};

use super::{
    MAX_PAIRING_FRAME_BYTES, MAX_PAIRING_TOKEN_LEN, PAIRING_CODE_ALPHABET, PAIRING_CODE_RAW_LEN,
    PAIRING_LOCKOUT_SECS, PAIRING_SAS_EXPORTER_LABEL, PAIRING_TOKEN_PREFIX,
};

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
pub struct PairingSecret(pub(super) [u8; 16]);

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

    pub(super) fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub(super) fn expose_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    pub(super) fn ct_eq_bytes(&self, other: &[u8; 16]) -> bool {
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
    pub(super) secret: PairingSecret,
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

impl Drop for PairingTokenWirePayload {
    fn drop(&mut self) {
        self.s.zeroize();
    }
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
            cert_sha256_hex: payload.fp.clone(),
            cert_sha256_bytes,
            expires_at_unix_ms: payload.exp,
            secret: PairingSecret::from_bytes(secret_arr),
        })
    }

    pub(super) fn encode(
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
// Pairing wire messages (strictly bounded, never logged)
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum PairingClientMessage {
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
pub(super) enum PairingRejectCode {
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
pub(super) enum PairingServerMessage {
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

pub(super) async fn write_pairing_msg<S: AsyncWrite + Unpin, T: Serialize>(
    stream: &mut S,
    msg: &T,
) -> Result<(), NetError> {
    let mut encoded =
        serde_json::to_vec(msg).map_err(|err| NetError::Handshake(err.to_string()))?;
    let res = write_bounded_frame(stream, &encoded, MAX_PAIRING_FRAME_BYTES).await;
    encoded.zeroize();
    res
}

pub(super) async fn read_pairing_msg<S: AsyncRead + Unpin, T: serde::de::DeserializeOwned>(
    stream: &mut S,
) -> Result<T, NetError> {
    let mut raw = read_bounded_frame(stream, MAX_PAIRING_FRAME_BYTES).await?;
    let res = serde_json::from_slice(&raw)
        .map_err(|_| NetError::Handshake("invalid pairing protocol message".to_owned()));
    raw.zeroize();
    res
}

pub(super) fn reject_code_for_error(err: &NetError) -> PairingRejectCode {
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

fn sanitize_rejection_message(raw: &str) -> String {
    let cleaned: String = strip_control_chars(raw)
        .chars()
        .filter(|&c| !is_bidi_control(c))
        .collect();
    let trimmed = cleaned.trim();
    let bounded: String = trimmed.chars().take(256).collect();
    if bounded.is_empty() {
        "pairing request rejected".to_owned()
    } else {
        bounded
    }
}

pub(super) fn error_from_rejection(code: PairingRejectCode, message: String) -> NetError {
    let safe_msg = sanitize_rejection_message(&message);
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
            remote: safe_msg,
        },
        PairingRejectCode::Unauthorized => NetError::Unauthorized(safe_msg),
        PairingRejectCode::TrustStoreFailClosed => NetError::TrustStoreFailClosed,
        PairingRejectCode::InvalidRequest => NetError::Handshake(safe_msg),
    }
}
