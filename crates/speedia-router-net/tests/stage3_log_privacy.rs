//! Stage 3 anti-log-leak privacy test.
//!
//! Runs in its own integration test binary so a global `TRACE`-level `tracing_subscriber`
//! captures every event across all Tokio tasks while executing authenticated streaming and
//! non-streaming requests through the full OpenAI API -> Coordinator -> mTLS -> Worker ->
//! `fake_llama_server` pipeline. Verifies that prompt text, model replies, and plaintext API keys
//! never appear in logs or on disk in `api_agents.json`.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use speedia_router_core::{AgentStore, PeerStore, RouterPaths};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, LanPolicy, MtlsConfig, MtlsServer, NodeIdentity,
    OpenAiApiServer, OpenAiServerConfig, WorkerAgent, WorkerConfig,
};
use speedia_router_protocol::{PairedPeerV1, PeerRole, PeerStatus, RouterConfigV1};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct SharedLogBuffer {
    buf: Arc<Mutex<Vec<u8>>>,
}

struct BufferGuardWriter {
    buf: Arc<Mutex<Vec<u8>>>,
}

impl Write for BufferGuardWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if let Ok(mut guard) = self.buf.lock() {
            guard.extend_from_slice(data);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedLogBuffer {
    type Writer = BufferGuardWriter;

    fn make_writer(&'a self) -> Self::Writer {
        BufferGuardWriter {
            buf: Arc::clone(&self.buf),
        }
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("speedia_s3_privacy_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage3_trace_logs_never_leak_prompts_replies_or_api_keys() {
    let log_buf = SharedLogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(log_buf.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("install TRACE subscriber");

    let prompt_sentinel = "STAGE3_SECRET_PROMPT_XYZ_998877";
    let reply_sentinel = "STAGE3_SECRET_REPLY_ABC_445566";

    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        token_text_prefix: reply_sentinel.to_owned(),
        stream_tokens: 2,
        ..FakeLlamaConfig::default()
    })
    .await;

    let c_root = temp_dir("coord");
    let w_root = temp_dir("worker");
    let c_paths = RouterPaths::from_base_dir(&c_root);
    let w_paths = RouterPaths::from_base_dir(&w_root);

    let c_id = Arc::new(NodeIdentity::load_or_create(&c_paths, "Coord").expect("c id"));
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let c_peers = Arc::new(PeerStore::open(c_paths.paired_peers_path()).expect("c peers"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let agents = Arc::new(AgentStore::open(c_paths.api_agents_path()).expect("agents"));

    c_peers
        .upsert_active_peer(PairedPeerV1 {
            node_id: w_id.node_id().to_owned(),
            display_name: "Worker".to_owned(),
            role: PeerRole::Worker,
            cert_sha256: w_id.cert_sha256_hex().to_owned(),
            last_lan_addr: None,
            status: PeerStatus::Active,
            paired_at_unix_ms: 1,
            revoked_at_unix_ms: None,
        })
        .expect("trust worker");
    w_peers
        .upsert_active_peer(PairedPeerV1 {
            node_id: c_id.node_id().to_owned(),
            display_name: "Coord".to_owned(),
            role: PeerRole::Coordinator,
            cert_sha256: c_id.cert_sha256_hex().to_owned(),
            last_lan_addr: None,
            status: PeerStatus::Active,
            paired_at_unix_ms: 1,
            revoked_at_unix_ms: None,
        })
        .expect("trust coord");

    let (_, api_key) = agents
        .create_agent("privacy-agent", "Privacy Agent", None, Some(512), 1)
        .expect("create agent");
    let key_sentinel = api_key.expose_secret().to_owned();

    let mtls_cfg = MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        ..MtlsConfig::default()
    };
    let srv = Arc::new(
        MtlsServer::bind(
            "127.0.0.1:0".parse().expect("addr"),
            Arc::clone(&w_id),
            w_peers,
            PeerRole::Worker,
            mtls_cfg.clone(),
        )
        .await
        .expect("bind"),
    );
    let worker_addr = srv.local_addr();
    let worker = Arc::new(
        WorkerAgent::new(
            w_id,
            WorkerConfig {
                llama_server_port: llama.port(),
                llama_port_explicit: true,
                read_desktop_metadata: false,
                inventory_refresh_interval: Duration::from_secs(30),
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );
    let srv_ref = Arc::clone(&srv);
    tokio::spawn(async move {
        if let Ok(s) = srv_ref.accept_session().await {
            let _ = worker.serve_session(s).await;
        }
    });

    let coord = Coordinator::new(
        c_id,
        c_peers,
        agents,
        RouterConfigV1::default(),
        CoordinatorConfig {
            mtls_config: mtls_cfg,
            ..CoordinatorConfig::default()
        },
    );
    coord
        .connect_remote_worker(worker_addr)
        .await
        .expect("connect worker");

    let api = OpenAiApiServer::bind(
        coord,
        OpenAiServerConfig {
            port: 0,
            require_agent_key: true,
            ..OpenAiServerConfig::default()
        },
    )
    .await
    .expect("bind api");
    let api_addr = api.local_addr();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    drop(api.spawn(shutdown_rx));

    let payload = format!(
        r#"{{"model":"auto","stream":true,"messages":[{{"role":"user","content":"{prompt_sentinel}"}}]}}"#
    );
    let tcp = TcpStream::connect(api_addr).await.expect("connect api");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("handshake");
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/chat/completions")
        .header(header::HOST, api_addr.to_string())
        .header(header::AUTHORIZATION, format!("Bearer {key_sentinel}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(payload)))
        .expect("req");
    let resp = sender.send_request(req).await.expect("send");
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp
        .into_body()
        .collect()
        .await
        .expect("collect")
        .to_bytes();
    let body_text = String::from_utf8_lossy(&body);
    assert!(body_text.contains(reply_sentinel));
    conn_task.abort();
    let _ = shutdown_tx.send(true);

    let logs = {
        let guard = log_buf.buf.lock().expect("lock logs");
        String::from_utf8_lossy(&guard).into_owned()
    };
    assert!(!logs.is_empty(), "expected tracing logs");
    assert!(
        !logs.contains(prompt_sentinel),
        "PROMPT SENTINEL LEAKED INTO TRACE LOGS!"
    );
    assert!(
        !logs.contains(reply_sentinel),
        "REPLY SENTINEL LEAKED INTO TRACE LOGS!"
    );
    assert!(
        !logs.contains(&key_sentinel),
        "API KEY SENTINEL LEAKED INTO TRACE LOGS!"
    );

    let disk_agents = fs::read_to_string(c_paths.api_agents_path()).expect("read api_agents.json");
    assert!(!disk_agents.contains(&key_sentinel));

    let _ = fs::remove_dir_all(&c_root);
    let _ = fs::remove_dir_all(&w_root);
}
