//! Hermetic Stage 4 multi-node integration tests verifying:
//! - Active encrypted LAN benchmark verdicts (`Green`, `Yellow`, `Red` HighLatency, `Red` HighJitter) via `FaultProxy`.
//! - Passive heartbeat (`O2`): RTT population via `Ping`/`Pong` and `Offline` transition on missed replies.
//! - Anti-interference hourly benchmark rule: skips with `SkippedBusy` during active streaming inference.
//! - Live inference metrics (`rtt_ms`, `ttft_ms`, `tokens_per_sec`, `requests_ok`, agent counters, recent activity)
//!   feeding `RoutingPreset::Fastest`.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use fixtures::fault_proxy::{FaultMode, FaultProxy};
use serde_json::json;
use speedia_router_core::{AgentStore, NetBenchStore, PeerStore, RouterPaths};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, CoordinatorExecution, HeartbeatConfig, LanPolicy, MtlsConfig,
    MtlsServer, NetBenchConfig, NodeIdentity, WorkerAgent, WorkerConfig,
};
use speedia_router_protocol::{
    NetVerdict, NetVerdictReason, NodeRuntimeState, PairedPeerV1, PeerRole, PeerStatus,
    RouterConfigV1, RoutingPreset,
};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

static S4_SEQ: AtomicU64 = AtomicU64::new(1);
static BENCH_THROUGHPUT_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> =
    std::sync::OnceLock::new();

async fn lock_throughput_bench() -> tokio::sync::MutexGuard<'static, ()> {
    BENCH_THROUGHPUT_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

fn temp_dir(tag: &str) -> PathBuf {
    let seq = S4_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("speedia_s4_{tag}_{}_{seq}", std::process::id()));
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
    _identity: Arc<NodeIdentity>,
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
            llama_server_port: llama_port.unwrap_or(59993),
            llama_port_explicit: true,
            ollama_port: 59994,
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
            _identity: identity,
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
    bench_store: Arc<NetBenchStore>,
    coordinator: Arc<Coordinator>,
    _root: PathBuf,
}

impl TestCoord {
    async fn spawn(tag: &str, router_cfg: RouterConfigV1, heartbeat: HeartbeatConfig) -> Self {
        let root = temp_dir(tag);
        let paths = RouterPaths::from_base_dir(&root);
        let identity = Arc::new(NodeIdentity::load_or_create(&paths, "Coordinator").expect("id"));
        let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
        let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
        let (bench_store, _) =
            NetBenchStore::open(paths.net_bench_history_path()).expect("bench store");
        let bench_store = Arc::new(bench_store);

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
                heartbeat,
                ..CoordinatorConfig::default()
            },
        );

        Self {
            identity,
            peers,
            agents,
            bench_store,
            coordinator,
            _root: root,
        }
    }
}

impl Drop for TestCoord {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self._root);
    }
}

fn fast_bench_cfg() -> NetBenchConfig {
    NetBenchConfig {
        probes: 10,
        bulk_duration: Duration::from_millis(450),
        chunk_raw_bytes: speedia_router_net::DEFAULT_BENCH_CHUNK_RAW_BYTES,
        max_bulk_bytes: 256 * 1024 * 1024,
        probe_timeout: Duration::from_secs(2),
        finish_timeout: Duration::from_secs(10),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn net_bench_classifies_green_yellow_and_red_over_fault_proxy() {
    let _bench_lock = lock_throughput_bench().await;
    let coord = TestCoord::spawn(
        "verdicts",
        RouterConfigV1::default(),
        HeartbeatConfig {
            enabled: false,
            ..HeartbeatConfig::default()
        },
    )
    .await;
    let worker = WorkerNode::spawn("worker_bench", &coord.identity, &coord.peers, None).await;
    let node_id = coord
        .coordinator
        .connect_remote_worker(worker.proxy.local_addr())
        .await
        .expect("connect worker");
    let cfg = fast_bench_cfg();

    // 1. Clean loopback -> Green (phase2_eligible = true).
    worker.proxy.set_mode(FaultMode::PassThrough);
    let green = coord
        .coordinator
        .bench_remote_worker(&node_id, &cfg, Some(&coord.bench_store))
        .await
        .expect("green bench");
    assert_eq!(
        green.sample.verdict,
        NetVerdict::Green,
        "expected Green on clean loopback, got: {:?}",
        green.sample
    );
    assert_eq!(green.sample.reason, NetVerdictReason::OptimalLan);
    assert!(green.sample.phase2_eligible);
    assert!(green.sample.bandwidth_mbps >= 800.0);
    assert!(green.sample.rtt_p95_ms < 2.5);
    assert!(green.sample.jitter_ms < 1.0);

    // 2. Simulated Wi-Fi (~150 Mbps, 4ms delay, 2ms jitter) -> Yellow (phase2_eligible = false).
    worker.proxy.set_mode(FaultMode::RateLimited {
        fixed_delay: Duration::from_millis(4),
        jitter_max_ms: 2,
        max_bandwidth_mbps: 150,
        seed: 7,
    });
    let yellow = coord
        .coordinator
        .bench_remote_worker(&node_id, &cfg, Some(&coord.bench_store))
        .await
        .expect("yellow bench");
    assert_eq!(
        yellow.sample.verdict,
        NetVerdict::Yellow,
        "expected Yellow on 150 Mbps rate limit, got: {:?}",
        yellow.sample
    );
    assert_eq!(
        yellow.sample.reason,
        NetVerdictReason::WifiOrLimitedBandwidth
    );
    assert!(!yellow.sample.phase2_eligible);
    assert!(yellow.sample.bandwidth_mbps < 800.0);

    // 3. High latency (65 ms fixed) -> Red (HighLatency).
    worker.proxy.set_mode(FaultMode::LatencyAndJitter {
        fixed_delay: Duration::from_millis(65),
        jitter_max_ms: 0,
        seed: 1,
    });
    let red_lat = coord
        .coordinator
        .bench_remote_worker(&node_id, &cfg, Some(&coord.bench_store))
        .await
        .expect("high latency bench");
    assert_eq!(
        red_lat.sample.verdict,
        NetVerdict::Red,
        "expected Red on 65 ms latency, got: {:?}",
        red_lat.sample
    );
    assert_eq!(red_lat.sample.reason, NetVerdictReason::HighLatency);
    assert!(!red_lat.sample.phase2_eligible);
    assert!(red_lat.sample.rtt_p95_ms >= 50.0);

    // 4. High jitter (0..60 ms seeded) -> Red (HighJitter).
    worker.proxy.set_mode(FaultMode::LatencyAndJitter {
        fixed_delay: Duration::from_millis(2),
        jitter_max_ms: 60,
        seed: 42,
    });
    let red_jit = coord
        .coordinator
        .bench_remote_worker(&node_id, &cfg, Some(&coord.bench_store))
        .await
        .expect("high jitter bench");
    assert_eq!(
        red_jit.sample.verdict,
        NetVerdict::Red,
        "expected Red on high jitter, got: {:?}",
        red_jit.sample
    );
    assert_eq!(red_jit.sample.reason, NetVerdictReason::HighJitter);
    assert!(!red_jit.sample.phase2_eligible);
    assert!(red_jit.sample.jitter_ms >= 15.0);

    assert_eq!(coord.bench_store.samples_for_node(&node_id).len(), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passive_heartbeat_populates_rtt_and_marks_stalled_worker_offline() {
    let coord = TestCoord::spawn(
        "heartbeat",
        RouterConfigV1::default(),
        HeartbeatConfig {
            enabled: true,
            interval: Duration::from_millis(60),
            timeout: Duration::from_millis(80),
            max_missed: 2,
        },
    )
    .await;
    let worker = WorkerNode::spawn("worker_hb", &coord.identity, &coord.peers, None).await;
    let node_id = coord
        .coordinator
        .connect_remote_worker(worker.proxy.local_addr())
        .await
        .expect("connect worker");

    // Verify passive Ping/Pong populates both rtt_ms and rtt_passive_ms without inference traffic.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let snap = coord.coordinator.metrics_snapshot();
        if let Some(n) = snap.nodes.iter().find(|n| n.node_id == node_id)
            && n.rtt_ms.is_some()
            && n.rtt_passive_ms.is_some()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for passive heartbeat RTT update"
        );
        sleep(Duration::from_millis(20)).await;
    }

    // Hang responses on the proxy -> missed heartbeats must transition worker to Offline.
    worker.proxy.set_mode(FaultMode::HangAfterClientRequest);
    let offline_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let status = coord.coordinator.status_snapshot();
        if let Some(w) = status.workers.iter().find(|w| w.node_id == node_id)
            && w.state == NodeRuntimeState::Offline
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < offline_deadline,
            "timed out waiting for stalled worker to transition Offline via heartbeat"
        );
        sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hourly_bench_skips_when_busy_and_runs_after_stream_finishes() {
    let _bench_lock = lock_throughput_bench().await;
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 4,
        ..FakeLlamaConfig::default()
    })
    .await;
    let gate = Arc::new(Notify::new());
    llama.set_wait_gate(Some(Arc::clone(&gate)));

    let coord = TestCoord::spawn(
        "hourly",
        RouterConfigV1 {
            hourly_net_bench: false,
            ..RouterConfigV1::default()
        },
        HeartbeatConfig {
            enabled: false,
            ..HeartbeatConfig::default()
        },
    )
    .await;
    let worker = WorkerNode::spawn(
        "worker_busy",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
    )
    .await;
    let node_id = coord
        .coordinator
        .connect_remote_worker(worker.proxy.local_addr())
        .await
        .expect("connect worker");
    let bench_cfg = fast_bench_cfg();

    // When disabled, hourly cycle does nothing.
    let disabled_res = coord
        .coordinator
        .run_hourly_bench_cycle(&coord.bench_store, &bench_cfg)
        .await;
    assert!(disabled_res.is_empty());

    // Enable hourly benchmarking and hold a streaming request open mid-flight.
    let mut cfg = coord.coordinator.router_config();
    cfg.hourly_net_bench = true;
    coord
        .coordinator
        .set_router_config(cfg)
        .expect("enable hourly bench");

    let exec = coord
        .coordinator
        .execute_chat(
            json!({
                "model": "qwen3-8b",
                "stream": true,
                "messages": [{"role": "user", "content": "hold mid stream"}]
            }),
            None,
        )
        .await
        .expect("start streaming chat");

    let CoordinatorExecution::Stream {
        mut rx, cancel_tx, ..
    } = exec
    else {
        panic!("expected streaming execution");
    };
    let first = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("first chunk timeout")
        .expect("first chunk present");
    assert!(!first.is_empty());

    // Run hourly cycle WHILE stream is active -> must skip with SkippedBusy!
    let busy_reports = coord
        .coordinator
        .run_hourly_bench_cycle(&coord.bench_store, &bench_cfg)
        .await;
    assert_eq!(busy_reports.len(), 1);
    assert_eq!(busy_reports[0].sample.reason, NetVerdictReason::SkippedBusy);
    assert!(!busy_reports[0].sample.phase2_eligible);

    // Release gate and confirm active stream finishes cleanly without interference.
    gate.notify_waiters();
    let mut saw_done = false;
    while let Some(chunk) = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("stream recv timeout")
    {
        if String::from_utf8_lossy(&chunk).contains("[DONE]") {
            saw_done = true;
        }
    }
    assert!(saw_done, "active stream must complete intact");
    drop(cancel_tx);

    // Wait briefly for permit drop to settle `in_flight_local == 0`.
    let settle_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if coord
            .coordinator
            .status_snapshot()
            .workers
            .iter()
            .all(|w| w.in_flight == 0)
        {
            break;
        }
        assert!(tokio::time::Instant::now() < settle_deadline);
        sleep(Duration::from_millis(10)).await;
    }

    // Now hourly cycle must run cleanly and record a Green sample.
    let idle_reports = coord
        .coordinator
        .run_hourly_bench_cycle(&coord.bench_store, &bench_cfg)
        .await;
    assert_eq!(idle_reports.len(), 1);
    assert_eq!(idle_reports[0].sample.verdict, NetVerdict::Green);
    assert_eq!(coord.bench_store.samples_for_node(&node_id).len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_metrics_record_stream_and_buffered_stats_without_prompts() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        stream_tokens: 5,
        token_delay: Duration::from_millis(5),
        ..FakeLlamaConfig::default()
    })
    .await;

    let coord = TestCoord::spawn(
        "live_metrics",
        RouterConfigV1 {
            preset: RoutingPreset::Fastest,
            ..RouterConfigV1::default()
        },
        HeartbeatConfig {
            enabled: false,
            ..HeartbeatConfig::default()
        },
    )
    .await;
    let (agent, _) = coord
        .agents
        .create_agent("metrics-app", "Metrics App", None, Some(256), 1)
        .expect("create agent");

    let worker = WorkerNode::spawn(
        "worker_metrics",
        &coord.identity,
        &coord.peers,
        Some(llama.port()),
    )
    .await;
    let node_id = coord
        .coordinator
        .connect_remote_worker(worker.proxy.local_addr())
        .await
        .expect("connect worker");

    // 1. Streaming request.
    let exec = coord
        .coordinator
        .execute_chat(
            json!({
                "model": "auto",
                "stream": true,
                "messages": [{"role": "user", "content": "measure stream"}]
            }),
            Some(&agent),
        )
        .await
        .expect("stream chat");
    let CoordinatorExecution::Stream { mut rx, .. } = exec else {
        panic!("expected stream");
    };
    while timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("recv timeout")
        .is_some()
    {}

    // 2. Non-streaming request.
    let exec_buf = coord
        .coordinator
        .execute_chat(
            json!({
                "model": "auto",
                "stream": false,
                "messages": [{"role": "user", "content": "measure buffered"}]
            }),
            Some(&agent),
        )
        .await
        .expect("buffered chat");
    assert!(matches!(exec_buf, CoordinatorExecution::Buffered { .. }));

    // Wait briefly for the spawned stream finisher to record metrics.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let snap = loop {
        let s = coord.coordinator.metrics_snapshot();
        if s.recent_activity.len() >= 2
            && s.nodes
                .iter()
                .any(|n| n.node_id == node_id && n.requests_ok >= 2)
        {
            break s;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for live metrics update: {s:?}"
        );
        sleep(Duration::from_millis(15)).await;
    };

    let node_m = snap
        .nodes
        .iter()
        .find(|n| n.node_id == node_id)
        .expect("node metrics");
    assert_eq!(node_m.in_flight, 0);
    assert!(node_m.ttft_ms.is_some());
    assert!(node_m.tokens_per_sec.is_some_and(|v| v > 0.0));
    assert_eq!(node_m.requests_ok, 2);

    let agent_m = snap
        .agents
        .iter()
        .find(|a| a.agent_id == "metrics-app")
        .expect("agent metrics");
    assert_eq!(agent_m.requests_total, 2);
    assert!(agent_m.last_seen_unix_ms.is_some());
}
