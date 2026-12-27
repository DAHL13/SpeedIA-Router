//! Deterministic Stage 3A (Audit 1 remediation) regression tests.
//!
//! Covers:
//! - `C1`: silent TCP clients cannot head-of-line block `MtlsServer` or `PairingServer`.
//! - `C3` (pairing / mTLS / Worker): strict `PeerRole` enforcement across pairing allowlists,
//!   mTLS `Hello`/`HelloAck`, and `WorkerAgent::serve_session`.
//! - `R1`: `OpenAiApiServer` HTTP/1.1 `header_read_timeout`, `max_headers`, `max_buf_size`, and
//!   non-keep-alive release `conn_semaphore` cleanly.
//! - `R4`: `WorkerAgent::serve_session` responds to `Ping` and `Cancel` in `< 200 ms` while a
//!   loopback probe is stalled, and rejects requests beyond `max_active_requests` with `WorkerBusy`.
//! - `R7`: Flow A SAS rejection burns the manual pairing window, and expired Flow B CLI tokens
//!   fail locally without opening TCP.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use speedia_router_core::{AgentStore, PeerStore, RouterPaths};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, LanPolicy, ManualClock, MtlsConfig, MtlsServer, NetError,
    NodeIdentity, OpenAiApiServer, OpenAiServerConfig, PAIRING_WINDOW_TTL_SECS, PairingConfig,
    PairingFlow, PairingServer, WorkerAgent, WorkerConfig, connect_mtls, pair_join_cli_token,
    pair_join_manual,
};
use speedia_router_protocol::{
    CancelReason, CancelRequest, EngineKind, InferenceKind, InferenceRequest, PairedPeerV1,
    PeerRole, PeerStatus, RouterConfigV1, WireErrorCode, WireMessage,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::time::timeout;

static S3A_SEQ: AtomicU64 = AtomicU64::new(1);

struct TestNode {
    root: PathBuf,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
}

impl TestNode {
    fn new(tag: &str, display_name: &str) -> Self {
        let seq = S3A_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("speedia_s3a_{tag}_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = RouterPaths::from_base_dir(&root);
        let identity =
            Arc::new(NodeIdentity::load_or_create(&paths, display_name).expect("create identity"));
        let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("open peer store"));
        Self {
            root,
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

fn loopback_ephemeral() -> SocketAddr {
    "127.0.0.1:0".parse().expect("loopback addr")
}

fn peer_record(id: &NodeIdentity, role: PeerRole) -> PairedPeerV1 {
    PairedPeerV1 {
        node_id: id.node_id().to_owned(),
        display_name: id.display_name().to_owned(),
        role,
        cert_sha256: id.cert_sha256_hex().to_owned(),
        last_lan_addr: None,
        status: PeerStatus::Active,
        paired_at_unix_ms: 1_766_800_000_000,
        revoked_at_unix_ms: None,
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

fn test_pairing_config() -> PairingConfig {
    PairingConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        confirmation_timeout: Duration::from_secs(5),
        ..PairingConfig::default()
    }
}

// ---------------------------------------------------------------------------
// C1: Silent TCP clients must not block MtlsServer or PairingServer
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_silent_tcp_client_does_not_block_mtls_or_pairing_handshakes() {
    // 1. MtlsServer::accept_session() with a silent TCP client.
    let worker = TestNode::new("c1_mtls_w", "Worker");
    let coord = TestNode::new("c1_mtls_c", "Coord");
    worker
        .peers
        .upsert_active_peer(peer_record(&coord.identity, PeerRole::Coordinator))
        .expect("trust coord");
    coord
        .peers
        .upsert_active_peer(peer_record(&worker.identity, PeerRole::Worker))
        .expect("trust worker");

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

    let srv_ref = Arc::clone(&mtls_server);
    let srv_task = tokio::spawn(async move {
        let mut session = srv_ref.accept_session().await.expect("accept valid peer");
        let msg = session.recv_message().await.expect("recv Ping");
        assert_eq!(
            msg,
            WireMessage::Ping {
                seq: 1,
                sent_unix_ms: 100
            }
        );
        session
            .send_message(&WireMessage::Pong {
                seq: 1,
                echoed_unix_ms: 100,
            })
            .await
            .expect("send Pong");
    });

    // Hold open a silent TCP client sending 0 bytes (would otherwise stall 5s).
    let _silent_mtls = TcpStream::connect(mtls_addr).await.expect("silent connect");
    tokio::time::sleep(Duration::from_millis(20)).await;

    let started = Instant::now();
    let mut client = connect_mtls(
        mtls_addr,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await
    .expect("legitimate peer connects despite silent socket");
    client
        .send_message(&WireMessage::Ping {
            seq: 1,
            sent_unix_ms: 100,
        })
        .await
        .expect("send Ping");
    let pong = client.recv_message().await.expect("recv Pong");
    assert_eq!(
        pong,
        WireMessage::Pong {
            seq: 1,
            echoed_unix_ms: 100
        }
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "silent TCP client stalled MtlsServer::accept_session for {:?}",
        started.elapsed()
    );
    srv_task.await.expect("join mTLS task");
    drop(_silent_mtls);

    // 2. MtlsServer::accept_pending() spawned loop with a silent TCP client.
    let srv_pending_ref = Arc::clone(&mtls_server);
    let pending_loop = tokio::spawn(async move {
        let mut handled = false;
        while !handled {
            let pending = srv_pending_ref
                .accept_pending()
                .await
                .expect("accept pending");
            let task = tokio::spawn(async move {
                if let Ok(mut session) = pending.complete_handshake().await {
                    let msg = session.recv_message().await.expect("recv Ping");
                    assert_eq!(
                        msg,
                        WireMessage::Ping {
                            seq: 2,
                            sent_unix_ms: 200
                        }
                    );
                    session
                        .send_message(&WireMessage::Pong {
                            seq: 2,
                            echoed_unix_ms: 200,
                        })
                        .await
                        .expect("send Pong");
                    return true;
                }
                false
            });
            // Spawned task handles valid session concurrently even if silent socket is open.
            if let Ok(true) = timeout(Duration::from_millis(200), task)
                .await
                .unwrap_or(Ok(false))
            {
                handled = true;
            }
        }
    });
    let _silent_pending = TcpStream::connect(mtls_addr)
        .await
        .expect("silent pending connect");
    tokio::time::sleep(Duration::from_millis(20)).await;
    let started_pending = Instant::now();
    let mut client2 = connect_mtls(
        mtls_addr,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await
    .expect("legitimate peer connects via accept_pending");
    client2
        .send_message(&WireMessage::Ping {
            seq: 2,
            sent_unix_ms: 200,
        })
        .await
        .expect("send Ping 2");
    assert_eq!(
        client2.recv_message().await.expect("recv Pong 2"),
        WireMessage::Pong {
            seq: 2,
            echoed_unix_ms: 200
        }
    );
    assert!(started_pending.elapsed() < Duration::from_secs(1));
    pending_loop.abort();
    drop(_silent_pending);

    // 3. PairingServer Flow B with a silent TCP client.
    let pw = TestNode::new("c1_pair_w", "Pair Worker");
    let pc = TestNode::new("c1_pair_c", "Pair Coord");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));
    let pair_server = Arc::new(
        PairingServer::bind(
            loopback_ephemeral(),
            Arc::clone(&pw.identity),
            Arc::clone(&pw.peers),
            PeerRole::Worker,
            clock.clone(),
            test_pairing_config(),
        )
        .await
        .expect("bind pairing server"),
    );
    let pair_addr = pair_server.local_addr();
    let opened = pair_server.open_window(pair_addr).expect("open window");
    let token = opened.cli_token.expose_token_str().to_owned();

    let pair_srv_ref = Arc::clone(&pair_server);
    let pair_task =
        tokio::spawn(async move { pair_srv_ref.accept_one_attempt(|_| async { false }).await });
    let _silent_pair = TcpStream::connect(pair_addr).await.expect("silent pair");
    tokio::time::sleep(Duration::from_millis(20)).await;

    let started_pair = Instant::now();
    let outcome = pair_join_cli_token(
        &token,
        Arc::clone(&pc.identity),
        Arc::clone(&pc.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect("CLI pairing succeeds despite silent socket");
    assert_eq!(outcome.flow, PairingFlow::CliToken);
    assert!(
        started_pair.elapsed() < Duration::from_secs(1),
        "silent TCP client stalled PairingServer (Flow B) for {:?}",
        started_pair.elapsed()
    );
    pair_task
        .await
        .expect("join pair task")
        .expect("worker pair ok");
    drop(_silent_pair);

    // 4. PairingServer Flow A with a silent TCP client.
    let pw2 = TestNode::new("c1_pair_w2", "Pair Worker 2");
    let pc2 = TestNode::new("c1_pair_c2", "Pair Coord 2");
    let pair_server_a = Arc::new(
        PairingServer::bind(
            loopback_ephemeral(),
            Arc::clone(&pw2.identity),
            Arc::clone(&pw2.peers),
            PeerRole::Worker,
            clock.clone(),
            test_pairing_config(),
        )
        .await
        .expect("bind pairing server A"),
    );
    let pair_addr_a = pair_server_a.local_addr();
    let opened_a = pair_server_a.open_window(pair_addr_a).expect("open A");
    let manual_code = opened_a.manual_code.expose_formatted();

    let pair_srv_a_ref = Arc::clone(&pair_server_a);
    let pair_task_a =
        tokio::spawn(async move { pair_srv_a_ref.accept_one_attempt(|_| async { true }).await });
    let _silent_pair_a = TcpStream::connect(pair_addr_a)
        .await
        .expect("silent pair A");
    tokio::time::sleep(Duration::from_millis(20)).await;

    let started_pair_a = Instant::now();
    let outcome_a = pair_join_manual(
        pair_addr_a,
        &manual_code,
        Arc::clone(&pc2.identity),
        Arc::clone(&pc2.peers),
        PeerRole::Coordinator,
        clock,
        test_pairing_config(),
        |_| async { true },
    )
    .await
    .expect("manual pairing succeeds despite silent socket");
    assert_eq!(outcome_a.flow, PairingFlow::ManualSas);
    assert!(
        started_pair_a.elapsed() < Duration::from_secs(1),
        "silent TCP client stalled PairingServer (Flow A) for {:?}",
        started_pair_a.elapsed()
    );
    pair_task_a
        .await
        .expect("join pair A")
        .expect("worker pair A ok");
}

// ---------------------------------------------------------------------------
// C3 (pairing, mTLS, Worker): Strict PeerRole enforcement
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c3_enforces_peer_roles_across_pairing_mtls_and_worker_session() {
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    // 1. PairingServer (default Worker role) rejects Worker, Observer, and Controller.
    let worker = TestNode::new("c3_pair_w", "Worker");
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
        .expect("bind pairing"),
    );
    let pair_addr = pair_server.local_addr();
    let opened = pair_server.open_window(pair_addr).expect("open window");
    let manual_code = opened.manual_code.expose_formatted();
    let token = opened.cli_token.expose_token_str().to_owned();

    for bad_role in [PeerRole::Worker, PeerRole::Observer, PeerRole::Controller] {
        let client = TestNode::new("c3_bad_role", "Bad Role Client");
        let srv_ref = Arc::clone(&pair_server);
        let srv_task =
            tokio::spawn(async move { srv_ref.accept_one_attempt(|_| async { true }).await });
        let client_err = pair_join_manual(
            pair_addr,
            &manual_code,
            Arc::clone(&client.identity),
            Arc::clone(&client.peers),
            bad_role,
            clock.clone(),
            test_pairing_config(),
            |_| async { true },
        )
        .await
        .expect_err("Flow A must reject disallowed role");
        let srv_err = srv_task
            .await
            .expect("join srv")
            .expect_err("server must reject disallowed role");
        assert!(matches!(client_err, NetError::Unauthorized(_)));
        assert!(matches!(srv_err, NetError::Unauthorized(_)));
    }

    // Flow B also rejects disallowed role before consuming the token.
    let bad_cli_client = TestNode::new("c3_bad_cli", "Bad CLI Client");
    let srv_ref = Arc::clone(&pair_server);
    let srv_task =
        tokio::spawn(async move { srv_ref.accept_one_attempt(|_| async { false }).await });
    let cli_err = pair_join_cli_token(
        &token,
        Arc::clone(&bad_cli_client.identity),
        Arc::clone(&bad_cli_client.peers),
        PeerRole::Observer,
        clock.clone(),
        test_pairing_config(),
    )
    .await
    .expect_err("Flow B must reject disallowed role");
    let srv_err = srv_task
        .await
        .expect("join srv")
        .expect_err("server must reject disallowed role in Flow B");
    assert!(matches!(cli_err, NetError::Unauthorized(_)));
    assert!(matches!(srv_err, NetError::Unauthorized(_)));
    assert!(worker.peers.list_peers().expect("list peers").is_empty());

    // Explicit allowed_peer_roles override works for future mobile roles.
    let observer = TestNode::new("c3_obs_pair", "Observer");
    let mut custom_cfg = test_pairing_config();
    custom_cfg.allowed_peer_roles = vec![PeerRole::Observer];
    let pair_custom = Arc::new(
        PairingServer::bind(
            loopback_ephemeral(),
            Arc::clone(&worker.identity),
            Arc::clone(&worker.peers),
            PeerRole::Worker,
            clock.clone(),
            custom_cfg.clone(),
        )
        .await
        .expect("bind custom pairing"),
    );
    let c_addr = pair_custom.local_addr();
    let c_opened = pair_custom.open_window(c_addr).expect("open custom");
    let c_token = c_opened.cli_token.expose_token_str().to_owned();
    let c_srv_task =
        tokio::spawn(async move { pair_custom.accept_one_attempt(|_| async { false }).await });
    let mut client_cfg = test_pairing_config();
    client_cfg.allowed_peer_roles = vec![PeerRole::Worker];
    let ok_obs = pair_join_cli_token(
        &c_token,
        Arc::clone(&observer.identity),
        Arc::clone(&observer.peers),
        PeerRole::Observer,
        clock,
        client_cfg,
    )
    .await
    .expect("explicit allowed_peer_roles permits Observer");
    assert_eq!(ok_obs.peer.role, PeerRole::Worker);
    c_srv_task
        .await
        .expect("join custom srv")
        .expect("custom srv accepts Observer");

    // 2. MtlsServer rejects Hello where role != peer.role, and connect_mtls rejects mismatched HelloAck role.
    let mtls_w = TestNode::new("c3_mtls_w", "mTLS Worker");
    let mtls_c = TestNode::new("c3_mtls_c", "mTLS Coord");
    mtls_w
        .peers
        .upsert_active_peer(peer_record(&mtls_c.identity, PeerRole::Coordinator))
        .expect("trust coord");
    mtls_c
        .peers
        .upsert_active_peer(peer_record(&mtls_w.identity, PeerRole::Worker))
        .expect("trust worker");

    let mtls_server = Arc::new(
        MtlsServer::bind(
            loopback_ephemeral(),
            Arc::clone(&mtls_w.identity),
            Arc::clone(&mtls_w.peers),
            PeerRole::Worker,
            test_mtls_config(),
        )
        .await
        .expect("bind mTLS server"),
    );
    let mtls_addr = mtls_server.local_addr();

    // Client claims Observer instead of pinned Coordinator.
    let srv_ref = Arc::clone(&mtls_server);
    let srv_task = tokio::spawn(async move { srv_ref.accept_session().await });
    let cli_res = connect_mtls(
        mtls_addr,
        Arc::clone(&mtls_c.identity),
        Arc::clone(&mtls_c.peers),
        PeerRole::Observer,
        test_mtls_config(),
    )
    .await;
    let srv_res = srv_task.await.expect("join srv");
    assert!(matches!(srv_res, Err(NetError::Unauthorized(_))));
    assert!(matches!(cli_res, Err(NetError::Unauthorized(_))));

    // Server advertises Coordinator while client pinned it as Worker.
    let mismatch_server = MtlsServer::bind(
        loopback_ephemeral(),
        Arc::clone(&mtls_w.identity),
        Arc::clone(&mtls_w.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await
    .expect("bind mismatch role server");
    let mm_addr = mismatch_server.local_addr();
    let mm_task = tokio::spawn(async move { mismatch_server.accept_session().await });
    let cli_mm = connect_mtls(
        mm_addr,
        Arc::clone(&mtls_c.identity),
        Arc::clone(&mtls_c.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await;
    let _ = mm_task.await;
    assert!(matches!(cli_mm, Err(NetError::Unauthorized(_))));

    // 3. WorkerAgent::serve_session rejects authenticated Observer and Worker peers.
    for unauth_role in [PeerRole::Observer, PeerRole::Worker] {
        let w_node = TestNode::new("c3_w_guard", "Guarded Worker");
        let bad_peer = TestNode::new("c3_bad_peer", "Unauth Peer");
        w_node
            .peers
            .upsert_active_peer(peer_record(&bad_peer.identity, unauth_role))
            .expect("worker pins non-coordinator");
        bad_peer
            .peers
            .upsert_active_peer(peer_record(&w_node.identity, PeerRole::Worker))
            .expect("peer pins worker");

        let srv = Arc::new(
            MtlsServer::bind(
                loopback_ephemeral(),
                Arc::clone(&w_node.identity),
                Arc::clone(&w_node.peers),
                PeerRole::Worker,
                test_mtls_config(),
            )
            .await
            .expect("bind worker mTLS"),
        );
        let addr = srv.local_addr();
        let agent = Arc::new(
            WorkerAgent::new(
                Arc::clone(&w_node.identity),
                WorkerConfig {
                    read_desktop_metadata: false,
                    ..WorkerConfig::default()
                },
            )
            .expect("worker agent"),
        );
        let srv_ref = Arc::clone(&srv);
        let worker_task = tokio::spawn(async move {
            let session = srv_ref.accept_session().await.expect("mTLS auth ok");
            agent.serve_session(session).await
        });

        let mut bad_session = connect_mtls(
            addr,
            Arc::clone(&bad_peer.identity),
            Arc::clone(&bad_peer.peers),
            unauth_role,
            test_mtls_config(),
        )
        .await
        .expect("mTLS succeeds for pinned role");

        let wire_msg = bad_session
            .recv_message()
            .await
            .expect("expect Unauthorized wire error");
        match wire_msg {
            WireMessage::Error(err) => assert_eq!(err.code, WireErrorCode::Unauthorized),
            other => panic!("expected WireErrorCode::Unauthorized, got {other:?}"),
        }

        let worker_err = worker_task
            .await
            .expect("join worker task")
            .expect_err("WorkerAgent must reject non-Coordinator role");
        assert!(matches!(worker_err, NetError::Unauthorized(_)));
    }
}

// ---------------------------------------------------------------------------
// R1: OpenAiApiServer HTTP/1.1 timeouts, header cap, and keep-alive limits
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r1_openai_server_times_out_slowloris_and_frees_connection_semaphore() {
    let dir = std::env::temp_dir().join(format!("speedia_s3a_r1_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let paths = RouterPaths::from_base_dir(&dir);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "R1 Coord").expect("id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let coord = Coordinator::new(
        id,
        peers,
        agents,
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );

    let api = OpenAiApiServer::bind(
        coord,
        OpenAiServerConfig {
            port: 0,
            require_agent_key: false,
            max_concurrent_connections: 1,
            header_read_timeout: Duration::from_millis(200),
            max_headers: 64,
            max_buf_size: 32 * 1024,
            keep_alive: false,
            ..OpenAiServerConfig::default()
        },
    )
    .await
    .expect("bind OpenAI server");
    let addr = api.local_addr();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    drop(api.spawn(shutdown_rx));

    // 1. Partial-header slowloris socket must time out and release the sole semaphore permit.
    let mut slow_partial = TcpStream::connect(addr)
        .await
        .expect("connect slow partial");
    slow_partial
        .write_all(b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        .await
        .expect("write partial headers");
    let mut buf = [0_u8; 16];
    let closed_partial = timeout(Duration::from_secs(1), slow_partial.read(&mut buf))
        .await
        .expect("slowloris partial header must time out within 1s");
    assert!(matches!(closed_partial, Ok(0) | Err(_)));
    drop(slow_partial);

    // 2. Zero-byte silent socket must also time out and release the permit.
    let mut slow_silent = TcpStream::connect(addr).await.expect("connect slow silent");
    let closed_silent = timeout(Duration::from_secs(1), slow_silent.read(&mut buf))
        .await
        .expect("silent socket must time out within 1s");
    assert!(matches!(closed_silent, Ok(0) | Err(_)));
    drop(slow_silent);

    // 3. Normal request succeeds immediately because conn_semaphore was released.
    let tcp = TcpStream::connect(addr).await.expect("connect normal");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("http handshake");
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::GET)
        .uri("/v1/models")
        .header(header::HOST, addr.to_string())
        .body(Full::new(Bytes::new()))
        .expect("build req");
    let resp = timeout(Duration::from_secs(1), sender.send_request(req))
        .await
        .expect("response timeout")
        .expect("send req");
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = resp.into_body().collect().await;
    conn_task.abort();

    // 4. Request exceeding max_headers (64) receives 431 and releases permit.
    let mut raw_too_many = format!("GET /v1/models HTTP/1.1\r\nHost: {addr}\r\n");
    for i in 0..70 {
        raw_too_many.push_str(&format!("X-Pad-{i}: v\r\n"));
    }
    raw_too_many.push_str("\r\n");
    let mut hdr_sock = TcpStream::connect(addr).await.expect("connect hdr sock");
    hdr_sock
        .write_all(raw_too_many.as_bytes())
        .await
        .expect("send oversized headers");
    let mut resp_buf = vec![0_u8; 512];
    let n = timeout(Duration::from_secs(1), hdr_sock.read(&mut resp_buf))
        .await
        .expect("read 431 timeout")
        .expect("read 431");
    let resp_text = String::from_utf8_lossy(&resp_buf[..n]);
    assert!(
        resp_text.contains("431"),
        "expected HTTP 431 for >64 headers, got: {resp_text}"
    );
    drop(hdr_sock);

    // Follow-up request still succeeds cleanly.
    let tcp2 = TcpStream::connect(addr).await.expect("connect normal 2");
    let (mut sender2, conn2) = http1::handshake(TokioIo::new(tcp2))
        .await
        .expect("http handshake 2");
    let conn_task2 = tokio::spawn(async move {
        let _ = conn2.await;
    });
    let req2 = Request::builder()
        .method(Method::GET)
        .uri("/v1/models")
        .header(header::HOST, addr.to_string())
        .body(Full::new(Bytes::new()))
        .expect("build req 2");
    let resp2 = timeout(Duration::from_secs(1), sender2.send_request(req2))
        .await
        .expect("response 2 timeout")
        .expect("send req 2");
    assert_eq!(resp2.status(), StatusCode::OK);
    let _ = resp2.into_body().collect().await;
    conn_task2.abort();

    let _ = shutdown_tx.send(true);
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// R4: Non-blocking WorkerAgent inventory probing & max_active_requests cap
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4_worker_responds_to_ping_and_cancel_under_200ms_during_slow_probe_and_caps_concurrency()
{
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 50,
        token_delay: Duration::from_millis(40),
        ..FakeLlamaConfig::default()
    })
    .await;
    let gate = Arc::new(Notify::new());
    llama.set_wait_gate(Some(Arc::clone(&gate)));

    // Mock slow Ollama port that accepts TCP and stalls for 1.5s.
    let slow_ollama = TcpListener::bind(loopback_ephemeral())
        .await
        .expect("bind slow ollama");
    let slow_ollama_port = slow_ollama.local_addr().expect("slow addr").port();
    let slow_task = tokio::spawn(async move {
        while let Ok((socket, _)) = slow_ollama.accept().await {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1_500)).await;
                drop(socket);
            });
        }
    });

    let w_node = TestNode::new("r4_worker", "Worker R4");
    let c_node = TestNode::new("r4_coord", "Coord R4");
    w_node
        .peers
        .upsert_active_peer(peer_record(&c_node.identity, PeerRole::Coordinator))
        .expect("trust coord");
    c_node
        .peers
        .upsert_active_peer(peer_record(&w_node.identity, PeerRole::Worker))
        .expect("trust worker");

    let srv = Arc::new(
        MtlsServer::bind(
            loopback_ephemeral(),
            Arc::clone(&w_node.identity),
            Arc::clone(&w_node.peers),
            PeerRole::Worker,
            test_mtls_config(),
        )
        .await
        .expect("bind worker mTLS"),
    );
    let addr = srv.local_addr();
    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&w_node.identity),
            WorkerConfig {
                llama_server_port: llama.port(),
                llama_port_explicit: true,
                ollama_port: slow_ollama_port,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                engine_probe_timeout: Duration::from_millis(1_200),
                inventory_refresh_interval: Duration::from_secs(30),
                max_active_requests: 2,
                ..WorkerConfig::default()
            },
        )
        .expect("worker agent"),
    );

    let srv_ref = Arc::clone(&srv);
    let w_ref = Arc::clone(&worker);
    tokio::spawn(async move {
        if let Ok(session) = srv_ref.accept_session().await {
            let _ = w_ref.serve_session(session).await;
        }
    });

    let mut coord = connect_mtls(
        addr,
        Arc::clone(&c_node.identity),
        Arc::clone(&c_node.peers),
        PeerRole::Coordinator,
        test_mtls_config(),
    )
    .await
    .expect("connect coord");

    // 1. Ping responds in < 200 ms even while the initial inventory probe is stalled on slow_ollama.
    let ping_start = Instant::now();
    coord
        .send_message(&WireMessage::Ping {
            seq: 10,
            sent_unix_ms: 1234,
        })
        .await
        .expect("send Ping during initial probe");
    loop {
        let msg = timeout(Duration::from_millis(200), coord.recv_message())
            .await
            .expect("Ping must respond within 200ms during slow probe")
            .expect("recv");
        if matches!(msg, WireMessage::Pong { seq: 10, .. }) {
            break;
        }
    }
    assert!(ping_start.elapsed() < Duration::from_millis(200));

    // Wait for initial inventory so llama model is cached.
    loop {
        let msg = timeout(Duration::from_secs(3), coord.recv_message())
            .await
            .expect("initial inventory timeout")
            .expect("recv inv");
        if let WireMessage::InventoryUpdate(inv) = msg
            && inv.models.iter().any(|m| m.id == "qwen3-8b")
        {
            break;
        }
    }

    // 2. Start 2 in-flight streaming requests (hitting max_active_requests = 2).
    for req_id in ["r4-req-1", "r4-req-2"] {
        coord
            .send_message(&WireMessage::InferenceRequest(InferenceRequest {
                request_id: req_id.to_owned(),
                engine: Some(EngineKind::LlamaCpp),
                model: "qwen3-8b".to_owned(),
                kind: InferenceKind::ChatCompletions,
                stream: true,
                body_json:
                    r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"hi"}]}"#
                        .to_owned(),
            }))
            .await
            .expect("send in-flight req");
    }

    let mut seen_chunks = 0_usize;
    while seen_chunks < 2 {
        match timeout(Duration::from_secs(3), coord.recv_message())
            .await
            .expect("chunk timeout")
            .expect("recv chunk")
        {
            WireMessage::InferenceChunk(_) => seen_chunks += 1,
            _ => continue,
        }
    }
    assert_eq!(worker.in_flight(), 2);

    // 3. 3rd concurrent request is immediately rejected with WorkerBusy (retryable: true).
    coord
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "r4-req-3-busy".to_owned(),
            engine: Some(EngineKind::LlamaCpp),
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: false,
            body_json: r#"{"model":"qwen3-8b","messages":[]}"#.to_owned(),
        }))
        .await
        .expect("send 3rd req");

    loop {
        match timeout(Duration::from_secs(2), coord.recv_message())
            .await
            .expect("WorkerBusy timeout")
            .expect("recv WorkerBusy")
        {
            WireMessage::Error(err) => {
                assert_eq!(err.code, WireErrorCode::WorkerBusy);
                assert_eq!(err.request_id.as_deref(), Some("r4-req-3-busy"));
                assert!(err.retryable);
                break;
            }
            _ => continue,
        }
    }

    // 4. Trigger a slow background probe via RequestInventory, then verify Ping and Cancel
    // both succeed in < 200 ms without stalling.
    coord
        .send_message(&WireMessage::RequestInventory)
        .await
        .expect("trigger slow probe");
    tokio::time::sleep(Duration::from_millis(20)).await;

    let ping2_start = Instant::now();
    coord
        .send_message(&WireMessage::Ping {
            seq: 11,
            sent_unix_ms: 5678,
        })
        .await
        .expect("send Ping during active probe");
    loop {
        let msg = timeout(Duration::from_millis(200), coord.recv_message())
            .await
            .expect("Ping 2 must respond within 200ms during active slow probe")
            .expect("recv");
        if matches!(msg, WireMessage::Pong { seq: 11, .. }) {
            break;
        }
    }
    assert!(ping2_start.elapsed() < Duration::from_millis(200));

    let cancel_start = Instant::now();
    coord
        .send_message(&WireMessage::Cancel(CancelRequest {
            request_id: "r4-req-1".to_owned(),
            reason: CancelReason::ClientDisconnected,
        }))
        .await
        .expect("send Cancel during active slow probe");
    timeout(Duration::from_millis(200), llama.wait_for_cancel())
        .await
        .expect("Cancel must reach fake_llama_server within 200ms during active slow probe");
    assert!(cancel_start.elapsed() < Duration::from_millis(200));

    // Release gate so r4-req-2 completes and frees slots, then verify a 4th request succeeds.
    llama.set_wait_gate(None);
    gate.notify_waiters();

    loop {
        match timeout(Duration::from_secs(3), coord.recv_message())
            .await
            .expect("drain req-2 timeout")
            .expect("recv drain")
        {
            WireMessage::InferenceEnd(end) if end.request_id == "r4-req-2" => break,
            _ => continue,
        }
    }
    // Wait briefly for in_flight guard drop to complete.
    timeout(Duration::from_secs(1), async {
        while worker.in_flight() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("in_flight must return to 0");

    coord
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "r4-req-4-ok".to_owned(),
            engine: Some(EngineKind::LlamaCpp),
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: false,
            body_json: r#"{"model":"qwen3-8b","stream":false,"messages":[]}"#.to_owned(),
        }))
        .await
        .expect("send 4th req");

    loop {
        match timeout(Duration::from_secs(3), coord.recv_message())
            .await
            .expect("req-4 timeout")
            .expect("recv req-4")
        {
            WireMessage::InferenceEnd(end) if end.request_id == "r4-req-4-ok" => {
                assert!(!end.cancelled);
                break;
            }
            _ => continue,
        }
    }

    slow_task.abort();
}

// ---------------------------------------------------------------------------
// R7: SAS rejection burns manual code & expired CLI token skips TCP connect
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r7_sas_rejection_burns_manual_code_and_expired_cli_token_skips_tcp() {
    let worker = TestNode::new("r7_worker", "Worker R7");
    let coord = TestNode::new("r7_coord", "Coord R7");
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    // 1. SAS rejection burns manual pairing window immediately.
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
        .expect("bind pairing"),
    );
    let addr = pair_server.local_addr();
    let opened = pair_server.open_window(addr).expect("open window");
    let manual_code = opened.manual_code.expose_formatted();

    let srv_ref = Arc::clone(&pair_server);
    let srv_task =
        tokio::spawn(async move { srv_ref.accept_one_attempt(|_| async { false }).await });
    let client_res = pair_join_manual(
        addr,
        &manual_code,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
        |_| async { true },
    )
    .await;
    let srv_res = srv_task.await.expect("join srv");
    assert!(matches!(client_res, Err(NetError::PairingSasRejected)));
    assert!(matches!(srv_res, Err(NetError::PairingSasRejected)));
    assert!(
        !pair_server.is_window_open(),
        "manual pairing window must be burned immediately on SAS rejection"
    );

    // Retrying the exact same manual code MUST fail with PairingWindowClosed.
    let srv_ref2 = Arc::clone(&pair_server);
    let srv_task2 =
        tokio::spawn(async move { srv_ref2.accept_one_attempt(|_| async { true }).await });
    let retry_err = pair_join_manual(
        addr,
        &manual_code,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock.clone(),
        test_pairing_config(),
        |_| async { true },
    )
    .await
    .expect_err("burned code must be rejected");
    let srv_retry_err = srv_task2
        .await
        .expect("join srv 2")
        .expect_err("server must reject burned code");
    assert!(matches!(retry_err, NetError::PairingWindowClosed));
    assert!(matches!(srv_retry_err, NetError::PairingWindowClosed));

    // 2. Expired CLI token fails locally BEFORE dialing TCP.
    let counting_listener = TcpListener::bind(loopback_ephemeral())
        .await
        .expect("bind counting listener");
    let counting_addr = counting_listener.local_addr().expect("counting addr");
    let accept_count = Arc::new(AtomicUsize::new(0));
    let count_ref = Arc::clone(&accept_count);
    let counter_task = tokio::spawn(async move {
        while let Ok((socket, _)) = counting_listener.accept().await {
            count_ref.fetch_add(1, Ordering::SeqCst);
            drop(socket);
        }
    });

    let opened_exp = pair_server
        .open_window(counting_addr)
        .expect("open window for expired token");
    let exp_token = opened_exp.cli_token.expose_token_str().to_owned();
    clock.advance_secs(PAIRING_WINDOW_TTL_SECS + 1);

    let exp_err = pair_join_cli_token(
        &exp_token,
        Arc::clone(&coord.identity),
        Arc::clone(&coord.peers),
        PeerRole::Coordinator,
        clock,
        test_pairing_config(),
    )
    .await
    .expect_err("expired CLI token must fail");
    assert!(matches!(exp_err, NetError::PairingWindowExpired));
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        accept_count.load(Ordering::SeqCst),
        0,
        "expired CLI token must fail locally without opening a TCP connection"
    );
    counter_task.abort();
}
