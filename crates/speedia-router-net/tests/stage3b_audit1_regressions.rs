//! Deterministic Stage 3B (Audit 1 remediation) regression tests.
//!
//! Covers:
//! - `C2`: quote-dense ~200 KiB prompt returns HTTP 413 cleanly without dropping the remote mTLS
//!   Worker link or disrupting concurrent requests; `writer_task` also isolates per-frame
//!   `FrameTooLarge` errors without tearing down the session.
//! - `C3` (Coordinator side): `register_remote_session` rejects non-`Worker` roles and ignores
//!   spoofed `InventoryUpdate.node_id` frames without polluting snapshots.
//! - `C4`: queued requests wake immediately (`< 200 ms`) upon permit release with zero lost wakeups.
//! - `R2` + `O2`: `Coordinator::revoke_peer` immediately closes active remote mTLS Worker sessions;
//!   `spawn_peer_connector` reconnects healthy Workers concurrently alongside stalled peers and
//!   reconciles external `PeerStore` revocations.
//! - `R3`: client disconnect during prefill (before first token) or in `stream: false` sends
//!   `WireMessage::Cancel` and aborts `fake_llama_server`.
//! - `R5`: end-to-end `Balanced` routing promotes Turn 1 (`Light`) -> Turn 2 (`Heavy`) and keeps
//!   Turn 3 affinity on the `Heavy` node.
//! - `R6`: `register_local_worker` background poller exits cleanly on `shutdown_rx` or
//!   `Coordinator` drop with zero `Arc` cycle.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::net::SocketAddr;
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
use speedia_router_core::{AgentStore, PeerStore, RouterPaths, now_unix_ms};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, LanPolicy, MtlsConfig, MtlsServer, NetError, NodeIdentity,
    OpenAiApiServer, OpenAiServerConfig, WorkerAgent, WorkerConfig, connect_mtls,
};
use speedia_router_protocol::{
    EngineKind, MAX_INFERENCE_BODY_BYTES, MAX_WIRE_FRAME_BYTES, ModelDescriptor, NodeRuntimeState,
    PairedPeerV1, PeerRole, PeerStatus, RouterConfigV1, RoutingPreset, WaitingReason, WireMessage,
    WorkerInventory,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::time::timeout;

static S3B_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = S3B_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("speedia_s3b_{tag}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn peer_record(id: &NodeIdentity, role: PeerRole, addr: Option<SocketAddr>) -> PairedPeerV1 {
    PairedPeerV1 {
        node_id: id.node_id().to_owned(),
        display_name: id.display_name().to_owned(),
        role,
        cert_sha256: id.cert_sha256_hex().to_owned(),
        last_lan_addr: addr.map(|a| a.to_string()),
        status: PeerStatus::Active,
        paired_at_unix_ms: 1_766_800_000_000,
        revoked_at_unix_ms: None,
    }
}

fn test_mtls_config() -> MtlsConfig {
    MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        read_timeout: Duration::from_secs(10),
        write_timeout: Duration::from_secs(10),
        ..MtlsConfig::default()
    }
}

struct WorkerNode {
    identity: Arc<NodeIdentity>,
    server: Arc<MtlsServer>,
    serve_done_rx: watch::Receiver<bool>,
    _root: PathBuf,
}

impl WorkerNode {
    async fn spawn(
        tag: &str,
        coord_id: &NodeIdentity,
        coord_peers: &PeerStore,
        llama_port: Option<u16>,
        hw_profile_json: Option<&str>,
    ) -> Self {
        let root = temp_dir(tag);
        let paths = RouterPaths::from_base_dir(&root);
        let identity = Arc::new(NodeIdentity::load_or_create(&paths, tag).expect("worker id"));
        let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("worker peers"));
        peers
            .upsert_active_peer(peer_record(coord_id, PeerRole::Coordinator, None))
            .expect("worker trusts coord");

        let desktop_override = hw_profile_json.map(|raw| {
            let desktop_dir = root.join("desktop_ro");
            fs::create_dir_all(&desktop_dir).expect("create desktop dir");
            fs::write(desktop_dir.join("hw_profile.json"), raw).expect("write hw_profile.json");
            desktop_dir
        });

        let server = Arc::new(
            MtlsServer::bind(
                "127.0.0.1:0".parse().expect("bind addr"),
                Arc::clone(&identity),
                peers,
                PeerRole::Worker,
                test_mtls_config(),
            )
            .await
            .expect("bind worker mTLS"),
        );
        coord_peers
            .upsert_active_peer(peer_record(
                &identity,
                PeerRole::Worker,
                Some(server.local_addr()),
            ))
            .expect("coord trusts worker");

        let worker_cfg = WorkerConfig {
            llama_server_port: llama_port.unwrap_or(59991),
            llama_port_explicit: true,
            ollama_port: 59992,
            ollama_port_explicit: true,
            read_desktop_metadata: desktop_override.is_some(),
            desktop_config_dir_override: desktop_override,
            inventory_refresh_interval: Duration::from_secs(30),
            engine_probe_timeout: Duration::from_millis(500),
            ..WorkerConfig::default()
        };
        let worker = Arc::new(WorkerAgent::new(Arc::clone(&identity), worker_cfg).expect("worker"));

        let (serve_done_tx, serve_done_rx) = watch::channel(false);
        let srv_ref = Arc::clone(&server);
        tokio::spawn(async move {
            while let Ok(pending) = srv_ref.accept_pending().await {
                let w_ref = Arc::clone(&worker);
                let done_tx = serve_done_tx.clone();
                tokio::spawn(async move {
                    if let Ok(session) = pending.complete_handshake().await {
                        let _ = w_ref.serve_session(session).await;
                        let _ = done_tx.send(true);
                    }
                });
            }
        });

        Self {
            identity,
            server,
            serve_done_rx,
            _root: root,
        }
    }

    fn addr(&self) -> SocketAddr {
        self.server.local_addr()
    }
}

impl Drop for WorkerNode {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self._root);
    }
}

struct TestCoord {
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    coordinator: Arc<Coordinator>,
    api_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    _root: PathBuf,
}

impl TestCoord {
    async fn spawn(tag: &str, router_cfg: RouterConfigV1, coord_cfg: CoordinatorConfig) -> Self {
        let root = temp_dir(tag);
        let paths = RouterPaths::from_base_dir(&root);
        let identity = Arc::new(NodeIdentity::load_or_create(&paths, "Coordinator").expect("id"));
        let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
        let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));

        let coordinator = Coordinator::new(
            Arc::clone(&identity),
            Arc::clone(&peers),
            agents,
            router_cfg,
            CoordinatorConfig {
                mtls_config: test_mtls_config(),
                ..coord_cfg
            },
        );
        let api_server = OpenAiApiServer::bind(
            Arc::clone(&coordinator),
            OpenAiServerConfig {
                port: 0,
                require_agent_key: false,
                ..OpenAiServerConfig::default()
            },
        )
        .await
        .expect("bind OpenAI server");
        let api_addr = api_server.local_addr();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        drop(api_server.spawn(shutdown_rx));

        Self {
            identity,
            peers,
            coordinator,
            api_addr,
            shutdown_tx,
            _root: root,
        }
    }
}

impl Drop for TestCoord {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        let _ = fs::remove_dir_all(&self._root);
    }
}

async fn http_post_json(addr: SocketAddr, path: &str, body: String) -> (StatusCode, String) {
    let tcp = TcpStream::connect(addr).await.expect("connect api");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("http handshake");
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, addr.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONNECTION, "close")
        .body(Full::new(Bytes::from(body)))
        .expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let raw = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    conn_task.abort();
    (status, String::from_utf8_lossy(&raw).into_owned())
}

// ---------------------------------------------------------------------------
// C2: Escaped JSON-in-JSON overflow returns 413 without closing Worker link
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c2_quote_dense_200kib_prompt_returns_413_without_dropping_worker_link_or_concurrent_request()
 {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 3,
        token_text_prefix: "ok-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let gate = Arc::new(Notify::new());
    llama.set_wait_gate(Some(Arc::clone(&gate)));

    let router_cfg = RouterConfigV1 {
        max_in_flight_per_worker: 2,
        ..RouterConfigV1::default()
    };
    let coord = TestCoord::spawn("c2", router_cfg, CoordinatorConfig::default()).await;
    let worker = WorkerNode::spawn(
        "w_c2",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
        None,
    )
    .await;
    coord
        .coordinator
        .connect_remote_worker(worker.addr())
        .await
        .expect("connect worker");

    // 1. Start streaming request #1 and hold it open after its first chunk.
    let api_addr = coord.api_addr;
    let req1_task = tokio::spawn(async move {
        http_post_json(
            api_addr,
            "/v1/chat/completions",
            r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"hold"}]}"#
                .to_owned(),
        )
        .await
    });
    timeout(Duration::from_secs(3), llama.wait_for_first_chunk())
        .await
        .expect("req1 must produce first chunk");

    // 2. Send a ~200 KiB quote-dense prompt (<= MAX_INFERENCE_BODY_BYTES, > MAX_WIRE_FRAME_BYTES framed).
    let quote_dense_body = json!({
        "model": "qwen3-8b",
        "stream": false,
        "messages": [{ "role": "user", "content": "\"x\"".repeat(40_000) }]
    })
    .to_string();
    assert!(quote_dense_body.len() <= MAX_INFERENCE_BODY_BYTES);
    let wrapped = WireMessage::InferenceRequest(speedia_router_protocol::InferenceRequest {
        request_id: "check".to_owned(),
        engine: Some(EngineKind::LlamaCpp),
        model: "qwen3-8b".to_owned(),
        kind: speedia_router_protocol::InferenceKind::ChatCompletions,
        stream: false,
        body_json: quote_dense_body.clone(),
    });
    assert!(
        wrapped.validate_framed_size().is_err(),
        "test body must overflow MAX_WIRE_FRAME_BYTES ({MAX_WIRE_FRAME_BYTES}) once JSON-escaped"
    );

    let (status_big, body_big) =
        http_post_json(coord.api_addr, "/v1/chat/completions", quote_dense_body).await;
    assert_eq!(
        status_big,
        StatusCode::PAYLOAD_TOO_LARGE,
        "body: {body_big}"
    );
    assert!(body_big.contains("payload_too_large"));

    // 3. Release request #1 and confirm it completes cleanly on the intact mTLS session.
    gate.notify_waiters();
    llama.set_wait_gate(None);
    let (status1, body1) = timeout(Duration::from_secs(3), req1_task)
        .await
        .expect("req1 must finish cleanly")
        .expect("join req1");
    assert_eq!(status1, StatusCode::OK, "body1: {body1}");
    assert!(body1.contains("ok-0"));
    assert!(body1.contains("data: [DONE]"));

    let snap = coord.coordinator.status_snapshot();
    assert_eq!(snap.workers.len(), 1);
    assert_eq!(snap.workers[0].state, NodeRuntimeState::Ready);

    // 4. Follow-up request on the exact same RemoteWorkerLink succeeds.
    let (status3, body3) = http_post_json(
        coord.api_addr,
        "/v1/chat/completions",
        r#"{"model":"qwen3-8b","stream":false,"messages":[{"role":"user","content":"still alive"}]}"#
            .to_owned(),
    )
    .await;
    assert_eq!(status3, StatusCode::OK, "body3: {body3}");
    assert!(body3.contains("ok-complete"));

    // 5. Defense-in-depth: writer_task isolates FrameTooLarge without dropping the session.
    let coord_small = TestCoord::spawn(
        "c2_writer",
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    )
    .await;
    let worker_small = WorkerNode::spawn(
        "w_c2_writer",
        &coord_small.identity,
        &coord_small.peers,
        Some(llama.port()),
        None,
    )
    .await;
    let mut small_frame_cfg = test_mtls_config();
    small_frame_cfg.max_frame_bytes = 8_192;
    let small_session = connect_mtls(
        worker_small.addr(),
        Arc::clone(&coord_small.identity),
        Arc::clone(&coord_small.peers),
        PeerRole::Coordinator,
        small_frame_cfg,
    )
    .await
    .expect("connect small-frame mTLS session");
    coord_small
        .coordinator
        .register_remote_session(small_session)
        .await
        .expect("register small-frame session");

    let medium_body = json!({
        "model": "qwen3-8b",
        "stream": false,
        "messages": [{ "role": "user", "content": "a".repeat(12_000) }]
    })
    .to_string();
    let (status_med, body_med) =
        http_post_json(coord_small.api_addr, "/v1/chat/completions", medium_body).await;
    assert_eq!(
        status_med,
        StatusCode::PAYLOAD_TOO_LARGE,
        "body: {body_med}"
    );

    let (status_after, body_after) = http_post_json(
        coord_small.api_addr,
        "/v1/chat/completions",
        r#"{"model":"qwen3-8b","stream":false,"messages":[{"role":"user","content":"ok"}]}"#
            .to_owned(),
    )
    .await;
    assert_eq!(status_after, StatusCode::OK, "body: {body_after}");
    assert!(body_after.contains("ok-complete"));
}

// ---------------------------------------------------------------------------
// C3 (Coordinator side): Role enforcement & InventoryUpdate anti-spoofing
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c3_coordinator_rejects_non_worker_peer_role_and_ignores_spoofed_inventory_node_id() {
    // Subcase A: register_remote_session rejects Observer and Coordinator roles.
    for bad_role in [PeerRole::Observer, PeerRole::Coordinator] {
        let coord = TestCoord::spawn(
            "c3_bad_role_coord",
            RouterConfigV1::default(),
            CoordinatorConfig::default(),
        )
        .await;
        let peer_root = temp_dir("c3_bad_peer");
        let peer_paths = RouterPaths::from_base_dir(&peer_root);
        let peer_id = Arc::new(NodeIdentity::load_or_create(&peer_paths, "BadPeer").expect("id"));
        let peer_store =
            Arc::new(PeerStore::open(peer_paths.paired_peers_path()).expect("peer store"));

        peer_store
            .upsert_active_peer(peer_record(&coord.identity, PeerRole::Coordinator, None))
            .expect("peer trusts coord");
        coord
            .peers
            .upsert_active_peer(peer_record(&peer_id, bad_role, None))
            .expect("coord pins bad role");

        let srv = MtlsServer::bind(
            "127.0.0.1:0".parse().expect("bind"),
            Arc::clone(&peer_id),
            peer_store,
            bad_role,
            test_mtls_config(),
        )
        .await
        .expect("bind bad peer");
        let addr = srv.local_addr();
        let srv_task = tokio::spawn(async move {
            let mut s = srv.accept_session().await.expect("accept");
            s.recv_message().await
        });

        let session = connect_mtls(
            addr,
            Arc::clone(&coord.identity),
            Arc::clone(&coord.peers),
            PeerRole::Coordinator,
            test_mtls_config(),
        )
        .await
        .expect("mTLS connects for pinned role");

        let err = coord
            .coordinator
            .register_remote_session(session)
            .await
            .expect_err("Coordinator must reject non-Worker session");
        assert!(matches!(err, NetError::Unauthorized(_)), "got {err:?}");
        assert!(coord.coordinator.status_snapshot().workers.is_empty());

        let _ = srv_task.await;
        let _ = fs::remove_dir_all(&peer_root);
    }

    // Subcase B: spoofed InventoryUpdate.node_id is ignored without poisoning models or snapshots.
    let coord = TestCoord::spawn(
        "c3_spoof_coord",
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    )
    .await;
    let peer_root = temp_dir("c3_spoof_worker");
    let peer_paths = RouterPaths::from_base_dir(&peer_root);
    let peer_id = Arc::new(NodeIdentity::load_or_create(&peer_paths, "SpoofWorker").expect("id"));
    let peer_store = Arc::new(PeerStore::open(peer_paths.paired_peers_path()).expect("peer store"));

    peer_store
        .upsert_active_peer(peer_record(&coord.identity, PeerRole::Coordinator, None))
        .expect("worker trusts coord");
    coord
        .peers
        .upsert_active_peer(peer_record(&peer_id, PeerRole::Worker, None))
        .expect("coord trusts worker");

    let srv = MtlsServer::bind(
        "127.0.0.1:0".parse().expect("bind"),
        Arc::clone(&peer_id),
        peer_store,
        PeerRole::Worker,
        test_mtls_config(),
    )
    .await
    .expect("bind raw worker");
    let addr = srv.local_addr();
    let authentic_node_id = peer_id.node_id().to_owned();
    let srv_task = tokio::spawn(async move {
        let mut s = srv.accept_session().await.expect("accept");
        s.send_message(&WireMessage::InventoryUpdate(WorkerInventory {
            node_id: authentic_node_id,
            state: NodeRuntimeState::Ready,
            in_flight: 0,
            models: vec![ModelDescriptor {
                id: "legit-model".to_owned(),
                engine: EngineKind::LlamaCpp,
                supports_tools: true,
                supports_embeddings: false,
                loaded: true,
                context_length: Some(4096),
            }],
            hw_profile: None,
        }))
        .await
        .expect("send legit inventory");

        s.send_message(&WireMessage::InventoryUpdate(WorkerInventory {
            node_id: "spoofed_victim_node".to_owned(),
            state: NodeRuntimeState::Ready,
            in_flight: 0,
            models: vec![ModelDescriptor {
                id: "poison-model".to_owned(),
                engine: EngineKind::LlamaCpp,
                supports_tools: true,
                supports_embeddings: false,
                loaded: true,
                context_length: Some(4096),
            }],
            hw_profile: None,
        }))
        .await
        .expect("send spoofed inventory");

        // Send a Pong barrier so we know reader_task finished processing the spoofed frame.
        s.send_message(&WireMessage::Pong {
            seq: 99,
            echoed_unix_ms: now_unix_ms(),
        })
        .await
        .expect("send pong barrier");

        tokio::time::sleep(Duration::from_millis(250)).await;
    });

    coord
        .coordinator
        .connect_remote_worker(addr)
        .await
        .expect("connect raw worker");
    tokio::time::sleep(Duration::from_millis(120)).await;

    let snap = coord.coordinator.status_snapshot();
    assert_eq!(snap.workers.len(), 1);
    assert_eq!(snap.workers[0].node_id, peer_id.node_id());
    assert_eq!(snap.workers[0].models_count, 1);

    let models = coord.coordinator.list_models();
    assert!(
        models.iter().any(|m| m == "legit-model"),
        "models: {models:?}"
    );
    assert!(
        !models.iter().any(|m| m == "poison-model"),
        "spoofed InventoryUpdate poisoned models: {models:?}"
    );

    let _ = srv_task.await;
    let _ = fs::remove_dir_all(&peer_root);
}

// ---------------------------------------------------------------------------
// C4: No lost wakeups in acquire_any_candidate under queue contention
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c4_queued_request_wakes_under_200ms_on_permit_release_without_lost_wakeup() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 2,
        token_delay: Duration::ZERO,
        token_text_prefix: "q-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let gate = Arc::new(Notify::new());
    llama.set_wait_gate(Some(Arc::clone(&gate)));

    let router_cfg = RouterConfigV1 {
        max_in_flight_per_worker: 1,
        max_queue_depth: 8,
        ..RouterConfigV1::default()
    };
    let coord = TestCoord::spawn(
        "c4",
        router_cfg,
        CoordinatorConfig {
            queue_wait_timeout: Duration::from_secs(10),
            ..CoordinatorConfig::default()
        },
    )
    .await;
    let worker = WorkerNode::spawn(
        "w_c4",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
        None,
    )
    .await;
    coord
        .coordinator
        .connect_remote_worker(worker.addr())
        .await
        .expect("connect worker");

    let mut wait_rx = coord.coordinator.subscribe_waiting();
    let api_addr = coord.api_addr;
    let req1 = tokio::spawn(async move {
        http_post_json(
            api_addr,
            "/v1/chat/completions",
            r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"first"}]}"#
                .to_owned(),
        )
        .await
    });
    timeout(Duration::from_secs(3), llama.wait_for_first_chunk())
        .await
        .expect("req1 first chunk");

    let req2 = tokio::spawn(async move {
        http_post_json(
            api_addr,
            "/v1/chat/completions",
            r#"{"model":"qwen3-8b","stream":false,"messages":[{"role":"user","content":"second"}]}"#
                .to_owned(),
        )
        .await
    });

    // Wait until req2 actually enters the bounded queue.
    timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(evt) = wait_rx.recv().await
                && evt.reason == WaitingReason::Queued
            {
                break;
            }
        }
    })
    .await
    .expect("req2 must emit Queued event");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(coord.coordinator.status_snapshot().queued_requests, 1);

    let release_start = Instant::now();
    gate.notify_waiters();
    llama.set_wait_gate(None);

    let (s1, _) = req1.await.expect("join req1");
    let (s2, b2) = timeout(Duration::from_millis(200), req2)
        .await
        .expect("req2 must wake and finish within 200ms (no lost wakeup)")
        .expect("join req2");
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK, "b2: {b2}");
    assert!(
        release_start.elapsed() < Duration::from_millis(200),
        "req2 took {:?}",
        release_start.elapsed()
    );

    // Burst of 6 concurrent requests against max_in_flight_per_worker = 1.
    let burst_start = Instant::now();
    let mut handles = Vec::new();
    for i in 0..6 {
        let addr = coord.api_addr;
        handles.push(tokio::spawn(async move {
            http_post_json(
                addr,
                "/v1/chat/completions",
                format!(
                    r#"{{"model":"qwen3-8b","stream":false,"messages":[{{"role":"user","content":"burst-{i}"}}]}}"#
                ),
            )
            .await
        }));
    }
    for h in handles {
        let (st, body) = timeout(Duration::from_millis(500), h)
            .await
            .expect("burst request timed out")
            .expect("join burst request");
        assert_eq!(st, StatusCode::OK, "burst body: {body}");
    }
    assert!(
        burst_start.elapsed() < Duration::from_millis(500),
        "6-request burst took {:?}",
        burst_start.elapsed()
    );
}

// ---------------------------------------------------------------------------
// R2 + O2: Live revocation & concurrent background reconnection
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r2_and_o2_live_revoke_closes_active_worker_session_and_connector_reconnects_concurrently()
{
    // Subcase A: Coordinator::revoke_peer kills active remote Worker mTLS session immediately.
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let coord = TestCoord::spawn(
        "r2",
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    )
    .await;
    let mut worker = WorkerNode::spawn(
        "w_r2",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
        None,
    )
    .await;
    coord
        .coordinator
        .connect_remote_worker(worker.addr())
        .await
        .expect("connect worker");

    let (status_ok, _) = http_post_json(
        coord.api_addr,
        "/v1/chat/completions",
        r#"{"model":"qwen3-8b","stream":false,"messages":[{"role":"user","content":"before"}]}"#
            .to_owned(),
    )
    .await;
    assert_eq!(status_ok, StatusCode::OK);
    let completed_before = llama.completed_requests();

    let revoked = coord
        .coordinator
        .revoke_peer(worker.identity.node_id(), now_unix_ms())
        .expect("revoke worker");
    assert_eq!(revoked.status, PeerStatus::Revoked);

    // Remote Worker's serve_session terminates promptly.
    timeout(Duration::from_millis(500), async {
        while !*worker.serve_done_rx.borrow() {
            worker
                .serve_done_rx
                .changed()
                .await
                .expect("serve_done watch");
        }
    })
    .await
    .expect("remote worker session must close promptly on revoke_peer");

    assert!(coord.coordinator.status_snapshot().workers.is_empty());
    let (status_after, body_after) = http_post_json(
        coord.api_addr,
        "/v1/chat/completions",
        r#"{"model":"qwen3-8b","stream":false,"messages":[{"role":"user","content":"after"}]}"#
            .to_owned(),
    )
    .await;
    assert_eq!(
        status_after,
        StatusCode::SERVICE_UNAVAILABLE,
        "{body_after}"
    );
    assert_eq!(llama.completed_requests(), completed_before);

    // Subcase B: spawn_peer_connector reconnects healthy Worker despite stalled blackhole Worker
    //            and reconciles external PeerStore revocations.
    let blackhole_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind blackhole");
    let blackhole_addr = blackhole_listener.local_addr().expect("blackhole addr");
    let _blackhole_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = blackhole_listener.accept().await {
            held.push(sock);
        }
    });

    let mut slow_mtls = test_mtls_config();
    slow_mtls.handshake_timeout = Duration::from_secs(3);
    let coord_o2 = TestCoord::spawn(
        "o2",
        RouterConfigV1::default(),
        CoordinatorConfig {
            mtls_config: slow_mtls,
            reconnect_interval: Duration::from_millis(200),
            ..CoordinatorConfig::default()
        },
    )
    .await;

    // Seed blackhole peer FIRST (so sequential reconnect would block 3s before reaching healthy).
    coord_o2
        .peers
        .upsert_active_peer(PairedPeerV1 {
            node_id: "blackhole01".to_owned(),
            display_name: "Blackhole".to_owned(),
            role: PeerRole::Worker,
            cert_sha256: "b".repeat(64),
            last_lan_addr: Some(blackhole_addr.to_string()),
            status: PeerStatus::Active,
            paired_at_unix_ms: 1_766_800_000_000,
            revoked_at_unix_ms: None,
        })
        .expect("seed blackhole peer");

    let healthy_w = WorkerNode::spawn(
        "w_o2_ok",
        &coord_o2.identity,
        &coord_o2.peers,
        Some(llama.port()),
        None,
    )
    .await;

    let (conn_stop_tx, conn_stop_rx) = watch::channel(false);
    let connector = coord_o2.coordinator.spawn_peer_connector(conn_stop_rx);
    let start = Instant::now();

    timeout(Duration::from_millis(1_200), async {
        loop {
            let snap = coord_o2.coordinator.status_snapshot();
            if snap.workers.iter().any(|w| {
                w.node_id == healthy_w.identity.node_id() && w.state == NodeRuntimeState::Ready
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("healthy worker must reconnect concurrently without waiting 3s for blackhole");
    assert!(
        start.elapsed() < Duration::from_millis(1_200),
        "reconnect took {:?}",
        start.elapsed()
    );

    let (st, _) = http_post_json(
        coord_o2.api_addr,
        "/v1/chat/completions",
        r#"{"model":"qwen3-8b","stream":false,"messages":[{"role":"user","content":"concurrent"}]}"#
            .to_owned(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Revoking directly in PeerStore is reconciled by spawn_peer_connector.
    coord_o2
        .peers
        .revoke_peer(healthy_w.identity.node_id(), now_unix_ms())
        .expect("external revoke in PeerStore");
    timeout(Duration::from_millis(1_000), async {
        loop {
            if coord_o2.coordinator.status_snapshot().workers.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("spawn_peer_connector must evict peer revoked externally in PeerStore");

    let _ = conn_stop_tx.send(true);
    let _ = timeout(Duration::from_secs(1), connector).await;
}

// ---------------------------------------------------------------------------
// R3: DispatchHandle::drop sends Cancel during prefill and stream: false
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r3_client_disconnect_during_prefill_and_non_streaming_cancels_remote_fake_llama() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let prefill_gate = Arc::new(Notify::new());
    llama.set_prefill_gate(Some(Arc::clone(&prefill_gate)));

    let coord = TestCoord::spawn(
        "r3",
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    )
    .await;
    let worker = WorkerNode::spawn(
        "w_r3",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
        None,
    )
    .await;
    coord
        .coordinator
        .connect_remote_worker(worker.addr())
        .await
        .expect("connect worker");

    // Subcase A: streaming request cancelled during prefill (before first token).
    let tcp_a = TcpStream::connect(coord.api_addr).await.expect("connect A");
    let (mut sender_a, conn_a) = http1::handshake(TokioIo::new(tcp_a))
        .await
        .expect("handshake A");
    let conn_task_a = tokio::spawn(async move {
        let _ = conn_a.await;
    });
    let req_a = Request::builder()
        .method(Method::POST)
        .uri("/v1/chat/completions")
        .header(header::HOST, coord.api_addr.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from_static(
            br#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"prefill-a"}]}"#,
        )))
        .expect("req A");
    let send_task_a = tokio::spawn(async move { sender_a.send_request(req_a).await });
    timeout(Duration::from_secs(2), llama.wait_for_request_start(1))
        .await
        .expect("llama started req A");

    send_task_a.abort();
    conn_task_a.abort();
    timeout(Duration::from_secs(2), llama.wait_for_cancel())
        .await
        .expect("prefill streaming disconnect must cancel remote fake_llama_server");
    assert_eq!(llama.cancelled_requests(), 1);
    assert_eq!(llama.completed_requests(), 0);

    // Wait briefly for Worker slot permit release before Subcase B.
    timeout(Duration::from_secs(2), async {
        loop {
            let snap = coord.coordinator.status_snapshot();
            if snap.workers.iter().all(|w| w.in_flight == 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("slot released after req A cancel");

    // Subcase B: non-streaming request (stream: false) cancelled mid-generation.
    let tcp_b = TcpStream::connect(coord.api_addr).await.expect("connect B");
    let (mut sender_b, conn_b) = http1::handshake(TokioIo::new(tcp_b))
        .await
        .expect("handshake B");
    let conn_task_b = tokio::spawn(async move {
        let _ = conn_b.await;
    });
    let req_b = Request::builder()
        .method(Method::POST)
        .uri("/v1/chat/completions")
        .header(header::HOST, coord.api_addr.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from_static(
            br#"{"model":"qwen3-8b","stream":false,"messages":[{"role":"user","content":"nonstream-b"}]}"#,
        )))
        .expect("req B");
    let send_task_b = tokio::spawn(async move { sender_b.send_request(req_b).await });
    timeout(Duration::from_secs(2), llama.wait_for_request_start(2))
        .await
        .expect("llama started req B");

    send_task_b.abort();
    conn_task_b.abort();
    timeout(Duration::from_secs(2), async {
        loop {
            if llama.cancelled_requests() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("non-streaming disconnect must cancel remote fake_llama_server");
    assert_eq!(llama.cancelled_requests(), 2);
    assert_eq!(llama.completed_requests(), 0);
}

// ---------------------------------------------------------------------------
// R5 (end-to-end): Balanced mode promotes Light -> Heavy and keeps Heavy affinity
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r5_end_to_end_balanced_chat_promotes_light_to_heavy_and_retains_heavy_affinity() {
    let fast_llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-4b".to_owned(),
        token_text_prefix: "fast-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let heavy_llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-14b".to_owned(),
        token_text_prefix: "heavy-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;

    let router_cfg = RouterConfigV1 {
        preset: RoutingPreset::Balanced,
        ..RouterConfigV1::default()
    };
    let coord = TestCoord::spawn("r5", router_cfg, CoordinatorConfig::default()).await;

    let fast_w = WorkerNode::spawn(
        "w_fast",
        &coord.identity,
        &coord.peers,
        Some(fast_llama.port()),
        Some(
            r#"{"schema":"speedia-hw-profile","schemaVersion":1,"ramGb":16,"gpuMemoryType":"uma"}"#,
        ),
    )
    .await;
    let heavy_w = WorkerNode::spawn(
        "w_heavy",
        &coord.identity,
        &coord.peers,
        Some(heavy_llama.port()),
        Some(
            r#"{"schema":"speedia-hw-profile","schemaVersion":1,"ramGb":32,"gpuMemoryType":"dedicated","vramGb":16}"#,
        ),
    )
    .await;

    coord
        .coordinator
        .connect_remote_worker(fast_w.addr())
        .await
        .expect("connect fast");
    coord
        .coordinator
        .connect_remote_worker(heavy_w.addr())
        .await
        .expect("connect heavy");

    // Turn 1 (Light) -> fast worker (4b).
    let turn1 = json!({
        "model": "auto",
        "stream": false,
        "max_tokens": 32,
        "messages": [{"role": "user", "content": "hello there"}]
    })
    .to_string();
    let (s1, b1) = http_post_json(coord.api_addr, "/v1/chat/completions", turn1).await;
    assert_eq!(s1, StatusCode::OK, "b1: {b1}");
    assert!(
        b1.contains("fast-complete"),
        "expected fast model on turn 1: {b1}"
    );

    // Turn 2 (Heavy fenced code block, same opening prefix) -> promotes to heavy worker (14b).
    let turn2 = json!({
        "model": "auto",
        "stream": false,
        "messages": [
            {"role": "user", "content": "hello there"},
            {"role": "assistant", "content": "hi!"},
            {"role": "user", "content": "Refactor:\n```rust\nfn main() { println!(\"ok\"); }\n```"}
        ]
    })
    .to_string();
    let (s2, b2) = http_post_json(coord.api_addr, "/v1/chat/completions", turn2).await;
    assert_eq!(s2, StatusCode::OK, "b2: {b2}");
    assert!(
        b2.contains("heavy-complete"),
        "expected promotion to heavy model on turn 2: {b2}"
    );

    // Turn 3 (short follow-up, same opening prefix) -> retains affinity on heavy worker (14b).
    let turn3 = json!({
        "model": "auto",
        "stream": false,
        "max_tokens": 32,
        "messages": [
            {"role": "user", "content": "hello there"},
            {"role": "assistant", "content": "hi!"},
            {"role": "user", "content": "thanks!"}
        ]
    })
    .to_string();
    let (s3, b3) = http_post_json(coord.api_addr, "/v1/chat/completions", turn3).await;
    assert_eq!(s3, StatusCode::OK, "b3: {b3}");
    let v3: Value = serde_json::from_str(&b3).expect("parse turn 3");
    assert_eq!(
        v3["model"], "qwen3-14b",
        "expected heavy affinity on turn 3: {b3}"
    );
    assert!(b3.contains("heavy-complete"), "turn 3 body: {b3}");
}

// ---------------------------------------------------------------------------
// R6: register_local_worker background task exits cleanly without Arc cycle
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r6_register_local_worker_background_task_exits_on_shutdown_or_coordinator_drop() {
    // Subcase A: exits promptly on shutdown_rx signal.
    let root_a = temp_dir("r6_a");
    let paths_a = RouterPaths::from_base_dir(&root_a);
    let id_a = Arc::new(NodeIdentity::load_or_create(&paths_a, "R6A").expect("id"));
    let peers_a = Arc::new(PeerStore::open(paths_a.paired_peers_path()).expect("peers"));
    let agents_a = Arc::new(AgentStore::open(paths_a.api_agents_path()).expect("agents"));
    let coord_a = Coordinator::new(
        Arc::clone(&id_a),
        peers_a,
        agents_a,
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );
    let worker_a = Arc::new(
        WorkerAgent::new(
            id_a,
            WorkerConfig {
                llama_server_port: 59994,
                llama_port_explicit: true,
                ollama_port: 59995,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                inventory_refresh_interval: Duration::from_millis(50),
                engine_probe_timeout: Duration::from_millis(100),
                ..WorkerConfig::default()
            },
        )
        .expect("worker A"),
    );
    let (tx_a, rx_a) = watch::channel(false);
    let poller_a = coord_a.register_local_worker(worker_a, rx_a).await;
    assert_eq!(Arc::strong_count(&coord_a), 1);

    let _ = tx_a.send(true);
    timeout(Duration::from_millis(300), poller_a)
        .await
        .expect("poller A must stop promptly on shutdown_rx")
        .expect("join poller A");
    let _ = fs::remove_dir_all(&root_a);

    // Subcase B: exits promptly when Coordinator is dropped even while shutdown_tx stays alive.
    let root_b = temp_dir("r6_b");
    let paths_b = RouterPaths::from_base_dir(&root_b);
    let id_b = Arc::new(NodeIdentity::load_or_create(&paths_b, "R6B").expect("id"));
    let peers_b = Arc::new(PeerStore::open(paths_b.paired_peers_path()).expect("peers"));
    let agents_b = Arc::new(AgentStore::open(paths_b.api_agents_path()).expect("agents"));
    let coord_b = Coordinator::new(
        Arc::clone(&id_b),
        peers_b,
        agents_b,
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );
    let worker_b = Arc::new(
        WorkerAgent::new(
            id_b,
            WorkerConfig {
                llama_server_port: 59996,
                llama_port_explicit: true,
                ollama_port: 59997,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                inventory_refresh_interval: Duration::from_millis(50),
                engine_probe_timeout: Duration::from_millis(100),
                ..WorkerConfig::default()
            },
        )
        .expect("worker B"),
    );
    let (_tx_b, rx_b) = watch::channel(false);
    let poller_b = coord_b.register_local_worker(worker_b, rx_b).await;
    assert_eq!(
        Arc::strong_count(&coord_b),
        1,
        "register_local_worker must not retain an Arc<Coordinator> cycle"
    );
    drop(coord_b);
    timeout(Duration::from_millis(300), poller_b)
        .await
        .expect("poller B must stop promptly when Coordinator is dropped")
        .expect("join poller B");
    let _ = fs::remove_dir_all(&root_b);
}
