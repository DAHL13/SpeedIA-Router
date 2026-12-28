//! Ephemeral TLS 1.3 pairing server supporting Flow A (manual + SAS) and Flow B (CLI token).

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rustls::ProtocolVersion;
use speedia_router_core::{PeerStore, encode_sha256_hex};
use speedia_router_protocol::{
    PairedPeerV1, PeerRole, PeerStatus, is_network_version_compatible, is_valid_node_id,
    validate_display_name,
};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use zeroize::{Zeroize, Zeroizing};

use crate::identity::{NodeIdentity, cert_der_sha256, derive_node_id_from_der};
use crate::{Clock, NetError};

use super::codes::{
    PairingClientMessage, PairingRejectCode, PairingServerMessage, derive_pairing_sas,
    read_pairing_msg, reject_code_for_error, write_pairing_msg,
};
use super::state::{OpenedPairingWindow, PairingStateMachine};
use super::tls::build_pairing_server_tls_config;
use super::{
    PAIRING_WINDOW_TTL_SECS, PairingConfig, PairingFlow, PairingOutcome, SasPromptContext,
};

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
                code,
            } => {
                let code = Zeroizing::new(code);
                let gate_res = {
                    let mut guard = state
                        .lock()
                        .map_err(|_| NetError::Io("pairing state lock poisoned".to_owned()))?;
                    guard.ensure_gate_open()
                };
                if let Err(err) = gate_res {
                    let _ =
                        send_rejection(&config, &mut tls_stream, reject_code_for_error(&err), &err)
                            .await;
                    return Err(err);
                }

                if let Err(err) = validate_client_metadata(
                    &config,
                    local_role,
                    &network_version,
                    &node_id,
                    &expected_client_node_id,
                    &display_name,
                    role,
                ) {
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
                drop(code);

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
                // screens display the SAS code simultaneously, while short-circuiting immediately
                // if either side rejects or disconnects (preventing a 90s MITM stall).
                let confirm_timeout = config.confirmation_timeout;
                let (local_approved, remote_approved) = {
                    let local_fut = async {
                        match confirm_fn {
                            Some(confirm_sas) => timeout(confirm_timeout, confirm_sas(prompt_ctx))
                                .await
                                .unwrap_or(false),
                            None => false,
                        }
                    };
                    let remote_fut = async {
                        match timeout(
                            confirm_timeout,
                            read_pairing_msg::<_, PairingClientMessage>(&mut tls_stream),
                        )
                        .await
                        {
                            Ok(Ok(PairingClientMessage::ManualConfirm { approved })) => approved,
                            _ => false,
                        }
                    };
                    tokio::pin!(local_fut);
                    tokio::pin!(remote_fut);

                    let mut local_res: Option<bool> = None;
                    let mut remote_res: Option<bool> = None;
                    while local_res.is_none() || remote_res.is_none() {
                        tokio::select! {
                            res = &mut local_fut, if local_res.is_none() => {
                                local_res = Some(res);
                                if !res {
                                    break;
                                }
                            }
                            res = &mut remote_fut, if remote_res.is_none() => {
                                remote_res = Some(res);
                                if !res {
                                    break;
                                }
                            }
                        }
                    }
                    (local_res, remote_res)
                };

                if local_approved != Some(true) || remote_approved != Some(true) {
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
                    let _ = tls_stream.flush().await;
                    let _ = tls_stream.shutdown().await;
                    // Briefly drain any in-flight ManualConfirm or peer FIN (capped at 50 ms)
                    // so Windows TCP does not emit RST while the peer reads our Rejected frame.
                    let mut drain_buf = [0_u8; 256];
                    let _ =
                        timeout(Duration::from_millis(50), tls_stream.read(&mut drain_buf)).await;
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
                    // Peer TCP source port is ephemeral, not a listening LAN mTLS port.
                    last_lan_addr: None,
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
                secret_b64,
            } => {
                let secret_b64 = Zeroizing::new(secret_b64);
                let gate_res = {
                    let mut guard = state
                        .lock()
                        .map_err(|_| NetError::Io("pairing state lock poisoned".to_owned()))?;
                    guard.ensure_gate_open()
                };
                if let Err(err) = gate_res {
                    let _ =
                        send_rejection(&config, &mut tls_stream, reject_code_for_error(&err), &err)
                            .await;
                    let _ = tls_stream.shutdown().await;
                    return Err(err);
                }

                if let Err(err) = validate_client_metadata(
                    &config,
                    local_role,
                    &network_version,
                    &node_id,
                    &expected_client_node_id,
                    &display_name,
                    role,
                ) {
                    let _ =
                        send_rejection(&config, &mut tls_stream, reject_code_for_error(&err), &err)
                            .await;
                    return Err(err);
                }

                let decoded = URL_SAFE_NO_PAD.decode(secret_b64.as_str());
                drop(secret_b64);
                let mut secret_bytes = match decoded {
                    Ok(mut vec) if vec.len() == 16 => {
                        let mut arr = [0_u8; 16];
                        arr.copy_from_slice(&vec);
                        vec.zeroize();
                        arr
                    }
                    Ok(mut vec) => {
                        vec.zeroize();
                        let err = state
                            .lock()
                            .map(|mut g| g.record_malformed_cli_secret())
                            .unwrap_or_else(|_| {
                                NetError::InvalidPairingToken(
                                    "submitted CLI token secret must be 128 bits".to_owned(),
                                )
                            });
                        let _ = send_rejection(
                            &config,
                            &mut tls_stream,
                            reject_code_for_error(&err),
                            &err,
                        )
                        .await;
                        return Err(err);
                    }
                    Err(_) => {
                        let err = state
                            .lock()
                            .map(|mut g| g.record_malformed_cli_secret())
                            .unwrap_or_else(|_| {
                                NetError::InvalidPairingToken(
                                    "submitted CLI token secret is malformed".to_owned(),
                                )
                            });
                        let _ = send_rejection(
                            &config,
                            &mut tls_stream,
                            reject_code_for_error(&err),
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
                    // Peer TCP source port is ephemeral, not a listening LAN mTLS port.
                    last_lan_addr: None,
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
