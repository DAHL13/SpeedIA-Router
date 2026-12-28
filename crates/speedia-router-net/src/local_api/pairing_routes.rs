//! Pairing control-API route handlers (`/api/v1/pairing/start`, `/join`, `/confirm`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use http::{Request, Response, StatusCode};
use hyper::body::Incoming;
use serde::Deserialize;
use serde_json::json;
use speedia_router_protocol::PeerRole;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use zeroize::Zeroize;

use crate::NetError;
use crate::local_api::routes::{
    HttpBody, LocalApiState, error_response, json_response, parse_json_body,
};
use crate::mdns::{MdnsConfig, browse_lan_nodes};
use crate::pairing::{SasPromptContext, pair_join_cli_token, pair_join_manual};

const MAX_PENDING_PAIRING_SESSIONS: usize = 4;
const PENDING_PAIRING_TTL_MS: u64 = 90_000;
const MDNS_DISCOVER_TIMEOUT: Duration = Duration::from_millis(1_500);
const PAIRING_SESSION_ID_BYTES: usize = 16;

pub(crate) struct PendingPairingSession {
    created_at_unix_ms: u64,
    decision_tx: oneshot::Sender<bool>,
    task: JoinHandle<Result<crate::pairing::PairingOutcome, NetError>>,
}

#[derive(Deserialize)]
#[serde(tag = "flow", rename_all = "snake_case")]
enum PairingJoinBody {
    Manual { addr: String, code: String },
    CliToken { token: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingConfirmBody {
    pairing_session_id: String,
    approved: bool,
}

fn generate_pairing_session_id() -> Result<String, NetError> {
    let mut raw = [0_u8; PAIRING_SESSION_ID_BYTES];
    getrandom::getrandom(&mut raw).map_err(|err| NetError::CryptoProvider(err.to_string()))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(PAIRING_SESSION_ID_BYTES * 2);
    for b in raw {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

fn prune_expired_pairing_sessions(map: &mut HashMap<String, PendingPairingSession>, now_ms: u64) {
    map.retain(|_, sess| {
        let expired = now_ms.saturating_sub(sess.created_at_unix_ms) > PENDING_PAIRING_TTL_MS;
        if expired {
            sess.task.abort();
        }
        !expired
    });
}

pub(super) async fn handle_pairing_start(state: &LocalApiState) -> Response<HttpBody> {
    let cfg = state.coordinator.router_config();
    let mdns_on = state.is_mdns_effective(&cfg);
    let discovered = if mdns_on {
        let mdns_cfg = MdnsConfig {
            enabled: true,
            preferred_interface: cfg.preferred_lan_interface.clone(),
            lan_policy: state.pairing_config.lan_policy,
        };
        browse_lan_nodes(&mdns_cfg, MDNS_DISCOVER_TIMEOUT)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    json_response(
        StatusCode::OK,
        &json!({
            "mdns_enabled": mdns_on,
            "discovered": discovered,
            "firewall_port": cfg.lan_port,
            "firewall_hint_en": format!("Allow TCP port {} on Private Networks only in Windows Firewall.", cfg.lan_port),
            "firewall_hint_es": format!("Permite el puerto TCP {} solo en Red Privada en el Firewall de Windows.", cfg.lan_port),
        }),
    )
}

pub(super) async fn handle_pairing_join(
    req: Request<Incoming>,
    state: &Arc<LocalApiState>,
) -> Response<HttpBody> {
    let body = match parse_json_body::<PairingJoinBody>(
        req.into_body(),
        state.max_body_bytes,
        state.body_read_timeout,
    )
    .await
    {
        Ok(b) => b,
        Err(r) => return r,
    };

    match body {
        PairingJoinBody::CliToken { mut token } => {
            let res = pair_join_cli_token(
                &token,
                Arc::clone(state.coordinator.identity()),
                Arc::clone(state.coordinator.peers()),
                PeerRole::Coordinator,
                Arc::clone(&state.clock),
                state.pairing_config.clone(),
            )
            .await;
            token.zeroize();
            match res {
                Ok(outcome) => {
                    if let Some(addr_str) = outcome.peer.last_lan_addr.as_deref()
                        && let Ok(addr) = addr_str.parse::<SocketAddr>()
                    {
                        let coord = Arc::clone(&state.coordinator);
                        tokio::spawn(async move {
                            let _ = coord.connect_remote_worker(addr).await;
                        });
                    }
                    state.emit_event("nodes_changed", json!({ "node_id": outcome.peer.node_id }));
                    json_response(
                        StatusCode::OK,
                        &json!({
                            "status": "paired",
                            "peer": outcome.peer,
                        }),
                    )
                }
                Err(err) => {
                    error_response(StatusCode::BAD_REQUEST, "pairing_failed", &err.to_string())
                }
            }
        }
        PairingJoinBody::Manual { addr, mut code } => {
            let target_addr = match addr.trim().parse::<SocketAddr>() {
                Ok(a) => a,
                Err(_) => {
                    code.zeroize();
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_address",
                        "Target address must be a valid IP:port.",
                    );
                }
            };

            let pairing_session_id = match generate_pairing_session_id() {
                Ok(id) => id,
                Err(err) => {
                    code.zeroize();
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "pairing_error",
                        &err.to_string(),
                    );
                }
            };

            {
                let mut map = match state.pending_pairing.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        code.zeroize();
                        return error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "pairing_error",
                            "Pairing state unavailable.",
                        );
                    }
                };
                prune_expired_pairing_sessions(&mut map, state.clock.now_unix_ms());
                if map.len() >= MAX_PENDING_PAIRING_SESSIONS {
                    code.zeroize();
                    return error_response(
                        StatusCode::TOO_MANY_REQUESTS,
                        "pairing_busy",
                        "Too many pending pairing confirmations.",
                    );
                }
            }

            let (sas_tx, sas_rx) = oneshot::channel::<SasPromptContext>();
            let (decision_tx, decision_rx) = oneshot::channel::<bool>();
            let identity = Arc::clone(state.coordinator.identity());
            let peers = Arc::clone(state.coordinator.peers());
            let clock = Arc::clone(&state.clock);
            let pairing_cfg = state.pairing_config.clone();

            let task = tokio::spawn(async move {
                let res = pair_join_manual(
                    target_addr,
                    &code,
                    identity,
                    peers,
                    PeerRole::Coordinator,
                    clock,
                    pairing_cfg,
                    move |ctx| async move {
                        if sas_tx.send(ctx).is_err() {
                            return false;
                        }
                        decision_rx.await.unwrap_or(false)
                    },
                )
                .await;
                code.zeroize();
                res
            });

            match timeout(Duration::from_secs(15), sas_rx).await {
                Ok(Ok(ctx)) => {
                    if let Ok(mut map) = state.pending_pairing.lock() {
                        map.insert(
                            pairing_session_id.clone(),
                            PendingPairingSession {
                                created_at_unix_ms: state.clock.now_unix_ms(),
                                decision_tx,
                                task,
                            },
                        );
                    } else {
                        task.abort();
                        return error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "pairing_error",
                            "Pairing state unavailable.",
                        );
                    }
                    json_response(
                        StatusCode::OK,
                        &json!({
                            "status": "awaiting_sas",
                            "pairing_session_id": pairing_session_id,
                            "sas_code": ctx.sas_code,
                            "peer_node_id": ctx.peer_node_id,
                            "peer_display_name": ctx.peer_display_name,
                            "peer_addr": ctx.peer_addr.to_string(),
                        }),
                    )
                }
                Ok(Err(_)) => match task.await {
                    Ok(Err(err)) => {
                        error_response(StatusCode::BAD_REQUEST, "pairing_failed", &err.to_string())
                    }
                    _ => error_response(
                        StatusCode::BAD_REQUEST,
                        "pairing_failed",
                        "Manual pairing handshake failed before SAS verification.",
                    ),
                },
                Err(_) => {
                    task.abort();
                    error_response(
                        StatusCode::GATEWAY_TIMEOUT,
                        "pairing_timeout",
                        "Timed out waiting for peer pairing response.",
                    )
                }
            }
        }
    }
}

pub(super) async fn handle_pairing_confirm(
    req: Request<Incoming>,
    state: &Arc<LocalApiState>,
) -> Response<HttpBody> {
    let body = match parse_json_body::<PairingConfirmBody>(
        req.into_body(),
        state.max_body_bytes,
        state.body_read_timeout,
    )
    .await
    {
        Ok(b) => b,
        Err(r) => return r,
    };

    let pending = state
        .pending_pairing
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&body.pairing_session_id));

    let Some(sess) = pending else {
        return error_response(
            StatusCode::NOT_FOUND,
            "pairing_session_not_found",
            "Pending pairing confirmation session was not found or expired.",
        );
    };

    let _ = sess.decision_tx.send(body.approved);
    match timeout(Duration::from_secs(95), sess.task).await {
        Ok(Ok(Ok(outcome))) => {
            if let Some(addr_str) = outcome.peer.last_lan_addr.as_deref()
                && let Ok(addr) = addr_str.parse::<SocketAddr>()
            {
                let coord = Arc::clone(&state.coordinator);
                tokio::spawn(async move {
                    let _ = coord.connect_remote_worker(addr).await;
                });
            }
            state.emit_event("nodes_changed", json!({ "node_id": outcome.peer.node_id }));
            json_response(
                StatusCode::OK,
                &json!({
                    "status": "paired",
                    "peer": outcome.peer,
                }),
            )
        }
        Ok(Ok(Err(NetError::PairingSasRejected))) if !body.approved => {
            json_response(StatusCode::OK, &json!({ "status": "rejected" }))
        }
        Ok(Ok(Err(err))) => {
            error_response(StatusCode::BAD_REQUEST, "pairing_failed", &err.to_string())
        }
        Ok(Err(_)) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "pairing_error",
            "Pairing task terminated unexpectedly.",
        ),
        Err(_) => error_response(
            StatusCode::GATEWAY_TIMEOUT,
            "pairing_timeout",
            "Timed out waiting for peer confirmation.",
        ),
    }
}
