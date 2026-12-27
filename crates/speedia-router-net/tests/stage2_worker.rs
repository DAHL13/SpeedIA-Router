//! Hermetic Stage 2 integration tests verifying Criteria 1–5 and `run_doctor`.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use fixtures::fake_ollama::{FakeOllama, FakeOllamaConfig};
use speedia_router_core::{PeerStore, RouterPaths};
use speedia_router_net::{
    CheckStatus, DoctorOptions, LanPolicy, MdnsConfig, MtlsConfig, MtlsServer, MtlsSession,
    NodeIdentity, WorkerAgent, WorkerConfig, browse_lan_nodes, connect_mtls, probe_peer_tcp,
    run_doctor,
};
use speedia_router_protocol::{
    CancelReason, CancelRequest, EngineKind, InferenceKind, InferenceRequest, NodeRuntimeState,
    PairedPeerV1, PauseControl, PeerRole, PeerStatus, WaitingReason, WireErrorCode, WireMessage,
    WorkerInventory,
};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::time::timeout;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("speedia_stage2_{tag}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn paired_peer_record(id: &NodeIdentity, role: PeerRole) -> PairedPeerV1 {
    PairedPeerV1 {
        node_id: id.node_id().to_owned(),
        display_name: id.display_name().to_owned(),
        role,
        cert_sha256: id.cert_sha256_hex().to_owned(),
        last_lan_addr: Some("127.0.0.1:4668".to_owned()),
        status: PeerStatus::Active,
        paired_at_unix_ms: 1_766_800_000_000,
        revoked_at_unix_ms: None,
    }
}

struct TestHarness {
    worker: Arc<WorkerAgent>,
    coord_session: MtlsSession,
    _server: Arc<MtlsServer>,
    _root_w: PathBuf,
    _root_c: PathBuf,
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self._root_w);
        let _ = fs::remove_dir_all(&self._root_c);
    }
}

async fn setup_harness(tag: &str, worker_cfg: WorkerConfig) -> TestHarness {
    let root_w = temp_dir(&format!("{tag}_w"));
    let root_c = temp_dir(&format!("{tag}_c"));
    let w_paths = RouterPaths::from_base_dir(&root_w);
    let c_paths = RouterPaths::from_base_dir(&root_c);

    let worker_id =
        Arc::new(NodeIdentity::load_or_create(&w_paths, "Test Worker").expect("worker id"));
    let coord_id =
        Arc::new(NodeIdentity::load_or_create(&c_paths, "Test Coord").expect("coord id"));

    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let c_peers = Arc::new(PeerStore::open(c_paths.paired_peers_path()).expect("c peers"));
    w_peers
        .upsert_active_peer(paired_peer_record(&coord_id, PeerRole::Coordinator))
        .expect("trust coord");
    c_peers
        .upsert_active_peer(paired_peer_record(&worker_id, PeerRole::Worker))
        .expect("trust worker");

    let mtls_cfg = MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        read_timeout: Duration::from_secs(10),
        write_timeout: Duration::from_secs(10),
        ..MtlsConfig::default()
    };
    let server = Arc::new(
        MtlsServer::bind(
            "127.0.0.1:0".parse().expect("addr"),
            Arc::clone(&worker_id),
            w_peers,
            PeerRole::Worker,
            mtls_cfg.clone(),
        )
        .await
        .expect("bind mTLS"),
    );
    let addr = server.local_addr();
    let worker = Arc::new(WorkerAgent::new(Arc::clone(&worker_id), worker_cfg).expect("worker"));

    let srv_ref = Arc::clone(&server);
    let worker_ref = Arc::clone(&worker);
    tokio::spawn(async move {
        if let Ok(session) = srv_ref.accept_session().await {
            let _ = worker_ref.serve_session(session).await;
        }
    });

    let coord_session = connect_mtls(addr, coord_id, c_peers, PeerRole::Coordinator, mtls_cfg)
        .await
        .expect("connect mTLS");

    TestHarness {
        worker,
        coord_session,
        _server: server,
        _root_w: root_w,
        _root_c: root_c,
    }
}

async fn recv_initial_inventory(session: &mut MtlsSession) -> WorkerInventory {
    match timeout(Duration::from_secs(5), session.recv_message())
        .await
        .expect("inventory timeout")
        .expect("recv inventory")
    {
        WireMessage::InventoryUpdate(inv) => inv,
        other => panic!("expected initial InventoryUpdate, got {other:?}"),
    }
}

#[tokio::test]
async fn criterion1_worker_discovers_and_streams_from_llama_and_ollama_over_mtls() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        supports_tools: true,
        supports_embeddings: true,
        stream_tokens: 3,
        ..FakeLlamaConfig::default()
    })
    .await;
    let ollama = FakeOllama::spawn(FakeOllamaConfig {
        cold_load_delay: Duration::from_millis(50),
        ..FakeOllamaConfig::default()
    })
    .await;

    let worker_cfg = WorkerConfig {
        llama_server_port: llama.port(),
        llama_port_explicit: true,
        ollama_port: ollama.port(),
        ollama_port_explicit: true,
        read_desktop_metadata: false,
        inventory_refresh_interval: Duration::from_secs(30),
        ..WorkerConfig::default()
    };
    let mut h = setup_harness("crit1", worker_cfg).await;

    // 1. Initial inventory reports models from both engines.
    let inv = recv_initial_inventory(&mut h.coord_session).await;
    assert_eq!(inv.state, NodeRuntimeState::Ready);
    assert!(inv.models.iter().any(|m| {
        m.id == "qwen3-8b"
            && m.engine == EngineKind::LlamaCpp
            && m.supports_tools
            && m.loaded
            && m.context_length == Some(8192)
    }));
    assert!(inv.models.iter().any(|m| {
        m.id == "llama3.2:3b" && m.engine == EngineKind::Ollama && m.supports_tools && !m.loaded
    }));
    assert!(inv.models.iter().any(|m| {
        m.id == "nomic-embed-text:latest"
            && m.engine == EngineKind::Ollama
            && m.supports_embeddings
            && !m.supports_tools
    }));

    // 2. Streaming SSE chat with `tools` on fake_llama_server.
    h.coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-llama-tools".to_owned(),
            engine: None,
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: true,
            body_json: r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"get_time"}}]}"#.to_owned(),
        }))
        .await
        .expect("send llama request");

    let mut llama_sse = String::new();
    let mut saw_start = false;
    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("llama stream timeout")
            .expect("recv llama frame")
        {
            WireMessage::InventoryUpdate(_) => continue,
            WireMessage::InferenceResponseStart(start) => {
                assert_eq!(start.request_id, "req-llama-tools");
                assert_eq!(start.status, 200);
                assert!(start.is_stream);
                saw_start = true;
            }
            WireMessage::InferenceChunk(chunk) => {
                assert_eq!(chunk.request_id, "req-llama-tools");
                llama_sse.push_str(&chunk.data);
            }
            WireMessage::InferenceEnd(end) => {
                assert_eq!(end.request_id, "req-llama-tools");
                assert!(!end.cancelled);
                break;
            }
            other => panic!("unexpected llama frame: {other:?}"),
        }
    }
    assert!(saw_start);
    assert!(llama_sse.contains("tool_calls"));
    assert!(llama_sse.contains("get_time"));
    assert!(llama_sse.contains("[DONE]"));
    assert_eq!(llama.completed_requests(), 1);

    // 3. Cold-load streaming SSE on fake_ollama emits Waiting(LoadingModel) first.
    h.coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-ollama-cold".to_owned(),
            engine: None,
            model: "llama3.2:3b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: true,
            body_json:
                r#"{"model":"llama3.2:3b","stream":true,"messages":[{"role":"user","content":"hi"}]}"#
                    .to_owned(),
        }))
        .await
        .expect("send ollama request");

    let mut saw_loading_wait = false;
    let mut ollama_sse = String::new();
    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("ollama stream timeout")
            .expect("recv ollama frame")
        {
            WireMessage::InventoryUpdate(_) => continue,
            WireMessage::Waiting(wait) => {
                assert_eq!(wait.request_id, "req-ollama-cold");
                assert_eq!(wait.reason, WaitingReason::LoadingModel);
                saw_loading_wait = true;
            }
            WireMessage::InferenceResponseStart(start) => {
                assert_eq!(start.status, 200);
                assert!(start.is_stream);
            }
            WireMessage::InferenceChunk(chunk) => ollama_sse.push_str(&chunk.data),
            WireMessage::InferenceEnd(end) => {
                assert!(!end.cancelled);
                break;
            }
            other => panic!("unexpected ollama frame: {other:?}"),
        }
    }
    assert!(
        saw_loading_wait,
        "expected Waiting(LoadingModel) on cold Ollama model"
    );
    assert!(ollama_sse.contains("oll-0"));
    assert!(ollama_sse.contains("[DONE]"));
    assert!(ollama.is_model_loaded("llama3.2:3b"));

    // 4. Embeddings on fake_ollama.
    h.coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-ollama-emb".to_owned(),
            engine: None,
            model: "nomic-embed-text:latest".to_owned(),
            kind: InferenceKind::Embeddings,
            stream: false,
            body_json: r#"{"model":"nomic-embed-text:latest","input":"hello"}"#.to_owned(),
        }))
        .await
        .expect("send embeddings request");

    let mut emb_body = String::new();
    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("emb timeout")
            .expect("recv emb frame")
        {
            WireMessage::InventoryUpdate(_) | WireMessage::Waiting(_) => continue,
            WireMessage::InferenceResponseStart(start) => assert_eq!(start.status, 200),
            WireMessage::InferenceChunk(chunk) => emb_body.push_str(&chunk.data),
            WireMessage::InferenceEnd(end) => {
                assert!(!end.cancelled);
                break;
            }
            other => panic!("unexpected emb frame: {other:?}"),
        }
    }
    assert!(emb_body.contains("0.4"));

    // 5. Sending `tools` to a model that does not support tools returns ToolsUnsupported.
    h.coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-tools-bad".to_owned(),
            engine: None,
            model: "nomic-embed-text:latest".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: false,
            body_json: r#"{"model":"nomic-embed-text:latest","messages":[],"tools":[{"type":"function","function":{"name":"x"}}]}"#.to_owned(),
        }))
        .await
        .expect("send unsupported tools request");

    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("tools err timeout")
            .expect("recv tools err")
        {
            WireMessage::InventoryUpdate(_) => continue,
            WireMessage::Error(err) => {
                assert_eq!(err.code, WireErrorCode::ToolsUnsupported);
                assert_eq!(err.request_id.as_deref(), Some("req-tools-bad"));
                break;
            }
            other => panic!("expected ToolsUnsupported error, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn criterion2_cancel_aborts_fake_llama_upstream_immediately() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        stream_tokens: 50,
        token_delay: Duration::from_millis(40),
        ..FakeLlamaConfig::default()
    })
    .await;
    let gate = Arc::new(Notify::new());
    llama.set_wait_gate(Some(Arc::clone(&gate)));

    let worker_cfg = WorkerConfig {
        llama_server_port: llama.port(),
        llama_port_explicit: true,
        read_desktop_metadata: false,
        inventory_refresh_interval: Duration::from_secs(30),
        ..WorkerConfig::default()
    };
    let mut h = setup_harness("crit2", worker_cfg).await;
    let _inv = recv_initial_inventory(&mut h.coord_session).await;

    h.coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-cancel-me".to_owned(),
            engine: Some(EngineKind::LlamaCpp),
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: true,
            body_json:
                r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"long"}]}"#
                    .to_owned(),
        }))
        .await
        .expect("send streaming request");

    // Wait until the first SSE chunk reaches the Coordinator.
    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("first chunk timeout")
            .expect("recv frame")
        {
            WireMessage::InventoryUpdate(_) | WireMessage::InferenceResponseStart(_) => continue,
            WireMessage::InferenceChunk(chunk) => {
                assert_eq!(chunk.request_id, "req-cancel-me");
                break;
            }
            other => panic!("expected first InferenceChunk, got {other:?}"),
        }
    }

    // Cancel immediately while fake_llama_server still has 49 tokens left behind the gate.
    h.coord_session
        .send_message(&WireMessage::Cancel(CancelRequest {
            request_id: "req-cancel-me".to_owned(),
            reason: CancelReason::ClientDisconnected,
        }))
        .await
        .expect("send cancel");

    timeout(Duration::from_secs(3), llama.wait_for_cancel())
        .await
        .expect("fake_llama_server must observe immediate disconnect after Cancel");
    assert_eq!(llama.cancelled_requests(), 1);
    assert!(
        llama.tokens_sent_last_request() < 10,
        "upstream sent too many tokens after cancel: {}",
        llama.tokens_sent_last_request()
    );
    assert_eq!(llama.completed_requests(), 0);
}

#[tokio::test]
async fn criterion3_pause_drains_in_flight_and_rejects_new_requests_until_resume() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        stream_tokens: 3,
        ..FakeLlamaConfig::default()
    })
    .await;
    let gate = Arc::new(Notify::new());
    llama.set_wait_gate(Some(Arc::clone(&gate)));

    let worker_cfg = WorkerConfig {
        llama_server_port: llama.port(),
        llama_port_explicit: true,
        read_desktop_metadata: false,
        inventory_refresh_interval: Duration::from_secs(30),
        ..WorkerConfig::default()
    };
    let mut h = setup_harness("crit3", worker_cfg).await;
    let _inv = recv_initial_inventory(&mut h.coord_session).await;

    // 1. Start Request 1 (held open after 1st chunk by wait_gate).
    h.coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-drain-1".to_owned(),
            engine: Some(EngineKind::LlamaCpp),
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: true,
            body_json:
                r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"drain"}]}"#
                    .to_owned(),
        }))
        .await
        .expect("send req 1");

    let mut req1_sse = String::new();
    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("req1 chunk timeout")
            .expect("recv req1")
        {
            WireMessage::InventoryUpdate(_) | WireMessage::InferenceResponseStart(_) => continue,
            WireMessage::InferenceChunk(c) => {
                req1_sse.push_str(&c.data);
                break;
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }
    assert_eq!(h.worker.in_flight(), 1);

    // 2. Pause worker while Request 1 is in flight.
    h.coord_session
        .send_message(&WireMessage::SetPaused(PauseControl { paused: true }))
        .await
        .expect("send pause");

    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("pause inv timeout")
            .expect("recv pause inv")
        {
            WireMessage::InventoryUpdate(inv) => {
                if inv.state == NodeRuntimeState::Paused {
                    assert_eq!(inv.in_flight, 1);
                    break;
                }
            }
            _ => continue,
        }
    }
    assert!(h.worker.is_paused());

    // 3. New Request 2 must be rejected immediately with WorkerPaused.
    h.coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-rejected-2".to_owned(),
            engine: Some(EngineKind::LlamaCpp),
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: false,
            body_json: r#"{"model":"qwen3-8b","messages":[]}"#.to_owned(),
        }))
        .await
        .expect("send req 2");

    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("paused err timeout")
            .expect("recv paused err")
        {
            WireMessage::InventoryUpdate(_) => continue,
            WireMessage::Error(err) => {
                assert_eq!(err.code, WireErrorCode::WorkerPaused);
                assert_eq!(err.request_id.as_deref(), Some("req-rejected-2"));
                assert!(err.retryable);
                break;
            }
            other => panic!("expected WorkerPaused error, got {other:?}"),
        }
    }

    // 4. Release wait_gate -> in-flight Request 1 must finish cleanly (graceful drain).
    llama.set_wait_gate(None);
    gate.notify_waiters();

    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("drain finish timeout")
            .expect("recv drain finish")
        {
            WireMessage::InventoryUpdate(_) => continue,
            WireMessage::InferenceChunk(c) => {
                assert_eq!(c.request_id, "req-drain-1");
                req1_sse.push_str(&c.data);
            }
            WireMessage::InferenceEnd(end) => {
                assert_eq!(end.request_id, "req-drain-1");
                assert!(!end.cancelled);
                break;
            }
            other => panic!("unexpected drain frame: {other:?}"),
        }
    }
    assert!(req1_sse.contains("[DONE]"));

    // 5. Resume worker -> Request 3 succeeds.
    h.coord_session
        .send_message(&WireMessage::SetPaused(PauseControl { paused: false }))
        .await
        .expect("send resume");

    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("resume inv timeout")
            .expect("recv resume inv")
        {
            WireMessage::InventoryUpdate(inv) if inv.state == NodeRuntimeState::Ready => break,
            _ => continue,
        }
    }

    h.coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-resumed-3".to_owned(),
            engine: Some(EngineKind::LlamaCpp),
            model: "qwen3-8b".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: false,
            body_json: r#"{"model":"qwen3-8b","stream":false,"messages":[]}"#.to_owned(),
        }))
        .await
        .expect("send req 3");

    let mut req3_body = String::new();
    loop {
        match timeout(Duration::from_secs(5), h.coord_session.recv_message())
            .await
            .expect("req3 timeout")
            .expect("recv req3")
        {
            WireMessage::InventoryUpdate(_) | WireMessage::InferenceResponseStart(_) => continue,
            WireMessage::InferenceChunk(c) => req3_body.push_str(&c.data),
            WireMessage::InferenceEnd(end) => {
                assert_eq!(end.request_id, "req-resumed-3");
                assert!(!end.cancelled);
                break;
            }
            other => panic!("unexpected req3 frame: {other:?}"),
        }
    }
    assert!(req3_body.contains("tok-complete"));
}

#[tokio::test]
async fn criterion4_desktop_metadata_auto_detects_ports_and_hw_profile_read_only() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig::default()).await;
    let ollama = FakeOllama::spawn(FakeOllamaConfig::default()).await;

    let desktop_dir = temp_dir("desktop");
    let engine_path = desktop_dir.join("engine.json");
    let hw_path = desktop_dir.join("hw_profile.json");
    let engine_content = format!(
        r#"{{"llama_server_port":{},"ollama_port":{}}}"#,
        llama.port(),
        ollama.port()
    );
    let hw_content = r#"{
        "schema": "speedia-hw-profile",
        "schemaVersion": 1,
        "ramGb": 32,
        "ramType": "ddr5",
        "gpuMemoryType": "dedicated",
        "vramGb": 12
    }"#;
    fs::write(&engine_path, &engine_content).expect("write engine.json");
    fs::write(&hw_path, hw_content).expect("write hw_profile.json");
    let engine_mtime_before = fs::metadata(&engine_path)
        .expect("meta")
        .modified()
        .expect("mtime");
    let hw_mtime_before = fs::metadata(&hw_path)
        .expect("meta")
        .modified()
        .expect("mtime");

    let worker_cfg = WorkerConfig {
        llama_port_explicit: false,
        ollama_port_explicit: false,
        read_desktop_metadata: true,
        desktop_config_dir_override: Some(desktop_dir.clone()),
        inventory_refresh_interval: Duration::from_secs(30),
        ..WorkerConfig::default()
    };
    let mut h = setup_harness("crit4", worker_cfg).await;
    assert_eq!(h.worker.effective_llama_port(), llama.port());
    assert_eq!(h.worker.effective_ollama_port(), ollama.port());

    let inv = recv_initial_inventory(&mut h.coord_session).await;
    assert_eq!(inv.hw_profile.as_ref().and_then(|p| p.vram_gb), Some(12.0));
    assert!(inv.models.iter().any(|m| m.id == "qwen3-8b"));
    assert!(inv.models.iter().any(|m| m.id == "llama3.2:3b"));

    // Desktop files must remain untouched.
    assert_eq!(
        fs::read_to_string(&engine_path).expect("read"),
        engine_content
    );
    assert_eq!(fs::read_to_string(&hw_path).expect("read"), hw_content);
    assert_eq!(
        fs::metadata(&engine_path)
            .expect("meta")
            .modified()
            .expect("mtime"),
        engine_mtime_before
    );
    assert_eq!(
        fs::metadata(&hw_path)
            .expect("meta")
            .modified()
            .expect("mtime"),
        hw_mtime_before
    );

    // Corrupt Desktop directory must NOT crash Worker startup and must NOT be modified.
    let corrupt_dir = temp_dir("desktop_corrupt");
    fs::write(corrupt_dir.join("engine.json"), b"{bad").expect("write bad engine");
    fs::write(
        corrupt_dir.join("hw_profile.json"),
        b"{\"hostname\":\"pii\"}",
    )
    .expect("write bad hw");
    let id = Arc::new(NodeIdentity::generate_ephemeral("Safe Worker").expect("id"));
    let safe_worker = WorkerAgent::new(
        id,
        WorkerConfig {
            read_desktop_metadata: true,
            desktop_config_dir_override: Some(corrupt_dir.clone()),
            ..WorkerConfig::default()
        },
    )
    .expect("corrupt desktop metadata must not fail Worker startup");
    assert!(safe_worker.desktop_snapshot().hw_profile.is_none());
    assert!(!safe_worker.desktop_snapshot().warnings.is_empty());
    assert!(corrupt_dir.join("engine.json").is_file());
    assert!(corrupt_dir.join("hw_profile.json").is_file());

    let _ = fs::remove_dir_all(&desktop_dir);
    let _ = fs::remove_dir_all(&corrupt_dir);
}

#[tokio::test]
async fn no_mdns_mode_and_doctor_report_work_end_to_end() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig::default()).await;
    let ollama = FakeOllama::spawn(FakeOllamaConfig::default()).await;
    let dummy_peer_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind peer listener");
    let peer_addr: SocketAddr = dummy_peer_listener.local_addr().expect("peer addr");

    // Disabled mDNS returns immediately with empty list.
    let discovered = browse_lan_nodes(
        &MdnsConfig {
            enabled: false,
            preferred_interface: None,
            lan_policy: LanPolicy::strict_private_lan(),
        },
        Duration::from_millis(100),
    )
    .await
    .expect("disabled mdns browse");
    assert!(discovered.is_empty());

    // Doctor detects both loopback engines and checks peer reachability (using test loopback policy).
    let report = run_doctor(DoctorOptions {
        llama_server_port_override: Some(llama.port()),
        ollama_port_override: Some(ollama.port()),
        preferred_interface: None,
        mdns_enabled: false,
        read_desktop_metadata: false,
        desktop_config_dir_override: None,
        peer: Some(peer_addr),
        lan_policy: LanPolicy::with_loopback_for_tests(),
        probe_timeout: Duration::from_secs(2),
    })
    .await
    .expect("run_doctor");

    assert!(!report.mdns_enabled);
    assert!(report.engines.iter().all(|e| e.status == CheckStatus::Ok));
    assert!(report.peer_check.as_ref().is_some_and(|p| p.reachable));

    // Probe to a closed port reports unreachable + actionable firewall hint.
    let closed_port = {
        let tmp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind");
        tmp.local_addr().expect("addr").port()
    };
    let closed = probe_peer_tcp(
        SocketAddr::from((Ipv4Addr::LOCALHOST, closed_port)),
        LanPolicy::with_loopback_for_tests(),
        Duration::from_millis(500),
    )
    .await
    .expect("probe closed");
    assert!(!closed.reachable);
    assert!(closed.firewall_hint.is_some());
}
