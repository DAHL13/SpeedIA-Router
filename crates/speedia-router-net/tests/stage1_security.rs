//! Hermetic Stage 1 security integration tests (Criteria 1–6).
//!
//! Runs multi-node TLS 1.3 mTLS, Flow A/B pairing, active TLS MITM proxy simulation,
//! brute-force lockout, simulated clock expiration, intruder rejection, immediate
//! per-node revocation, private-LAN IP filtering, and fail-closed peer-store tests
//! deterministically in CI without external hardware or long wall-clock sleeps.

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::verify_tls13_signature;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, DigitallySignedStruct, DistinguishedName, ServerConfig, SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use speedia_router_core::{CoreError, PeerStore, RouterPaths};
use speedia_router_net::{
    LanPolicy, ManualClock, MtlsConfig, MtlsServer, NetError, NodeIdentity, PAIRING_LOCKOUT_SECS,
    PairingConfig, PairingFlow, PairingServer, ParsedPairingToken, connect_mtls,
    pair_join_cli_token, pair_join_manual, ring_crypto_provider, tls13_only_versions,
};
use speedia_router_protocol::{PauseControl, PeerRole, PeerStatus, WireMessage};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_rustls::{TlsAcceptor, TlsConnector};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TestNode {
    root: PathBuf,
    paths: RouterPaths,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
}

impl TestNode {
    fn new(tag: &str, display_name: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("speedia_stage1_{tag}_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = RouterPaths::from_base_dir(&root);
        let identity =
            Arc::new(NodeIdentity::load_or_create(&paths, display_name).expect("create identity"));
        let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("open peer store"));
        Self {
            root,
            paths,
            identity,
            peers,
        }
    }
}

impl Drop for TestNode {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn test_pairing_config() -> PairingConfig {
    PairingConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        confirmation_timeout: Duration::from_secs(5),
        ..PairingConfig::default()
    }
}

fn test_mtls_config() -> MtlsConfig {
    MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        read_timeout: Duration::from_secs(5),
        write_timeout: Duration::from_secs(5),
        ..MtlsConfig::default()
    }
}

fn loopback_ephemeral() -> SocketAddr {
    "127.0.0.1:0".parse().expect("loopback addr")
}

// ---------------------------------------------------------------------------
// Criterion 1: Flow A (manual code + matching TLS 1.3 exporter SAS) -> mTLS
// ---------------------------------------------------------------------------

#[tokio::test]
async fn criterion1_flow_a_manual_code_and_matching_sas_then_mtls_exchange() {
    let worker = TestNode::new("c1_worker", "Desktop GPU");
    let coord = TestNode::new("c1_coord", "Laptop Main");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    let pair_server = PairingServer::bind(
        loopback_ephemeral(),
        Arc::clone(&worker.identity),
        Arc::clone(&worker.peers),
        PeerRole::Worker,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect("bind pairing server");

    let addr = pair_server.local_addr();
    let opened = pair_server.open_window(addr).expect("open pairing window");
    let manual_code = opened.manual_code.expose_formatted();

    let (worker_sas_tx, worker_sas_rx) = oneshot::channel::<String>();
    let (coord_sas_tx, coord_sas_rx) = oneshot::channel::<String>();

    let server_task = tokio::spawn(async move {
        pair_server
            .accept_one_attempt(move |ctx| async move {
                let _ = worker_sas_tx.send(ctx.sas_code.clone());
                let other_sas = coord_sas_rx.await.expect("receive coord SAS");
                ctx.sas_code == other_sas
            })
            .await
    });

    let coord_outcome = pair_join_manual(
        addr,
        &manual_code,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
        move |ctx| async move {
            let _ = coord_sas_tx.send(ctx.sas_code.clone());
            let other_sas = worker_sas_rx.await.expect("receive worker SAS");
            ctx.sas_code == other_sas
        },
    )
    .await
    .expect("Coordinator Flow A pairing must succeed");

    let worker_outcome = server_task
        .await
        .expect("join server task")
        .expect("Worker Flow A pairing must succeed");

    assert_eq!(coord_outcome.flow, PairingFlow::ManualSas);
    assert_eq!(worker_outcome.flow, PairingFlow::ManualSas);
    assert_eq!(coord_outcome.sas_code, worker_outcome.sas_code);
    assert!(coord_outcome.sas_code.is_some());
    assert_eq!(coord_outcome.peer.node_id, worker.identity.node_id());
    assert_eq!(worker_outcome.peer.node_id, coord.identity.node_id());

    // Now exchange WireMessages over mandatory TLS 1.3 mTLS using the newly pinned peers.
    let mtls_server = Arc::new(
        MtlsServer::bind(
            loopback_ephemeral(),
            Arc::clone(&worker.identity),
            Arc::clone(&worker.peers),
            PeerRole::Worker,
            test_mtls_config(),
        )
        .await
        .expect("bind mTLS server"),
    );
    let mtls_addr = mtls_server.local_addr();

    let server_ref = Arc::clone(&mtls_server);
    let echo_task = tokio::spawn(async move {
        let mut session = server_ref
            .accept_session()
            .await
            .expect("accept paired mTLS peer");
        let msg = session.recv_message().await.expect("recv Ping");
        assert_eq!(
            msg,
            WireMessage::Ping {
                seq: 42,
                sent_unix_ms: 1_766_800_000_500
            }
        );
        session
            .send_message(&WireMessage::Pong {
                seq: 42,
                echoed_unix_ms: 1_766_800_000_500,
            })
            .await
            .expect("send Pong");
        let pause = session.recv_message().await.expect("recv SetPaused");
        assert_eq!(pause, WireMessage::SetPaused(PauseControl { paused: true }));
    });

    let mut client_session = connect_mtls(
        mtls_addr,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await
    .expect("connect over mTLS TLS 1.3");
    assert_eq!(client_session.peer().node_id, worker.identity.node_id());

    client_session
        .send_message(&WireMessage::Ping {
            seq: 42,
            sent_unix_ms: 1_766_800_000_500,
        })
        .await
        .expect("send Ping");
    let pong = client_session.recv_message().await.expect("recv Pong");
    assert_eq!(
        pong,
        WireMessage::Pong {
            seq: 42,
            echoed_unix_ms: 1_766_800_000_500,
        }
    );
    client_session
        .send_message(&WireMessage::SetPaused(PauseControl { paused: true }))
        .await
        .expect("send SetPaused");

    echo_task.await.expect("join echo task");
}

// ---------------------------------------------------------------------------
// Criterion 2: Flow B (1-line CLI token with pinned fingerprint) + single-use
// ---------------------------------------------------------------------------

#[tokio::test]
async fn criterion2_flow_b_cli_token_pairs_once_and_blocks_reuse() {
    let worker = TestNode::new("c2_worker", "Headless Linux Worker");
    let coord1 = TestNode::new("c2_coord1", "Coordinator 1");
    let coord2 = TestNode::new("c2_coord2", "Replay Attacker");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    let pair_server = Arc::new(
        PairingServer::bind(
            loopback_ephemeral(),
            Arc::clone(&worker.identity),
            Arc::clone(&worker.peers),
            PeerRole::Worker,
            clock.clone(),
            test_pairing_config(),
        )
        .await
        .expect("bind pairing server"),
    );

    let addr = pair_server.local_addr();
    let opened = pair_server.open_window(addr).expect("open window");
    let token_str = opened.cli_token.expose_token_str().to_owned();

    // First use succeeds.
    let srv1 = Arc::clone(&pair_server);
    let t1 = tokio::spawn(async move { srv1.accept_one_attempt(|_| async { false }).await });
    let c1_outcome = pair_join_cli_token(
        &token_str,
        Arc::clone(&coord1.identity),
        Arc::clone(&coord1.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect("first CLI token pairing must succeed");
    let w1_outcome = t1.await.expect("join t1").expect("worker accepts token");
    assert_eq!(c1_outcome.flow, PairingFlow::CliToken);
    assert_eq!(w1_outcome.flow, PairingFlow::CliToken);

    // Second use of the exact same CLI token MUST fail (single-use).
    let srv2 = Arc::clone(&pair_server);
    let t2 = tokio::spawn(async move { srv2.accept_one_attempt(|_| async { false }).await });
    let replay_err = pair_join_cli_token(
        &token_str,
        Arc::clone(&coord2.identity),
        Arc::clone(&coord2.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect_err("reusing CLI token must fail");
    let w2_err = t2
        .await
        .expect("join t2")
        .expect_err("server must reject replayed token");

    assert!(matches!(replay_err, NetError::PairingTokenAlreadyUsed));
    assert!(matches!(w2_err, NetError::PairingTokenAlreadyUsed));
    assert!(
        worker
            .peers
            .get_peer(coord2.identity.node_id())
            .expect("query worker peers")
            .is_none()
    );
    assert!(
        coord2
            .peers
            .list_peers()
            .expect("list coord2 peers")
            .is_empty()
    );
}

// ---------------------------------------------------------------------------
// Criterion 3: Active TLS 1.3 MITM proxy -> different SAS (Flow A) & immediate
// TLS fingerprint abort (Flow B)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct MitmAcceptAnyClientVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ClientCertVerifier for MitmAcceptAnyClientVerifier {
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
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("no TLS 1.2".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

#[derive(Debug)]
struct MitmAcceptAnyServerVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for MitmAcceptAnyServerVerifier {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("no TLS 1.2".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// Spawns a real TLS 1.3 MITM proxy terminating TLS with `mitm_id` on both legs and relaying
/// application frames between Coordinator and Worker (rewriting claimed `node_id` in the manual
/// pairing frame so the Worker's certificate-to-node_id check passes, simulating a fully active
/// application-layer MITM).
async fn spawn_tls_mitm_proxy(
    upstream_addr: SocketAddr,
    mitm_id: Arc<NodeIdentity>,
) -> (SocketAddr, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let provider = ring_crypto_provider();
    let server_cfg = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(tls13_only_versions())
        .expect("tls13")
        .with_client_cert_verifier(Arc::new(MitmAcceptAnyClientVerifier {
            provider: Arc::clone(&provider),
        }))
        .with_single_cert(vec![mitm_id.cert_der()], mitm_id.private_key_der())
        .expect("mitm server cfg");

    let mut client_cfg = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(tls13_only_versions())
        .expect("tls13")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(MitmAcceptAnyServerVerifier { provider }))
        .with_client_auth_cert(vec![mitm_id.cert_der()], mitm_id.private_key_der())
        .expect("mitm client cfg");
    client_cfg.resumption = Resumption::disabled();

    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
    let connector = TlsConnector::from(Arc::new(client_cfg));
    let listener = TcpListener::bind(loopback_ephemeral())
        .await
        .expect("bind mitm listener");
    let mitm_addr = listener.local_addr().expect("mitm addr");
    let bytes_seen_from_client = Arc::new(AtomicUsize::new(0));
    let counter_clone = Arc::clone(&bytes_seen_from_client);

    let handle = tokio::spawn(async move {
        let Ok((down_tcp, _)) = listener.accept().await else {
            return;
        };
        let Ok(mut down_tls) = acceptor.accept(down_tcp).await else {
            return;
        };
        let Ok(up_tcp) = TcpStream::connect(upstream_addr).await else {
            return;
        };
        let sni = ServerName::try_from("speedia-router.local".to_owned()).expect("sni");
        let Ok(mut up_tls) = connector.connect(sni, up_tcp).await else {
            return;
        };

        // Relay frames: rewrite node_id in first frame to MITM's own node_id so Worker accepts
        // the TLS session and reaches SAS comparison; rewrite server reply's node_id to MITM's
        // node_id so Coordinator also reaches SAS comparison!
        let mut hdr = [0_u8; 4];
        if down_tls.read_exact(&mut hdr).await.is_err() {
            return;
        }
        let len = u32::from_be_bytes(hdr) as usize;
        let mut payload = vec![0_u8; len];
        if down_tls.read_exact(&mut payload).await.is_err() {
            return;
        }
        counter_clone.fetch_add(len, Ordering::SeqCst);

        if let Ok(mut json) = serde_json::from_slice::<serde_json::Value>(&payload)
            && json.get("node_id").is_some()
        {
            json["node_id"] = serde_json::Value::String(mitm_id.node_id().to_owned());
            payload = serde_json::to_vec(&json).expect("re-encode frame");
        }
        let up_len = (payload.len() as u32).to_be_bytes();
        if up_tls.write_all(&up_len).await.is_err() || up_tls.write_all(&payload).await.is_err() {
            return;
        }
        let _ = up_tls.flush().await;

        // Forward server AwaitingSasConfirmation back to client (with MITM's node_id).
        if up_tls.read_exact(&mut hdr).await.is_err() {
            return;
        }
        let rlen = u32::from_be_bytes(hdr) as usize;
        let mut rpayload = vec![0_u8; rlen];
        if up_tls.read_exact(&mut rpayload).await.is_err() {
            return;
        }
        if let Ok(mut json) = serde_json::from_slice::<serde_json::Value>(&rpayload)
            && json.get("node_id").is_some()
        {
            json["node_id"] = serde_json::Value::String(mitm_id.node_id().to_owned());
            rpayload = serde_json::to_vec(&json).expect("re-encode reply");
        }
        let down_len = (rpayload.len() as u32).to_be_bytes();
        let _ = down_tls.write_all(&down_len).await;
        let _ = down_tls.write_all(&rpayload).await;
        let _ = down_tls.flush().await;

        // Forward remaining confirmation/rejection bytes bidirectionally.
        let _ = tokio::io::copy_bidirectional(&mut down_tls, &mut up_tls).await;
    });

    (mitm_addr, bytes_seen_from_client, handle)
}

#[tokio::test]
async fn criterion3_mitm_produces_distinct_sas_in_flow_a_and_aborts_tls_in_flow_b() {
    let worker = TestNode::new("c3_worker", "Honest Worker");
    let coord = TestNode::new("c3_coord", "Honest Coordinator");
    let mitm_id = Arc::new(NodeIdentity::generate_ephemeral("Evil MITM").expect("mitm identity"));
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    // --- Part A: Flow A MITM detection via RFC 5705 TLS 1.3 exporter SAS ---
    let pair_server = PairingServer::bind(
        loopback_ephemeral(),
        Arc::clone(&worker.identity),
        Arc::clone(&worker.peers),
        PeerRole::Worker,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect("bind pairing server");
    let worker_addr = pair_server.local_addr();
    let opened = pair_server.open_window(worker_addr).expect("open window");
    let manual_code = opened.manual_code.expose_formatted();

    let (mitm_addr, _mitm_bytes, mitm_handle) =
        spawn_tls_mitm_proxy(worker_addr, Arc::clone(&mitm_id)).await;

    let (worker_sas_tx, worker_sas_rx) = oneshot::channel::<String>();
    let (coord_sas_tx, coord_sas_rx) = oneshot::channel::<String>();

    let server_task = tokio::spawn(async move {
        pair_server
            .accept_one_attempt(move |ctx| async move {
                let _ = worker_sas_tx.send(ctx.sas_code.clone());
                let other = coord_sas_rx.await.expect("coord SAS");
                assert_ne!(
                    ctx.sas_code, other,
                    "MITM MUST produce distinct TLS 1.3 exporter SAS codes"
                );
                ctx.sas_code == other
            })
            .await
    });

    let coord_res = pair_join_manual(
        mitm_addr,
        &manual_code,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
        move |ctx| async move {
            let _ = coord_sas_tx.send(ctx.sas_code.clone());
            let other = worker_sas_rx.await.expect("worker SAS");
            assert_ne!(
                ctx.sas_code, other,
                "MITM MUST produce distinct TLS 1.3 exporter SAS codes"
            );
            ctx.sas_code == other
        },
    )
    .await;

    let worker_res = server_task.await.expect("join worker");
    let _ = mitm_handle.await;

    assert!(matches!(coord_res, Err(NetError::PairingSasRejected)));
    assert!(matches!(worker_res, Err(NetError::PairingSasRejected)));
    assert!(worker.peers.list_peers().expect("worker peers").is_empty());
    assert!(coord.peers.list_peers().expect("coord peers").is_empty());

    // --- Part B: Flow B MITM blocked immediately during TLS 1.3 handshake ---
    let pair_server_b = PairingServer::bind(
        loopback_ephemeral(),
        Arc::clone(&worker.identity),
        Arc::clone(&worker.peers),
        PeerRole::Worker,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect("bind pairing server B");
    let worker_addr_b = pair_server_b.local_addr();

    let (mitm_addr_b, mitm_bytes_b, mitm_handle_b) =
        spawn_tls_mitm_proxy(worker_addr_b, Arc::clone(&mitm_id)).await;

    // Worker's CLI token carries worker's real cert fingerprint, but traffic hits MITM proxy.
    let opened_b = pair_server_b
        .open_window(mitm_addr_b)
        .expect("open window B");
    let token_b = opened_b.cli_token.expose_token_str().to_owned();
    let parsed_b = ParsedPairingToken::parse(&token_b).expect("parse token B");
    assert_eq!(parsed_b.cert_sha256_hex, worker.identity.cert_sha256_hex());

    let flow_b_err = pair_join_cli_token(
        &token_b,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect_err("Flow B MUST fail immediately on MITM certificate mismatch");
    let _ = mitm_handle_b.await;

    assert!(
        matches!(flow_b_err, NetError::Tls(_)),
        "expected TLS fingerprint mismatch error, got {flow_b_err:?}"
    );
    assert_eq!(
        mitm_bytes_b.load(Ordering::SeqCst),
        0,
        "128-bit secret must NEVER be transmitted to an unpinned MITM"
    );
    assert!(worker.peers.list_peers().expect("worker peers").is_empty());
    assert!(coord.peers.list_peers().expect("coord peers").is_empty());
}

// ---------------------------------------------------------------------------
// Criterion 4: Anti-brute-force lockout (5 wrong codes -> 6th real code blocked)
// + 121s simulated clock expiration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn criterion4_brute_force_lockout_and_121s_clock_expiry_over_tls() {
    let worker = TestNode::new("c4_worker", "Worker Lockout");
    let coord = TestNode::new("c4_coord", "Coord Tester");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    let pair_server = Arc::new(
        PairingServer::bind(
            loopback_ephemeral(),
            Arc::clone(&worker.identity),
            Arc::clone(&worker.peers),
            PeerRole::Worker,
            clock.clone(),
            test_pairing_config(),
        )
        .await
        .expect("bind pairing server"),
    );
    let addr = pair_server.local_addr();
    let opened = pair_server.open_window(addr).expect("open window");
    let real_code = opened.manual_code.expose_formatted();
    let wrong_code = if real_code == "2222-2222" {
        "3333-3333"
    } else {
        "2222-2222"
    };

    // 5 consecutive wrong codes over live TLS 1.3 connections.
    for attempt in 1..=5 {
        let srv = Arc::clone(&pair_server);
        let server_task =
            tokio::spawn(async move { srv.accept_one_attempt(|_| async { true }).await });
        let client_err = pair_join_manual(
            addr,
            wrong_code,
            Arc::clone(&coord.identity),
            Arc::clone(&coord.peers),
            PeerRole::Coordinator,
            clock.clone(),
            test_pairing_config(),
            |_| async { true },
        )
        .await
        .expect_err("wrong code must fail");
        let _ = server_task.await.expect("join server");

        if attempt < 5 {
            assert!(matches!(client_err, NetError::InvalidPairingCode { .. }));
        } else {
            assert!(matches!(client_err, NetError::PairingLockedOut { .. }));
        }
    }

    // 6th attempt with the REAL code MUST STILL BE REJECTED by lockout!
    let srv6 = Arc::clone(&pair_server);
    let server_task6 =
        tokio::spawn(async move { srv6.accept_one_attempt(|_| async { true }).await });
    let sixth_err = pair_join_manual(
        addr,
        &real_code,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
        |_| async { true },
    )
    .await
    .expect_err("6th attempt with real code must fail while locked out");
    let _ = server_task6.await.expect("join server 6");
    assert!(matches!(sixth_err, NetError::PairingLockedOut { .. }));

    // Advance simulated clock past lockout, open fresh window, then advance 121s -> expired!
    clock.advance_secs(PAIRING_LOCKOUT_SECS + 1);
    let opened2 = pair_server.open_window(addr).expect("reopen after lockout");
    let real_code2 = opened2.manual_code.expose_formatted();
    clock.advance_secs(121);
    assert!(!pair_server.is_window_open());

    let srv_exp = Arc::clone(&pair_server);
    let server_exp =
        tokio::spawn(async move { srv_exp.accept_one_attempt(|_| async { true }).await });
    let exp_err = pair_join_manual(
        addr,
        &real_code2,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
        |_| async { true },
    )
    .await
    .expect_err("expired window must reject real code");
    let _ = server_exp.await.expect("join server exp");
    assert!(matches!(exp_err, NetError::PairingWindowExpired));
    assert!(worker.peers.list_peers().expect("worker peers").is_empty());
}

// ---------------------------------------------------------------------------
// Criterion 5: Unpaired intruder rejected + live revocation drops active link
// and blocks reconnect without disrupting another paired peer
// ---------------------------------------------------------------------------

async fn pair_via_cli_token(worker: &TestNode, coord: &TestNode, clock: &Arc<ManualClock>) {
    let pair_server = PairingServer::bind(
        loopback_ephemeral(),
        Arc::clone(&worker.identity),
        Arc::clone(&worker.peers),
        PeerRole::Worker,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect("bind helper pairing server");
    let addr = pair_server.local_addr();
    let opened = pair_server.open_window(addr).expect("open helper window");
    let token = opened.cli_token.expose_token_str().to_owned();

    let server_task =
        tokio::spawn(async move { pair_server.accept_one_attempt(|_| async { false }).await });
    pair_join_cli_token(
        &token,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect("helper CLI token join");
    server_task
        .await
        .expect("join helper task")
        .expect("helper server accept");
}

#[tokio::test]
async fn criterion5_intruder_rejected_and_revocation_isolates_revoked_peer() {
    let worker = TestNode::new("c5_worker", "GPU Server");
    let peer_a = TestNode::new("c5_peer_a", "Laptop A");
    let peer_b = TestNode::new("c5_peer_b", "Laptop B");
    let intruder = TestNode::new("c5_intruder", "Rogue Phone");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    pair_via_cli_token(&worker, &peer_a, &clock).await;
    pair_via_cli_token(&worker, &peer_b, &clock).await;

    // Intruder even pins Worker's certificate locally, yet Worker has NOT paired Intruder.
    intruder
        .peers
        .upsert_active_peer(speedia_router_protocol::PairedPeerV1 {
            node_id: worker.identity.node_id().to_owned(),
            display_name: "Worker".to_owned(),
            role: PeerRole::Worker,
            cert_sha256: worker.identity.cert_sha256_hex().to_owned(),
            last_lan_addr: None,
            status: PeerStatus::Active,
            paired_at_unix_ms: 1_766_800_000_000,
            revoked_at_unix_ms: None,
        })
        .expect("intruder pins worker");

    let mtls_server = Arc::new(
        MtlsServer::bind(
            loopback_ephemeral(),
            Arc::clone(&worker.identity),
            Arc::clone(&worker.peers),
            PeerRole::Worker,
            test_mtls_config(),
        )
        .await
        .expect("bind mTLS server"),
    );
    let mtls_addr = mtls_server.local_addr();

    // 1. Unpaired 3rd node is rejected during TLS 1.3 mTLS handshake.
    let srv_intr = Arc::clone(&mtls_server);
    let intr_srv_task = tokio::spawn(async move { srv_intr.accept_session().await });
    let intr_client_res = connect_mtls(
        mtls_addr,
        Arc::clone(&intruder.identity),
        Arc::clone(&intruder.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await;
    let intr_srv_res = intr_srv_task.await.expect("join intruder accept");
    assert!(
        intr_srv_res.is_err(),
        "server must reject unpaired intruder"
    );
    assert!(
        intr_client_res.is_err(),
        "unpaired intruder must fail mTLS handshake"
    );

    // 2. Establish concurrent live sessions for both Peer A and Peer B.
    let srv_ab = Arc::clone(&mtls_server);
    let accept_a_task = tokio::spawn(async move { srv_ab.accept_session().await });
    let mut client_a = connect_mtls(
        mtls_addr,
        Arc::clone(&peer_a.identity),
        Arc::clone(&peer_a.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await
    .expect("Peer A connects");
    let mut server_a = accept_a_task
        .await
        .expect("join accept A")
        .expect("server accepts A");

    let srv_b = Arc::clone(&mtls_server);
    let accept_b_task = tokio::spawn(async move { srv_b.accept_session().await });
    let mut client_b = connect_mtls(
        mtls_addr,
        Arc::clone(&peer_b.identity),
        Arc::clone(&peer_b.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await
    .expect("Peer B connects");
    let mut server_b = accept_b_task
        .await
        .expect("join accept B")
        .expect("server accepts B");

    assert_eq!(
        mtls_server.active_sessions_for(peer_a.identity.node_id()),
        1
    );
    assert_eq!(
        mtls_server.active_sessions_for(peer_b.identity.node_id()),
        1
    );

    // Put server_a into an idle recv_message() wait, then revoke Peer A immediately!
    let wait_a_task = tokio::spawn(async move { server_a.recv_message().await });

    // Yield once so wait_a_task enters recv_message().
    tokio::task::yield_now().await;
    let revoked = mtls_server
        .revoke_peer(peer_a.identity.node_id(), 1_766_800_500_000)
        .expect("revoke Peer A");
    assert_eq!(revoked.status, PeerStatus::Revoked);

    // Server-side active session for Peer A terminates immediately with PeerRevoked.
    let server_a_err = wait_a_task
        .await
        .expect("join wait_a_task")
        .expect_err("revoked session must terminate immediately");
    assert!(matches!(server_a_err, NetError::PeerRevoked { .. }));

    // Client A's open link sees EOF / error.
    let client_a_err = client_a
        .recv_message()
        .await
        .expect_err("Peer A's open link must be closed upon revocation");
    assert!(matches!(
        client_a_err,
        NetError::ConnectionClosed | NetError::Io(_) | NetError::Tls(_)
    ));

    // Peer A cannot reconnect (rejected during TLS 1.3 handshake!).
    let srv_reconn = Arc::clone(&mtls_server);
    let reconn_srv_task = tokio::spawn(async move { srv_reconn.accept_session().await });
    let reconn_client_res = connect_mtls(
        mtls_addr,
        Arc::clone(&peer_a.identity),
        Arc::clone(&peer_a.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await;
    let reconn_srv_res = reconn_srv_task.await.expect("join reconn accept");
    assert!(reconn_srv_res.is_err(), "server must block revoked Peer A");
    assert!(
        reconn_client_res.is_err(),
        "revoked Peer A cannot reconnect"
    );

    // Meanwhile Peer B's existing live session continues working uninterrupted!
    let b_ping = WireMessage::Ping {
        seq: 7,
        sent_unix_ms: 1_766_800_500_123,
    };
    let b_pong = WireMessage::Pong {
        seq: 7,
        echoed_unix_ms: 1_766_800_500_123,
    };
    let b_task = tokio::spawn(async move {
        let got = server_b.recv_message().await.expect("Peer B recv works");
        assert_eq!(got, b_ping);
        server_b
            .send_message(&b_pong)
            .await
            .expect("Peer B send works");
    });
    client_b
        .send_message(&WireMessage::Ping {
            seq: 7,
            sent_unix_ms: 1_766_800_500_123,
        })
        .await
        .expect("Client B sends Ping");
    let got_pong = client_b.recv_message().await.expect("Client B gets Pong");
    assert_eq!(
        got_pong,
        WireMessage::Pong {
            seq: 7,
            echoed_unix_ms: 1_766_800_500_123,
        }
    );
    b_task.await.expect("join Peer B task");
}

// ---------------------------------------------------------------------------
// Criterion 6: Public WAN IPs rejected + corrupt paired_peers.json fail-closed
// + incompatible NETWORK_VERSION rejected
// ---------------------------------------------------------------------------

#[tokio::test]
async fn criterion6_private_lan_filter_and_fail_closed_corrupt_store() {
    let worker = TestNode::new("c6_worker", "Worker Strict");
    let coord = TestNode::new("c6_coord", "Coord Strict");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    // 1. Default strict private LAN policy rejects public WAN IPv4/IPv6 and loopback.
    for blocked in ["8.8.8.8:4668", "[2001:4860::8888]:4668", "127.0.0.1:4668"] {
        let addr: SocketAddr = blocked.parse().expect("valid addr");
        let mtls_err = connect_mtls(
            addr,
            Arc::clone(&coord.identity),
            Arc::clone(&coord.peers),
            PeerRole::Coordinator,
            MtlsConfig::default(),
        )
        .await;
        assert!(
            matches!(mtls_err, Err(NetError::DisallowedIp { .. })),
            "expected DisallowedIp for {blocked}, got {mtls_err:?}"
        );

        let pair_err = pair_join_manual(
            addr,
            "2222-2222",
            Arc::clone(&coord.identity),
            Arc::clone(&coord.peers),
            PeerRole::Coordinator,
            clock.clone(),
            PairingConfig::default(),
            |_| async { true },
        )
        .await;
        assert!(
            matches!(pair_err, Err(NetError::DisallowedIp { .. })),
            "expected DisallowedIp in pairing for {blocked}, got {pair_err:?}"
        );
    }

    // 2. Pair normally first, then corrupt Worker's paired_peers.json -> fail-closed!
    pair_via_cli_token(&worker, &coord, &clock).await;
    let peers_path = worker.paths.paired_peers_path();
    assert!(peers_path.is_file());
    fs::write(&peers_path, b"{corrupt_peers_json!!!").expect("corrupt paired_peers.json");

    // Strict open fails closed and quarantines to .corrupt.*.bak.
    let open_err = PeerStore::open(peers_path.clone()).expect_err("must fail closed");
    match open_err {
        CoreError::FailClosedCorrupt {
            quarantine_path, ..
        } => {
            let bak = quarantine_path.expect("must quarantine corrupt file");
            assert!(bak.is_file());
            assert!(!peers_path.exists());
        }
        other => panic!("expected FailClosedCorrupt, got {other:?}"),
    }

    // Corrupt again and test live mTLS server backed by fail-closed locked PeerStore.
    fs::write(&peers_path, b"{corrupt_again!!!").expect("corrupt paired_peers.json again");
    let (locked_store, lock_err) = PeerStore::open_or_lock_fail_closed(peers_path.clone());
    assert!(lock_err.is_some());
    assert!(locked_store.is_fail_closed());
    let locked_store = Arc::new(locked_store);

    // PairingServer refuses to bind while trust store is fail-closed.
    let pair_bind_err = PairingServer::bind(
        loopback_ephemeral(),
        Arc::clone(&worker.identity),
        Arc::clone(&locked_store),
        PeerRole::Worker,
        clock.clone(),
        test_pairing_config(),
    )
    .await;
    assert!(matches!(pair_bind_err, Err(NetError::TrustStoreFailClosed)));

    // MtlsServer backed by locked fail-closed store rejects EVERY incoming handshake.
    let mtls_server = MtlsServer::bind(
        loopback_ephemeral(),
        Arc::clone(&worker.identity),
        Arc::clone(&locked_store),
        PeerRole::Worker,
        test_mtls_config(),
    )
    .await
    .expect("bind fail-closed mTLS server");
    let addr = mtls_server.local_addr();

    let srv_task = tokio::spawn(async move { mtls_server.accept_session().await });
    let cli_res = connect_mtls(
        addr,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await;
    let srv_res = srv_task.await.expect("join fail-closed accept");
    assert!(srv_res.is_err(), "fail-closed server must reject peer");
    assert!(
        cli_res.is_err(),
        "client must fail against fail-closed server"
    );
}

#[tokio::test]
async fn incompatible_network_version_is_rejected_after_mtls_auth() {
    let worker = TestNode::new("nv_worker", "Worker v0.2");
    let coord = TestNode::new("nv_coord", "Coord v0.1");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));
    pair_via_cli_token(&worker, &coord, &clock).await;

    let mut worker_cfg = test_mtls_config();
    worker_cfg.local_network_version = "0.2.0".to_owned();

    let server = MtlsServer::bind(
        loopback_ephemeral(),
        Arc::clone(&worker.identity),
        Arc::clone(&worker.peers),
        PeerRole::Worker,
        worker_cfg,
    )
    .await
    .expect("bind v0.2 server");
    let addr = server.local_addr();

    let srv_task = tokio::spawn(async move { server.accept_session().await });
    let cli_res = connect_mtls(
        addr,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await;
    let srv_res = srv_task.await.expect("join server");

    assert!(matches!(
        srv_res,
        Err(NetError::IncompatibleNetworkVersion { .. })
    ));
    assert!(matches!(
        cli_res,
        Err(NetError::IncompatibleNetworkVersion { .. })
    ));
}

#[tokio::test]
async fn concurrency_limit_and_frame_size_cap_are_enforced() {
    let worker = TestNode::new("lim_worker", "Worker Limited");
    let coord = TestNode::new("lim_coord", "Coord Limited");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));
    pair_via_cli_token(&worker, &coord, &clock).await;

    let mut cfg = test_mtls_config();
    cfg.max_concurrent_connections = 1;
    cfg.max_frame_bytes = 256;

    let server = Arc::new(
        MtlsServer::bind(
            loopback_ephemeral(),
            Arc::clone(&worker.identity),
            Arc::clone(&worker.peers),
            PeerRole::Worker,
            cfg.clone(),
        )
        .await
        .expect("bind limited mTLS server"),
    );
    let addr = server.local_addr();

    // First session holds the sole concurrency permit.
    let srv1 = Arc::clone(&server);
    let accept1 = tokio::spawn(async move { srv1.accept_session().await });
    let mut client1 = connect_mtls(
        addr,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        cfg.clone(),
    )
    .await
    .expect("first session succeeds");
    let server1 = accept1
        .await
        .expect("join accept1")
        .expect("server accepts first session");

    // Second simultaneous connection must be rejected by the concurrency semaphore.
    let srv2 = Arc::clone(&server);
    let accept2 = tokio::spawn(async move { srv2.accept_session().await });
    let client2_res = connect_mtls(
        addr,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        cfg.clone(),
    )
    .await;
    let server2_res = accept2.await.expect("join accept2");
    assert!(matches!(
        server2_res,
        Err(NetError::TooManyConnections { limit: 1 })
    ));
    assert!(client2_res.is_err());

    // Oversized frame exceeding max_frame_bytes (256 B) is rejected before sending.
    let oversized_err = client1
        .send_message(&WireMessage::Error(speedia_router_protocol::WireError {
            code: speedia_router_protocol::WireErrorCode::InternalError,
            message: "x".repeat(250),
            request_id: Some("req-oversized-frame-test-0123456789".to_owned()),
            retryable: false,
        }))
        .await
        .expect_err("oversized wire frame must be rejected");
    assert!(matches!(oversized_err, NetError::FrameTooLarge { .. }));

    drop(server1);
}
