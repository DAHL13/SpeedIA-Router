//! Minimal strictly-loopback (`127.0.0.1`) HTTP/1.1 client used by `speedia-router-app` to
//! talk to the supervised `speedia-router` daemon without depending on `speedia-router-net`,
//! `rustls`, `mdns-sd`, or `reqwest`.
//!
//! Security invariants:
//! - Connects exclusively to `Ipv4Addr::LOCALHOST` (`127.0.0.1`).
//! - Reads owner-only `local.token` with a strict 4 KiB cap into `Zeroizing<String>`.
//! - Never logs token values or one-time bootstrap URLs.
//! - Rejects responses larger than `MAX_RESPONSE_BYTES`.

use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
pub use speedia_router_core::is_safe_bootstrap_url;
use speedia_router_core::read_bounded_utf8_file;
use speedia_router_protocol::{
    NodeMode, NodeRuntimeState, RoutingPreset, is_bidi_control, is_valid_node_id,
    strip_control_chars,
};
use zeroize::{Zeroize, Zeroizing};

const MAX_LOCAL_TOKEN_FILE_BYTES: u64 = 4_096;
const MAX_RESPONSE_BYTES: usize = 128 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(3);

/// Summary of `/api/v1/status` needed by the desktop tray menu and supervisor.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DaemonStatusSummary {
    pub node_id: String,
    pub mode: NodeMode,
    pub preset: RoutingPreset,
    #[serde(default)]
    pub preferred_node_id: Option<String>,
    pub active_workers_count: usize,
    pub workers_count: usize,
    pub queued_requests: usize,
    pub web_panel_port: u16,
}

/// Summary of a node entry returned by `/api/v1/nodes`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DaemonNodeSummary {
    pub node_id: String,
    pub display_name: String,
    pub is_local: bool,
    pub connected: bool,
    pub state: NodeRuntimeState,
    pub in_flight: usize,
}

#[derive(Deserialize)]
struct NodesEnvelope {
    nodes: Vec<DaemonNodeSummary>,
}

#[derive(Deserialize)]
struct BootstrapEnvelope {
    url: String,
}

#[derive(Serialize)]
struct PresetUpdatePayload {
    preset: RoutingPreset,
    preferred_node_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalTokenFileJson {
    port: u16,
    token: String,
}

impl Drop for LocalTokenFileJson {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

fn is_valid_local_token(token: &str) -> bool {
    let len = token.len();
    (1..=256).contains(&len)
        && token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b.is_ascii_control() && !b.is_ascii_whitespace())
}

fn is_allowed_http_method(method: &str) -> bool {
    matches!(method, "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD")
}

fn is_safe_request_path(path: &str) -> bool {
    path.starts_with('/') && path.len() <= 2048 && path.bytes().all(|b| b > 0x20 && b < 0x7f)
}

fn sanitize_error_body(bytes: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(bytes);
    let cleaned: String = strip_control_chars(&lossy)
        .chars()
        .filter(|&c| !is_bidi_control(c))
        .collect();
    cleaned.trim().chars().take(256).collect()
}

struct TokenState {
    port: u16,
    token: Zeroizing<String>,
}

/// Loopback-only control client authenticated with the daemon's owner-only `local.token`.
///
/// Reloads `local.token` from disk at most once on `401 Unauthorized` (never retrying on `429`)
/// so token rotations from the Web Panel or CLI do not break the tray icon or trigger lockouts.
#[derive(Clone)]
pub struct LocalDaemonClient {
    token_path: PathBuf,
    state: Arc<Mutex<TokenState>>,
    token_generation: Arc<AtomicU64>,
}

impl fmt::Debug for LocalDaemonClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalDaemonClient")
            .field("port", &self.port())
            .field("token_generation", &self.token_generation())
            .field("token", &"[REDACTED]")
            .finish()
    }
}

fn load_token_state(path: &Path) -> Result<TokenState, String> {
    let raw = Zeroizing::new(
        read_bounded_utf8_file(path, MAX_LOCAL_TOKEN_FILE_BYTES)
            .map_err(|err| format!("failed to read local.token: {err}"))?,
    );
    let mut parsed: LocalTokenFileJson =
        serde_json::from_str(&raw).map_err(|_| "invalid local.token JSON format".to_owned())?;
    if parsed.port == 0 || !is_valid_local_token(&parsed.token) {
        return Err("local.token contains an invalid port or malformed token".to_owned());
    }
    let token = Zeroizing::new(std::mem::take(&mut parsed.token));
    Ok(TokenState {
        port: parsed.port,
        token,
    })
}

impl LocalDaemonClient {
    /// Loads `local.token` from disk with bounded UTF-8 reading and validation.
    pub fn from_token_file(path: &Path) -> Result<Self, String> {
        let initial = load_token_state(path)?;
        Ok(Self {
            token_path: path.to_path_buf(),
            state: Arc::new(Mutex::new(initial)),
            token_generation: Arc::new(AtomicU64::new(1)),
        })
    }

    /// Returns the loopback port currently cached from `local.token`.
    pub fn port(&self) -> u16 {
        self.state.lock().map(|g| g.port).unwrap_or(0)
    }

    /// Returns a monotonic counter incremented whenever a changed token is reloaded from disk.
    pub fn token_generation(&self) -> u64 {
        self.token_generation.load(Ordering::Acquire)
    }

    /// Reloads `local.token` from disk and updates the cached credentials when changed.
    /// Returns `Ok(true)` if the port or token value changed, or `Ok(false)` if unchanged.
    pub fn reload_token_from_disk(&self) -> Result<bool, String> {
        let next = load_token_state(&self.token_path)?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "local daemon client lock poisoned".to_owned())?;
        if guard.port == next.port && guard.token.as_str() == next.token.as_str() {
            return Ok(false);
        }
        *guard = next;
        self.token_generation.fetch_add(1, Ordering::AcqRel);
        Ok(true)
    }

    fn token_snapshot(&self) -> Result<(u16, Zeroizing<String>), String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "local daemon client lock poisoned".to_owned())?;
        Ok((guard.port, guard.token.clone()))
    }

    /// Fetches `/api/v1/status`.
    pub fn fetch_status(&self) -> Result<DaemonStatusSummary, String> {
        let (_, status, body) = self.request("GET", "/api/v1/status", None)?;
        if status != 200 {
            return Err(format!("GET /api/v1/status returned HTTP {status}"));
        }
        serde_json::from_slice(&body).map_err(|err| format!("invalid /api/v1/status JSON: {err}"))
    }

    /// Fetches `/api/v1/nodes`.
    pub fn fetch_nodes(&self) -> Result<Vec<DaemonNodeSummary>, String> {
        let (_, status, body) = self.request("GET", "/api/v1/nodes", None)?;
        if status != 200 {
            return Err(format!("GET /api/v1/nodes returned HTTP {status}"));
        }
        let parsed: NodesEnvelope = serde_json::from_slice(&body)
            .map_err(|err| format!("invalid /api/v1/nodes JSON: {err}"))?;
        Ok(parsed.nodes)
    }

    /// Updates the active routing preset via `POST /api/v1/config/preset`.
    pub fn update_preset(
        &self,
        preset: RoutingPreset,
        preferred_node_id: Option<String>,
    ) -> Result<(), String> {
        let payload = serde_json::to_vec(&PresetUpdatePayload {
            preset,
            preferred_node_id,
        })
        .map_err(|err| format!("failed to encode preset update: {err}"))?;
        let (_, status, body) = self.request("POST", "/api/v1/config/preset", Some(&payload))?;
        if status != 200 {
            return Err(format!(
                "POST /api/v1/config/preset returned HTTP {status}: {}",
                sanitize_error_body(&body)
            ));
        }
        Ok(())
    }

    /// Pauses or resumes a node via `POST /api/v1/nodes/{node_id}/pause|resume`.
    pub fn set_node_paused(&self, node_id: &str, paused: bool) -> Result<(), String> {
        if !is_valid_node_id(node_id) {
            return Err(format!("invalid node_id '{node_id}'"));
        }
        let action = if paused { "pause" } else { "resume" };
        let path = format!("/api/v1/nodes/{node_id}/{action}");
        let (_, status, body) = self.request("POST", &path, None)?;
        if status != 200 {
            return Err(format!(
                "POST {path} returned HTTP {status}: {}",
                sanitize_error_body(&body)
            ));
        }
        Ok(())
    }

    /// Requests a single-use browser bootstrap URL via `POST /api/v1/session/bootstrap`
    /// and validates it strictly points to `http://127.0.0.1:<port>/?t=<hex>`.
    pub fn issue_bootstrap_url(&self) -> Result<Zeroizing<String>, String> {
        let (queried_port, status, body) =
            self.request("POST", "/api/v1/session/bootstrap", None)?;
        let body = Zeroizing::new(body);
        if status != 200 {
            return Err(format!(
                "POST /api/v1/session/bootstrap returned HTTP {status}"
            ));
        }
        let parsed: BootstrapEnvelope = serde_json::from_slice(&body)
            .map_err(|err| format!("invalid bootstrap JSON: {err}"))?;
        if !is_safe_bootstrap_url(&parsed.url, queried_port) {
            return Err("daemon returned an unexpected non-loopback bootstrap URL".to_owned());
        }
        Ok(Zeroizing::new(parsed.url))
    }

    /// Rotates local API tokens via `POST /api/v1/session/rotate` and reloads `local.token`.
    pub fn rotate_tokens(&self) -> Result<(), String> {
        let (_, status, _) = self.request("POST", "/api/v1/session/rotate", None)?;
        if status != 200 {
            return Err(format!(
                "POST /api/v1/session/rotate returned HTTP {status}"
            ));
        }
        let _ = self.reload_token_from_disk();
        Ok(())
    }

    /// Requests clean daemon shutdown via native-only `POST /api/v1/daemon/shutdown`.
    pub fn request_shutdown(&self) -> Result<(), String> {
        let (_, status, _) = self.request("POST", "/api/v1/daemon/shutdown", None)?;
        if status != 200 {
            return Err(format!(
                "POST /api/v1/daemon/shutdown returned HTTP {status}"
            ));
        }
        Ok(())
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        json_body: Option<&[u8]>,
    ) -> Result<(u16, u16, Vec<u8>), String> {
        let (port, token) = self.token_snapshot()?;
        let (status, body) = Self::request_once(port, &token, method, path, json_body)?;
        // On 401 only (never 429), reload local.token once in case tokens were hot-rotated.
        if status == 401 && matches!(self.reload_token_from_disk(), Ok(true)) {
            let (next_port, next_token) = self.token_snapshot()?;
            let (next_status, next_body) =
                Self::request_once(next_port, &next_token, method, path, json_body)?;
            return Ok((next_port, next_status, next_body));
        }
        Ok((port, status, body))
    }

    fn request_once(
        port: u16,
        token: &Zeroizing<String>,
        method: &str,
        path: &str,
        json_body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), String> {
        if !is_allowed_http_method(method) {
            return Err("disallowed HTTP method for loopback API request".to_owned());
        }
        if !is_safe_request_path(path) {
            return Err("invalid loopback API request path".to_owned());
        }
        if !is_valid_local_token(token.as_str()) {
            return Err("invalid local.token header value".to_owned());
        }
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|err| {
            format!("failed to connect to local daemon on 127.0.0.1:{port}: {err}")
        })?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

        let mut req = Zeroizing::new(String::with_capacity(256));
        req.push_str(method);
        req.push(' ');
        req.push_str(path);
        req.push_str(" HTTP/1.1\r\nHost: 127.0.0.1:");
        req.push_str(&port.to_string());
        req.push_str("\r\nAuthorization: Bearer ");
        req.push_str(token.as_str());
        req.push_str("\r\nConnection: close\r\n");

        if let Some(body) = json_body {
            req.push_str("Content-Type: application/json\r\nContent-Length: ");
            req.push_str(&body.len().to_string());
            req.push_str("\r\n\r\n");
            stream
                .write_all(req.as_bytes())
                .map_err(|err| format!("failed to send request headers: {err}"))?;
            stream
                .write_all(body)
                .map_err(|err| format!("failed to send request body: {err}"))?;
        } else if method != "GET" && method != "HEAD" {
            req.push_str("Content-Length: 0\r\n\r\n");
            stream
                .write_all(req.as_bytes())
                .map_err(|err| format!("failed to send request headers: {err}"))?;
        } else {
            req.push_str("\r\n");
            stream
                .write_all(req.as_bytes())
                .map_err(|err| format!("failed to send request headers: {err}"))?;
        }
        let _ = stream.flush();

        let deadline = Instant::now() + IO_TIMEOUT;
        let mut raw = Zeroizing::new(Vec::new());
        let mut buf = [0_u8; 4096];
        let read_res: Result<(), String> = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break Err("timed out reading local daemon HTTP response".to_owned());
            }
            let _ = stream.set_read_timeout(Some(remaining));
            match stream.read(&mut buf) {
                Ok(0) => break Ok(()),
                Ok(n) => {
                    if raw.len().saturating_add(n) > MAX_RESPONSE_BYTES {
                        break Err("local daemon HTTP response exceeded size limit".to_owned());
                    }
                    raw.extend_from_slice(&buf[..n]);
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => break Err(format!("failed to read local daemon response: {err}")),
            }
        };
        buf.zeroize();
        read_res?;
        parse_http_response(&raw)
    }
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (missing header terminator)".to_owned())?;
    let head_bytes = &raw[..split];
    let body_bytes = &raw[split + 4..];

    let head = std::str::from_utf8(head_bytes)
        .map_err(|_| "malformed HTTP response headers (non-UTF-8)".to_owned())?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "malformed HTTP response (empty status line)".to_owned())?;
    let mut parts = status_line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| "malformed HTTP status line".to_owned())?;
    if !version.starts_with("HTTP/1.") {
        return Err("unsupported HTTP response version".to_owned());
    }
    let status_code: u16 = parts
        .next()
        .ok_or_else(|| "missing HTTP status code".to_owned())?
        .parse()
        .map_err(|_| "invalid HTTP status code".to_owned())?;

    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let lname = name.trim().to_ascii_lowercase();
            let lval = val.trim().to_ascii_lowercase();
            if lname == "transfer-encoding" && lval.contains("chunked") {
                is_chunked = true;
            } else if lname == "content-length" {
                content_length = lval.parse::<usize>().ok();
            }
        }
    }

    let body = if is_chunked {
        decode_chunked_body(body_bytes)?
    } else if let Some(len) = content_length {
        if len > MAX_RESPONSE_BYTES {
            return Err("local daemon HTTP Content-Length exceeded limit".to_owned());
        }
        if body_bytes.len() < len {
            return Err("truncated HTTP response body".to_owned());
        }
        body_bytes[..len].to_vec()
    } else {
        body_bytes.to_vec()
    };
    Ok((status_code, body))
}

fn decode_chunked_body(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| "malformed chunked HTTP response".to_owned())?;
        let size_line = std::str::from_utf8(&data[..line_end])
            .map_err(|_| "invalid chunk size encoding".to_owned())?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| "invalid hexadecimal chunk size".to_owned())?;
        data = &data[line_end + 2..];
        if chunk_len == 0 {
            break;
        }
        if out.len().saturating_add(chunk_len) > MAX_RESPONSE_BYTES {
            return Err("chunked HTTP response exceeded size limit".to_owned());
        }
        if data.len() < chunk_len + 2 || &data[chunk_len..chunk_len + 2] != b"\r\n" {
            return Err("truncated or malformed chunked HTTP payload".to_owned());
        }
        out.extend_from_slice(&data[..chunk_len]);
        data = &data[chunk_len + 2..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_length_and_chunked_http_responses() {
        let raw_cl = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
        let (st, body) = parse_http_response(raw_cl).expect("parse content-length");
        assert_eq!(st, 200);
        assert_eq!(body, br#"{"ok":true}"#);

        let raw_chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n{\"ok\":\r\n5\r\ntrue}\r\n0\r\n\r\n";
        let (st2, body2) = parse_http_response(raw_chunked).expect("parse chunked");
        assert_eq!(st2, 200);
        assert_eq!(body2, br#"{"ok":true}"#);

        let raw_err = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 2\r\n\r\n{}";
        let (st3, _) = parse_http_response(raw_err).expect("parse 403");
        assert_eq!(st3, 403);
    }

    #[test]
    fn rejects_malformed_or_oversized_responses_and_unsafe_urls() {
        assert!(parse_http_response(b"NOT HTTP").is_err());
        let huge = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_RESPONSE_BYTES + 1
        );
        assert!(parse_http_response(huge.as_bytes()).is_err());

        assert!(is_safe_bootstrap_url(
            "http://127.0.0.1:4669/?t=abcdef012345",
            4669
        ));
        assert!(!is_safe_bootstrap_url(
            "http://127.0.0.1:4670/?t=abcdef012345",
            4669
        ));
        assert!(!is_safe_bootstrap_url(
            "https://evil.example/?t=abcdef012345",
            4669
        ));
        assert!(!is_safe_bootstrap_url(
            "http://127.0.0.1:4669/?t=abc&x=1",
            4669
        ));
        assert!(!is_valid_local_token("abc\r\nX-Evil: 1"));
        assert!(!is_valid_local_token("abc def"));
        assert!(!is_valid_local_token(""));
        assert!(is_valid_local_token("0123456789abcdef"));
        assert!(!is_safe_request_path("/api/v1/status HTTP/1.1"));
        assert!(!is_allowed_http_method("TRACE"));
        assert!(parse_http_response(b"FTP/1.1 200 OK\r\n\r\n").is_err());
    }
}
