//! Authentication, scoped permissions (`observation` vs `administration`), CSRF, D41
//! origin/fetch-site validation, lockout rate-limiting, and hot token rotation for the
//! loopback-only local control API.
//!
//! Security invariants:
//! - Bootstrap `?t=<token>` (32 CSPRNG bytes in RAM) is strictly single-use, never persisted,
//!   and never logged.
//! - Native client tokens (`local.token`) are stored only in an owner-only file (`0o600`/NTFS
//!   DACL) when explicitly configured and are rejected if presented with browser `Origin` or
//!   non-`none` `Sec-Fetch-Site` headers.
//! - All secret comparisons run in constant time via `subtle::ConstantTimeEq`.
//! - 5 failed authentication attempts inside 60s lock out all auth for 60s (`429`).
//! - Hot token rotation increments `generation`, clears active sessions, regenerates tokens,
//!   and immediately terminates open SSE streams.

use std::collections::VecDeque;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use http::{HeaderMap, Method, header};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::Clock;
use crate::local_api::client::{remove_local_token_file, write_local_token_file};

/// Cookie name used for authenticated local Web Panel browser sessions.
pub const SESSION_COOKIE_NAME: &str = "speedia_router_sid";

/// Required CSRF header for cookie-authenticated mutating requests.
pub const CSRF_HEADER_NAME: &str = "x-speedia-router-csrf";

/// Optional header accepted for native CLI/Tauri token authentication.
pub const NATIVE_TOKEN_HEADER_NAME: &str = "x-speedia-router-token";

/// Browser session cookie max lifetime (12 hours in seconds).
pub const SESSION_MAX_AGE_SECS: u64 = 43_200;

/// Browser session cookie max lifetime in milliseconds.
pub const SESSION_MAX_AGE_MS: u64 = SESSION_MAX_AGE_SECS * 1_000;

/// Maximum failed authentication attempts permitted in [`AUTH_FAILURE_WINDOW_MS`].
pub const AUTH_MAX_FAILED_ATTEMPTS: usize = 5;

/// Sliding window for counting failed authentication attempts (60 seconds).
pub const AUTH_FAILURE_WINDOW_MS: u64 = 60_000;

/// Lockout duration after reaching [`AUTH_MAX_FAILED_ATTEMPTS`] (60 seconds).
pub const AUTH_LOCKOUT_MS: u64 = 60_000;

const TOKEN_RANDOM_BYTES: usize = 32;

/// Permission scope separating read-only observation from mutating administration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalApiScope {
    /// Read-only access to status, nodes, metrics, and SSE events (zero prompt text).
    Observation,
    /// Full local administrative control (presets, pause/resume, revoke, pairing, bench, agents).
    Administration,
}

impl LocalApiScope {
    /// Returns `true` if this scope satisfies `required`.
    pub fn allows(self, required: Self) -> bool {
        match (self, required) {
            (Self::Administration, _) => true,
            (Self::Observation, Self::Observation) => true,
            (Self::Observation, Self::Administration) => false,
        }
    }
}

/// Kind of credential that authenticated an incoming request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    BrowserCookie,
    NativeToken,
}

/// Verified caller context attached to every authorized API handler.
#[derive(Clone)]
pub struct AuthContext {
    pub scope: LocalApiScope,
    pub kind: AuthKind,
    pub generation: u64,
    csrf_token: Option<Zeroizing<String>>,
}

impl AuthContext {
    /// Returns the CSRF token for browser cookie sessions (`None` for native token callers).
    pub fn csrf_token(&self) -> Option<&str> {
        self.csrf_token.as_deref().map(String::as_str)
    }
}

impl fmt::Debug for AuthContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthContext")
            .field("scope", &self.scope)
            .field("kind", &self.kind)
            .field("generation", &self.generation)
            .field("has_csrf", &self.csrf_token.is_some())
            .finish()
    }
}

/// Newly created browser session returned upon successful one-time `?t=<token>` exchange.
pub struct IssuedBrowserSession {
    pub sid: Zeroizing<String>,
    pub csrf: Zeroizing<String>,
    pub scope: LocalApiScope,
    pub generation: u64,
}

impl fmt::Debug for IssuedBrowserSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedBrowserSession")
            .field("scope", &self.scope)
            .field("generation", &self.generation)
            .field("sid", &"[REDACTED]")
            .field("csrf", &"[REDACTED]")
            .finish()
    }
}

/// Error returned by authentication, D41 validation, or rate-limit checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthRejection {
    Unauthorized(&'static str),
    Forbidden(&'static str),
    LockedOut { retry_after_secs: u64 },
}

struct BootstrapTokenEntry {
    token: Zeroizing<String>,
    scope: LocalApiScope,
    consumed: bool,
}

struct NativeTokenEntry {
    token: Zeroizing<String>,
    scope: LocalApiScope,
}

struct BrowserSession {
    sid: Zeroizing<String>,
    csrf: Zeroizing<String>,
    scope: LocalApiScope,
    generation: u64,
    created_at_unix_ms: u64,
}

struct AuthState {
    generation: u64,
    bootstrap_tokens: Vec<BootstrapTokenEntry>,
    native_tokens: Vec<NativeTokenEntry>,
    sessions: Vec<BrowserSession>,
    failed_attempts_ms: VecDeque<u64>,
    locked_until_ms: Option<u64>,
}

/// Thread-safe authentication state machine for a single [`LocalApiServer`](crate::local_api::LocalApiServer).
pub struct LocalApiAuth {
    bound_port: u16,
    expected_host: String,
    expected_origin: String,
    local_token_path: Option<PathBuf>,
    clock: Arc<dyn Clock>,
    generation_tx: watch::Sender<u64>,
    state: Mutex<AuthState>,
    token_file_lock: Mutex<()>,
}

impl Drop for LocalApiAuth {
    fn drop(&mut self) {
        self.cleanup_local_token_file();
    }
}

impl LocalApiAuth {
    /// Creates a new auth state with one initial `Administration` bootstrap token and one
    /// initial `Administration` native token (persisted to `local_token_path` if provided).
    pub fn new(
        bound_port: u16,
        local_token_path: Option<PathBuf>,
        clock: Arc<dyn Clock>,
    ) -> Result<(Self, Zeroizing<String>, Zeroizing<String>), String> {
        let bootstrap = generate_hex_token()?;
        let native = generate_hex_token()?;
        if let Some(ref path) = local_token_path {
            write_local_token_file(path, bound_port, &native).map_err(|err| err.to_string())?;
        }
        let (generation_tx, _) = watch::channel(1_u64);
        let auth = Self {
            bound_port,
            expected_host: format!("127.0.0.1:{bound_port}"),
            expected_origin: format!("http://127.0.0.1:{bound_port}"),
            local_token_path,
            clock,
            generation_tx,
            state: Mutex::new(AuthState {
                generation: 1,
                bootstrap_tokens: vec![BootstrapTokenEntry {
                    token: bootstrap.clone(),
                    scope: LocalApiScope::Administration,
                    consumed: false,
                }],
                native_tokens: vec![NativeTokenEntry {
                    token: native.clone(),
                    scope: LocalApiScope::Administration,
                }],
                sessions: Vec::new(),
                failed_attempts_ms: VecDeque::new(),
                locked_until_ms: None,
            }),
            token_file_lock: Mutex::new(()),
        };
        Ok((auth, bootstrap, native))
    }

    /// Returns the most recently created active `Administration` bootstrap token (preferring unconsumed).
    pub(crate) fn current_bootstrap_token(&self) -> Zeroizing<String> {
        self.state
            .lock()
            .ok()
            .and_then(|g| {
                g.bootstrap_tokens
                    .iter()
                    .rev()
                    .find(|e| e.scope == LocalApiScope::Administration && !e.consumed)
                    .or_else(|| {
                        g.bootstrap_tokens
                            .iter()
                            .rev()
                            .find(|e| e.scope == LocalApiScope::Administration)
                    })
                    .or_else(|| g.bootstrap_tokens.last())
                    .map(|e| e.token.clone())
            })
            .unwrap_or_else(|| Zeroizing::new(String::new()))
    }

    /// Returns the most recently created active `Administration` native token, if any.
    pub(crate) fn current_native_token(&self) -> Zeroizing<String> {
        self.state
            .lock()
            .ok()
            .and_then(|g| {
                g.native_tokens
                    .iter()
                    .rev()
                    .find(|e| e.scope == LocalApiScope::Administration)
                    .or_else(|| g.native_tokens.last())
                    .map(|e| e.token.clone())
            })
            .unwrap_or_else(|| Zeroizing::new(String::new()))
    }

    /// Returns the exact required `Host` header (`127.0.0.1:<port>`).
    pub fn expected_host(&self) -> &str {
        &self.expected_host
    }

    /// Returns the exact required `Origin` header (`http://127.0.0.1:<port>`).
    pub fn expected_origin(&self) -> &str {
        &self.expected_origin
    }

    /// Returns the bound loopback port.
    pub fn bound_port(&self) -> u16 {
        self.bound_port
    }

    /// Subscribes to token-rotation generation updates so open SSE streams close immediately.
    pub fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.generation_tx.subscribe()
    }

    /// Issues an additional single-use RAM bootstrap token (`?t=<token>`) with the requested scope.
    pub fn issue_bootstrap_token(&self, scope: LocalApiScope) -> Result<Zeroizing<String>, String> {
        let token = generate_hex_token()?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "local API auth lock poisoned".to_owned())?;
        // Keep bounded history of active unconsumed tokens.
        guard.bootstrap_tokens.retain(|entry| !entry.consumed);
        if guard.bootstrap_tokens.len() >= 16 {
            guard.bootstrap_tokens.remove(0);
        }
        guard.bootstrap_tokens.push(BootstrapTokenEntry {
            token: token.clone(),
            scope,
            consumed: false,
        });
        Ok(token)
    }

    /// Issues an additional native client token with the requested scope (never logged).
    pub fn issue_native_token(&self, scope: LocalApiScope) -> Result<Zeroizing<String>, String> {
        let token = generate_hex_token()?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "local API auth lock poisoned".to_owned())?;
        if guard.native_tokens.len() >= 16 {
            guard.native_tokens.remove(0);
        }
        guard.native_tokens.push(NativeTokenEntry {
            token: token.clone(),
            scope,
        });
        Ok(token)
    }

    /// Hot-rotates all tokens and immediately invalidates all browser sessions and open SSE streams.
    pub fn rotate_tokens(&self) -> Result<(Zeroizing<String>, Zeroizing<String>), String> {
        let _file_guard = self
            .token_file_lock
            .lock()
            .map_err(|_| "local token file lock poisoned".to_owned())?;
        let new_bootstrap = generate_hex_token()?;
        let new_native = generate_hex_token()?;
        let new_gen = {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| "local API auth lock poisoned".to_owned())?;
            guard.generation = guard.generation.saturating_add(1);
            guard.sessions.clear();
            guard.bootstrap_tokens.clear();
            guard.bootstrap_tokens.push(BootstrapTokenEntry {
                token: new_bootstrap.clone(),
                scope: LocalApiScope::Administration,
                consumed: false,
            });
            guard.native_tokens.clear();
            guard.native_tokens.push(NativeTokenEntry {
                token: new_native.clone(),
                scope: LocalApiScope::Administration,
            });
            guard.failed_attempts_ms.clear();
            guard.locked_until_ms = None;
            guard.generation
        };
        if let Some(ref path) = self.local_token_path {
            write_local_token_file(path, self.bound_port, &new_native)
                .map_err(|err| err.to_string())?;
        }
        let _ = self.generation_tx.send(new_gen);
        tracing::info!(
            generation = new_gen,
            "rotated local API tokens and invalidated active sessions"
        );
        Ok((new_bootstrap, new_native))
    }

    /// Removes the on-disk `local.token` file if one was created by this server.
    pub fn cleanup_local_token_file(&self) {
        let _guard = self.token_file_lock.lock();
        if let Some(ref path) = self.local_token_path {
            remove_local_token_file(path);
        }
    }

    /// Validates strict `Host`, `Origin` (when present), and `Sec-Fetch-Site` D41 guards
    /// applicable to **every** incoming request (including bootstrap and unauthenticated probes).
    pub fn validate_request_boundaries(&self, headers: &HeaderMap) -> Result<(), AuthRejection> {
        let host = single_header_str(
            headers,
            header::HOST.as_str(),
            "Duplicate or invalid Host header.",
        )?
        .map(str::trim)
        .unwrap_or("");
        if host != self.expected_host {
            return Err(AuthRejection::Forbidden(
                "Host header must match 127.0.0.1:<port> exactly.",
            ));
        }

        if let Some(origin) = single_header_str(
            headers,
            header::ORIGIN.as_str(),
            "Duplicate or invalid Origin header.",
        )? && origin.trim() != self.expected_origin
        {
            return Err(AuthRejection::Forbidden(
                "Origin header does not match this local panel.",
            ));
        }

        if let Some(sfs) = single_header_str(
            headers,
            "sec-fetch-site",
            "Duplicate or invalid Sec-Fetch-Site header.",
        )? {
            let sfs_str = sfs.trim();
            if !sfs_str.eq_ignore_ascii_case("same-origin") && !sfs_str.eq_ignore_ascii_case("none")
            {
                return Err(AuthRejection::Forbidden(
                    "Cross-site, same-site cross-port, or invalid Sec-Fetch-Site requests are rejected.",
                ));
            }
        }

        Ok(())
    }

    /// Exchanges a single-use `?t=<token>` bootstrap token for a new browser session.
    pub fn exchange_bootstrap_token(
        &self,
        headers: &HeaderMap,
        presented_token: &str,
    ) -> Result<IssuedBrowserSession, AuthRejection> {
        if let Some(sfs) = single_header_str(
            headers,
            "sec-fetch-site",
            "Duplicate or invalid Sec-Fetch-Site header.",
        )? {
            let sfs_str = sfs.trim();
            if !sfs_str.eq_ignore_ascii_case("none") && !sfs_str.eq_ignore_ascii_case("same-origin")
            {
                return Err(AuthRejection::Forbidden(
                    "Invalid Sec-Fetch-Site for bootstrap token exchange.",
                ));
            }
        }

        let now = self.clock.now_unix_ms();
        let mut guard = self
            .state
            .lock()
            .map_err(|_| AuthRejection::Unauthorized("Authentication unavailable."))?;

        if let Some(retry_after_secs) = check_lockout(&mut guard, now) {
            return Err(AuthRejection::LockedOut { retry_after_secs });
        }

        let presented_bytes = presented_token.as_bytes();
        let mut matched_idx: Option<usize> = None;
        for (idx, entry) in guard.bootstrap_tokens.iter().enumerate() {
            let eq = constant_time_eq_str(&entry.token, presented_bytes);
            if eq && !entry.consumed {
                matched_idx = Some(idx);
            }
        }

        let Some(idx) = matched_idx else {
            record_failure(&mut guard, now);
            return Err(AuthRejection::Unauthorized(
                "Invalid or already-used bootstrap token.",
            ));
        };

        guard.bootstrap_tokens[idx].consumed = true;
        let scope = guard.bootstrap_tokens[idx].scope;
        let sid = generate_hex_token()
            .map_err(|_| AuthRejection::Unauthorized("Session generation failed."))?;
        let csrf = generate_hex_token()
            .map_err(|_| AuthRejection::Unauthorized("CSRF generation failed."))?;
        let generation = guard.generation;

        // Bound active browser sessions to prevent unbounded RAM growth.
        guard.sessions.retain(|s| {
            s.generation == generation
                && now.saturating_sub(s.created_at_unix_ms) <= SESSION_MAX_AGE_MS
        });
        if guard.sessions.len() >= 32 {
            guard.sessions.remove(0);
        }
        guard.sessions.push(BrowserSession {
            sid: sid.clone(),
            csrf: csrf.clone(),
            scope,
            generation,
            created_at_unix_ms: now,
        });

        Ok(IssuedBrowserSession {
            sid,
            csrf,
            scope,
            generation,
        })
    }

    /// Authenticates an incoming HTTP request using either a native token header or the session
    /// cookie (never both mixed), enforcing D41 `Origin`/`Sec-Fetch-Site` and CSRF checks.
    pub fn authenticate_request(
        &self,
        method: &Method,
        headers: &HeaderMap,
        require_csrf_on_mutation: bool,
    ) -> Result<AuthContext, AuthRejection> {
        let now = self.clock.now_unix_ms();
        let native_presented = extract_native_token(headers)?;

        if let Some(ref raw_token) = native_presented {
            // Browser pages must never authenticate using native CLI/Tauri tokens.
            if headers.contains_key(header::ORIGIN) {
                return Err(AuthRejection::Forbidden(
                    "Native token authentication cannot include a browser Origin header.",
                ));
            }
            if let Some(sfs) = single_header_str(
                headers,
                "sec-fetch-site",
                "Duplicate or invalid Sec-Fetch-Site header.",
            )? && !sfs.trim().eq_ignore_ascii_case("none")
            {
                return Err(AuthRejection::Forbidden(
                    "Native token authentication rejects browser fetch metadata.",
                ));
            }

            let mut guard = self
                .state
                .lock()
                .map_err(|_| AuthRejection::Unauthorized("Authentication unavailable."))?;
            if let Some(retry_after_secs) = check_lockout(&mut guard, now) {
                return Err(AuthRejection::LockedOut { retry_after_secs });
            }

            let bytes = raw_token.as_bytes();
            let mut matched_scope: Option<LocalApiScope> = None;
            for entry in &guard.native_tokens {
                if constant_time_eq_str(&entry.token, bytes) {
                    matched_scope = Some(entry.scope);
                }
            }

            let Some(scope) = matched_scope else {
                record_failure(&mut guard, now);
                return Err(AuthRejection::Unauthorized("Invalid local API token."));
            };

            return Ok(AuthContext {
                scope,
                kind: AuthKind::NativeToken,
                generation: guard.generation,
                csrf_token: None,
            });
        }

        // Browser cookie session authentication.
        let Some(sid_presented) = extract_session_cookie(headers) else {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| AuthRejection::Unauthorized("Authentication unavailable."))?;
            if let Some(retry_after_secs) = check_lockout(&mut guard, now) {
                return Err(AuthRejection::LockedOut { retry_after_secs });
            }
            record_failure(&mut guard, now);
            return Err(AuthRejection::Unauthorized(
                "Authentication required. Open the local panel using the one-time token URL.",
            ));
        };

        // D41: cookie-authenticated requests carrying Sec-Fetch-Site must be strictly same-origin.
        if let Some(sfs) = single_header_str(
            headers,
            "sec-fetch-site",
            "Duplicate or invalid Sec-Fetch-Site header.",
        )? && !sfs.trim().eq_ignore_ascii_case("same-origin")
        {
            return Err(AuthRejection::Forbidden(
                "Cookie-authenticated API requests require Sec-Fetch-Site: same-origin.",
            ));
        }

        let is_mutation = is_mutating_method(method);
        if is_mutation && require_csrf_on_mutation {
            let origin_ok = single_header_str(
                headers,
                header::ORIGIN.as_str(),
                "Duplicate or invalid Origin header.",
            )?
            .map(str::trim)
            .is_some_and(|o| o == self.expected_origin);
            if !origin_ok {
                return Err(AuthRejection::Forbidden(
                    "Mutating requests require an exact matching Origin header.",
                ));
            }
        }

        let mut guard = self
            .state
            .lock()
            .map_err(|_| AuthRejection::Unauthorized("Authentication unavailable."))?;
        if let Some(retry_after_secs) = check_lockout(&mut guard, now) {
            return Err(AuthRejection::LockedOut { retry_after_secs });
        }

        let current_gen = guard.generation;
        let sid_bytes = sid_presented.as_bytes();
        let mut matched_idx: Option<usize> = None;
        for (idx, sess) in guard.sessions.iter().enumerate() {
            let eq = constant_time_eq_str(&sess.sid, sid_bytes);
            if eq
                && sess.generation == current_gen
                && now.saturating_sub(sess.created_at_unix_ms) <= SESSION_MAX_AGE_MS
            {
                matched_idx = Some(idx);
            }
        }

        let Some(idx) = matched_idx else {
            record_failure(&mut guard, now);
            return Err(AuthRejection::Unauthorized(
                "Session is invalid, expired, or was rotated.",
            ));
        };

        let scope = guard.sessions[idx].scope;
        let csrf = guard.sessions[idx].csrf.clone();

        if is_mutation && require_csrf_on_mutation {
            let presented_csrf = single_header_str(
                headers,
                CSRF_HEADER_NAME,
                "Duplicate or invalid X-SpeedIA-Router-CSRF header.",
            )?
            .map(str::trim)
            .unwrap_or("");
            if presented_csrf.is_empty() || !constant_time_eq_str(&csrf, presented_csrf.as_bytes())
            {
                return Err(AuthRejection::Forbidden(
                    "Missing or invalid X-SpeedIA-Router-CSRF header.",
                ));
            }
        }

        Ok(AuthContext {
            scope,
            kind: AuthKind::BrowserCookie,
            generation: current_gen,
            csrf_token: Some(csrf),
        })
    }

    /// Formats the `Set-Cookie` header value for an issued browser session.
    pub fn format_set_cookie(sid: &str) -> String {
        format!(
            "{SESSION_COOKIE_NAME}={sid}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_MAX_AGE_SECS}"
        )
    }

    /// Lightweight cookie presence check for static assets (ignores missing cookies on sub-resources,
    /// enforces strict Sec-Fetch-Site allowlist, and counts forged cookies toward lockout).
    pub fn has_valid_browser_session(&self, headers: &HeaderMap) -> bool {
        let Some(sid_presented) = extract_session_cookie(headers) else {
            return false;
        };
        match single_header_str(
            headers,
            "sec-fetch-site",
            "Duplicate or invalid Sec-Fetch-Site header.",
        ) {
            Ok(None) => {}
            Ok(Some(sfs))
                if sfs.trim().eq_ignore_ascii_case("same-origin")
                    || sfs.trim().eq_ignore_ascii_case("none") => {}
            _ => return false,
        }
        let now = self.clock.now_unix_ms();
        let Ok(mut guard) = self.state.lock() else {
            return false;
        };
        if check_lockout(&mut guard, now).is_some() {
            return false;
        }
        let current_gen = guard.generation;
        let sid_bytes = sid_presented.as_bytes();
        let mut ok = false;
        for sess in &guard.sessions {
            let eq = constant_time_eq_str(&sess.sid, sid_bytes);
            if eq
                && sess.generation == current_gen
                && now.saturating_sub(sess.created_at_unix_ms) <= SESSION_MAX_AGE_MS
            {
                ok = true;
            }
        }
        if !ok {
            record_failure(&mut guard, now);
        }
        ok
    }
}

fn single_header_str<'a>(
    headers: &'a HeaderMap,
    name: &str,
    err_msg: &'static str,
) -> Result<Option<&'a str>, AuthRejection> {
    let mut iter = headers.get_all(name).iter();
    let Some(first) = iter.next() else {
        return Ok(None);
    };
    if iter.next().is_some() {
        return Err(AuthRejection::Forbidden(err_msg));
    }
    first
        .to_str()
        .map(Some)
        .map_err(|_| AuthRejection::Forbidden(err_msg))
}

fn is_mutating_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    )
}

fn check_lockout(state: &mut AuthState, now_ms: u64) -> Option<u64> {
    if let Some(until) = state.locked_until_ms {
        if now_ms < until {
            let remaining_ms = until.saturating_sub(now_ms);
            return Some(remaining_ms.div_ceil(1_000).max(1));
        }
        state.locked_until_ms = None;
        state.failed_attempts_ms.clear();
    }
    None
}

fn record_failure(state: &mut AuthState, now_ms: u64) {
    while let Some(&front) = state.failed_attempts_ms.front() {
        if now_ms.saturating_sub(front) >= AUTH_FAILURE_WINDOW_MS {
            state.failed_attempts_ms.pop_front();
        } else {
            break;
        }
    }
    state.failed_attempts_ms.push_back(now_ms);
    if state.failed_attempts_ms.len() >= AUTH_MAX_FAILED_ATTEMPTS {
        state.locked_until_ms = Some(now_ms.saturating_add(AUTH_LOCKOUT_MS));
    }
}

fn extract_native_token(headers: &HeaderMap) -> Result<Option<Zeroizing<String>>, AuthRejection> {
    if let Some(auth) = single_header_str(
        headers,
        header::AUTHORIZATION.as_str(),
        "Duplicate or invalid Authorization header.",
    )? {
        let trimmed = auth.trim();
        if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
            let clean = trimmed[7..].trim();
            if !clean.is_empty() {
                return Ok(Some(Zeroizing::new(clean.to_owned())));
            }
        }
    }
    if let Some(tok) = single_header_str(
        headers,
        NATIVE_TOKEN_HEADER_NAME,
        "Duplicate or invalid X-SpeedIA-Router-Token header.",
    )? {
        let clean = tok.trim();
        if !clean.is_empty() {
            return Ok(Some(Zeroizing::new(clean.to_owned())));
        }
    }
    Ok(None)
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<Zeroizing<String>> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            if let Some((name, value)) = trimmed.split_once('=')
                && name.trim() == SESSION_COOKIE_NAME
            {
                let v = value.trim();
                if !v.is_empty() {
                    return Some(Zeroizing::new(v.to_owned()));
                }
            }
        }
    }
    None
}

fn constant_time_eq_str(expected: &str, presented: &[u8]) -> bool {
    let exp_bytes = expected.as_bytes();
    if exp_bytes.len() != presented.len() {
        return false;
    }
    bool::from(exp_bytes.ct_eq(presented))
}

fn generate_hex_token() -> Result<Zeroizing<String>, String> {
    let mut raw = [0_u8; TOKEN_RANDOM_BYTES];
    getrandom::getrandom(&mut raw).map_err(|err| format!("OS CSPRNG failed: {err}"))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(TOKEN_RANDOM_BYTES * 2);
    for b in raw {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(Zeroizing::new(out))
}
