//! Stage 8 adversarial security, concurrency, failover, and boundary regression tests.
//!
//! Covers every audit category and remediation from `docs/audit/AUDITORIA_MVP_v0.1.0.md`:
//! 1. Private-LAN IP filtering (IPv4-mapped IPv6, multicast, link-local) on inbound/outbound
//!    mTLS, pairing, `doctor`, `bench-net`, and `LocalApiServer`.
//! 2. Fast Flow A SAS rejection (<500ms, burns pairing window immediately even when MITM stalls).
//! 3. Live inbound `MtlsServer` revocation (`mode = both` terminator) and on-disk external
//!    revocation reconciliation (`MtlsServer::reconcile_revocations_from_disk`).
//! 4. `OpenAiApiServer` & `LocalApiServer` DNS rebinding, duplicate headers, cross-site CSRF,
//!    unknown `Sec-Fetch-Site`, zero CORS, and fail-closed on BOTH corrupt stores.
//! 5. Stalled SSE client eviction on hot token rotation & serialized concurrent config mutations.
//! 6. Slow-consumer HoL isolation, concurrent client cancellations, repeated Worker crash/reconnect
//!    cycles, and leak-free `Coordinator` drop (`Arc::strong_count == 1`).
//! 7. Cancelled/failed `net_bench` releasing Worker `bench_in_progress` lock immediately.
//! 8. Engine HTTP 30x non-redirect enforcement & `> 128` model inventory truncation isolation.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use speedia_router_core::{AgentStore, NetBenchStore, PeerStore, RouterPaths, load_router_config};
use speedia_router_net::{
    Clock, Coordinator, CoordinatorConfig, CoordinatorExecution, HeartbeatConfig, LanPolicy,
    LocalApiConfig, LocalApiServer, ManualClock, MtlsConfig, MtlsServer, NetBenchConfig, NetError,
    NodeIdentity, OpenAiApiServer, OpenAiServerConfig, PairingConfig, PairingServer, WorkerAgent,
    WorkerConfig, connect_mtls, pair_join_cli_token, pair_join_manual, probe_peer_tcp,
    run_net_bench_to_addr,
};
use speedia_router_protocol::{
    MAX_MODELS_PER_INVENTORY, PairedPeerV1, PeerRole, PeerStatus, RouterConfigV1, WireMessage,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::time::{sleep, timeout};

static S8_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = S8_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("speedia_s8_{tag}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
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

async fn send_raw_http(addr: SocketAddr, raw_req: &str) -> String {
    let mut tcp = TcpStream::connect(addr).await.expect("connect raw http");
    tcp.write_all(raw_req.as_bytes()).await.expect("write raw");
    tcp.flush().await.expect("flush raw");
    let mut out = Vec::new();
    let _ = timeout(Duration::from_secs(3), tcp.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

async fn send_local_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    body: Option<&str>,
) -> (StatusCode, Bytes) {
    let tcp = TcpStream::connect(addr).await.expect("connect local api");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, addr.to_string())
        .header(header::AUTHORIZATION, bearer);
    let payload = match body {
        Some(s) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Bytes::from(s.to_owned())
        }
        None => Bytes::new(),
    };
    let req = builder.body(Full::new(payload)).expect("build req");
    let resp = sender.send_request(req).await.expect("send req");
    let status = resp.status();
    let collected = resp.into_body().collect().await.expect("read body");
    (status, collected.to_bytes())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage8_ipv4_mapped_ipv6_multicast_link_local_rejected_end_to_end() {
    let root = temp_dir("ip_filter");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "StrictNode").expect("id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(1_766_800_000_000));

    // 1. Inbound strict MtlsServer bound to 0.0.0.0:0 rejects loopback client before TLS.
    let strict_mtls = MtlsServer::bind(
        "0.0.0.0:0".parse().expect("bind"),
        Arc::clone(&id),
        Arc::clone(&peers),
        PeerRole::Worker,
        MtlsConfig {
            lan_policy: LanPolicy::strict_private_lan(),
            ..MtlsConfig::default()
        },
    )
    .await
    .expect("bind strict mtls");
    let mtls_port = strict_mtls.local_addr().port();
    let connect_task = tokio::spawn(async move {
        let _ = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, mtls_port))).await;
    });
    let accept_err = strict_mtls
        .accept_pending()
        .await
        .err()
        .expect("inbound loopback must be rejected");
    assert!(matches!(
        accept_err,
        NetError::DisallowedIp {
            direction: "inbound",
            ..
        }
    ));
    let _ = connect_task.await;

    // 2. Crafted CLI pairing tokens with WAN, loopback, and IPv4-mapped IPv6 are rejected before TCP.
    let fp = id.cert_sha256_hex();
    let secret_b64 = URL_SAFE_NO_PAD.encode([7_u8; 16]);
    for bad_addr in [
        "8.8.8.8:4668",
        "127.0.0.1:4668",
        "[::ffff:8.8.8.8]:4668",
        "[::ffff:127.0.0.1]:4668",
        "169.254.1.1:4668",
        "224.0.0.1:4668",
    ] {
        let payload = json!({
            "v": 1,
            "addr": bad_addr,
            "fp": fp,
            "s": secret_b64,
            "exp": 1_766_800_120_000_u64,
        });
        let tok = format!(
            "spdr-pair-v1:{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).expect("json"))
        );
        let err = pair_join_cli_token(
            &tok,
            Arc::clone(&id),
            Arc::clone(&peers),
            PeerRole::Coordinator,
            Arc::clone(&clock),
            PairingConfig {
                lan_policy: LanPolicy::strict_private_lan(),
                ..PairingConfig::default()
            },
        )
        .await
        .expect_err(&format!("must reject CLI token addr {bad_addr}"));
        assert!(matches!(err, NetError::DisallowedIp { .. }), "got {err:?}");
    }

    // 3. probe_peer_tcp and run_net_bench_to_addr reject IPv4-mapped IPv6 & link-local.
    for bad in ["[::ffff:8.8.8.8]:4668", "169.254.1.1:4668"] {
        let addr: SocketAddr = bad.parse().expect("addr");
        assert!(matches!(
            probe_peer_tcp(
                addr,
                LanPolicy::strict_private_lan(),
                Duration::from_secs(1)
            )
            .await,
            Err(NetError::DisallowedIp { .. })
        ));
        assert!(matches!(
            run_net_bench_to_addr(
                addr,
                Arc::clone(&id),
                Arc::clone(&peers),
                MtlsConfig::default(),
                &NetBenchConfig::default(),
            )
            .await,
            Err(NetError::DisallowedIp { .. })
        ));
    }

    // 4. LocalApiServer /api/v1/doctor & /api/v1/pairing/join enforce strict LanPolicy.
    let coord = Coordinator::new(
        Arc::clone(&id),
        Arc::clone(&peers),
        agents,
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );
    let (sd_tx, sd_rx) = watch::channel(false);
    let (local_srv, local_handle) = LocalApiServer::bind(
        coord,
        LocalApiConfig {
            port: 0,
            enable_mdns_discovery: false,
            pairing_config: PairingConfig {
                lan_policy: LanPolicy::strict_private_lan(),
                ..PairingConfig::default()
            },
            ..LocalApiConfig::default()
        },
        sd_rx.clone(),
    )
    .await
    .expect("bind local api");
    let local_addr = local_srv.local_addr();
    let local_task = local_srv.spawn(sd_rx);
    let bearer = format!("Bearer {}", local_handle.native_token().as_str());

    for bad_peer in [
        "[::ffff:8.8.8.8]:4668",
        "[::ffff:127.0.0.1]:4668",
        "127.0.0.1:4668",
        "169.254.1.1:4668",
        "224.0.0.1:4668",
        "[ff02::1]:4668",
    ] {
        let (st_doc, _) = send_local_http(
            local_addr,
            Method::POST,
            "/api/v1/doctor",
            &bearer,
            Some(&json!({ "peer": bad_peer }).to_string()),
        )
        .await;
        assert_eq!(st_doc, StatusCode::BAD_REQUEST, "doctor {bad_peer}");

        let (st_pair, _) = send_local_http(
            local_addr,
            Method::POST,
            "/api/v1/pairing/join",
            &bearer,
            Some(&json!({ "flow": "manual", "addr": bad_peer, "code": "K7P4-M9X2" }).to_string()),
        )
        .await;
        assert_eq!(st_pair, StatusCode::BAD_REQUEST, "pairing {bad_peer}");
    }

    let _ = sd_tx.send(true);
    let _ = local_task.await;
    let _ = fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage8_flow_a_sas_rejection_aborts_immediately_even_when_mitm_peer_stalls() {
    let w_root = temp_dir("sas_fast_w");
    let c_root = temp_dir("sas_fast_c");
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let c_paths = RouterPaths::from_base_dir(&c_root);
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let c_id = Arc::new(NodeIdentity::load_or_create(&c_paths, "Coord").expect("c id"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let c_peers = Arc::new(PeerStore::open(c_paths.paired_peers_path()).expect("c peers"));
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(1_766_800_000_000));

    let pair_cfg = PairingConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        // Intentionally long confirmation timeout: a stalled peer must NOT delay SAS rejection.
        confirmation_timeout: Duration::from_secs(30),
        ..PairingConfig::default()
    };
    let server = Arc::new(
        PairingServer::bind(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::clone(&w_id),
            Arc::clone(&w_peers),
            PeerRole::Worker,
            Arc::clone(&clock),
            pair_cfg.clone(),
        )
        .await
        .expect("bind pairing"),
    );
    let addr = server.local_addr();
    let opened = server.open_window(addr).expect("open window");
    let code = opened.manual_code.expose_formatted();

    let (stall_release_tx, stall_release_rx) = oneshot::channel::<()>();
    let srv_ref = Arc::clone(&server);
    let started = Instant::now();
    let server_task = tokio::spawn(async move {
        srv_ref
            .accept_one_attempt(|_ctx| async move { false })
            .await
    });

    // Client simulates a MITM that stalls after receiving AwaitingSasConfirmation without sending ManualConfirm.
    let client_task = tokio::spawn(async move {
        pair_join_manual(
            addr,
            &code,
            c_id,
            c_peers,
            PeerRole::Coordinator,
            clock,
            pair_cfg,
            move |_ctx| async move {
                let _ = stall_release_rx.await;
                true
            },
        )
        .await
    });

    let srv_res = timeout(Duration::from_secs(2), server_task)
        .await
        .expect("SAS rejection must short-circuit without waiting for 30s timeout")
        .expect("join server");
    assert!(matches!(srv_res, Err(NetError::PairingSasRejected)));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "elapsed={:?}",
        started.elapsed()
    );
    assert!(
        !server.is_window_open(),
        "pairing window must be burned immediately on SAS rejection"
    );

    let _ = stall_release_tx.send(());
    let _ = client_task.await;
    let _ = fs::remove_dir_all(&w_root);
    let _ = fs::remove_dir_all(&c_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage8_live_inbound_and_disk_reconciled_revocation_terminates_active_sessions() {
    let w_root = temp_dir("rev_w");
    let c_root = temp_dir("rev_c");
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let c_paths = RouterPaths::from_base_dir(&c_root);
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let c_id = Arc::new(NodeIdentity::load_or_create(&c_paths, "Coord").expect("c id"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let c_peers = Arc::new(PeerStore::open(c_paths.paired_peers_path()).expect("c peers"));
    let w_agents = Arc::new(AgentStore::open(w_paths.api_agents_path()).expect("w agents"));

    w_peers
        .upsert_active_peer(peer_record(&c_id, PeerRole::Coordinator))
        .expect("pair coord on worker");
    c_peers
        .upsert_active_peer(peer_record(&w_id, PeerRole::Worker))
        .expect("pair worker on coord");

    let mtls_cfg = MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        read_timeout: Duration::from_secs(5),
        write_timeout: Duration::from_secs(5),
        ..MtlsConfig::default()
    };

    // Part A: `mode = both` Coordinator attached to MtlsServer terminator kills inbound session on revoke_peer.
    let server = Arc::new(
        MtlsServer::bind(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::clone(&w_id),
            Arc::clone(&w_peers),
            PeerRole::Worker,
            mtls_cfg.clone(),
        )
        .await
        .expect("bind mtls"),
    );
    let addr = server.local_addr();
    let both_coord = Coordinator::new(
        Arc::clone(&w_id),
        Arc::clone(&w_peers),
        w_agents,
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );
    both_coord.attach_inbound_terminator(server.session_terminator());

    let srv_ref = Arc::clone(&server);
    let accept_task = tokio::spawn(async move {
        let mut sess = srv_ref.accept_session().await.expect("accept session");
        sess.recv_message().await
    });
    let client_sess = connect_mtls(
        addr,
        Arc::clone(&c_id),
        Arc::clone(&c_peers),
        PeerRole::Coordinator,
        mtls_cfg.clone(),
    )
    .await
    .expect("connect mtls");
    sleep(Duration::from_millis(50)).await;
    assert_eq!(server.active_sessions_for(c_id.node_id()), 1);

    both_coord
        .revoke_peer(c_id.node_id(), 1_766_800_050_000)
        .expect("revoke via both coordinator");
    let srv_recv = timeout(Duration::from_secs(2), accept_task)
        .await
        .expect("revoked inbound session must terminate immediately")
        .expect("join accept");
    assert!(matches!(srv_recv, Err(NetError::PeerRevoked { .. })));
    client_sess.shutdown().await;

    // Part B: External disk revocation (separate PeerStore handle, simulating headless CLI `peers revoke`).
    w_peers
        .upsert_active_peer(peer_record(&c_id, PeerRole::Coordinator))
        .expect("re-activate peer");
    let srv_ref2 = Arc::clone(&server);
    let accept_task2 = tokio::spawn(async move {
        let mut sess = srv_ref2.accept_session().await.expect("accept session 2");
        sess.recv_message().await
    });
    let client_sess2 = connect_mtls(
        addr,
        Arc::clone(&c_id),
        Arc::clone(&c_peers),
        PeerRole::Coordinator,
        mtls_cfg.clone(),
    )
    .await
    .expect("connect mtls 2");
    sleep(Duration::from_millis(50)).await;
    assert_eq!(server.active_sessions_for(c_id.node_id()), 1);

    // Simulate separate CLI process writing revocation directly to paired_peers.json.
    let external_store =
        PeerStore::open(w_paths.paired_peers_path()).expect("open external peer store");
    external_store
        .revoke_peer(c_id.node_id(), 1_766_800_060_000)
        .expect("external disk revoke");

    let closed = server.reconcile_revocations_from_disk();
    assert_eq!(closed, 1);
    let srv_recv2 = timeout(Duration::from_secs(2), accept_task2)
        .await
        .expect("disk-reconciled revocation must close inbound session")
        .expect("join accept 2");
    assert!(matches!(srv_recv2, Err(NetError::PeerRevoked { .. })));
    client_sess2.shutdown().await;

    // Subsequent reconnect must fail immediately.
    let reconnect_res = tokio::join!(
        async {
            if let Ok(pending) = server.accept_pending().await {
                let _ = pending.complete_handshake().await;
            }
        },
        connect_mtls(addr, c_id, c_peers, PeerRole::Coordinator, mtls_cfg)
    );
    assert!(reconnect_res.1.is_err());

    let _ = fs::remove_dir_all(&w_root);
    let _ = fs::remove_dir_all(&c_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage8_openai_and_local_api_dns_rebinding_csrf_duplicate_headers_and_fail_closed() {
    let root = temp_dir("api_hardening");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "HardenedNode").expect("id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(1_766_800_000_000));
    let coord = Coordinator::new(
        Arc::clone(&id),
        Arc::clone(&peers),
        Arc::clone(&agents),
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );

    let (sd_tx, sd_rx) = watch::channel(false);
    let openai_srv = OpenAiApiServer::bind(
        Arc::clone(&coord),
        OpenAiServerConfig {
            port: 0,
            require_agent_key: false,
            ..OpenAiServerConfig::default()
        },
    )
    .await
    .expect("bind openai");
    let openai_addr = openai_srv.local_addr();
    let openai_task = openai_srv.spawn(sd_rx.clone());

    // OpenAI API: valid request works and includes security headers + zero CORS.
    let ok_resp = send_raw_http(
        openai_addr,
        &format!("GET /v1/models HTTP/1.1\r\nHost: {openai_addr}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(ok_resp.starts_with("HTTP/1.1 200 OK"), "{ok_resp}");
    assert!(
        ok_resp
            .to_ascii_lowercase()
            .contains("x-frame-options: deny")
    );
    assert!(
        ok_resp
            .to_ascii_lowercase()
            .contains("content-security-policy: default-src 'none'; frame-ancestors 'none'")
    );
    assert!(
        !ok_resp
            .to_ascii_lowercase()
            .contains("access-control-allow-")
    );

    // OpenAI API: rejects wrong port, port 0, duplicate Host, Origin, and cross-site Sec-Fetch-Site.
    let wrong_port = openai_addr.port().wrapping_add(1).max(1);
    for (label, raw) in [
        (
            "wrong port",
            format!(
                "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{wrong_port}\r\nConnection: close\r\n\r\n"
            ),
        ),
        (
            "port zero",
            "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:0\r\nConnection: close\r\n\r\n".to_owned(),
        ),
        (
            "duplicate host",
            format!(
                "GET /v1/models HTTP/1.1\r\nHost: {openai_addr}\r\nHost: evil.example\r\nConnection: close\r\n\r\n"
            ),
        ),
        (
            "cross-origin simple POST",
            format!(
                "POST /v1/chat/completions HTTP/1.1\r\nHost: {openai_addr}\r\nOrigin: https://evil.example\r\nSec-Fetch-Site: cross-site\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            ),
        ),
    ] {
        let resp = send_raw_http(openai_addr, &raw).await;
        assert!(
            resp.starts_with("HTTP/1.1 403 ") || resp.starts_with("HTTP/1.1 400 "),
            "expected 403/400 for {label}, got: {resp}"
        );
    }

    // LocalApiServer: duplicate headers, unknown Sec-Fetch-Site allowlist, cross-site bootstrap non-burn.
    let (local_srv, local_handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            clock: Arc::clone(&clock),
            enable_mdns_discovery: false,
            ..LocalApiConfig::default()
        },
        sd_rx.clone(),
    )
    .await
    .expect("bind local api");
    let local_addr = local_srv.local_addr();
    let local_task = local_srv.spawn(sd_rx.clone());
    let boot_tok = local_handle.bootstrap_token().as_str().to_owned();

    // Cross-site GET /?t=<boot_tok> must be rejected 403 WITHOUT consuming boot_tok.
    let xs_boot = send_raw_http(
        local_addr,
        &format!(
            "GET /?t={boot_tok} HTTP/1.1\r\nHost: {local_addr}\r\nSec-Fetch-Site: cross-site\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(xs_boot.starts_with("HTTP/1.1 403 "), "{xs_boot}");

    // Unknown/malformed Sec-Fetch-Site rejected by allowlist.
    let weird_sfs = send_raw_http(
        local_addr,
        &format!(
            "GET /?t={boot_tok} HTTP/1.1\r\nHost: {local_addr}\r\nSec-Fetch-Site: same-origin, cross-site\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(weird_sfs.starts_with("HTTP/1.1 403 "), "{weird_sfs}");

    // Duplicate Host rejected.
    let dup_host = send_raw_http(
        local_addr,
        &format!(
            "GET /?t={boot_tok} HTTP/1.1\r\nHost: {local_addr}\r\nHost: {local_addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(
        dup_host.starts_with("HTTP/1.1 403 ") || dup_host.starts_with("HTTP/1.1 400 "),
        "{dup_host}"
    );

    // Legitimate bootstrap exchange STILL succeeds because earlier 403s did not burn it.
    let ok_boot = send_raw_http(
        local_addr,
        &format!(
            "GET /?foo&t={boot_tok} HTTP/1.1\r\nHost: {local_addr}\r\nSec-Fetch-Site: none\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(ok_boot.starts_with("HTTP/1.1 302 "), "{ok_boot}");

    // Forged cookies on GET / count toward 5-attempt lockout (L4).
    for _ in 0..5 {
        let _ = send_raw_http(
            local_addr,
            &format!(
                "GET / HTTP/1.1\r\nHost: {local_addr}\r\nCookie: speedia_router_sid=forged0000\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
    }
    let locked = send_raw_http(
        local_addr,
        &format!(
            "GET /api/v1/status HTTP/1.1\r\nHost: {local_addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            local_handle.native_token().as_str()
        ),
    )
    .await;
    assert!(locked.starts_with("HTTP/1.1 429 "), "{locked}");

    // Fail-closed LocalApiServer with BOTH corrupt paired_peers.json and corrupt api_agents.json.
    let fc_root = temp_dir("fail_closed_api");
    let fc_paths = RouterPaths::from_base_dir(&fc_root);
    let fc_id = Arc::new(NodeIdentity::load_or_create(&fc_paths, "FailClosed").expect("id"));
    fs::write(fc_paths.paired_peers_path(), b"{corrupt peers").expect("write corrupt peers");
    fs::write(fc_paths.api_agents_path(), b"{corrupt agents").expect("write corrupt agents");
    let (fc_peers, peers_err) = PeerStore::open_or_lock_fail_closed(fc_paths.paired_peers_path());
    let (fc_agents, agents_err) = AgentStore::open_or_lock_fail_closed(fc_paths.api_agents_path());
    assert!(peers_err.is_some());
    assert!(agents_err.is_some());

    let fc_coord = Coordinator::new(
        fc_id,
        Arc::new(fc_peers),
        Arc::new(fc_agents),
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );
    let (fc_srv, fc_handle) = LocalApiServer::bind(
        fc_coord,
        LocalApiConfig {
            port: 0,
            enable_mdns_discovery: false,
            ..LocalApiConfig::default()
        },
        sd_rx.clone(),
    )
    .await
    .expect("bind fail-closed local api");
    let fc_addr = fc_srv.local_addr();
    let fc_task = fc_srv.spawn(sd_rx);
    let fc_bearer = format!("Bearer {}", fc_handle.native_token().as_str());

    let (st_status, body_status) =
        send_local_http(fc_addr, Method::GET, "/api/v1/status", &fc_bearer, None).await;
    assert_eq!(st_status, StatusCode::OK);
    let status_json: Value = serde_json::from_slice(&body_status).expect("status json");
    assert_eq!(status_json["peers_fail_closed"], Value::Bool(true));
    assert_eq!(status_json["agents_fail_closed"], Value::Bool(true));

    let (st_agents, body_agents) =
        send_local_http(fc_addr, Method::GET, "/api/v1/agents", &fc_bearer, None).await;
    assert_eq!(st_agents, StatusCode::SERVICE_UNAVAILABLE);
    let agents_err_text = String::from_utf8_lossy(&body_agents);
    assert!(!agents_err_text.contains(&fc_root.display().to_string()));

    let (st_revoke, body_revoke) = send_local_http(
        fc_addr,
        Method::POST,
        "/api/v1/nodes/aaaa111122223333/revoke",
        &fc_bearer,
        None,
    )
    .await;
    assert_eq!(st_revoke, StatusCode::SERVICE_UNAVAILABLE);
    let revoke_err_text = String::from_utf8_lossy(&body_revoke);
    assert!(!revoke_err_text.contains(&fc_root.display().to_string()));

    let _ = sd_tx.send(true);
    let _ = openai_task.await;
    let _ = local_task.await;
    let _ = fc_task.await;
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&fc_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage8_stalled_sse_evicts_on_rotation_and_concurrent_config_updates_stay_consistent() {
    let root = temp_dir("sse_and_cfg");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "RaceCoord").expect("id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let coord = Coordinator::new(
        id,
        peers,
        agents,
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );

    let (sd_tx, sd_rx) = watch::channel(false);
    let (srv, handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            router_config_path: Some(paths.router_config_path()),
            enable_mdns_discovery: false,
            ..LocalApiConfig::default()
        },
        sd_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = srv.local_addr();
    let srv_task = srv.spawn(sd_rx);
    let bearer = format!("Bearer {}", handle.native_token().as_str());

    // 1. Open SSE stream and STOP reading TCP while flooding >100 events + rotating tokens.
    let mut stalled_tcp = TcpStream::connect(addr).await.expect("connect sse");
    stalled_tcp
        .write_all(
            format!(
                "GET /api/v1/events HTTP/1.1\r\nHost: {addr}\r\nAuthorization: {bearer}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("send sse req");
    sleep(Duration::from_millis(80)).await;
    assert_eq!(handle.active_sse_clients(), 1);

    for i in 0..120 {
        handle.emit_event("nodes_changed", json!({ "seq": i }));
    }
    let (_, new_native) = handle.rotate_tokens().expect("rotate tokens");
    let new_bearer = format!("Bearer {}", new_native.as_str());

    // Reading the socket should reach EOF cleanly once the server closes the evicted stream.
    let mut drain = Vec::new();
    let _ = timeout(Duration::from_secs(2), stalled_tcp.read_to_end(&mut drain)).await;
    drop(stalled_tcp);
    sleep(Duration::from_millis(80)).await;
    assert_eq!(handle.active_sse_clients(), 0);

    // 2. Concurrent config writes must serialize cleanly with identical RAM and disk state.
    let b1 = new_bearer.clone();
    let b2 = new_bearer.clone();
    let b3 = new_bearer.clone();
    let (r1, r2, r3) = tokio::join!(
        send_local_http(
            addr,
            Method::POST,
            "/api/v1/config/preset",
            &b1,
            Some(r#"{"preset":"fastest","preferred_node_id":null}"#),
        ),
        send_local_http(
            addr,
            Method::POST,
            "/api/v1/config/advanced-mode",
            &b2,
            Some(r#"{"advanced_mode":true}"#),
        ),
        send_local_http(
            addr,
            Method::POST,
            "/api/v1/config/network",
            &b3,
            Some(
                r#"{"max_in_flight_per_worker":2,"max_queue_depth":16,"preferred_lan_interface":null,"mdns_enabled":false,"hourly_net_bench":false}"#
            ),
        ),
    );
    assert_eq!(r1.0, StatusCode::OK);
    assert_eq!(r2.0, StatusCode::OK);
    assert_eq!(r3.0, StatusCode::OK);

    let ram_cfg = coord.router_config();
    let (disk_cfg, _) = load_router_config(&paths.router_config_path()).expect("load disk cfg");
    assert_eq!(ram_cfg, disk_cfg);
    assert_eq!(
        ram_cfg.preset,
        speedia_router_protocol::RoutingPreset::Fastest
    );
    assert!(ram_cfg.advanced_mode);
    assert_eq!(ram_cfg.max_in_flight_per_worker, 2);
    assert_eq!(ram_cfg.max_queue_depth, 16);

    let _ = sd_tx.send(true);
    let _ = srv_task.await;
    let _ = fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stage8_concurrent_cancel_slow_client_isolation_reconnects_and_cancelled_bench_recovery() {
    let fake_llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen2.5-7b".to_owned(),
        stream_tokens: 25,
        token_delay: Duration::from_millis(20),
        ..FakeLlamaConfig::default()
    })
    .await;

    let c_root = temp_dir("conc_c");
    let w_root = temp_dir("conc_w");
    let c_paths = RouterPaths::from_base_dir(&c_root);
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let c_id = Arc::new(NodeIdentity::load_or_create(&c_paths, "Coord").expect("c id"));
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let c_peers = Arc::new(PeerStore::open(c_paths.paired_peers_path()).expect("c peers"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let c_agents = Arc::new(AgentStore::open(c_paths.api_agents_path()).expect("c agents"));
    c_peers
        .upsert_active_peer(peer_record(&w_id, PeerRole::Worker))
        .expect("pair w");
    w_peers
        .upsert_active_peer(peer_record(&c_id, PeerRole::Coordinator))
        .expect("pair c");

    let router_cfg = RouterConfigV1 {
        max_in_flight_per_worker: 4,
        max_queue_depth: 8,
        ..RouterConfigV1::default()
    };

    let mtls_cfg = MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        read_timeout: Duration::from_secs(5),
        write_timeout: Duration::from_secs(5),
        ..MtlsConfig::default()
    };

    let coord = Coordinator::new(
        Arc::clone(&c_id),
        Arc::clone(&c_peers),
        c_agents,
        router_cfg,
        CoordinatorConfig {
            mtls_config: mtls_cfg.clone(),
            heartbeat: HeartbeatConfig {
                enabled: true,
                interval: Duration::from_millis(120),
                timeout: Duration::from_millis(400),
                max_missed: 3,
            },
            stream_chunk_timeout: Duration::from_millis(500),
            ..CoordinatorConfig::default()
        },
    );

    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&w_id),
            WorkerConfig {
                llama_server_port: fake_llama.port(),
                llama_port_explicit: true,
                ollama_port: 59994,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                max_active_requests: 8,
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    let server = Arc::new(
        MtlsServer::bind(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::clone(&w_id),
            Arc::clone(&w_peers),
            PeerRole::Worker,
            mtls_cfg.clone(),
        )
        .await
        .expect("bind worker mtls"),
    );
    let w_addr = server.local_addr();

    let (srv_stop_tx, mut srv_stop_rx) = watch::channel(false);
    let srv_ref = Arc::clone(&server);
    let w_ref = Arc::clone(&worker);
    let accept_loop = tokio::spawn(async move {
        let mut active_sessions = Vec::new();
        loop {
            tokio::select! {
                _ = srv_stop_rx.changed() => break,
                res = srv_ref.accept_pending() => {
                    if let Ok(pending) = res {
                        let w = Arc::clone(&w_ref);
                        active_sessions.push(tokio::spawn(async move {
                            if let Ok(sess) = pending.complete_handshake().await {
                                let _ = w.serve_session(sess).await;
                            }
                        }));
                    }
                }
            }
        }
        for h in active_sessions {
            h.abort();
        }
    });

    coord
        .connect_remote_worker(w_addr)
        .await
        .expect("connect worker");
    sleep(Duration::from_millis(120)).await;

    // 1. Concurrent streams: 2 cancel abruptly mid-stream, 1 stalls without reading (H1), 1 completes cleanly.
    let chat_req = || {
        json!({
            "model": "qwen2.5-7b",
            "stream": true,
            "messages": [{"role": "user", "content": "count tokens"}]
        })
    };

    let exec_stalled = coord
        .execute_chat(chat_req(), None)
        .await
        .expect("start stalled stream");
    let exec_cancel_1 = coord
        .execute_chat(chat_req(), None)
        .await
        .expect("start cancel 1");
    let exec_cancel_2 = coord
        .execute_chat(chat_req(), None)
        .await
        .expect("start cancel 2");
    let exec_healthy = coord
        .execute_chat(chat_req(), None)
        .await
        .expect("start healthy");

    // Cancel two streams abruptly after 1 chunk.
    for exec in [exec_cancel_1, exec_cancel_2] {
        if let CoordinatorExecution::Stream {
            mut rx, cancel_tx, ..
        } = exec
        {
            let _ = rx.recv().await;
            let _ = cancel_tx.send(true);
            drop(rx);
        }
    }

    // Healthy stream completes cleanly even while `exec_stalled` is held without reading.
    let mut healthy_chunks = 0_usize;
    if let CoordinatorExecution::Stream { mut rx, .. } = exec_healthy {
        while let Some(chunk) = timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("healthy stream must not stall")
        {
            if !chunk.is_empty() {
                healthy_chunks += 1;
            }
        }
    }
    assert!(healthy_chunks >= 5, "healthy stream must finish cleanly");

    // Wait past stream_chunk_timeout so stalled stream's permit is reclaimed cleanly (H1).
    sleep(Duration::from_millis(700)).await;
    drop(exec_stalled);
    sleep(Duration::from_millis(150)).await;
    assert_eq!(coord.status_snapshot().workers[0].in_flight, 0);

    // 2. Cancelled net_bench must release Worker's bench_in_progress immediately (H2).
    let (bench_store, _) = NetBenchStore::open(c_paths.net_bench_history_path()).expect("store");
    {
        let bench_cfg = NetBenchConfig {
            probes: 50,
            bulk_duration: Duration::from_secs(5),
            ..NetBenchConfig::default()
        };
        let bench_fut = coord.bench_remote_worker(w_id.node_id(), &bench_cfg, Some(&bench_store));
        // Abort the benchmark future mid-flight after 80ms.
        let _ = timeout(Duration::from_millis(80), bench_fut).await;
    }
    sleep(Duration::from_millis(100)).await;
    assert!(
        !worker.is_bench_active(),
        "cancelled net_bench must clear worker bench_in_progress lock"
    );
    let post_bench_chat = coord
        .execute_chat(
            json!({
                "model": "qwen2.5-7b",
                "stream": false,
                "messages": [{"role": "user", "content": "after cancelled bench"}]
            }),
            None,
        )
        .await
        .expect("inference immediately after cancelled net_bench must succeed");
    assert!(matches!(
        post_bench_chat,
        CoordinatorExecution::Buffered { status: 200, .. }
    ));

    // 3. Repeated Worker disconnect/reconnect cycles (3x) + leak-free Coordinator drop (H3).
    for cycle in 0..3 {
        // Trigger disconnect by temporarily closing the active worker session via reconnect replacement.
        coord
            .connect_remote_worker(w_addr)
            .await
            .unwrap_or_else(|e| panic!("reconnect cycle {cycle} failed: {e}"));
        sleep(Duration::from_millis(80)).await;
        let res = coord
            .execute_chat(
                json!({
                    "model": "qwen2.5-7b",
                    "stream": false,
                    "messages": [{"role": "user", "content": format!("cycle {cycle}")}]
                }),
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("chat on cycle {cycle} failed: {e}"));
        assert!(matches!(
            res,
            CoordinatorExecution::Buffered { status: 200, .. }
        ));
    }
    assert_eq!(coord.status_snapshot().workers.len(), 1);
    assert_eq!(coord.status_snapshot().workers[0].in_flight, 0);

    // Verify no Arc<Coordinator> reference cycle remains (H3).
    let weak_coord = Arc::downgrade(&coord);
    assert_eq!(
        Arc::strong_count(&coord),
        1,
        "reader/writer/heartbeat tasks must hold Weak<Coordinator> only"
    );
    drop(coord);
    sleep(Duration::from_millis(80)).await;
    assert!(
        weak_coord.upgrade().is_none(),
        "Coordinator must drop cleanly with zero Arc cycles"
    );

    let _ = srv_stop_tx.send(true);
    let _ = accept_loop.await;
    drop(fake_llama);
    let _ = fs::remove_dir_all(&c_root);
    let _ = fs::remove_dir_all(&w_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage8_engine_30x_redirect_never_followed_and_over_128_models_truncated_cleanly() {
    // 1. Canary listener that must receive ZERO connections when mock engine returns 302 Location.
    let canary = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind canary");
    let canary_port = canary.local_addr().expect("canary addr").port();
    let canary_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&canary_hits);
    let canary_task = tokio::spawn(async move {
        while let Ok((_sock, _)) = canary.accept().await {
            hits_clone.fetch_add(1, Ordering::SeqCst);
        }
    });

    // Mock loopback engine returning 302 Found -> canary on every route.
    let redir_listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind redir mock");
    let redir_port = redir_listener.local_addr().expect("redir addr").port();
    let redir_task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = redir_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0_u8; 2048];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{canary_port}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    // Mock loopback Ollama returning 140 models (> MAX_MODELS_PER_INVENTORY = 128).
    let big_ollama = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind big ollama");
    let ollama_port = big_ollama.local_addr().expect("ollama addr").port();
    let ollama_task = tokio::spawn(async move {
        let models: Vec<Value> = (0..140)
            .map(|i| json!({ "name": format!("model-{i:03}:latest") }))
            .collect();
        let tags_body = json!({ "models": models }).to_string();
        let ps_body = json!({ "models": [{ "name": "model-139:latest" }] }).to_string();
        while let Ok((mut sock, _)) = big_ollama.accept().await {
            let tags = tags_body.clone();
            let ps = ps_body.clone();
            tokio::spawn(async move {
                let mut buf = [0_u8; 2048];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /api/tags") {
                    tags
                } else if req.starts_with("GET /api/ps") {
                    ps
                } else {
                    r#"{"capabilities":["completion"]}"#.to_owned()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let root = temp_dir("redir_and_140");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "BigWorker").expect("id"));
    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&id),
            WorkerConfig {
                llama_server_port: redir_port,
                llama_port_explicit: true,
                ollama_port,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    let inv = worker.probe_inventory().await;
    assert_eq!(
        inv.models.len(),
        MAX_MODELS_PER_INVENTORY,
        "inventory must truncate cleanly to protocol limit"
    );
    assert!(
        inv.models
            .iter()
            .any(|m| m.id == "model-139:latest" && m.loaded),
        "actively loaded models must be preserved before truncation"
    );
    // Validate that the truncated InventoryUpdate serializes cleanly within protocol limits.
    let wire_inv = WireMessage::InventoryUpdate(inv);
    assert!(wire_inv.to_bounded_json().is_ok());

    sleep(Duration::from_millis(50)).await;
    assert_eq!(
        canary_hits.load(Ordering::SeqCst),
        0,
        "loopback engine client must NEVER follow HTTP 30x redirects"
    );

    canary_task.abort();
    redir_task.abort();
    ollama_task.abort();
    let _ = fs::remove_dir_all(&root);
}
