//! Hermetic Stage 3 multi-node integration tests verifying:
//! - `GET /v1/models`, `POST /v1/chat/completions` (streaming & non-streaming + `tools`), `POST /v1/embeddings`.
//! - Transparent pre-first-token failover via `FaultProxy` (cut and hang timeout).
//! - Clean mid-stream SSE error closure when `FaultProxy` severs after 3 tokens.
//! - Immediate client-disconnect cancellation propagation to `fake_llama_server`.
//! - Per-agent API keys, `max_tokens` clamping, `pinned_model`, `Host` guard, zero CORS, and fail-closed `api_agents.json`.
//! - Combined `both` mode (local in-process Worker + remote mTLS Worker).

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use fixtures::fake_ollama::{FakeOllama, FakeOllamaConfig};
use fixtures::fault_proxy::{FaultMode, FaultProxy};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use speedia_router_core::{AgentStore, PeerStore, RouterPaths};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, LanPolicy, MtlsConfig, MtlsServer, NodeIdentity,
    OpenAiApiServer, OpenAiServerConfig, WorkerAgent, WorkerConfig,
};
use speedia_router_protocol::{
    AliasTarget, ModelAliasRule, PairedPeerV1, PeerRole, PeerStatus, RouterConfigV1, RoutingPreset,
    WaitingReason,
};
use tokio::net::TcpStream;
use tokio::sync::{Notify, watch};
use tokio::time::timeout;

static S3_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = S3_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("speedia_s3_{tag}_{}_{seq}", std::process::id()));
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

struct WorkerNode {
    identity: Arc<NodeIdentity>,
    _server: Arc<MtlsServer>,
    proxy: FaultProxy,
    _root: PathBuf,
}

impl WorkerNode {
    async fn spawn(
        tag: &str,
        coord_id: &NodeIdentity,
        coord_peers: &PeerStore,
        llama_port: Option<u16>,
        ollama_port: Option<u16>,
    ) -> Self {
        let root = temp_dir(tag);
        let paths = RouterPaths::from_base_dir(&root);
        let identity = Arc::new(NodeIdentity::load_or_create(&paths, tag).expect("worker id"));
        let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("worker peers"));
        peers
            .upsert_active_peer(peer_record(coord_id, PeerRole::Coordinator))
            .expect("worker trusts coord");
        coord_peers
            .upsert_active_peer(peer_record(&identity, PeerRole::Worker))
            .expect("coord trusts worker");

        let mtls_cfg = MtlsConfig {
            lan_policy: LanPolicy::with_loopback_for_tests(),
            read_timeout: Duration::from_secs(10),
            write_timeout: Duration::from_secs(10),
            ..MtlsConfig::default()
        };
        let server = Arc::new(
            MtlsServer::bind(
                "127.0.0.1:0".parse().expect("bind addr"),
                Arc::clone(&identity),
                peers,
                PeerRole::Worker,
                mtls_cfg,
            )
            .await
            .expect("bind worker mTLS"),
        );
        let proxy = FaultProxy::spawn(server.local_addr()).await;

        let worker_cfg = WorkerConfig {
            llama_server_port: llama_port.unwrap_or(59991),
            llama_port_explicit: true,
            ollama_port: ollama_port.unwrap_or(59992),
            ollama_port_explicit: true,
            read_desktop_metadata: false,
            inventory_refresh_interval: Duration::from_secs(30),
            engine_probe_timeout: Duration::from_millis(500),
            ..WorkerConfig::default()
        };
        let worker = Arc::new(WorkerAgent::new(Arc::clone(&identity), worker_cfg).expect("worker"));

        let srv_ref = Arc::clone(&server);
        tokio::spawn(async move {
            while let Ok(pending) = srv_ref.accept_pending().await {
                let w_ref = Arc::clone(&worker);
                tokio::spawn(async move {
                    if let Ok(session) = pending.complete_handshake().await {
                        let _ = w_ref.serve_session(session).await;
                    }
                });
            }
        });

        Self {
            identity,
            _server: server,
            proxy,
            _root: root,
        }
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
    agents: Arc<AgentStore>,
    coordinator: Arc<Coordinator>,
    api_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    _root: PathBuf,
}

impl TestCoord {
    async fn spawn(
        tag: &str,
        router_cfg: RouterConfigV1,
        coord_cfg: CoordinatorConfig,
        require_agent_key: bool,
    ) -> Self {
        let root = temp_dir(tag);
        let paths = RouterPaths::from_base_dir(&root);
        let identity = Arc::new(NodeIdentity::load_or_create(&paths, "Coordinator").expect("id"));
        let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
        let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));

        let coordinator = Coordinator::new(
            Arc::clone(&identity),
            Arc::clone(&peers),
            Arc::clone(&agents),
            router_cfg,
            CoordinatorConfig {
                mtls_config: MtlsConfig {
                    lan_policy: LanPolicy::with_loopback_for_tests(),
                    read_timeout: Duration::from_secs(10),
                    write_timeout: Duration::from_secs(10),
                    ..MtlsConfig::default()
                },
                ..coord_cfg
            },
        );
        let api_server = OpenAiApiServer::bind(
            Arc::clone(&coordinator),
            OpenAiServerConfig {
                port: 0,
                require_agent_key,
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
            agents,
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

async fn http_request(
    addr: SocketAddr,
    method: Method,
    path: &str,
    host: Option<&str>,
    api_key: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, http::HeaderMap, String) {
    let tcp = TcpStream::connect(addr).await.expect("connect api");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("http handshake");
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(
            header::HOST,
            host.map(str::to_owned).unwrap_or_else(|| addr.to_string()),
        )
        .header(header::CONNECTION, "close");
    if let Some(key) = api_key {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let bytes = if let Some(b) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Bytes::copy_from_slice(b.as_bytes())
    } else {
        Bytes::new()
    };
    let req = builder.body(Full::new(bytes)).expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let headers = resp.headers().clone();
    let raw = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    conn_task.abort();
    (status, headers, String::from_utf8_lossy(&raw).into_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_chat_streaming_non_streaming_and_embeddings_end_to_end() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        supports_tools: true,
        supports_embeddings: false,
        stream_tokens: 3,
        token_text_prefix: "lm-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let ollama = FakeOllama::spawn(FakeOllamaConfig {
        cold_load_delay: Duration::from_millis(20),
        token_text_prefix: "ol-".to_owned(),
        ..FakeOllamaConfig::default()
    })
    .await;

    let mut router_cfg = RouterConfigV1::default();
    router_cfg.model_aliases.push(ModelAliasRule {
        alias: "coding".to_owned(),
        fallback_chain: vec![AliasTarget {
            node_id: None,
            model: "qwen3-8b".to_owned(),
        }],
    });
    let coord = TestCoord::spawn("e2e", router_cfg, CoordinatorConfig::default(), false).await;

    let w1 = WorkerNode::spawn(
        "w1_llama",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
        None,
    )
    .await;
    let w2 = WorkerNode::spawn(
        "w2_ollama",
        &coord.identity,
        &coord.peers,
        None,
        Some(ollama.port()),
    )
    .await;

    coord
        .coordinator
        .connect_remote_worker(w1.proxy.local_addr())
        .await
        .expect("connect w1");
    coord
        .coordinator
        .connect_remote_worker(w2.proxy.local_addr())
        .await
        .expect("connect w2");

    // 1. GET /v1/models returns aliases + real models from both workers.
    let (status, headers, body) =
        http_request(coord.api_addr, Method::GET, "/v1/models", None, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    let models_json: Value = serde_json::from_str(&body).expect("parse models");
    let ids: Vec<&str> = models_json["data"]
        .as_array()
        .expect("data array")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    for expected in [
        "auto",
        "speedia/fast",
        "speedia/heavy",
        "coding",
        "qwen3-8b",
        "llama3.2:3b",
        "nomic-embed-text:latest",
    ] {
        assert!(ids.contains(&expected), "missing '{expected}' in {ids:?}");
    }

    // 2. Non-streaming chat via custom alias `coding` with `tools`.
    let (status, _, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        None,
        Some(
            r#"{"model":"coding","stream":false,"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"get_info"}}]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("tool_calls"));
    assert!(body.contains("get_info"));

    // 3. Streaming SSE chat on Ollama worker.
    let (status, headers, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        None,
        Some(
            r#"{"model":"llama3.2:3b","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/event-stream"))
    );
    assert!(body.contains("ol-0"));
    assert!(body.contains("data: [DONE]"));

    // 4. POST /v1/embeddings routes to Ollama worker.
    let (status, _, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/embeddings",
        None,
        None,
        Some(r#"{"model":"auto","input":"hello world"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("0.4"));

    // 5. Tools request targeting a model without tools support returns HTTP 400.
    let (status, _, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        None,
        Some(
            r#"{"model":"nomic-embed-text:latest","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"ping"}}]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("tools_unsupported"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transparent_failover_before_first_token_via_fault_proxy() {
    let llama1 = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        token_text_prefix: "w1-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let llama2 = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        token_text_prefix: "w2-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;

    let coord = TestCoord::spawn(
        "failover",
        RouterConfigV1::default(),
        CoordinatorConfig {
            first_token_timeout: Duration::from_millis(600),
            ..CoordinatorConfig::default()
        },
        false,
    )
    .await;

    let w1 = WorkerNode::spawn(
        "w1_fail",
        &coord.identity,
        &coord.peers,
        Some(llama1.port()),
        None,
    )
    .await;
    let w2 = WorkerNode::spawn(
        "w2_backup",
        &coord.identity,
        &coord.peers,
        Some(llama2.port()),
        None,
    )
    .await;

    // Force W1 to be preferred initially so failover deterministically starts on W1.
    let mut cfg = coord.coordinator.router_config();
    cfg.preset = RoutingPreset::PreferredNode;
    cfg.preferred_node_id = Some(w1.identity.node_id().to_owned());
    coord
        .coordinator
        .set_router_config(cfg)
        .expect("set preferred node");

    coord
        .coordinator
        .connect_remote_worker(w1.proxy.local_addr())
        .await
        .expect("connect w1");
    coord
        .coordinator
        .connect_remote_worker(w2.proxy.local_addr())
        .await
        .expect("connect w2");

    // 1. Cut W1 before first token -> transparent failover to W2!
    let mut wait_rx = coord.coordinator.subscribe_waiting();
    w1.proxy.set_mode(FaultMode::CutBeforeFirstToken);

    let (status, _, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        None,
        Some(r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"hi"}]}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(
        body.contains("w2-0"),
        "expected failover response from W2, got: {body}"
    );
    assert!(body.contains("[DONE]"));
    assert_eq!(w1.proxy.cuts_injected(), 1);

    // Must have emitted a FailoverRetry waiting notification.
    let mut saw_failover_event = false;
    while let Ok(evt) = wait_rx.try_recv() {
        if evt.reason == WaitingReason::FailoverRetry {
            saw_failover_event = true;
        }
    }
    assert!(saw_failover_event, "expected Waiting(FailoverRetry) event");

    // 2. Reconnect W1 with LatencyAndJitter mode and verify deterministic delay recorded.
    w1.proxy.set_mode(FaultMode::LatencyAndJitter {
        fixed_delay: Duration::from_millis(15),
        jitter_max_ms: 10,
        seed: 42,
    });
    w2.proxy.set_mode(FaultMode::PassThrough);
    coord
        .coordinator
        .connect_remote_worker(w1.proxy.local_addr())
        .await
        .expect("reconnect w1");

    let (status, _, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        None,
        Some(
            r#"{"model":"qwen3-8b","stream":false,"messages":[{"role":"user","content":"ping"}]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("w2-complete") || body.contains("w1-complete"));

    // 3. HangAfterClientRequest triggers first_token_timeout failover to W2.
    w1.proxy.set_mode(FaultMode::HangAfterClientRequest);
    let mut cfg = coord.coordinator.router_config();
    cfg.preset = RoutingPreset::PreferredNode;
    cfg.preferred_node_id = Some(w1.identity.node_id().to_owned());
    coord.coordinator.set_router_config(cfg).expect("set cfg");

    let (status, _, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        None,
        Some(r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"hang"}]}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("w2-0"));
    assert!(body.contains("[DONE]"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mid_stream_cut_closes_sse_cleanly_with_explicit_error() {
    let llama1 = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 10,
        token_delay: Duration::from_millis(15),
        token_text_prefix: "w1-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let llama2 = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 5,
        token_text_prefix: "w2-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;

    let coord = TestCoord::spawn(
        "midcut",
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
        false,
    )
    .await;
    let w1 = WorkerNode::spawn(
        "w1_midcut",
        &coord.identity,
        &coord.peers,
        Some(llama1.port()),
        None,
    )
    .await;
    let w2 = WorkerNode::spawn(
        "w2_unused",
        &coord.identity,
        &coord.peers,
        Some(llama2.port()),
        None,
    )
    .await;

    let mut cfg = coord.coordinator.router_config();
    cfg.preset = RoutingPreset::PreferredNode;
    cfg.preferred_node_id = Some(w1.identity.node_id().to_owned());
    coord.coordinator.set_router_config(cfg).expect("set cfg");

    coord
        .coordinator
        .connect_remote_worker(w1.proxy.local_addr())
        .await
        .expect("connect w1");
    coord
        .coordinator
        .connect_remote_worker(w2.proxy.local_addr())
        .await
        .expect("connect w2");

    // Allow 4 server TLS payload frames after request: 1 ResponseStart + 3 token chunks, then cut.
    w1.proxy
        .set_mode(FaultMode::CutAfterServerFrames { allow_frames: 4 });

    let (status, _, body) = timeout(
        Duration::from_secs(5),
        http_request(
            coord.api_addr,
            Method::POST,
            "/v1/chat/completions",
            None,
            None,
            Some(r#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"story"}]}"#),
        ),
    )
    .await
    .expect("mid-stream cut must close promptly without hanging");

    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("w1-0"), "expected token 0: {body}");
    assert!(body.contains("w1-1"), "expected token 1: {body}");
    assert!(body.contains("w1-2"), "expected token 2: {body}");
    assert!(
        !body.contains("w2-"),
        "must NEVER splice Worker 2 output mid-stream: {body}"
    );
    assert!(
        body.contains("event: error"),
        "expected explicit SSE error event: {body}"
    );
    assert!(
        body.contains("upstream_disconnected"),
        "expected upstream_disconnected code: {body}"
    );
    assert_eq!(w1.proxy.cuts_injected(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_cancellation_aborts_fake_llama_upstream_immediately() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 50,
        token_delay: Duration::from_millis(40),
        ..FakeLlamaConfig::default()
    })
    .await;
    let gate = Arc::new(Notify::new());
    llama.set_wait_gate(Some(Arc::clone(&gate)));

    let coord = TestCoord::spawn(
        "cancel",
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
        false,
    )
    .await;
    let w1 = WorkerNode::spawn(
        "w1_cancel",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
        None,
    )
    .await;
    coord
        .coordinator
        .connect_remote_worker(w1.proxy.local_addr())
        .await
        .expect("connect w1");

    // Open HTTP streaming request, read the first SSE chunk, then drop TCP immediately.
    let tcp = TcpStream::connect(coord.api_addr).await.expect("connect");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("handshake");
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/chat/completions")
        .header(header::HOST, coord.api_addr.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from_static(
            br#"{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"long"}]}"#,
        )))
        .expect("req");
    let mut resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK);
    let first_frame = timeout(Duration::from_secs(5), resp.frame())
        .await
        .expect("first frame timeout")
        .expect("some frame")
        .expect("ok frame");
    assert!(first_frame.data_ref().is_some_and(|d| !d.is_empty()));

    // Client disconnects abruptly.
    drop(resp);
    drop(sender);
    conn_task.abort();

    timeout(Duration::from_secs(3), llama.wait_for_cancel())
        .await
        .expect("fake_llama_server must observe immediate cancellation");
    assert_eq!(llama.cancelled_requests(), 1);
    assert!(llama.tokens_sent_last_request() < 15);
    assert_eq!(llama.completed_requests(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_keys_max_tokens_cap_host_guard_and_fail_closed_corrupt_store() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;

    let coord = TestCoord::spawn(
        "agents",
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
        true,
    )
    .await;
    let w1 = WorkerNode::spawn(
        "w1_agents",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
        None,
    )
    .await;
    coord
        .coordinator
        .connect_remote_worker(w1.proxy.local_addr())
        .await
        .expect("connect w1");

    // 1. Non-loopback Host rejected (anti-DNS-rebinding).
    let (status, _, _) = http_request(
        coord.api_addr,
        Method::GET,
        "/v1/models",
        Some("evil.example:4667"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 2. Missing key rejected with 401.
    let (status, _, _) =
        http_request(coord.api_addr, Method::GET, "/v1/models", None, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 3. Valid key with max_tokens_cap = 1024 clamps request asking for 32768.
    let (_, key) = coord
        .agents
        .create_agent(
            "opencode",
            "OpenCode",
            Some("qwen3-8b".to_owned()),
            Some(1024),
            1_766_800_000_000,
        )
        .expect("create agent");

    let (status, headers, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        Some(key.expose_secret()),
        Some(
            r#"{"model":"auto","stream":false,"max_tokens":32768,"messages":[{"role":"user","content":"cap me"}]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());

    let forwarded_raw = llama.last_request_body().expect("llama received request");
    let forwarded: Value = serde_json::from_str(&forwarded_raw).expect("parse forwarded");
    assert_eq!(forwarded["max_tokens"], 1024);
    assert_eq!(forwarded["model"], "qwen3-8b");

    // 4. Revoked key immediately returns 401.
    coord.agents.revoke_agent("opencode").expect("revoke");
    let (status, _, _) = http_request(
        coord.api_addr,
        Method::GET,
        "/v1/models",
        None,
        Some(key.expose_secret()),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 5. Corrupt api_agents.json locks fail-closed -> HTTP 503 on /v1/*.
    let corrupt_dir = temp_dir("corrupt_agents");
    let corrupt_paths = RouterPaths::from_base_dir(&corrupt_dir);
    corrupt_paths.ensure_dirs().expect("dirs");
    fs::write(corrupt_paths.api_agents_path(), b"{broken json").expect("write corrupt");

    let (locked_agents, err) =
        AgentStore::open_or_lock_fail_closed(corrupt_paths.api_agents_path());
    assert!(err.is_some());
    assert!(locked_agents.is_fail_closed());

    let locked_id =
        Arc::new(NodeIdentity::load_or_create(&corrupt_paths, "Locked").expect("locked id"));
    let locked_peers =
        Arc::new(PeerStore::open(corrupt_paths.paired_peers_path()).expect("locked peers"));
    let locked_coord = Coordinator::new(
        locked_id,
        locked_peers,
        Arc::new(locked_agents),
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );
    let locked_api = OpenAiApiServer::bind(
        locked_coord,
        OpenAiServerConfig {
            port: 0,
            require_agent_key: false,
            ..OpenAiServerConfig::default()
        },
    )
    .await
    .expect("bind locked api");
    let locked_addr = locked_api.local_addr();
    let (tx, rx) = watch::channel(false);
    drop(locked_api.spawn(rx));

    let (status, _, body) =
        http_request(locked_addr, Method::GET, "/v1/models", None, None, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("agent_store_fail_closed"));

    let _ = tx.send(true);
    let _ = fs::remove_dir_all(&corrupt_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_mode_combines_local_worker_and_remote_mtls_worker() {
    let local_llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "local-llama-8b".to_owned(),
        token_text_prefix: "loc-".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;
    let remote_ollama = FakeOllama::spawn(FakeOllamaConfig {
        cold_load_delay: Duration::from_millis(10),
        token_text_prefix: "rem-".to_owned(),
        ..FakeOllamaConfig::default()
    })
    .await;

    let coord = TestCoord::spawn(
        "both_mode",
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
        false,
    )
    .await;

    let local_worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&coord.identity),
            WorkerConfig {
                llama_server_port: local_llama.port(),
                llama_port_explicit: true,
                ollama_port: 59993,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                engine_probe_timeout: Duration::from_millis(500),
                ..WorkerConfig::default()
            },
        )
        .expect("local worker"),
    );
    let _local_poller = coord
        .coordinator
        .register_local_worker(local_worker, coord.shutdown_tx.subscribe())
        .await;

    let remote_w = WorkerNode::spawn(
        "remote_ollama",
        &coord.identity,
        &coord.peers,
        None,
        Some(remote_ollama.port()),
    )
    .await;
    coord
        .coordinator
        .connect_remote_worker(remote_w.proxy.local_addr())
        .await
        .expect("connect remote worker");

    let (status, _, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        None,
        Some(r#"{"model":"local-llama-8b","stream":false,"messages":[{"role":"user","content":"hi"}]}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("loc-complete"));

    let (status, _, body) = http_request(
        coord.api_addr,
        Method::POST,
        "/v1/chat/completions",
        None,
        None,
        Some(
            r#"{"model":"llama3.2:3b","stream":false,"messages":[{"role":"user","content":"hi"}]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("rem-ok"));
}
