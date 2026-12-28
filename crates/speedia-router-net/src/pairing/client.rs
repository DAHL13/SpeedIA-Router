//! Client pairing flows: Flow A (manual code + TLS 1.3 exporter SAS) and Flow B (CLI token).

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use rustls::ProtocolVersion;
use rustls_pki_types::ServerName;
use speedia_router_core::{PeerStore, encode_sha256_hex};
use speedia_router_protocol::{
    PairedPeerV1, PeerRole, PeerStatus, is_network_version_compatible, validate_display_name,
};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use zeroize::Zeroize;

use crate::identity::{
    NODE_CERT_DNS_SAN, NodeIdentity, cert_der_sha256, derive_node_id_from_der,
    derive_node_id_from_sha256_hex,
};
use crate::{Clock, NetError};

use super::codes::{
    PairingClientMessage, PairingServerMessage, ParsedPairingToken, derive_pairing_sas,
    error_from_rejection, read_pairing_msg, write_pairing_msg,
};
use super::tls::build_pairing_client_tls_config;
use super::{PairingConfig, PairingFlow, PairingOutcome, SasPromptContext};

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
    if !approved {
        let _ = timeout(hs_timeout, write_pairing_msg(&mut tls_stream, &confirm_msg)).await;
        let _ = tls_stream.shutdown().await;
        return Err(NetError::PairingSasRejected);
    }

    let write_res = timeout(hs_timeout, write_pairing_msg(&mut tls_stream, &confirm_msg))
        .await
        .map_err(|_| NetError::Timeout("sending SAS confirmation timed out"))
        .and_then(|res| res);

    if let Err(write_err) = write_res {
        // Server may have rejected SAS first and already sent a Rejected frame before shutting down.
        if let Ok(Ok(PairingServerMessage::Rejected { code, message })) = timeout(
            hs_timeout,
            read_pairing_msg::<_, PairingServerMessage>(&mut tls_stream),
        )
        .await
        {
            return Err(error_from_rejection(code, message));
        }
        return Err(write_err);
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
