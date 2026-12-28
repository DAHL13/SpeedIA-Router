//! Deterministic pairing window state machine with injectable [`Clock`].

use std::net::SocketAddr;
use std::sync::Arc;

use speedia_router_protocol::is_lower_hex_sha256;

use crate::{Clock, NetError};

use super::codes::{PairingCode, PairingSecret, PairingToken, ParsedPairingToken};
use super::{
    PAIRING_LOCKOUT_MS, PAIRING_LOCKOUT_SECS, PAIRING_MAX_FAILED_ATTEMPTS, PAIRING_WINDOW_TTL_MS,
};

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

    /// Checks that the pairing window is open, unconsumed, unexpired, and unlocked without
    /// consuming any attempt or revealing metadata on closed/locked windows.
    pub fn ensure_gate_open(&mut self) -> Result<(), NetError> {
        let now = self.clock.now_unix_ms();
        self.check_gate(now)
    }

    /// Records a malformed Flow B CLI secret against the brute-force attempt limit.
    pub fn record_malformed_cli_secret(&mut self) -> NetError {
        let now = self.clock.now_unix_ms();
        if let Err(err) = self.check_gate(now) {
            return err;
        }
        self.record_failed_attempt(now, false)
    }

    /// Validates a Flow B 128-bit CLI secret in constant time and atomically consumes it
    /// (single-use) on match.
    pub fn verify_and_consume_cli_secret(
        &mut self,
        submitted_secret: &[u8; 16],
    ) -> Result<(), NetError> {
        let now = self.clock.now_unix_ms();
        self.check_gate(now)?;

        if self.active.as_ref().is_some_and(|win| win.sas_in_progress) {
            return Err(NetError::Handshake(
                "another manual pairing SAS confirmation is already in progress".to_owned(),
            ));
        }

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
