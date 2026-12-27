//! Stage 2 anti-log-leak privacy test.
//!
//! Runs in its own integration test binary so a global `TRACE`-level `tracing_subscriber`
//! captures every event across all Tokio tasks while streaming inference payloads through
//! `WorkerAgent` over mTLS. Verifies that prompt and reply sentinels never appear in logs.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use speedia_router_core::{PeerStore, RouterPaths};
use speedia_router_net::{
    LanPolicy, MtlsConfig, MtlsServer, NodeIdentity, WorkerAgent, WorkerConfig, connect_mtls,
};
use speedia_router_protocol::{
    EngineKind, InferenceKind, InferenceRequest, PairedPeerV1, PeerRole, PeerStatus, WireMessage,
};
use tokio::time::timeout;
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
    let dir = std::env::temp_dir().join(format!("speedia_s2_privacy_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[tokio::test]
async fn stage2_trace_logs_never_leak_prompts_or_model_replies() {
    let log_buf = SharedLogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(log_buf.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("install TRACE capturer");

    let prompt_sentinel = "SUPER_SECRET_USER_PROMPT_9f8e7d";
    let reply_sentinel = "SUPER_SECRET_MODEL_REPLY_1a2b3c";

    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        token_text_prefix: reply_sentinel.to_owned(),
        stream_tokens: 2,
        ..FakeLlamaConfig::default()
    })
    .await;

    let w_root = temp_dir("worker");
    let c_root = temp_dir("coord");
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let c_paths = RouterPaths::from_base_dir(&c_root);
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let c_id = Arc::new(NodeIdentity::load_or_create(&c_paths, "Coord").expect("c id"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let c_peers = Arc::new(PeerStore::open(c_paths.paired_peers_path()).expect("c peers"));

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

    let mtls_cfg = MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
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
        .expect("bind"),
    );
    let addr = server.local_addr();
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

    let srv_ref = Arc::clone(&server);
    let w_ref = Arc::clone(&worker);
    tokio::spawn(async move {
        if let Ok(s) = srv_ref.accept_session().await {
            let _ = w_ref.serve_session(s).await;
        }
    });

    let mut coord = connect_mtls(addr, c_id, c_peers, PeerRole::Coordinator, mtls_cfg)
        .await
        .expect("connect");

    let req = WireMessage::InferenceRequest(InferenceRequest {
        request_id: "req-privacy-1".to_owned(),
        engine: Some(EngineKind::LlamaCpp),
        model: "qwen3-8b".to_owned(),
        kind: InferenceKind::ChatCompletions,
        stream: true,
        body_json: format!(
            r#"{{"model":"qwen3-8b","stream":true,"messages":[{{"role":"user","content":"{prompt_sentinel}"}}]}}"#
        ),
    });
    tracing::debug!(?req, "dispatching redacted inference request");
    coord.send_message(&req).await.expect("send req");

    let mut collected = String::new();
    loop {
        match timeout(Duration::from_secs(5), coord.recv_message())
            .await
            .expect("timeout")
            .expect("recv")
        {
            WireMessage::InventoryUpdate(_) | WireMessage::InferenceResponseStart(_) => continue,
            WireMessage::InferenceChunk(c) => {
                tracing::debug!(?c, "received redacted inference chunk");
                collected.push_str(&c.data);
            }
            WireMessage::InferenceEnd(_) => break,
            other => panic!("unexpected frame: {other:?}"),
        }
    }
    assert!(collected.contains(reply_sentinel));

    let logs = {
        let guard = log_buf.buf.lock().expect("lock logs");
        String::from_utf8_lossy(&guard).into_owned()
    };
    assert!(!logs.is_empty(), "expected tracing events");
    assert!(
        !logs.contains(prompt_sentinel),
        "PROMPT SENTINEL LEAKED INTO TRACE LOGS!"
    );
    assert!(
        !logs.contains(reply_sentinel),
        "REPLY SENTINEL LEAKED INTO TRACE LOGS!"
    );

    let _ = fs::remove_dir_all(&w_root);
    let _ = fs::remove_dir_all(&c_root);
}
