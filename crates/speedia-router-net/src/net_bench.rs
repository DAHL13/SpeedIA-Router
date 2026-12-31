//! Active synthetic LAN benchmark over authenticated TLS 1.3 mTLS links and optional
//! anti-interference hourly scheduler.
//!
//! Measures real encrypted RTT (`p50`/`p95`), jitter, and sustained incompressible throughput
//! (`bandwidth_mbps`) without running in parallel with active inference on the target node.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;
use speedia_router_core::{
    NetBenchInput, NetBenchStore, NetVerdictExplanation, PeerStore, build_bench_sample,
    compute_rtt_stats, explain_net_verdict, now_unix_ms, skipped_busy_sample,
};
use speedia_router_protocol::{
    MAX_NET_BENCH_CHUNKS, MAX_NET_BENCH_PAYLOAD_BYTES, MAX_NET_BENCH_PROBES, NetBenchFinish,
    NetBenchProbe, NetBenchProbeAck, NetBenchReady, NetBenchResult, NetBenchStart,
    NetBenchWindowAck, PeerRole, WireError, WireErrorCode, WireMessage,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::NetError;
use crate::coordinator::Coordinator;
use crate::identity::NodeIdentity;
use crate::mtls::{MtlsConfig, MtlsSession, OutboundWireFrame, connect_mtls};

/// Default number of measured RTT probes per benchmark run (after 1 warmup probe).
pub const DEFAULT_BENCH_PROBES: u16 = 20;

/// Default bulk transfer duration per benchmark run.
pub const DEFAULT_BENCH_BULK_DURATION: Duration = Duration::from_secs(3);

/// Default raw random payload bytes per chunk (125 KiB raw CSPRNG bytes).
///
/// Sized so `(128_000 + header) % 16_384 = 13_332`, ensuring every TLS 1.3 record is well above
/// small RTT-probe thresholds.
pub const DEFAULT_BENCH_CHUNK_RAW_BYTES: usize = 128_000;

/// Default maximum total bytes sent during bulk transfer (512 MiB cap).
pub const DEFAULT_BENCH_MAX_BULK_BYTES: u64 = 512 * 1024 * 1024;

/// Default timeout per RTT probe / handshake frame.
pub const DEFAULT_BENCH_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Default timeout awaiting sliding-window ACKs and final bulk summary.
pub const DEFAULT_BENCH_FINISH_TIMEOUT: Duration = Duration::from_secs(10);

/// Default hourly interval for the optional Advanced Mode scheduler.
pub const DEFAULT_HOURLY_BENCH_INTERVAL: Duration = Duration::from_secs(3600);

/// Maximum unacknowledged bulk chunks allowed in flight on the mTLS link.
pub const BENCH_WINDOW_MAX_IN_FLIGHT: u32 = 16;

/// Maximum idle time on the Worker before an abandoned benchmark releases `bench_in_progress`.
pub(crate) const WORKER_BENCH_IDLE_TIMEOUT: Duration = Duration::from_secs(15);

/// Number of received bulk chunks between Worker sliding-window ACKs.
pub const BENCH_WINDOW_ACK_EVERY: u32 = 4;

/// Tuning parameters for an active mTLS LAN benchmark run.
#[derive(Debug, Clone)]
pub struct NetBenchConfig {
    pub probes: u16,
    pub bulk_duration: Duration,
    pub chunk_raw_bytes: usize,
    pub max_bulk_bytes: u64,
    pub probe_timeout: Duration,
    pub finish_timeout: Duration,
}

impl Default for NetBenchConfig {
    fn default() -> Self {
        Self {
            probes: DEFAULT_BENCH_PROBES,
            bulk_duration: DEFAULT_BENCH_BULK_DURATION,
            chunk_raw_bytes: DEFAULT_BENCH_CHUNK_RAW_BYTES,
            max_bulk_bytes: DEFAULT_BENCH_MAX_BULK_BYTES,
            probe_timeout: DEFAULT_BENCH_PROBE_TIMEOUT,
            finish_timeout: DEFAULT_BENCH_FINISH_TIMEOUT,
        }
    }
}

/// Complete serializable report returned by an active benchmark run or skipped-busy cycle.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NetBenchReport {
    pub node_id: String,
    pub display_name: String,
    pub sample: speedia_router_protocol::NetBenchSampleV1,
    pub probes_sent: u16,
    pub probes_lost: u32,
    pub bytes_transferred: u64,
    pub explanation: NetVerdictExplanation,
}

impl NetBenchReport {
    /// Constructs a `skipped_busy` report when active inference prevents benchmarking.
    pub fn skipped_busy(node_id: &str, display_name: &str, measured_at_unix_ms: u64) -> Self {
        let sample = skipped_busy_sample(measured_at_unix_ms);
        let explanation = explain_net_verdict(sample.reason);
        Self {
            node_id: node_id.to_owned(),
            display_name: display_name.to_owned(),
            sample,
            probes_sent: 0,
            probes_lost: 0,
            bytes_transferred: 0,
            explanation,
        }
    }
}

/// Worker-side per-session state machine serving active LAN benchmarks over mTLS.
///
/// Shares `bench_flag` across all concurrent sessions on the same `WorkerAgent` so new
/// inference requests are mutually excluded while any benchmark is active.
#[derive(Debug)]
pub(crate) struct WorkerNetBenchSession {
    bench_flag: Arc<AtomicBool>,
    owns_bench_flag: bool,
    active_bench_id: Option<String>,
    last_activity: Option<Instant>,
    received_chunks: u32,
    received_bytes: u64,
}

impl Drop for WorkerNetBenchSession {
    fn drop(&mut self) {
        if self.owns_bench_flag {
            self.owns_bench_flag = false;
            self.bench_flag.store(false, Ordering::SeqCst);
        }
    }
}

impl WorkerNetBenchSession {
    pub(crate) fn new(bench_flag: Arc<AtomicBool>) -> Self {
        Self {
            bench_flag,
            owns_bench_flag: false,
            active_bench_id: None,
            last_activity: None,
            received_chunks: 0,
            received_bytes: 0,
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active_bench_id.is_some()
    }

    /// Auto-releases the worker benchmark lock if the peer stalled without sending `NetBenchFinish`.
    pub(crate) fn expire_if_idle(&mut self, max_idle: Duration) -> bool {
        if let Some(last) = self.last_activity
            && last.elapsed() >= max_idle
        {
            self.release_bench_flag();
            return true;
        }
        false
    }

    fn release_bench_flag(&mut self) {
        self.active_bench_id = None;
        self.last_activity = None;
        self.received_chunks = 0;
        self.received_bytes = 0;
        if self.owns_bench_flag {
            self.owns_bench_flag = false;
            self.bench_flag.store(false, Ordering::SeqCst);
        }
    }

    /// Records one received `NetBenchBulk` chunk without requiring an owned payload buffer.
    pub(crate) async fn handle_bulk_meta(
        &mut self,
        bench_id: &str,
        seq: u32,
        payload_bytes: u64,
        outbound_tx: &mpsc::Sender<WireMessage>,
    ) {
        let _ = self.expire_if_idle(WORKER_BENCH_IDLE_TIMEOUT);
        if self.active_bench_id.as_deref() == Some(bench_id) {
            self.last_activity = Some(Instant::now());
            self.received_chunks = self.received_chunks.saturating_add(1);
            self.received_bytes = self.received_bytes.saturating_add(payload_bytes);
            if self.received_chunks.is_multiple_of(BENCH_WINDOW_ACK_EVERY) {
                let _ = outbound_tx
                    .send(WireMessage::NetBenchWindowAck(NetBenchWindowAck {
                        bench_id: bench_id.to_owned(),
                        last_seq: seq,
                        received_chunks: self.received_chunks,
                    }))
                    .await;
            }
        }
    }

    /// Handles `NetBenchStart`, `NetBenchProbe`, `NetBenchBulk`, and `NetBenchFinish`.
    /// Returns `None` if `msg` was consumed as a benchmark frame, or `Some(msg)` otherwise.
    pub(crate) async fn handle_message(
        &mut self,
        msg: WireMessage,
        is_paused: bool,
        in_flight: &AtomicU16,
        outbound_tx: &mpsc::Sender<WireMessage>,
    ) -> Option<WireMessage> {
        let _ = self.expire_if_idle(WORKER_BENCH_IDLE_TIMEOUT);
        match msg {
            WireMessage::NetBenchStart(start) => {
                if is_paused || self.is_active() {
                    let _ = outbound_tx
                        .send(WireMessage::Error(WireError {
                            code: WireErrorCode::WorkerBusy,
                            message: "Worker is busy or paused; skipping LAN benchmark.".to_owned(),
                            request_id: Some(start.bench_id),
                            retryable: true,
                        }))
                        .await;
                    return None;
                }
                if self
                    .bench_flag
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    let _ = outbound_tx
                        .send(WireMessage::Error(WireError {
                            code: WireErrorCode::WorkerBusy,
                            message: "Worker is already running a LAN benchmark.".to_owned(),
                            request_id: Some(start.bench_id),
                            retryable: true,
                        }))
                        .await;
                    return None;
                }
                // SeqCst barrier: re-check in_flight AFTER raising bench_flag.
                if in_flight.load(Ordering::SeqCst) > 0 {
                    self.bench_flag.store(false, Ordering::SeqCst);
                    let _ = outbound_tx
                        .send(WireMessage::Error(WireError {
                            code: WireErrorCode::WorkerBusy,
                            message:
                                "Worker is busy with active inference; skipping LAN benchmark."
                                    .to_owned(),
                            request_id: Some(start.bench_id),
                            retryable: true,
                        }))
                        .await;
                    return None;
                }
                self.owns_bench_flag = true;
                self.active_bench_id = Some(start.bench_id.clone());
                self.last_activity = Some(Instant::now());
                self.received_chunks = 0;
                self.received_bytes = 0;
                let _ = outbound_tx
                    .send(WireMessage::NetBenchReady(NetBenchReady {
                        bench_id: start.bench_id,
                    }))
                    .await;
                None
            }
            WireMessage::NetBenchProbe(probe) => {
                if self.active_bench_id.as_deref() == Some(probe.bench_id.as_str()) {
                    self.last_activity = Some(Instant::now());
                    let _ = outbound_tx
                        .send(WireMessage::NetBenchProbeAck(NetBenchProbeAck {
                            bench_id: probe.bench_id,
                            seq: probe.seq,
                            echoed_unix_ms: probe.sent_unix_ms,
                        }))
                        .await;
                }
                None
            }
            WireMessage::NetBenchBulk(bulk) => {
                self.handle_bulk_meta(
                    &bulk.bench_id,
                    bulk.seq,
                    bulk.payload.len() as u64,
                    outbound_tx,
                )
                .await;
                None
            }
            WireMessage::NetBenchFinish(fin) => {
                if self.active_bench_id.as_deref() == Some(fin.bench_id.as_str()) {
                    let received_chunks = self.received_chunks;
                    let received_bytes = self.received_bytes;
                    self.release_bench_flag();
                    let _ = outbound_tx
                        .send(WireMessage::NetBenchResult(NetBenchResult {
                            bench_id: fin.bench_id,
                            received_chunks,
                            received_bytes,
                        }))
                        .await;
                }
                None
            }
            other => Some(other),
        }
    }
}

/// Generates a single random incompressible raw byte chunk payload.
fn generate_incompressible_payload(raw_bytes: usize) -> Result<Vec<u8>, NetError> {
    let clamped = raw_bytes.clamp(1, MAX_NET_BENCH_PAYLOAD_BYTES);
    let mut raw = vec![0_u8; clamped];
    getrandom::getrandom(&mut raw)
        .map_err(|err| NetError::CryptoProvider(format!("OS RNG failed for net_bench: {err}")))?;
    Ok(raw)
}

fn new_bench_id() -> String {
    let mut rand_bytes = [0_u8; 4];
    let _ = getrandom::getrandom(&mut rand_bytes);
    format!("bench-{:08x}", u32::from_be_bytes(rand_bytes))
}

pub(crate) enum BenchTransport<'a> {
    Session(&'a mut MtlsSession),
    Channel {
        outbound_tx: &'a mpsc::Sender<OutboundWireFrame>,
        rx: &'a mut mpsc::Receiver<WireMessage>,
    },
}

impl BenchTransport<'_> {
    async fn send(&mut self, msg: WireMessage) -> Result<(), NetError> {
        match self {
            Self::Session(session) => session.send_message(&msg).await,
            Self::Channel { outbound_tx, .. } => outbound_tx
                .send(msg.into())
                .await
                .map_err(|_| NetError::ConnectionClosed),
        }
    }

    async fn send_bulk(
        &mut self,
        bench_id: &Arc<str>,
        seq: u32,
        payload: &Arc<[u8]>,
    ) -> Result<(), NetError> {
        match self {
            Self::Session(session) => session.send_net_bench_bulk(bench_id, seq, payload).await,
            Self::Channel { outbound_tx, .. } => outbound_tx
                .send(OutboundWireFrame::SharedNetBenchBulk {
                    bench_id: Arc::clone(bench_id),
                    seq,
                    payload: Arc::clone(payload),
                })
                .await
                .map_err(|_| NetError::ConnectionClosed),
        }
    }

    async fn recv_timeout(&mut self, dur: Duration) -> Result<Option<WireMessage>, NetError> {
        let fut = async {
            match self {
                Self::Session(session) => session.recv_message().await.map(Some),
                Self::Channel { rx, .. } => Ok(rx.recv().await),
            }
        };
        match timeout(dur, fut).await {
            Ok(inner) => inner,
            Err(_) => Err(NetError::Timeout("net_bench frame receive timed out")),
        }
    }
}

pub(crate) async fn execute_bench_protocol(
    node_id: &str,
    display_name: &str,
    bench_id: String,
    transport: &mut BenchTransport<'_>,
    config: &NetBenchConfig,
) -> Result<NetBenchReport, NetError> {
    let probes = config.probes.clamp(1, MAX_NET_BENCH_PROBES);
    let payload: Arc<[u8]> = Arc::from(generate_incompressible_payload(config.chunk_raw_bytes)?);
    let shared_bench_id: Arc<str> = Arc::from(bench_id.as_str());
    let chunk_payload_bytes = payload.len() as u32;

    // 1. Handshake start; Worker rejects with WorkerBusy if paused or running inference.
    transport
        .send(WireMessage::NetBenchStart(NetBenchStart {
            bench_id: bench_id.clone(),
            expected_probes: probes,
            chunk_payload_bytes,
        }))
        .await?;

    let ready_deadline = Instant::now() + config.probe_timeout;
    loop {
        let remaining = ready_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(error_report(
                node_id,
                display_name,
                probes,
                probes as u32,
                0,
            ));
        }
        match transport.recv_timeout(remaining).await {
            Ok(Some(WireMessage::NetBenchReady(r))) if r.bench_id == bench_id => break,
            Ok(Some(WireMessage::Error(err)))
                if err.request_id.as_deref() == Some(bench_id.as_str())
                    && err.code == WireErrorCode::WorkerBusy =>
            {
                return Ok(NetBenchReport::skipped_busy(
                    node_id,
                    display_name,
                    now_unix_ms(),
                ));
            }
            Ok(Some(WireMessage::Error(err)))
                if err.request_id.as_deref() == Some(bench_id.as_str()) =>
            {
                return Ok(error_report(
                    node_id,
                    display_name,
                    probes,
                    probes as u32,
                    0,
                ));
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => {
                return Ok(error_report(
                    node_id,
                    display_name,
                    probes,
                    probes as u32,
                    0,
                ));
            }
        }
    }

    // 2. Warmup RTT probe (discarded to remove first-frame scheduling noise).
    if transport
        .send(WireMessage::NetBenchProbe(NetBenchProbe {
            bench_id: bench_id.clone(),
            seq: 0,
            sent_unix_ms: now_unix_ms(),
        }))
        .await
        .is_err()
        || wait_for_probe_ack(transport, &bench_id, 0, config.probe_timeout)
            .await
            .is_none()
    {
        // Always release the remote worker's bench lock even on warmup failure.
        let _ = transport
            .send(WireMessage::NetBenchFinish(NetBenchFinish {
                bench_id: bench_id.clone(),
                expected_chunks: 0,
            }))
            .await;
        return Ok(error_report(
            node_id,
            display_name,
            probes,
            probes as u32,
            0,
        ));
    }

    // 3. Measured RTT probes.
    let mut rtts = Vec::with_capacity(usize::from(probes));
    let mut lost_probes: u32 = 0;
    let mut had_errors = false;

    for seq in 1..=u32::from(probes) {
        let probe_started = Instant::now();
        if transport
            .send(WireMessage::NetBenchProbe(NetBenchProbe {
                bench_id: bench_id.clone(),
                seq,
                sent_unix_ms: now_unix_ms(),
            }))
            .await
            .is_err()
        {
            lost_probes = lost_probes.saturating_add(u32::from(probes).saturating_sub(seq - 1));
            had_errors = true;
            break;
        }
        match wait_for_probe_ack(transport, &bench_id, seq, config.probe_timeout).await {
            Some(()) => {
                rtts.push(probe_started.elapsed().as_secs_f64() * 1_000.0);
            }
            None => {
                lost_probes = lost_probes.saturating_add(1);
            }
        }
    }

    // 4. Bulk encrypted throughput transfer with sliding window.
    let mut chunks_sent: u32 = 0;
    let mut acked_chunks: u32 = 0;
    let mut bytes_sent: u64 = 0;
    let bulk_started = Instant::now();

    if !had_errors {
        let max_chunks = MAX_NET_BENCH_CHUNKS;
        while bulk_started.elapsed() < config.bulk_duration
            && bytes_sent < config.max_bulk_bytes
            && chunks_sent < max_chunks
        {
            while chunks_sent.saturating_sub(acked_chunks) >= BENCH_WINDOW_MAX_IN_FLIGHT {
                match wait_for_window_ack(transport, &bench_id, config.finish_timeout).await {
                    Some(received) => {
                        acked_chunks = acked_chunks.max(received);
                    }
                    None => {
                        had_errors = true;
                        break;
                    }
                }
            }
            if had_errors {
                break;
            }
            let seq = chunks_sent;
            if transport
                .send_bulk(&shared_bench_id, seq, &payload)
                .await
                .is_err()
            {
                had_errors = true;
                break;
            }
            chunks_sent = chunks_sent.saturating_add(1);
            bytes_sent = bytes_sent.saturating_add(u64::from(chunk_payload_bytes));
        }
    }

    // 5. Finish bulk transfer and wait for Worker's exact received count.
    // Always send NetBenchFinish after NetBenchReady so the remote Worker releases its bench lock
    // even when probes or bulk transfer encountered an error.
    let mut received_chunks = 0_u32;
    let mut received_bytes = 0_u64;
    if transport
        .send(WireMessage::NetBenchFinish(NetBenchFinish {
            bench_id: bench_id.clone(),
            expected_chunks: chunks_sent,
        }))
        .await
        .is_ok()
    {
        if !had_errors {
            match wait_for_bench_result(transport, &bench_id, config.finish_timeout).await {
                Some(res) => {
                    received_chunks = res.received_chunks;
                    received_bytes = res.received_bytes;
                }
                None => {
                    had_errors = true;
                }
            }
        }
    } else {
        had_errors = true;
    }

    let bulk_elapsed = bulk_started.elapsed().max(Duration::from_micros(100));
    if received_chunks < chunks_sent || received_chunks == 0 {
        had_errors = true;
    }
    let bandwidth_mbps = (received_bytes as f64 * 8.0) / (bulk_elapsed.as_secs_f64() * 1_000_000.0);
    let stats = compute_rtt_stats(&rtts);
    let (rtt_p50_ms, rtt_p95_ms, jitter_ms) = match stats {
        Some(s) => (s.rtt_p50_ms, s.rtt_p95_ms, s.jitter_ms),
        None => {
            had_errors = true;
            (0.0, 0.0, 0.0)
        }
    };

    let sample = build_bench_sample(
        now_unix_ms(),
        &NetBenchInput {
            rtt_p50_ms,
            rtt_p95_ms,
            jitter_ms,
            bandwidth_mbps,
            lost_probes,
            had_errors,
        },
    );
    let explanation = explain_net_verdict(sample.reason);

    Ok(NetBenchReport {
        node_id: node_id.to_owned(),
        display_name: display_name.to_owned(),
        sample,
        probes_sent: probes,
        probes_lost: lost_probes,
        bytes_transferred: received_bytes,
        explanation,
    })
}

fn error_report(
    node_id: &str,
    display_name: &str,
    probes_sent: u16,
    probes_lost: u32,
    bytes_transferred: u64,
) -> NetBenchReport {
    let sample = build_bench_sample(
        now_unix_ms(),
        &NetBenchInput {
            rtt_p50_ms: 0.0,
            rtt_p95_ms: 0.0,
            jitter_ms: 0.0,
            bandwidth_mbps: 0.0,
            lost_probes: probes_lost,
            had_errors: true,
        },
    );
    let explanation = explain_net_verdict(sample.reason);
    NetBenchReport {
        node_id: node_id.to_owned(),
        display_name: display_name.to_owned(),
        sample,
        probes_sent,
        probes_lost,
        bytes_transferred,
        explanation,
    }
}

async fn wait_for_probe_ack(
    transport: &mut BenchTransport<'_>,
    bench_id: &str,
    expected_seq: u32,
    timeout_dur: Duration,
) -> Option<()> {
    let deadline = Instant::now() + timeout_dur;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match transport.recv_timeout(remaining).await {
            Ok(Some(WireMessage::NetBenchProbeAck(ack)))
                if ack.bench_id == bench_id && ack.seq == expected_seq =>
            {
                return Some(());
            }
            Ok(Some(WireMessage::Error(err))) if err.request_id.as_deref() == Some(bench_id) => {
                return None;
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => return None,
        }
    }
}

async fn wait_for_window_ack(
    transport: &mut BenchTransport<'_>,
    bench_id: &str,
    timeout_dur: Duration,
) -> Option<u32> {
    let deadline = Instant::now() + timeout_dur;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match transport.recv_timeout(remaining).await {
            Ok(Some(WireMessage::NetBenchWindowAck(ack))) if ack.bench_id == bench_id => {
                return Some(ack.received_chunks);
            }
            Ok(Some(WireMessage::Error(err))) if err.request_id.as_deref() == Some(bench_id) => {
                return None;
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => return None,
        }
    }
}

async fn wait_for_bench_result(
    transport: &mut BenchTransport<'_>,
    bench_id: &str,
    timeout_dur: Duration,
) -> Option<NetBenchResult> {
    let deadline = Instant::now() + timeout_dur;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match transport.recv_timeout(remaining).await {
            Ok(Some(WireMessage::NetBenchResult(res))) if res.bench_id == bench_id => {
                return Some(res);
            }
            Ok(Some(WireMessage::NetBenchWindowAck(_))) => continue,
            Ok(Some(WireMessage::Error(err))) if err.request_id.as_deref() == Some(bench_id) => {
                return None;
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => return None,
        }
    }
}

/// Generates a unique `bench_id` safe for `WireMessage` identifier validation.
pub(crate) fn generate_bench_id() -> String {
    new_bench_id()
}

/// Runs an active LAN benchmark over an already-authenticated standalone [`MtlsSession`].
pub async fn run_net_bench_over_session(
    session: &mut MtlsSession,
    config: &NetBenchConfig,
) -> Result<NetBenchReport, NetError> {
    let node_id = session.peer().node_id.clone();
    let display_name = session.peer_hello().display_name.clone();
    let bench_id = new_bench_id();
    let mut transport = BenchTransport::Session(session);
    execute_bench_protocol(&node_id, &display_name, bench_id, &mut transport, config).await
}

/// Connects to a paired Worker over TLS 1.3 mTLS, runs an active LAN benchmark, and shuts down cleanly.
pub async fn run_net_bench_to_addr(
    target_addr: SocketAddr,
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    mtls_cfg: MtlsConfig,
    bench_cfg: &NetBenchConfig,
) -> Result<NetBenchReport, NetError> {
    let mut session = connect_mtls(
        target_addr,
        identity,
        peers,
        PeerRole::Coordinator,
        mtls_cfg,
    )
    .await?;
    let res = run_net_bench_over_session(&mut session, bench_cfg).await;
    session.shutdown().await;
    res
}

/// Executes a single scheduled hourly benchmark pass across all connected remote Workers.
///
/// Immediately returns empty when `hourly_net_bench == false`. For any Worker with active
/// inference (`in_flight > 0`), skips benchmarking completely and persists `SkippedBusy`.
pub async fn run_hourly_bench_cycle(
    coord: &Arc<Coordinator>,
    store: &NetBenchStore,
    bench_cfg: &NetBenchConfig,
) -> Vec<NetBenchReport> {
    if !coord.router_config().hourly_net_bench {
        return Vec::new();
    }

    let targets = coord.remote_worker_ids();
    let mut reports = Vec::with_capacity(targets.len());

    for node_id in targets {
        match coord
            .bench_remote_worker(&node_id, bench_cfg, Some(store))
            .await
        {
            Ok(report) => {
                if report.sample.reason == speedia_router_protocol::NetVerdictReason::SkippedBusy {
                    tracing::info!(
                        node_id = %node_id,
                        "hourly net_bench skipped because worker has active inference"
                    );
                } else {
                    tracing::info!(
                        node_id = %node_id,
                        verdict = ?report.sample.verdict,
                        reason = ?report.sample.reason,
                        bandwidth_mbps = report.sample.bandwidth_mbps,
                        rtt_p95_ms = report.sample.rtt_p95_ms,
                        jitter_ms = report.sample.jitter_ms,
                        phase2_eligible = report.sample.phase2_eligible,
                        "hourly net_bench sample recorded"
                    );
                }
                reports.push(report);
            }
            Err(err) => {
                tracing::warn!(
                    node_id = %node_id,
                    error = %err,
                    "hourly net_bench failed for remote worker"
                );
            }
        }
    }

    reports
}

/// Spawns the optional hourly LAN benchmark scheduler holding only a [`Weak`] reference to `Coordinator`.
pub fn spawn_hourly_net_bench(
    coord: &Arc<Coordinator>,
    store: Arc<NetBenchStore>,
    bench_cfg: NetBenchConfig,
    interval: Duration,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    let weak_coord: Weak<Coordinator> = Arc::downgrade(coord);
    let safe_interval = interval.max(Duration::from_millis(50));

    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(safe_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume immediate first tick so scheduled runs occur after `interval`.
        ticker.tick().await;

        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let Some(c) = weak_coord.upgrade() else {
                        break;
                    };
                    if c.router_config().hourly_net_bench {
                        let _ = run_hourly_bench_cycle(&c, &store, &bench_cfg).await;
                    }
                }
            }
        }
    })
}
