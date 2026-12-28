//! Native local control client helper (`local.token`) used by CLI (`peers revoke`) and Tauri.
//!
//! Reads and writes `local.token` strictly with owner-only permissions (`0o600` / protected
//! Windows NTFS DACL) and never logs token contents.

use std::fmt;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use speedia_router_core::{read_bounded_utf8_file, restrict_file_permissions, write_atomic_unique};
use speedia_router_protocol::{
    NodeRuntimeState, PairedPeerV1, is_bidi_control, is_valid_node_id, strip_control_chars,
};
use tokio::net::TcpStream;
use tokio::time::timeout;
use zeroize::{Zeroize, Zeroizing};

use crate::NetError;

const MAX_LOCAL_TOKEN_FILE_BYTES: u64 = 4_096;
const MAX_LOCAL_API_RESPONSE_BYTES: usize = 128 * 1024;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);

fn is_valid_local_token(token: &str) -> bool {
    let len = token.len();
    (1..=256).contains(&len)
        && token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b.is_ascii_control() && !b.is_ascii_whitespace())
}

fn sanitize_http_detail(bytes: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(bytes);
    let cleaned: String = strip_control_chars(&lossy)
        .chars()
        .filter(|&c| !is_bidi_control(c))
        .collect();
    cleaned.trim().chars().take(256).collect()
}

/// Parsed owner-only `local.token` file containing the active local API port and bearer token.
pub struct LocalTokenFile {
    pub port: u16,
    pub token: Zeroizing<String>,
}

impl fmt::Debug for LocalTokenFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalTokenFile")
            .field("port", &self.port)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalTokenJson {
    port: u16,
    token: String,
}

impl Drop for LocalTokenJson {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// Atomically writes `local.token` with owner-only permissions (`0o600` / protected NTFS DACL).
pub fn write_local_token_file(path: &Path, port: u16, token: &str) -> Result<(), NetError> {
    if port == 0 || !is_valid_local_token(token) {
        return Err(NetError::Unauthorized(
            "refusing to write invalid local.token port or token value".to_owned(),
        ));
    }
    let payload = LocalTokenJson {
        port,
        token: token.to_owned(),
    };
    let bytes = Zeroizing::new(
        serde_json::to_vec(&payload)
            .map_err(|err| NetError::Io(format!("failed to serialize local.token: {err}")))?,
    );
    write_atomic_unique(path, &bytes)?;
    let _ = restrict_file_permissions(path)?;
    Ok(())
}

/// Reads and validates `local.token` strictly under [`MAX_LOCAL_TOKEN_FILE_BYTES`].
pub fn read_local_token_file(path: &Path) -> Result<Option<LocalTokenFile>, NetError> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(None);
    }
    let raw = Zeroizing::new(read_bounded_utf8_file(path, MAX_LOCAL_TOKEN_FILE_BYTES)?);
    let mut parsed: LocalTokenJson = serde_json::from_str(&raw)
        .map_err(|_| NetError::Unauthorized("invalid local.token file format".to_owned()))?;
    if parsed.port == 0 || !is_valid_local_token(&parsed.token) {
        return Err(NetError::Unauthorized(
            "local.token contains an invalid port or malformed token".to_owned(),
        ));
    }
    let token = Zeroizing::new(std::mem::take(&mut parsed.token));
    Ok(Some(LocalTokenFile {
        port: parsed.port,
        token,
    }))
}

/// Best-effort removal of `local.token` during graceful daemon shutdown.
pub fn remove_local_token_file(path: &Path) {
    let _ = fs::remove_file(path);
}

#[derive(Deserialize)]
struct RevokeResponse {
    peer: PairedPeerV1,
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    error: ApiErrorBody,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    code: String,
    message: String,
}

/// Outcome of attempting to revoke a peer through a running local daemon (`local.token`)
/// with safe fallback to disk revocation when the token file is stale, corrupt, or unauthorized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalRevokeAttempt {
    RevokedByDaemon(PairedPeerV1),
    DaemonOffline,
    FallbackToDisk { warning: String },
}

/// Revokes `node_id` via the running daemon's local API when reachable and authorized, or signals
/// a safe fallback to `paired_peers.json` when `local.token` is corrupt, stale, or rejected with
/// `401`/`403` (Audit 2 `R3`).
///
/// Genuine domain errors returned by the live daemon (`node_revoke_failed`, `invalid_node_id`)
/// are propagated as `Err(...)` without falling back.
pub async fn revoke_peer_via_local_api_or_fallback(
    local_token_path: &Path,
    node_id: &str,
) -> Result<LocalRevokeAttempt, NetError> {
    if !is_valid_node_id(node_id) {
        return Err(NetError::InvalidAddress(format!(
            "invalid node_id '{node_id}'"
        )));
    }
    if !local_token_path.exists() {
        return Ok(LocalRevokeAttempt::DaemonOffline);
    }
    let token_file = match read_local_token_file(local_token_path) {
        Ok(Some(tf)) => tf,
        Ok(None) => return Ok(LocalRevokeAttempt::DaemonOffline),
        Err(_) => {
            return Ok(LocalRevokeAttempt::FallbackToDisk {
                warning:
                    "local.token is invalid or corrupt; revoking directly in paired_peers.json"
                        .to_owned(),
            });
        }
    };

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, token_file.port));
    let tcp = match timeout(CLIENT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(_)) => {
            return Ok(LocalRevokeAttempt::FallbackToDisk {
                warning: format!(
                    "stale local.token (port {} is unreachable); revoking directly in paired_peers.json",
                    token_file.port
                ),
            });
        }
        Err(_) => {
            return Ok(LocalRevokeAttempt::FallbackToDisk {
                warning: format!(
                    "timed out connecting to local API on port {}; revoking directly in paired_peers.json",
                    token_file.port
                ),
            });
        }
    };
    let _ = tcp.set_nodelay(true);

    let (mut sender, conn) = match timeout(CLIENT_TIMEOUT, http1::handshake(TokioIo::new(tcp)))
        .await
    {
        Ok(Ok(pair)) => pair,
        _ => {
            return Ok(LocalRevokeAttempt::FallbackToDisk {
                warning:
                    "local API handshake failed or timed out; revoking directly in paired_peers.json"
                        .to_owned(),
            });
        }
    };

    tokio::spawn(async move {
        let _ = conn.await;
    });

    let uri = format!("/api/v1/nodes/{node_id}/revoke");
    let host = format!("127.0.0.1:{}", token_file.port);
    let auth_header = Zeroizing::new(format!("Bearer {}", token_file.token.as_str()));

    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::HOST, host)
        .header(header::AUTHORIZATION, auth_header.as_str())
        .header(header::CONTENT_LENGTH, "0")
        .body(Empty::<Bytes>::new())
        .map_err(|err| NetError::Io(format!("failed to build local API request: {err}")))?;

    let resp = match timeout(CLIENT_TIMEOUT, sender.send_request(req)).await {
        Ok(Ok(r)) => r,
        _ => {
            return Ok(LocalRevokeAttempt::FallbackToDisk {
                warning:
                    "local API revoke request failed or timed out; revoking directly in paired_peers.json"
                        .to_owned(),
            });
        }
    };

    let status = resp.status();
    let body_bytes = match timeout(
        CLIENT_TIMEOUT,
        Limited::new(resp.into_body(), MAX_LOCAL_API_RESPONSE_BYTES).collect(),
    )
    .await
    {
        Ok(Ok(collected)) => collected.to_bytes(),
        _ => {
            return Ok(LocalRevokeAttempt::FallbackToDisk {
                warning:
                    "local API revoke response failed or timed out; revoking directly in paired_peers.json"
                        .to_owned(),
            });
        }
    };

    if status == StatusCode::OK {
        return match serde_json::from_slice::<RevokeResponse>(&body_bytes) {
            Ok(parsed) => Ok(LocalRevokeAttempt::RevokedByDaemon(parsed.peer)),
            Err(_) => Ok(LocalRevokeAttempt::FallbackToDisk {
                warning: "local API returned an unexpected response; revoking directly in paired_peers.json"
                    .to_owned(),
            }),
        };
    }

    if matches!(
        status,
        StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::SERVICE_UNAVAILABLE
    ) && let Ok(env) = serde_json::from_slice::<ApiErrorEnvelope>(&body_bytes)
        && matches!(
            env.error.code.as_str(),
            "node_revoke_failed" | "invalid_node_id"
        )
    {
        return Err(NetError::Io(format!(
            "local API revoke failed ({status}): {}",
            env.error.message
        )));
    }

    Ok(LocalRevokeAttempt::FallbackToDisk {
        warning: format!(
            "local API returned {status} (stale or unauthorized local.token); revoking directly in paired_peers.json"
        ),
    })
}

/// Attempts to revoke `node_id` through a live running `speedia-router` daemon via `local.token`
/// so the Coordinator disconnects the peer's active mTLS session immediately.
///
/// Returns:
/// - `Ok(Some(peer))` when a running daemon revoked and disconnected the peer.
/// - `Ok(None)` when `local.token` does not exist or the local daemon port refuses connection.
/// - `Err(err)` when the daemon responded with an explicit error (e.g. peer not found, auth error).
pub async fn try_revoke_peer_via_local_api(
    local_token_path: &Path,
    node_id: &str,
) -> Result<Option<PairedPeerV1>, NetError> {
    if !is_valid_node_id(node_id) {
        return Err(NetError::InvalidAddress(format!(
            "invalid node_id '{node_id}'"
        )));
    }
    let Some(token_file) = read_local_token_file(local_token_path)? else {
        return Ok(None);
    };

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, token_file.port));
    let tcp = match timeout(CLIENT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(_)) | Err(_) => return Ok(None),
    };
    let _ = tcp.set_nodelay(true);

    let (mut sender, conn) = timeout(CLIENT_TIMEOUT, http1::handshake(TokioIo::new(tcp)))
        .await
        .map_err(|_| NetError::Timeout("local API client handshake timed out"))?
        .map_err(|err| NetError::Io(format!("local API handshake failed: {err}")))?;

    tokio::spawn(async move {
        let _ = conn.await;
    });

    let uri = format!("/api/v1/nodes/{node_id}/revoke");
    let host = format!("127.0.0.1:{}", token_file.port);
    let auth_header = Zeroizing::new(format!("Bearer {}", token_file.token.as_str()));

    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::HOST, host)
        .header(header::AUTHORIZATION, auth_header.as_str())
        .header(header::CONTENT_LENGTH, "0")
        .body(Empty::<Bytes>::new())
        .map_err(|err| NetError::Io(format!("failed to build local API request: {err}")))?;

    let resp = timeout(CLIENT_TIMEOUT, sender.send_request(req))
        .await
        .map_err(|_| NetError::Timeout("local API revoke request timed out"))?
        .map_err(|err| NetError::Io(format!("local API revoke request failed: {err}")))?;

    let status = resp.status();
    let body_bytes = timeout(
        CLIENT_TIMEOUT,
        Limited::new(resp.into_body(), MAX_LOCAL_API_RESPONSE_BYTES).collect(),
    )
    .await
    .map_err(|_| NetError::Timeout("local API revoke body timed out"))?
    .map_err(|err| NetError::Io(format!("local API revoke body failed: {err}")))?
    .to_bytes();

    if status == StatusCode::OK {
        let parsed: RevokeResponse = serde_json::from_slice(&body_bytes)
            .map_err(|err| NetError::Io(format!("invalid revoke JSON from local API: {err}")))?;
        return Ok(Some(parsed.peer));
    }

    let detail = sanitize_http_detail(&body_bytes);
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(NetError::Unauthorized(format!(
            "local API rejected revoke ({status}): {detail}"
        )));
    }
    Err(NetError::Io(format!(
        "local API revoke failed ({status}): {detail}"
    )))
}

#[derive(Deserialize)]
struct StatusNodeIdResponse {
    node_id: String,
}

#[derive(Deserialize)]
struct PauseToggleResponse {
    node_id: String,
    state: NodeRuntimeState,
}

/// Checks whether a running local control API daemon responds on the port recorded in `local.token`.
pub async fn try_query_local_api_port_alive(local_token_path: &Path) -> Option<u16> {
    let token_file = read_local_token_file(local_token_path).ok()??;
    let (status, _) = send_native_local_request(&token_file, Method::GET, "/api/v1/status")
        .await
        .ok()?;
    (status == StatusCode::OK).then_some(token_file.port)
}

/// Pauses or resumes a node through a live daemon's local API (`local.token`).
///
/// Returns `Ok(None)` when `local.token` is missing, corrupt, stale, unreachable, or rejected
/// with `401`/`403` so callers can fall back to headless `pause_control.json` cleanly.
/// Genuine domain errors from a live daemon (e.g. `404` unknown node) are returned as `Err(...)`.
pub async fn try_set_node_paused_via_local_api(
    local_token_path: &Path,
    node_id: Option<&str>,
    paused: bool,
) -> Result<Option<(String, NodeRuntimeState)>, NetError> {
    if let Some(id) = node_id
        && !is_valid_node_id(id)
    {
        return Err(NetError::InvalidAddress(format!("invalid node_id '{id}'")));
    }
    let token_file = match read_local_token_file(local_token_path) {
        Ok(Some(tf)) => tf,
        Ok(None) | Err(_) => return Ok(None),
    };

    let target_id = match node_id {
        Some(id) => id.to_owned(),
        None => {
            let Ok((status, body)) =
                send_native_local_request(&token_file, Method::GET, "/api/v1/status").await
            else {
                return Ok(None);
            };
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                return Ok(None);
            }
            if status != StatusCode::OK {
                return Ok(None);
            }
            let Ok(parsed) = serde_json::from_slice::<StatusNodeIdResponse>(&body) else {
                return Ok(None);
            };
            if !is_valid_node_id(&parsed.node_id) {
                return Ok(None);
            }
            parsed.node_id
        }
    };

    let action = if paused { "pause" } else { "resume" };
    let uri = format!("/api/v1/nodes/{target_id}/{action}");
    let Ok((status, body)) = send_native_local_request(&token_file, Method::POST, &uri).await
    else {
        return Ok(None);
    };
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Ok(None);
    }
    if status == StatusCode::OK {
        let parsed: PauseToggleResponse = serde_json::from_slice(&body)
            .map_err(|err| NetError::Io(format!("invalid pause response JSON: {err}")))?;
        return Ok(Some((parsed.node_id, parsed.state)));
    }
    let detail = sanitize_http_detail(&body);
    Err(NetError::Io(format!(
        "local API {action} failed ({status}): {detail}"
    )))
}

async fn send_native_local_request(
    token_file: &LocalTokenFile,
    method: Method,
    uri: &str,
) -> Result<(StatusCode, Bytes), NetError> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, token_file.port));
    let tcp = timeout(CLIENT_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| NetError::Timeout("local API connect timed out"))?
        .map_err(|err| NetError::Io(format!("local API connect failed: {err}")))?;
    let _ = tcp.set_nodelay(true);

    let (mut sender, conn) = timeout(CLIENT_TIMEOUT, http1::handshake(TokioIo::new(tcp)))
        .await
        .map_err(|_| NetError::Timeout("local API handshake timed out"))?
        .map_err(|err| NetError::Io(format!("local API handshake failed: {err}")))?;

    tokio::spawn(async move {
        let _ = conn.await;
    });

    let host = format!("127.0.0.1:{}", token_file.port);
    let auth_header = Zeroizing::new(format!("Bearer {}", token_file.token.as_str()));
    let mut builder = Request::builder()
        .method(method.clone())
        .uri(uri)
        .header(header::HOST, host)
        .header(header::AUTHORIZATION, auth_header.as_str());
    if method != Method::GET && method != Method::HEAD {
        builder = builder.header(header::CONTENT_LENGTH, "0");
    }
    let req = builder
        .body(Empty::<Bytes>::new())
        .map_err(|err| NetError::Io(format!("failed to build local API request: {err}")))?;

    let resp = timeout(CLIENT_TIMEOUT, sender.send_request(req))
        .await
        .map_err(|_| NetError::Timeout("local API request timed out"))?
        .map_err(|err| NetError::Io(format!("local API request failed: {err}")))?;
    let status = resp.status();
    let body_bytes = timeout(
        CLIENT_TIMEOUT,
        Limited::new(resp.into_body(), MAX_LOCAL_API_RESPONSE_BYTES).collect(),
    )
    .await
    .map_err(|_| NetError::Timeout("local API body timed out"))?
    .map_err(|err| NetError::Io(format!("local API body failed: {err}")))?
    .to_bytes();
    Ok((status, body_bytes))
}
