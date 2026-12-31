//! Hermetic integration tests for the strictly read-only `speedia.engine_session.v1` bridge,
//! loopback `Authorization: Bearer` authentication, `401` detection, hot key rotation,
//! dynamic portable `desktop_config_dir` updates, and `POST /api/v1/nodes/refresh`.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use speedia_router_core::{AgentStore, PeerStore, RouterPaths};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, CoordinatorExecution, DoctorOptions, LanPolicy,
    LlamaServerClient, LocalApiConfig, LocalApiServer, LocalEngineHint, MtlsConfig, MtlsServer,
    MtlsSession, NodeIdentity, WorkerAgent, WorkerConfig, connect_mtls, run_doctor,
};
use speedia_router_protocol::{
    InferenceKind, InferenceRequest, NodeRuntimeState, PairedPeerV1, PeerRole, PeerStatus,
    RouterConfigV1, WireErrorCode, WireMessage, WorkerInventory,
};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::timeout;

static BRIDGE_SEQ: AtomicU64 = AtomicU64::new(1);

const KEY_1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const KEY_2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const KEY_3: &str = "3333333333333333333333333333333333333333333333333333333333333333";

fn temp_dir(tag: &str) -> PathBuf {
    let seq = BRIDGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("speedia_bridge_{tag}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn write_engine_session(dir: &Path, engine_kind: &str, port: u16, api_key: Option<&str>, ts: u64) {
    let key_field = match api_key {
        Some(k) => json!(k),
        None => Value::Null,
    };
    let doc = json!({
        "schema": "speedia.engine_session.v1",
        "engine_kind": engine_kind,
        "host": "127.0.0.1",
        "port": port,
        "pid": std::process::id(),
        "api_key": key_field,
        "started_at_unix_ms": ts,
    });
    fs::write(
        dir.join("engine_session.json"),
        serde_json::to_vec(&doc).expect("serialize engine_session.json"),
    )
    .expect("write engine_session.json");
}

fn peer_record(id: &NodeIdentity, role: PeerRole) -> PairedPeerV1 {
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

async fn send_local_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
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
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).expect("parse json response");
    (status, parsed)
}

async fn recv_initial_inventory(session: &mut MtlsSession) -> WorkerInventory {
    match timeout(Duration::from_secs(5), session.recv_message())
        .await
        .expect("inventory timeout")
        .expect("recv inventory")
    {
        WireMessage::InventoryUpdate(inv) => inv,
        other => panic!("expected InventoryUpdate, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn case1_401_without_bridge_reports_auth_required_and_degraded_never_empty_ready() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "protected-qwen".to_owned(),
        api_key: Some(KEY_1.to_owned()),
        ..FakeLlamaConfig::default()
    })
    .await;

    // Direct LlamaServerClient::probe without Bearer token: /health=200, /props & /v1/models=401.
    let client =
        LlamaServerClient::new(llama.port(), Duration::from_secs(2), Duration::from_secs(5))
            .expect("client");
    let probe = client.probe(&BTreeMap::new()).await;
    assert!(probe.auth_required);
    assert_eq!(probe.state, NodeRuntimeState::Degraded);
    assert!(probe.models.is_empty());
    assert!(probe.error.as_deref().unwrap_or("").contains("401"));
    assert!(!format!("{client:?}").contains(KEY_1));

    // WorkerAgent with engine.json pointing to llama port but NO engine_session.json.
    let root = temp_dir("case1");
    let desktop_dir = temp_dir("case1_desktop");
    fs::write(
        desktop_dir.join("engine.json"),
        json!({ "active_engine_kind": "llama_cpp", "port": llama.port() }).to_string(),
    )
    .expect("write engine.json");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "Local PC").expect("id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));

    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&id),
            WorkerConfig {
                llama_server_port: 59981,
                llama_port_explicit: false,
                ollama_port: 59982,
                ollama_port_explicit: true,
                read_desktop_metadata: true,
                desktop_config_dir_override: Some(desktop_dir.clone()),
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    let inv = worker.probe_inventory().await;
    assert_eq!(inv.state, NodeRuntimeState::Degraded);
    assert!(inv.models.is_empty());
    assert_eq!(
        worker.local_engine_hint(),
        LocalEngineHint::DesktopAuthRequired
    );
    assert_eq!(worker.effective_llama_port(), llama.port());

    // LocalApiServer `/api/v1/nodes` exposes `local_engine_hint` on local node only.
    let coord = Coordinator::new(
        Arc::clone(&id),
        peers,
        agents,
        RouterConfigV1 {
            desktop_config_dir: Some(desktop_dir.to_string_lossy().into_owned()),
            ..RouterConfigV1::default()
        },
        CoordinatorConfig {
            mtls_config: MtlsConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..MtlsConfig::default()
            },
            ..CoordinatorConfig::default()
        },
    );
    let (sd_tx, sd_rx) = watch::channel(false);
    let poller = coord.register_local_worker(worker, sd_rx.clone()).await;
    let (api_srv, api_handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            local_token_path: Some(paths.local_token_path()),
            router_config_path: Some(paths.router_config_path()),
            enable_mdns_discovery: false,
            ..LocalApiConfig::default()
        },
        sd_rx.clone(),
    )
    .await
    .expect("bind local api");
    let api_addr = api_srv.local_addr();
    let api_task = api_srv.spawn(sd_rx);
    let bearer = format!("Bearer {}", api_handle.native_token().as_str());

    let (status, nodes_json) =
        send_local_http(api_addr, Method::GET, "/api/v1/nodes", &bearer, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        nodes_json["nodes"][0]["local_engine_hint"],
        "desktop_auth_required"
    );
    assert_eq!(nodes_json["nodes"][0]["state"], "degraded");

    // Doctor also reports auth_required and recommends enabling the bridge.
    let doc = run_doctor(DoctorOptions {
        llama_server_port_override: None,
        ollama_port_override: Some(59982),
        desktop_config_dir_override: Some(desktop_dir.clone()),
        read_desktop_metadata: true,
        ..DoctorOptions::default()
    })
    .await
    .expect("run_doctor");
    assert!(doc.desktop_detected);
    assert!(!doc.desktop_engine_session_active);
    assert!(doc.engines[0].auth_required);
    assert!(
        doc.recommendations
            .iter()
            .any(|r| r.contains("401") && r.contains("SpeedIA Desktop"))
    );

    let _ = sd_tx.send(true);
    let _ = poller.await;
    let _ = api_task.await;
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&desktop_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn case2_live_bridge_activation_and_mtls_streaming_without_restart() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "bridge-model".to_owned(),
        api_key: Some(KEY_1.to_owned()),
        stream_tokens: 2,
        token_text_prefix: "ok-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;

    let root_w = temp_dir("case2_w");
    let root_c = temp_dir("case2_c");
    let desktop_dir = temp_dir("case2_desktop");
    let w_paths = RouterPaths::from_base_dir(&root_w);
    let c_paths = RouterPaths::from_base_dir(&root_c);

    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let c_id = Arc::new(NodeIdentity::load_or_create(&c_paths, "Coord").expect("c id"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let c_peers = Arc::new(PeerStore::open(c_paths.paired_peers_path()).expect("c peers"));
    w_peers
        .upsert_active_peer(peer_record(&c_id, PeerRole::Coordinator))
        .expect("trust coord");
    c_peers
        .upsert_active_peer(peer_record(&w_id, PeerRole::Worker))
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
            Arc::clone(&w_id),
            w_peers,
            PeerRole::Worker,
            mtls_cfg.clone(),
        )
        .await
        .expect("bind mTLS"),
    );
    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&w_id),
            WorkerConfig {
                llama_server_port: 59983,
                llama_port_explicit: false,
                ollama_port: 59984,
                ollama_port_explicit: true,
                read_desktop_metadata: true,
                desktop_config_dir_override: Some(desktop_dir.clone()),
                inventory_refresh_interval: Duration::from_secs(30),
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    // Initially no engine running on 59983/59984 -> NoEngineRunning.
    let inv0 = worker.probe_inventory().await;
    assert_eq!(inv0.state, NodeRuntimeState::Degraded);
    assert_eq!(worker.local_engine_hint(), LocalEngineHint::NoEngineRunning);

    let srv_ref = Arc::clone(&server);
    let w_ref = Arc::clone(&worker);
    tokio::spawn(async move {
        if let Ok(session) = srv_ref.accept_session().await {
            let _ = w_ref.serve_session(session).await;
        }
    });
    let mut coord_session = connect_mtls(
        server.local_addr(),
        c_id,
        c_peers,
        PeerRole::Coordinator,
        mtls_cfg,
    )
    .await
    .expect("connect mTLS");
    let _ = recv_initial_inventory(&mut coord_session).await;

    // Activate bridge dynamically by writing engine_session.json WITHOUT restarting WorkerAgent.
    write_engine_session(
        &desktop_dir,
        "llama_cpp",
        llama.port(),
        Some(KEY_1),
        1_798_687_691_000,
    );
    let inv1 = worker.probe_inventory().await;
    assert_eq!(inv1.state, NodeRuntimeState::Ready);
    assert_eq!(worker.effective_llama_port(), llama.port());
    assert_eq!(
        worker.local_engine_hint(),
        LocalEngineHint::DesktopBridgeReady
    );
    assert!(inv1.models.iter().any(|m| m.id == "bridge-model"));

    // End-to-end streaming /v1/chat/completions over Stage 1 mTLS succeeds with Bearer auth.
    coord_session
        .send_message(&WireMessage::InferenceRequest(InferenceRequest {
            request_id: "req-bridge-1".to_owned(),
            engine: None,
            model: "bridge-model".to_owned(),
            kind: InferenceKind::ChatCompletions,
            stream: true,
            body_json: r#"{"model":"bridge-model","stream":true,"messages":[{"role":"user","content":"hi"}]}"#.to_owned(),
        }))
        .await
        .expect("send request");

    let mut sse = String::new();
    let mut saw_start = false;
    loop {
        match timeout(Duration::from_secs(5), coord_session.recv_message())
            .await
            .expect("stream timeout")
            .expect("recv frame")
        {
            WireMessage::InventoryUpdate(_) => continue,
            WireMessage::InferenceResponseStart(start) => {
                assert_eq!(start.status, 200);
                saw_start = true;
            }
            WireMessage::InferenceChunk(c) => sse.push_str(&c.data),
            WireMessage::InferenceEnd(e) => {
                assert!(!e.cancelled);
                break;
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }
    assert!(saw_start);
    assert!(sse.contains("ok-0"));
    assert!(sse.contains("[DONE]"));

    // Deleting engine_session.json immediately clears cached API key and reports auth_required.
    fs::remove_file(desktop_dir.join("engine_session.json")).expect("remove session");
    fs::write(
        desktop_dir.join("engine.json"),
        json!({ "active_engine_kind": "llama_cpp", "port": llama.port() }).to_string(),
    )
    .expect("write engine.json");
    let inv2 = worker.probe_inventory().await;
    assert_eq!(inv2.state, NodeRuntimeState::Degraded);
    assert_eq!(
        worker.local_engine_hint(),
        LocalEngineHint::DesktopAuthRequired
    );

    let _ = fs::remove_dir_all(&root_w);
    let _ = fs::remove_dir_all(&root_c);
    let _ = fs::remove_dir_all(&desktop_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn case3_hot_key_rotation_and_port_switch_recover_automatically() {
    let llama1 = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "rot-model".to_owned(),
        api_key: Some(KEY_1.to_owned()),
        stream_tokens: 1,
        token_text_prefix: "rot1-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;

    let root = temp_dir("case3");
    let desktop_dir = temp_dir("case3_desktop");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "Rot Worker").expect("id"));
    write_engine_session(&desktop_dir, "llama_cpp", llama1.port(), Some(KEY_1), 1_000);

    let worker = Arc::new(
        WorkerAgent::new(
            id,
            WorkerConfig {
                llama_server_port: 59985,
                llama_port_explicit: false,
                ollama_port: 59986,
                ollama_port_explicit: true,
                read_desktop_metadata: true,
                desktop_config_dir_override: Some(desktop_dir.clone()),
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    let inv1 = worker.probe_inventory().await;
    assert_eq!(inv1.state, NodeRuntimeState::Ready);
    assert_eq!(
        worker.local_engine_hint(),
        LocalEngineHint::DesktopBridgeReady
    );

    // 3a: Rotate API key on the SAME port (both engine and engine_session.json).
    // Local inference must hit 401 once, re-read engine_session.json, retry, and succeed!
    llama1.set_api_key(Some(KEY_2.to_owned()));
    write_engine_session(&desktop_dir, "llama_cpp", llama1.port(), Some(KEY_2), 2_000);

    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    worker
        .execute_local_inference(
            InferenceRequest {
                request_id: "req-rot-retry".to_owned(),
                engine: None,
                model: "rot-model".to_owned(),
                kind: InferenceKind::ChatCompletions,
                stream: false,
                body_json: r#"{"model":"rot-model","stream":false,"messages":[{"role":"user","content":"hi"}]}"#.to_owned(),
            },
            cancel_rx,
            tx,
        )
        .await;

    let mut status_code = None;
    let mut body = String::new();
    while let Some(msg) = rx.recv().await {
        match msg {
            WireMessage::InferenceResponseStart(s) => status_code = Some(s.status),
            WireMessage::InferenceChunk(c) => body.push_str(&c.data),
            WireMessage::InferenceEnd(_) => break,
            WireMessage::Error(err) => panic!("expected retry success, got error: {err:?}"),
            _ => {}
        }
    }
    assert_eq!(status_code, Some(200));
    assert!(body.contains("rot1-complete"));

    // 3b: Restart llama-server on a NEW port with KEY_3 and update engine_session.json.
    let llama2 = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "rot-model-v2".to_owned(),
        api_key: Some(KEY_3.to_owned()),
        stream_tokens: 1,
        token_text_prefix: "rot2-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    write_engine_session(&desktop_dir, "llama_cpp", llama2.port(), Some(KEY_3), 3_000);

    let inv2 = worker.probe_inventory().await;
    assert_eq!(inv2.state, NodeRuntimeState::Ready);
    assert_eq!(worker.effective_llama_port(), llama2.port());
    assert!(inv2.models.iter().any(|m| m.id == "rot-model-v2"));

    // 3c: If engine rotates key WITHOUT updating session, error is WireErrorCode::Unauthorized.
    llama2.set_api_key(Some(KEY_1.to_owned()));
    let (_cancel_tx2, cancel_rx2) = watch::channel(false);
    let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
    worker
        .execute_local_inference(
            InferenceRequest {
                request_id: "req-rot-fail".to_owned(),
                engine: None,
                model: "rot-model-v2".to_owned(),
                kind: InferenceKind::ChatCompletions,
                stream: false,
                body_json: r#"{"model":"rot-model-v2","stream":false,"messages":[{"role":"user","content":"hi"}]}"#.to_owned(),
            },
            cancel_rx2,
            tx2,
        )
        .await;
    let err_msg = rx2.recv().await.expect("unauthorized wire error");
    match err_msg {
        WireMessage::Error(e) => {
            assert_eq!(e.code, WireErrorCode::Unauthorized);
            assert!(!e.message.contains(KEY_1));
            assert!(!e.message.contains(KEY_3));
        }
        other => panic!("expected Unauthorized error, got {other:?}"),
    }
    assert_eq!(
        worker.local_engine_hint(),
        LocalEngineHint::DesktopAuthRequired
    );

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&desktop_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn portable_desktop_config_dir_and_refresh_endpoint_work_live() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "portable-model".to_owned(),
        api_key: Some(KEY_1.to_owned()),
        ..FakeLlamaConfig::default()
    })
    .await;

    let root = temp_dir("portable_api");
    let portable_desktop_dir = temp_dir("portable_desktop");
    write_engine_session(
        &portable_desktop_dir,
        "llama_cpp",
        llama.port(),
        Some(KEY_1),
        4_000,
    );

    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "Portable PC").expect("id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let coord = Coordinator::new(
        Arc::clone(&id),
        peers,
        agents,
        RouterConfigV1::default(),
        CoordinatorConfig {
            mtls_config: MtlsConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..MtlsConfig::default()
            },
            ..CoordinatorConfig::default()
        },
    );
    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&id),
            WorkerConfig {
                llama_server_port: 59987,
                llama_port_explicit: false,
                ollama_port: 59988,
                ollama_port_explicit: true,
                read_desktop_metadata: true,
                desktop_config_dir_override: None,
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );
    let (sd_tx, sd_rx) = watch::channel(false);
    let poller = coord.register_local_worker(worker, sd_rx.clone()).await;

    let (api_srv, api_handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            local_token_path: Some(paths.local_token_path()),
            router_config_path: Some(paths.router_config_path()),
            enable_mdns_discovery: false,
            ..LocalApiConfig::default()
        },
        sd_rx.clone(),
    )
    .await
    .expect("bind local api");
    let api_addr = api_srv.local_addr();
    let api_task = api_srv.spawn(sd_rx);
    let bearer = format!("Bearer {}", api_handle.native_token().as_str());

    // Configure portable desktop_config_dir live via POST /api/v1/config/network.
    let net_body = json!({
        "max_in_flight_per_worker": 1,
        "max_queue_depth": 16,
        "preferred_lan_interface": null,
        "mdns_enabled": true,
        "hourly_net_bench": false,
        "desktop_config_dir": portable_desktop_dir.to_string_lossy(),
    })
    .to_string();
    let (status, net_resp) = send_local_http(
        api_addr,
        Method::POST,
        "/api/v1/config/network",
        &bearer,
        Some(&net_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(net_resp["restart_required"], false);

    // Refresh endpoint returns updated local node with DesktopBridgeReady and model.
    let (r_status, nodes_resp) = send_local_http(
        api_addr,
        Method::POST,
        "/api/v1/nodes/refresh",
        &bearer,
        Some("{}"),
    )
    .await;
    assert_eq!(r_status, StatusCode::OK);
    assert_eq!(
        nodes_resp["nodes"][0]["local_engine_hint"],
        "desktop_bridge_ready"
    );
    assert_eq!(nodes_resp["nodes"][0]["models"][0]["id"], "portable-model");

    // Rejects invalid desktop_config_dir without echoing raw path.
    let bad_body = json!({
        "max_in_flight_per_worker": 1,
        "max_queue_depth": 16,
        "preferred_lan_interface": null,
        "mdns_enabled": true,
        "hourly_net_bench": false,
        "desktop_config_dir": "\\\\evil-host\\share\\cfg",
    })
    .to_string();
    let (b_status, b_resp) = send_local_http(
        api_addr,
        Method::POST,
        "/api/v1/config/network",
        &bearer,
        Some(&bad_body),
    )
    .await;
    assert_eq!(b_status, StatusCode::BAD_REQUEST);
    assert!(!b_resp.to_string().contains("evil-host"));

    let _ = sd_tx.send(true);
    let _ = poller.await;
    let _ = api_task.await;
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&portable_desktop_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_nodes_changed_signals_in_flight_transitions_and_agent_counters() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "live-sse-model".to_owned(),
        stream_tokens: 1,
        token_text_prefix: "sse-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let prefill_gate = Arc::new(tokio::sync::Notify::new());
    llama.set_prefill_gate(Some(Arc::clone(&prefill_gate)));

    let root = temp_dir("live_sse");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "SSE PC").expect("id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let (agent, _secret) = agents
        .create_agent("sse-app", "SSE App", None, None, 1_766_800_000_000)
        .expect("create agent");

    let coord = Coordinator::new(
        Arc::clone(&id),
        peers,
        Arc::clone(&agents),
        RouterConfigV1::default(),
        CoordinatorConfig {
            mtls_config: MtlsConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..MtlsConfig::default()
            },
            ..CoordinatorConfig::default()
        },
    );
    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&id),
            WorkerConfig {
                llama_server_port: llama.port(),
                llama_port_explicit: true,
                ollama_port: 59989,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                inventory_refresh_interval: Duration::from_secs(30),
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    let (sd_tx, sd_rx) = watch::channel(false);
    let poller = coord.register_local_worker(worker, sd_rx).await;

    let mut nodes_rx = coord.subscribe_nodes_changed();
    let coord_ref = Arc::clone(&coord);
    let agent_clone = agent.clone();
    let req_task = tokio::spawn(async move {
        coord_ref
            .execute_chat(
                json!({
                    "model": "live-sse-model",
                    "stream": false,
                    "messages": [{ "role": "user", "content": "hi" }]
                }),
                Some(&agent_clone),
            )
            .await
    });

    llama.wait_for_request_start(1).await;

    // 1. Signal emitted on acquire while `in_flight == 1`.
    let sig_start = timeout(Duration::from_secs(2), nodes_rx.recv())
        .await
        .expect("nodes_changed acquire timeout");
    assert!(sig_start.is_ok(), "expected nodes_changed on acquire");
    let mid_nodes = coord.nodes_snapshot();
    assert_eq!(mid_nodes.len(), 1);
    assert_eq!(mid_nodes[0].in_flight, 1);

    // Release upstream request and await completion.
    prefill_gate.notify_waiters();
    let exec = req_task
        .await
        .expect("join chat task")
        .expect("chat succeeded");
    assert!(matches!(
        exec,
        CoordinatorExecution::Buffered { status: 200, .. }
    ));

    // 2. Signal emitted on release/record while `in_flight == 0` and agent counter incremented.
    let sig_end = timeout(Duration::from_secs(2), nodes_rx.recv())
        .await
        .expect("nodes_changed release timeout");
    assert!(sig_end.is_ok(), "expected nodes_changed on release");
    let end_nodes = coord.nodes_snapshot();
    assert_eq!(end_nodes.len(), 1);
    assert_eq!(end_nodes[0].in_flight, 0);
    let updated_agents = agents.list_agents().expect("list agents");
    assert_eq!(updated_agents[0].requests_total, 1);

    let _ = sd_tx.send(true);
    let _ = poller.await;
    let _ = fs::remove_dir_all(&root);
}
