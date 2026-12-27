//! Criterion 7 — Anti-log-leak privacy test.
//!
//! Runs in its own integration test binary so a global `TRACE`-level `tracing_subscriber`
//! captures every single log event across all Tokio tasks during:
//! - First-boot Ed25519 identity creation and reload
//! - Flow A manual-code + SAS pairing
//! - Flow B 1-line CLI token pairing
//! - Authenticated mTLS session messaging and peer revocation
//!
//! Verifies that zero secret sentinels (manual pairing code, CLI token, 128-bit secret,
//! or private key PEM material) ever appear in captured logs.

use std::fs;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use speedia_router_core::{PeerStore, RouterPaths};
use speedia_router_net::{
    LanPolicy, ManualClock, MtlsConfig, MtlsServer, NodeIdentity, PairingConfig, PairingServer,
    connect_mtls, pair_join_cli_token, pair_join_manual,
};
use speedia_router_protocol::{PeerRole, WireMessage};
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
    let dir =
        std::env::temp_dir().join(format!("speedia_log_privacy_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[tokio::test]
async fn criterion7_logs_never_leak_manual_codes_cli_tokens_or_private_keys() {
    let log_buf = SharedLogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(log_buf.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("install global TRACE log capturer");

    let w_root = temp_dir("worker");
    let c1_root = temp_dir("coord_a");
    let c2_root = temp_dir("coord_b");
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let c1_paths = RouterPaths::from_base_dir(&c1_root);
    let c2_paths = RouterPaths::from_base_dir(&c2_root);

    let worker_id =
        Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker Secret").expect("worker id"));
    let coord_a_id =
        Arc::new(NodeIdentity::load_or_create(&c1_paths, "Coord A").expect("coord A id"));
    let coord_b_id =
        Arc::new(NodeIdentity::load_or_create(&c2_paths, "Coord B").expect("coord B id"));

    // Extract private key body sentinels from disk to verify they never leak into logs.
    let worker_key_pem =
        fs::read_to_string(w_paths.node_private_key_path()).expect("read worker private key");
    let key_body_lines: Vec<String> = worker_key_pem
        .lines()
        .filter(|l| !l.starts_with("-----") && l.len() >= 12)
        .map(ToOwned::to_owned)
        .collect();
    assert!(!key_body_lines.is_empty());

    let worker_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let coord_a_peers = Arc::new(PeerStore::open(c1_paths.paired_peers_path()).expect("c1 peers"));
    let coord_b_peers = Arc::new(PeerStore::open(c2_paths.paired_peers_path()).expect("c2 peers"));

    let clock = Arc::new(ManualClock::new(1_766_800_000_000));
    let pair_cfg = PairingConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        confirmation_timeout: Duration::from_secs(5),
        ..PairingConfig::default()
    };
    let loopback: SocketAddr = "127.0.0.1:0".parse().expect("addr");

    // 1. Flow A pairing (manual code + SAS)
    let server_a = PairingServer::bind(
        loopback,
        Arc::clone(&worker_id),
        Arc::clone(&worker_peers),
        PeerRole::Worker,
        clock.clone(),
        pair_cfg.clone(),
    )
    .await
    .expect("bind pairing server A");
    let addr_a = server_a.local_addr();
    let opened_a = server_a.open_window(addr_a).expect("open window A");
    let manual_code_formatted = opened_a.manual_code.expose_formatted();
    let manual_code_raw = manual_code_formatted.replace('-', "");
    let token_a = opened_a.cli_token.expose_token_str().to_owned();

    // Also exercise Debug formatting of secret structs into tracing to ensure redaction holds.
    tracing::debug!(
        code = ?opened_a.manual_code,
        token = ?opened_a.cli_token,
        identity = ?worker_id,
        "debug inspection of redacted pairing objects"
    );

    let srv_a_task =
        tokio::spawn(async move { server_a.accept_one_attempt(|_| async { true }).await });
    pair_join_manual(
        addr_a,
        &manual_code_formatted,
        Arc::clone(&coord_a_id),
        Arc::clone(&coord_a_peers),
        PeerRole::Coordinator,
        clock.clone(),
        pair_cfg.clone(),
        |_| async { true },
    )
    .await
    .expect("Flow A pairing succeeds");
    srv_a_task
        .await
        .expect("join A")
        .expect("worker Flow A succeeds");

    // 2. Flow B pairing (1-line CLI token)
    let server_b = PairingServer::bind(
        loopback,
        Arc::clone(&worker_id),
        Arc::clone(&worker_peers),
        PeerRole::Worker,
        clock.clone(),
        pair_cfg.clone(),
    )
    .await
    .expect("bind pairing server B");
    let addr_b = server_b.local_addr();
    let opened_b = server_b.open_window(addr_b).expect("open window B");
    let token_b = opened_b.cli_token.expose_token_str().to_owned();
    let token_b_payload = token_b
        .strip_prefix("spdr-pair-v1:")
        .expect("token prefix")
        .to_owned();

    let srv_b_task =
        tokio::spawn(async move { server_b.accept_one_attempt(|_| async { false }).await });
    pair_join_cli_token(
        &token_b,
        Arc::clone(&coord_b_id),
        Arc::clone(&coord_b_peers),
        PeerRole::Coordinator,
        clock.clone(),
        pair_cfg,
    )
    .await
    .expect("Flow B pairing succeeds");
    srv_b_task
        .await
        .expect("join B")
        .expect("worker Flow B succeeds");

    // 3. Authenticated mTLS message exchange + revocation
    let mtls_cfg = MtlsConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        ..MtlsConfig::default()
    };
    let mtls_server = Arc::new(
        MtlsServer::bind(
            loopback,
            Arc::clone(&worker_id),
            Arc::clone(&worker_peers),
            PeerRole::Worker,
            mtls_cfg.clone(),
        )
        .await
        .expect("bind mTLS"),
    );
    let mtls_addr = mtls_server.local_addr();
    let srv_ref = Arc::clone(&mtls_server);
    let mtls_task = tokio::spawn(async move {
        let mut s = srv_ref.accept_session().await.expect("accept mTLS");
        let _ = s.recv_message().await.expect("recv ping");
        s.send_message(&WireMessage::Pong {
            seq: 1,
            echoed_unix_ms: 1,
        })
        .await
        .expect("send pong");
    });
    let mut cli = connect_mtls(
        mtls_addr,
        Arc::clone(&coord_b_id),
        Arc::clone(&coord_b_peers),
        PeerRole::Coordinator,
        mtls_cfg,
    )
    .await
    .expect("connect mTLS");
    cli.send_message(&WireMessage::Ping {
        seq: 1,
        sent_unix_ms: 1,
    })
    .await
    .expect("send ping");
    let _ = cli.recv_message().await.expect("recv pong");
    mtls_task.await.expect("join mTLS");
    mtls_server
        .revoke_peer(coord_a_id.node_id(), 1_766_800_999_000)
        .expect("revoke peer");

    // Inspect captured TRACE logs.
    let captured = {
        let guard = log_buf.buf.lock().expect("lock log buffer");
        String::from_utf8_lossy(&guard).into_owned()
    };
    assert!(
        !captured.is_empty(),
        "log capturer must have recorded tracing events"
    );
    let lower_logs = captured.to_ascii_lowercase();

    let mut sentinels = vec![
        ("manual_code_formatted", manual_code_formatted),
        ("manual_code_raw", manual_code_raw),
        ("cli_token_a", token_a),
        ("cli_token_b", token_b),
        ("cli_token_b_payload", token_b_payload),
        ("private_key_header", "BEGIN PRIVATE KEY".to_owned()),
    ];
    for (idx, line) in key_body_lines.into_iter().enumerate() {
        sentinels.push((
            if idx == 0 {
                "private_key_body_0"
            } else {
                "private_key_body"
            },
            line,
        ));
    }

    for (label, secret) in sentinels {
        assert!(
            !captured.contains(&secret) && !lower_logs.contains(&secret.to_ascii_lowercase()),
            "SECRET LEAK DETECTED in TRACE logs for sentinel '{label}'!"
        );
    }

    let _ = fs::remove_dir_all(&w_root);
    let _ = fs::remove_dir_all(&c1_root);
    let _ = fs::remove_dir_all(&c2_root);
}
