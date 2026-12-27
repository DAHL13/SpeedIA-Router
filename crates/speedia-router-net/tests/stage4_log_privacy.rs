//! Stage 4 anti-log-leak and metrics privacy test.
//!
//! Runs in its own integration test binary so a global `TRACE`-level `tracing_subscriber`
//! captures every event across all Tokio tasks while executing authenticated streaming chat,
//! passive heartbeat `Ping`/`Pong`, active `bench_remote_worker`, `NetBenchStore` persistence,
//! and `LiveMetricsSnapshot` serialization. Verifies that prompt text, model replies, and
//! plaintext API keys never appear in logs, metrics snapshots, or persisted JSON files.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use serde_json::json;
use speedia_router_core::{AgentStore, NetBenchStore, PeerStore, RouterPaths};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, CoordinatorExecution, HeartbeatConfig, LanPolicy, MtlsConfig,
    MtlsServer, NetBenchConfig, NodeIdentity, WorkerAgent, WorkerConfig,
};
use speedia_router_protocol::{PairedPeerV1, PeerRole, PeerStatus, RouterConfigV1};
use tokio::time::{sleep, timeout};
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
    let dir = std::env::temp_dir().join(format!("speedia_s4_privacy_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage4_metrics_history_and_trace_logs_never_leak_secrets_or_prompts() {
    let log_buf = SharedLogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(log_buf.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("install TRACE subscriber");

    let prompt_sentinel = "STAGE4_SECRET_PROMPT_DO_NOT_LEAK_771122";
    let reply_sentinel = "STAGE4_SECRET_REPLY_DO_NOT_LEAK_334455";

    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        token_text_prefix: reply_sentinel.to_owned(),
        stream_tokens: 3,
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
    let (bench_store, _) =
        NetBenchStore::open(c_paths.net_bench_history_path()).expect("bench store");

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

    let (agent_rec, api_key) = agents
        .create_agent("s4-privacy", "Stage 4 Privacy", None, Some(256), 1)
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
                ollama_port: 59994,
                ollama_port_explicit: true,
                engine_probe_timeout: Duration::from_millis(500),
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
            heartbeat: HeartbeatConfig {
                enabled: true,
                interval: Duration::from_millis(50),
                timeout: Duration::from_millis(500),
                max_missed: 3,
            },
            ..CoordinatorConfig::default()
        },
    );
    let node_id = coord
        .connect_remote_worker(worker_addr)
        .await
        .expect("connect worker");

    // 1. Streaming chat carrying secret sentinels.
    let exec = coord
        .execute_chat(
            json!({
                "model": "auto",
                "stream": true,
                "messages": [{"role": "user", "content": prompt_sentinel}]
            }),
            Some(&agent_rec),
        )
        .await
        .expect("chat");
    let CoordinatorExecution::Stream { mut rx, .. } = exec else {
        panic!("expected stream");
    };
    let mut output_seen = String::new();
    while let Some(chunk) = timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("recv")
    {
        output_seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(output_seen.contains(reply_sentinel));

    // Wait for permit drop & heartbeat RTT sample.
    sleep(Duration::from_millis(120)).await;

    // 2. Active LAN benchmark persisted to net_bench_history.json.
    let _report = coord
        .bench_remote_worker(
            &node_id,
            &NetBenchConfig {
                probes: 5,
                bulk_duration: Duration::from_millis(150),
                ..NetBenchConfig::default()
            },
            Some(&bench_store),
        )
        .await
        .expect("bench");

    let metrics_json =
        serde_json::to_string(&coord.metrics_snapshot()).expect("serialize metrics snapshot");
    let disk_bench =
        fs::read_to_string(c_paths.net_bench_history_path()).expect("read net_bench_history.json");
    let disk_agents = fs::read_to_string(c_paths.api_agents_path()).expect("read api_agents.json");
    let logs = {
        let guard = log_buf.buf.lock().expect("lock logs");
        String::from_utf8_lossy(&guard).into_owned()
    };

    assert!(!logs.is_empty(), "expected tracing logs");
    for (surface, content) in [
        ("TRACE logs", logs.as_str()),
        ("LiveMetricsSnapshot JSON", metrics_json.as_str()),
        ("net_bench_history.json", disk_bench.as_str()),
        ("api_agents.json", disk_agents.as_str()),
    ] {
        assert!(
            !content.contains(prompt_sentinel),
            "PROMPT SENTINEL LEAKED IN {surface}!"
        );
        assert!(
            !content.contains(reply_sentinel),
            "REPLY SENTINEL LEAKED IN {surface}!"
        );
        assert!(
            !content.contains(&key_sentinel),
            "API KEY SENTINEL LEAKED IN {surface}!"
        );
    }

    let _ = fs::remove_dir_all(&c_root);
    let _ = fs::remove_dir_all(&w_root);
}
