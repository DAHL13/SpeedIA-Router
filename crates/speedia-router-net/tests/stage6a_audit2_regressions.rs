//! Deterministic Stage 6A (Audit 2 remediation) integration regression tests.
//!
//! Covers:
//! - `C1`: per-route timeout budgets allow `POST /api/v1/pairing/confirm` and
//!   `POST /api/v1/bench-net/run` to exceed a short `write_timeout` (`200 ms`) while slow
//!   standard routes (`POST /api/v1/doctor`) still receive `408 Request Timeout`.
//! - `C2`: strict mutual exclusion between active LAN benchmarks and inference requests both on
//!   `Coordinator` (queuing concurrent chat requests until `BenchGuard::drop` wakes them) and on
//!   `WorkerAgent` (direct `WorkerBusy` rejection over mTLS while a bench session is active).
//! - `C3`: disk-first `persist_router_config_if_set` returns `409 Conflict` on D18 newer-schema
//!   `router_config.json` without mutating `Coordinator::router_config()` in RAM or touching disk.
//! - `R1`: secondary `busy_semaphore` bounds `503` saturation tasks and immediately drops excess
//!   TCP sockets without holding a `2 s` HTTP task.
//! - `R4`: `POST /api/v1/pairing/start` reflects live `mdns_enabled` changes unless
//!   `force_disable_mdns` (`--no-mdns`) is set, and `POST /api/v1/config/network` reports
//!   `restart_required` accurately.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use speedia_router_core::{AgentStore, NetBenchStore, PeerStore, RouterPaths};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, CoordinatorExecution, HeartbeatConfig, LanPolicy,
    LocalApiConfig, LocalApiServer, ManualClock, MtlsConfig, MtlsServer, NetBenchConfig,
    NodeIdentity, PairingConfig, PairingServer, WorkerAgent, WorkerConfig, connect_mtls,
};
use speedia_router_protocol::{
    InferenceKind, InferenceRequest, NetBenchFinish, NetBenchStart, PairedPeerV1, PeerRole,
    PeerStatus, RouterConfigV1, WaitingReason, WireErrorCode, WireMessage,
};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

static S6A_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = S6A_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("speedia_s6a_{tag}_{}_{seq}", std::process::id()));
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

async fn send_http(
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

async fn setup_coord(
    tag: &str,
    cfg: RouterConfigV1,
) -> (
    PathBuf,
    RouterPaths,
    Arc<NodeIdentity>,
    Arc<PeerStore>,
    Arc<Coordinator>,
    Arc<NetBenchStore>,
    Arc<ManualClock>,
) {
    let root = temp_dir(tag);
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "Coord").expect("coord id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let (bench_store, _) = NetBenchStore::open(paths.net_bench_history_path()).expect("bench");
    let bench_store = Arc::new(bench_store);
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));
    let coord = Coordinator::new(
        Arc::clone(&id),
        Arc::clone(&peers),
        agents,
        cfg,
        CoordinatorConfig {
            mtls_config: MtlsConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                read_timeout: Duration::from_secs(10),
                write_timeout: Duration::from_secs(10),
                ..MtlsConfig::default()
            },
            heartbeat: HeartbeatConfig {
                enabled: false,
                ..HeartbeatConfig::default()
            },
            ..CoordinatorConfig::default()
        },
    );
    (root, paths, id, peers, coord, bench_store, clock)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_route_timeouts_allow_long_pairing_confirm_and_bench_while_timing_out_slow_normal_route()
{
    // Silent TCP listener pretending to be llama-server so POST /api/v1/doctor stalls past 200ms.
    let silent_llama = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind silent listener");
    let silent_port = silent_llama.local_addr().expect("silent addr").port();
    let silent_task = tokio::spawn(async move {
        let mut sockets = Vec::new();
        while let Ok((sock, _)) = silent_llama.accept().await {
            sockets.push(sock);
        }
    });

    let mut cfg = RouterConfigV1::default();
    cfg.local_engines.llama_server_port = silent_port;
    cfg.local_engines.ollama_port = silent_port;

    let (c_root, _c_paths, _c_id, _c_peers, coord, bench_store, clock) =
        setup_coord("c1_c", cfg).await;
    let w_root = temp_dir("c1_w");
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&w_id),
            WorkerConfig {
                llama_server_port: 59991,
                llama_port_explicit: true,
                ollama_port: 59992,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                engine_probe_timeout: Duration::from_millis(500),
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (api_server, handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            write_timeout: Duration::from_millis(200),
            bench_store: Some(bench_store),
            enable_mdns_discovery: false,
            pairing_config: PairingConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..PairingConfig::default()
            },
            net_bench_config: NetBenchConfig {
                probes: 3,
                bulk_duration: Duration::from_millis(350),
                chunk_raw_bytes: 32_000,
                ..NetBenchConfig::default()
            },
            clock: clock.clone(),
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let api_addr = api_server.local_addr();
    let api_task = api_server.spawn(shutdown_rx);
    let bearer = format!("Bearer {}", handle.native_token().as_str());

    // 1. Slow normal route (POST /api/v1/doctor against silent port) MUST time out with 408.
    let (doc_status, doc_body) = send_http(
        api_addr,
        Method::POST,
        "/api/v1/doctor",
        &bearer,
        Some("{}"),
    )
    .await;
    assert_eq!(doc_status, StatusCode::REQUEST_TIMEOUT);
    let doc_json: Value = serde_json::from_slice(&doc_body).expect("doc timeout json");
    assert_eq!(doc_json["error"]["code"], "request_timeout");

    // 2. POST /api/v1/pairing/confirm taking > 350ms MUST succeed (not cut at 200ms).
    let pair_srv = PairingServer::bind(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        Arc::clone(&w_id),
        Arc::clone(&w_peers),
        PeerRole::Worker,
        clock,
        PairingConfig {
            lan_policy: LanPolicy::with_loopback_for_tests(),
            ..PairingConfig::default()
        },
    )
    .await
    .expect("bind pair srv");
    let pair_addr = pair_srv.local_addr();
    let opened = pair_srv.open_window(pair_addr).expect("open window");
    let code = opened.manual_code.expose_formatted();
    let pair_accept = tokio::spawn(async move {
        pair_srv
            .accept_one_attempt(|_ctx| async {
                sleep(Duration::from_millis(350)).await;
                true
            })
            .await
    });

    let join_body = json!({
        "flow": "manual",
        "addr": pair_addr.to_string(),
        "code": code,
    })
    .to_string();
    let (join_status, join_bytes) = send_http(
        api_addr,
        Method::POST,
        "/api/v1/pairing/join",
        &bearer,
        Some(&join_body),
    )
    .await;
    assert_eq!(join_status, StatusCode::OK);
    let join_json: Value = serde_json::from_slice(&join_bytes).expect("join json");
    let sess_id = join_json["pairing_session_id"].as_str().expect("sess id");

    let confirm_body = json!({
        "pairing_session_id": sess_id,
        "approved": true,
    })
    .to_string();
    let (conf_status, _) = send_http(
        api_addr,
        Method::POST,
        "/api/v1/pairing/confirm",
        &bearer,
        Some(&confirm_body),
    )
    .await;
    assert_eq!(conf_status, StatusCode::OK);
    let _ = pair_accept.await.expect("pair task").expect("paired");

    // 3. POST /api/v1/bench-net/run taking > 350ms MUST succeed (not cut at 200ms).
    let mtls_srv = MtlsServer::bind(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        Arc::clone(&w_id),
        w_peers,
        PeerRole::Worker,
        MtlsConfig {
            lan_policy: LanPolicy::with_loopback_for_tests(),
            ..MtlsConfig::default()
        },
    )
    .await
    .expect("bind mtls");
    let mtls_addr = mtls_srv.local_addr();
    let w_task = tokio::spawn({
        let w = Arc::clone(&worker);
        async move {
            let pending = mtls_srv.accept_pending().await.expect("accept pending");
            let sess = pending.complete_handshake().await.expect("hs");
            let _ = w.serve_session(sess).await;
        }
    });
    coord
        .connect_remote_worker(mtls_addr)
        .await
        .expect("connect worker");

    let bench_started = Instant::now();
    let (bench_status, bench_bytes) = send_http(
        api_addr,
        Method::POST,
        "/api/v1/bench-net/run",
        &bearer,
        Some("{}"),
    )
    .await;
    assert_eq!(bench_status, StatusCode::OK);
    assert!(
        bench_started.elapsed() >= Duration::from_millis(300),
        "bench must have exceeded the 200ms standard write_timeout"
    );
    let bench_json: Value = serde_json::from_slice(&bench_bytes).expect("bench json");
    assert_eq!(bench_json["results"].as_array().expect("results").len(), 1);

    let _ = shutdown_tx.send(true);
    let _ = timeout(Duration::from_secs(2), api_task).await;
    w_task.abort();
    silent_task.abort();
    let _ = fs::remove_dir_all(&c_root);
    let _ = fs::remove_dir_all(&w_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c2_net_bench_and_inference_enforce_strict_mutual_exclusion() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 2,
        ..FakeLlamaConfig::default()
    })
    .await;

    let (c_root, _c_paths, c_id, c_peers, coord, bench_store, _clock) =
        setup_coord("c2_c", RouterConfigV1::default()).await;
    let w_root = temp_dir("c2_w");
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    w_peers
        .upsert_active_peer(peer_record(&c_id, PeerRole::Coordinator))
        .expect("worker trusts coord");
    c_peers
        .upsert_active_peer(peer_record(&w_id, PeerRole::Worker))
        .expect("coord trusts worker");

    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&w_id),
            WorkerConfig {
                llama_server_port: llama.port(),
                llama_port_explicit: true,
                ollama_port: 59994,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                inventory_refresh_interval: Duration::from_secs(30),
                engine_probe_timeout: Duration::from_millis(500),
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    let mtls_srv = Arc::new(
        MtlsServer::bind(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::clone(&w_id),
            w_peers,
            PeerRole::Worker,
            MtlsConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..MtlsConfig::default()
            },
        )
        .await
        .expect("bind mtls"),
    );
    let mtls_addr = mtls_srv.local_addr();
    let srv_ref = Arc::clone(&mtls_srv);
    let worker_ref = Arc::clone(&worker);
    let srv_task = tokio::spawn(async move {
        while let Ok(pending) = srv_ref.accept_pending().await {
            let w = Arc::clone(&worker_ref);
            tokio::spawn(async move {
                if let Ok(sess) = pending.complete_handshake().await {
                    let _ = w.serve_session(sess).await;
                }
            });
        }
    });

    // Part 1: Coordinator queues concurrent inference while bench_remote_worker runs,
    // and wakes it promptly when BenchGuard drops.
    let node_id = coord
        .connect_remote_worker(mtls_addr)
        .await
        .expect("connect worker");
    let mut wait_rx = coord.subscribe_waiting();

    let bench_coord = Arc::clone(&coord);
    let bench_node = node_id.clone();
    let bench_store_ref = Arc::clone(&bench_store);
    let bench_task = tokio::spawn(async move {
        let cfg = NetBenchConfig {
            probes: 3,
            bulk_duration: Duration::from_millis(450),
            chunk_raw_bytes: 32_000,
            ..NetBenchConfig::default()
        };
        bench_coord
            .bench_remote_worker(&bench_node, &cfg, Some(&bench_store_ref))
            .await
    });

    // Wait until Worker is actively executing the benchmark.
    let active_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !worker.is_bench_active() {
        assert!(
            tokio::time::Instant::now() < active_deadline,
            "worker never entered bench_active state"
        );
        sleep(Duration::from_millis(10)).await;
    }

    let chat_coord = Arc::clone(&coord);
    let chat_task = tokio::spawn(async move {
        chat_coord
            .execute_chat(
                json!({
                    "model": "qwen3-8b",
                    "stream": false,
                    "messages": [{"role": "user", "content": "queued during bench"}]
                }),
                None,
            )
            .await
    });

    // Confirm WaitingReason::Queued was emitted and FakeLlamaServer saw 0 requests while bench ran.
    let queued_event = timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ev) = wait_rx.recv().await
                && ev.reason == WaitingReason::Queued
            {
                return ev;
            }
        }
    })
    .await
    .expect("expected WaitingReason::Queued while bench_remote_worker is active");
    assert_eq!(queued_event.node_id.as_deref(), Some(node_id.as_str()));
    assert_eq!(
        llama.completed_requests(),
        0,
        "inference must NOT reach worker while benchmark is active"
    );

    let bench_res = bench_task.await.expect("bench join").expect("bench ok");
    assert_ne!(
        bench_res.sample.reason,
        speedia_router_protocol::NetVerdictReason::SkippedBusy
    );
    let chat_res = timeout(Duration::from_secs(2), chat_task)
        .await
        .expect("queued chat must wake promptly after bench finishes")
        .expect("chat join")
        .expect("chat ok");
    assert!(matches!(chat_res, CoordinatorExecution::Buffered { .. }));
    assert_eq!(llama.completed_requests(), 1);

    // Part 2: Direct mTLS Worker sessions reject InferenceRequest with WorkerBusy during active bench.
    let test_mtls = MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        ..MtlsConfig::default()
    };
    let mut bench_sess = connect_mtls(
        mtls_addr,
        Arc::clone(&c_id),
        Arc::clone(&c_peers),
        PeerRole::Coordinator,
        test_mtls.clone(),
    )
    .await
    .expect("connect bench session");
    let mut inf_sess = connect_mtls(
        mtls_addr,
        Arc::clone(&c_id),
        Arc::clone(&c_peers),
        PeerRole::Coordinator,
        test_mtls,
    )
    .await
    .expect("connect second session");

    bench_sess
        .send_message(&WireMessage::NetBenchStart(NetBenchStart {
            bench_id: "c2-direct".to_owned(),
            expected_probes: 1,
            chunk_payload_bytes: 1_024,
        }))
        .await
        .expect("send start");
    loop {
        if let WireMessage::NetBenchReady(r) = bench_sess.recv_message().await.expect("recv ready")
        {
            assert_eq!(r.bench_id, "c2-direct");
            break;
        }
    }

    let make_req = |id: &str| {
        WireMessage::InferenceRequest(InferenceRequest {
            request_id: id.to_owned(),
            kind: InferenceKind::ChatCompletions,
            model: "qwen3-8b".to_owned(),
            engine: None,
            stream: false,
            body_json: json!({
                "model": "qwen3-8b",
                "stream": false,
                "messages": [{"role": "user", "content": "blocked"}]
            })
            .to_string(),
        })
    };

    // Same session must reject with WorkerBusy (retryable: true).
    bench_sess
        .send_message(&make_req("req-same-sess"))
        .await
        .expect("send inf same");
    let same_err = loop {
        match bench_sess.recv_message().await.expect("recv same") {
            WireMessage::Error(err) if err.request_id.as_deref() == Some("req-same-sess") => {
                break err;
            }
            _ => continue,
        }
    };
    assert_eq!(same_err.code, WireErrorCode::WorkerBusy);
    assert!(same_err.retryable);

    // Concurrent second session must also reject with WorkerBusy (retryable: true).
    inf_sess
        .send_message(&make_req("req-other-sess"))
        .await
        .expect("send inf other");
    let other_err = loop {
        match inf_sess.recv_message().await.expect("recv other") {
            WireMessage::Error(err) if err.request_id.as_deref() == Some("req-other-sess") => {
                break err;
            }
            _ => continue,
        }
    };
    assert_eq!(other_err.code, WireErrorCode::WorkerBusy);
    assert!(other_err.retryable);

    // Finish benchmark -> subsequent InferenceRequest must succeed.
    bench_sess
        .send_message(&WireMessage::NetBenchFinish(NetBenchFinish {
            bench_id: "c2-direct".to_owned(),
            expected_chunks: 0,
        }))
        .await
        .expect("send finish");
    loop {
        if let WireMessage::NetBenchResult(r) =
            bench_sess.recv_message().await.expect("recv result")
        {
            assert_eq!(r.bench_id, "c2-direct");
            break;
        }
    }
    assert!(!worker.is_bench_active());

    inf_sess
        .send_message(&make_req("req-after-bench"))
        .await
        .expect("send inf after");
    loop {
        match inf_sess.recv_message().await.expect("recv after") {
            WireMessage::InferenceEnd(end) if end.request_id == "req-after-bench" => {
                assert!(!end.cancelled);
                break;
            }
            WireMessage::Error(err) if err.request_id.as_deref() == Some("req-after-bench") => {
                panic!("unexpected error after bench finished: {err:?}");
            }
            _ => continue,
        }
    }

    bench_sess.shutdown().await;
    inf_sess.shutdown().await;
    srv_task.abort();
    let _ = fs::remove_dir_all(&c_root);
    let _ = fs::remove_dir_all(&w_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c3_persist_router_config_is_disk_first_and_returns_409_on_d18_newer_schema() {
    let initial_cfg = RouterConfigV1::default();
    let (root, paths, _id, _peers, coord, _bench, clock) =
        setup_coord("c3", initial_cfg.clone()).await;
    paths.ensure_dirs().expect("ensure dirs");
    let future_json = r#"{"schema":"speedia.router_config.v2","mode":"both","future_flag":true}"#;
    fs::write(paths.router_config_path(), future_json).expect("write v2 config");

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (server, handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            router_config_path: Some(paths.router_config_path()),
            enable_mdns_discovery: false,
            clock,
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = server.local_addr();
    let srv_task = server.spawn(shutdown_rx);
    let bearer = format!("Bearer {}", handle.native_token().as_str());

    let (preset_status, preset_bytes) = send_http(
        addr,
        Method::POST,
        "/api/v1/config/preset",
        &bearer,
        Some(r#"{"preset":"fastest"}"#),
    )
    .await;
    assert_eq!(preset_status, StatusCode::CONFLICT);
    let preset_json: Value = serde_json::from_slice(&preset_bytes).expect("preset err json");
    assert_eq!(preset_json["error"]["code"], "config_newer_schema");
    assert_eq!(coord.router_config(), initial_cfg);

    let (net_status, net_bytes) = send_http(
        addr,
        Method::POST,
        "/api/v1/config/network",
        &bearer,
        Some(
            r#"{"max_in_flight_per_worker":4,"max_queue_depth":32,"mdns_enabled":false,"hourly_net_bench":true}"#,
        ),
    )
    .await;
    assert_eq!(net_status, StatusCode::CONFLICT);
    let net_json: Value = serde_json::from_slice(&net_bytes).expect("net err json");
    assert_eq!(net_json["error"]["code"], "config_newer_schema");
    assert_eq!(coord.router_config(), initial_cfg);
    assert_eq!(
        fs::read_to_string(paths.router_config_path()).expect("read v2"),
        future_json
    );

    let _ = shutdown_tx.send(true);
    let _ = timeout(Duration::from_secs(2), srv_task).await;
    let _ = fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r1_local_api_secondary_busy_semaphore_bounds_503_tasks() {
    let (root, _paths, _id, _peers, coord, _bench, clock) =
        setup_coord("r1", RouterConfigV1::default()).await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (server, handle) = LocalApiServer::bind(
        coord,
        LocalApiConfig {
            port: 0,
            max_concurrent_connections: 1,
            max_busy_connections: 2,
            enable_mdns_discovery: false,
            clock,
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = server.local_addr();
    let srv_task = server.spawn(shutdown_rx);
    let bearer = format!("Bearer {}", handle.native_token().as_str());

    // 1. Occupy the sole normal connection permit with an active SSE stream.
    let sse_tcp = TcpStream::connect(addr).await.expect("connect sse");
    let (mut sse_sender, sse_conn) = http1::handshake(TokioIo::new(sse_tcp))
        .await
        .expect("sse handshake");
    tokio::spawn(async move {
        let _ = sse_conn.await;
    });
    let sse_req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/events")
        .header(header::HOST, addr.to_string())
        .header(header::AUTHORIZATION, &bearer)
        .body(Full::new(Bytes::new()))
        .expect("sse req");
    let mut sse_resp = sse_sender.send_request(sse_req).await.expect("send sse");
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let _ = timeout(Duration::from_secs(2), sse_resp.body_mut().frame())
        .await
        .expect("sse connected");

    // 2. Occupy both slots of busy_semaphore with silent TCP sockets.
    let busy_1 = TcpStream::connect(addr).await.expect("busy 1");
    let busy_2 = TcpStream::connect(addr).await.expect("busy 2");
    sleep(Duration::from_millis(50)).await;

    // 3. A 4th socket must be closed immediately without spawning a 2s 503 task.
    let mut excess = TcpStream::connect(addr).await.expect("excess connect");
    let mut buf = [0_u8; 16];
    let drop_start = Instant::now();
    let read_res = timeout(Duration::from_millis(500), excess.read(&mut buf))
        .await
        .expect("excess socket must close promptly instead of stalling 2s");
    assert!(
        drop_start.elapsed() < Duration::from_millis(500),
        "expected immediate drop when busy_semaphore is full"
    );
    assert!(
        matches!(read_res, Ok(0) | Err(_)),
        "expected immediate EOF/reset, got {read_res:?}"
    );

    // 4. Releasing the silent sockets restores 503 responses.
    drop(busy_1);
    drop(busy_2);
    sleep(Duration::from_millis(50)).await;
    let (busy_status, _) = send_http(addr, Method::GET, "/api/v1/status", &bearer, None).await;
    assert_eq!(busy_status, StatusCode::SERVICE_UNAVAILABLE);

    drop(sse_resp);
    let _ = shutdown_tx.send(true);
    let _ = timeout(Duration::from_secs(2), srv_task).await;
    let _ = fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r4_pairing_start_reflects_live_mdns_toggle_unless_force_disabled() {
    let cfg = RouterConfigV1 {
        mdns_enabled: false,
        ..RouterConfigV1::default()
    };
    cfg.validate().expect("valid cfg");

    let (root, paths, _id, _peers, coord, _bench, clock) = setup_coord("r4_live", cfg).await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let hook_called = Arc::new(AtomicU64::new(0));
    let hook_ref = Arc::clone(&hook_called);

    let (server, handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            router_config_path: Some(paths.router_config_path()),
            enable_mdns_discovery: true,
            force_disable_mdns: false,
            network_config_hook: Some(Arc::new(move |_new_cfg| {
                hook_ref.fetch_add(1, Ordering::AcqRel);
                false
            })),
            clock: clock.clone(),
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = server.local_addr();
    let srv_task = server.spawn(shutdown_rx.clone());
    let bearer = format!("Bearer {}", handle.native_token().as_str());

    // Initially mdns_enabled == false.
    let (st1, b1) = send_http(addr, Method::POST, "/api/v1/pairing/start", &bearer, None).await;
    assert_eq!(st1, StatusCode::OK);
    let j1: Value = serde_json::from_slice(&b1).expect("j1");
    assert_eq!(j1["mdns_enabled"], false);

    // Enable mdns_enabled live -> hook returns false (no restart required) and pairing/start sees true.
    let (net_st, net_b) = send_http(
        addr,
        Method::POST,
        "/api/v1/config/network",
        &bearer,
        Some(
            r#"{"max_in_flight_per_worker":1,"max_queue_depth":16,"mdns_enabled":true,"hourly_net_bench":false}"#,
        ),
    )
    .await;
    assert_eq!(net_st, StatusCode::OK);
    let net_j: Value = serde_json::from_slice(&net_b).expect("net_j");
    assert_eq!(net_j["restart_required"], false);
    assert_eq!(hook_called.load(Ordering::Acquire), 1);

    let (st2, b2) = send_http(addr, Method::POST, "/api/v1/pairing/start", &bearer, None).await;
    assert_eq!(st2, StatusCode::OK);
    let j2: Value = serde_json::from_slice(&b2).expect("j2");
    assert_eq!(j2["mdns_enabled"], true);

    let _ = shutdown_tx.send(true);
    let _ = timeout(Duration::from_secs(2), srv_task).await;

    // Second server with force_disable_mdns == true (--no-mdns): must keep mdns_enabled false
    // and report restart_required == true when user turns mdns_enabled on.
    let (sd2_tx, sd2_rx) = watch::channel(false);
    let (srv2, h2) = LocalApiServer::bind(
        coord,
        LocalApiConfig {
            port: 0,
            router_config_path: Some(paths.router_config_path()),
            enable_mdns_discovery: true,
            force_disable_mdns: true,
            clock,
            ..LocalApiConfig::default()
        },
        sd2_rx.clone(),
    )
    .await
    .expect("bind srv2");
    let addr2 = srv2.local_addr();
    let task2 = srv2.spawn(sd2_rx);
    let bearer2 = format!("Bearer {}", h2.native_token().as_str());

    let (st3, b3) = send_http(addr2, Method::POST, "/api/v1/pairing/start", &bearer2, None).await;
    assert_eq!(st3, StatusCode::OK);
    let j3: Value = serde_json::from_slice(&b3).expect("j3");
    assert_eq!(j3["mdns_enabled"], false);

    let (net2_st, net2_b) = send_http(
        addr2,
        Method::POST,
        "/api/v1/config/network",
        &bearer2,
        Some(
            r#"{"max_in_flight_per_worker":1,"max_queue_depth":16,"mdns_enabled":true,"hourly_net_bench":false}"#,
        ),
    )
    .await;
    assert_eq!(net2_st, StatusCode::OK);
    let net2_j: Value = serde_json::from_slice(&net2_b).expect("net2_j");
    assert_eq!(net2_j["restart_required"], true);

    let _ = sd2_tx.send(true);
    let _ = timeout(Duration::from_secs(2), task2).await;
    let _ = fs::remove_dir_all(&root);
}
