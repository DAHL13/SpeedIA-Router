//! Handlers for `peers list` and `peers revoke`.

use speedia_router_core::{PeerStore, RouterPaths, now_unix_ms};
use speedia_router_net::{LocalRevokeAttempt, revoke_peer_via_local_api_or_fallback};
use speedia_router_protocol::{PeerRole, PeerStatus};

use super::build_async_runtime;

pub(crate) fn run_peers_list(paths: &RouterPaths, as_json: bool) -> Result<(), String> {
    let store = PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?;
    let peers = store.list_peers().map_err(|err| err.to_string())?;

    if as_json {
        let out = serde_json::to_string_pretty(&peers)
            .map_err(|err| format!("failed to serialize peers: {err}"))?;
        println!("{out}");
        return Ok(());
    }

    if peers.is_empty() {
        println!("No paired LAN peers.");
        return Ok(());
    }

    println!(
        "{:<18} {:<20} {:<12} {:<9} {:<22} SHA-256",
        "NODE ID", "NAME", "ROLE", "STATUS", "LAST LAN ADDR"
    );
    for peer in peers {
        let status = match peer.status {
            PeerStatus::Active => "active",
            PeerStatus::Paused => "paused",
            PeerStatus::Revoked => "revoked",
        };
        let role = match peer.role {
            PeerRole::Worker => "worker",
            PeerRole::Coordinator => "coordinator",
            PeerRole::Observer => "observer",
            PeerRole::Controller => "controller",
        };
        let addr = peer.last_lan_addr.as_deref().unwrap_or("-");
        let fp_short = &peer.cert_sha256[..16];
        println!(
            "{:<18} {:<20} {:<12} {:<9} {:<22} {}...",
            peer.node_id, peer.display_name, role, status, addr, fp_short
        );
    }
    Ok(())
}

pub(crate) fn run_peers_revoke(
    paths: &RouterPaths,
    node_id: &str,
    as_json: bool,
) -> Result<(), String> {
    // If a live daemon is running, revoke through its local control API so the active mTLS
    // session is disconnected immediately. Fall back safely to disk when local.token is stale,
    // corrupt, or unauthorized (Audit 2 R3), printing warnings to stderr so --json stdout stays pure.
    let attempt = if paths.local_token_path().exists() {
        let rt = build_async_runtime()?;
        rt.block_on(revoke_peer_via_local_api_or_fallback(
            &paths.local_token_path(),
            node_id,
        ))
        .map_err(|err| err.to_string())?
    } else {
        LocalRevokeAttempt::DaemonOffline
    };

    let (updated, via_daemon) = match attempt {
        LocalRevokeAttempt::RevokedByDaemon(peer) => (peer, true),
        LocalRevokeAttempt::FallbackToDisk { warning } => {
            eprintln!("[warn] {warning}");
            let store =
                PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?;
            let peer = store
                .revoke_peer(node_id, now_unix_ms())
                .map_err(|err| err.to_string())?;
            (peer, false)
        }
        LocalRevokeAttempt::DaemonOffline => {
            let store =
                PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?;
            let peer = store
                .revoke_peer(node_id, now_unix_ms())
                .map_err(|err| err.to_string())?;
            (peer, false)
        }
    };

    if as_json {
        let out = serde_json::to_string_pretty(&updated)
            .map_err(|err| format!("failed to serialize revoked peer: {err}"))?;
        println!("{out}");
    } else if via_daemon {
        println!(
            "Revoked peer '{}' ({}) via active daemon. Active mTLS session disconnected and future LAN connections will be rejected.",
            updated.node_id, updated.display_name
        );
    } else {
        println!(
            "Revoked peer '{}' ({}). Future LAN connections from this node will be rejected.",
            updated.node_id, updated.display_name
        );
    }
    Ok(())
}
