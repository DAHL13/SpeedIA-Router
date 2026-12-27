//! Coordinator orchestrator managing local and mTLS-connected Worker nodes, bounded queues,
//! transparent pre-first-token failover, clean mid-stream SSE error termination, client
//! cancellation propagation, and structured `Waiting` events.
//!
//! Zero prompt bodies, model outputs, or API key secrets are ever logged.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;
use speedia_router_core::{
    ActivityOutcome, ActivityRecord, AgentStore, DEFAULT_TTFT_SATURATION_MS, LiveMetricsSnapshot,
    MetricsRegistry, NetBenchStore, NodeMetrics, NodeSnapshot, PeerStore, RequestShape,
    RoutingEngine, RoutingError, RoutingPlan, apply_agent_policy_to_chat_body,
    compute_tokens_per_sec, count_sse_chunk_tokens, estimate_buffered_completion_tokens,
    now_unix_ms,
};
use speedia_router_protocol::{
    ApiAgentV1, CancelReason, CancelRequest, InferenceKind, InferenceRequest,
    MAX_INFERENCE_BODY_BYTES, NetBenchSampleV1, NodeRuntimeState, PairedPeerV1, PauseControl,
    PeerRole, PeerStatus, ProtocolError, RouterConfigV1, RoutingPreset, WaitingReason,
    WaitingStatus, WireError, WireErrorCode, WireMessage, WorkerInventory,
};
use thiserror::Error;
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::NetError;
use crate::heartbeat::{HeartbeatConfig, HeartbeatLinkState, spawn_link_heartbeat};
use crate::identity::NodeIdentity;
use crate::mtls::{MtlsConfig, MtlsSession, OutboundWireFrame, connect_mtls};
use crate::net_bench::{
    BenchTransport, NetBenchConfig, NetBenchReport, execute_bench_protocol, generate_bench_id,
    run_hourly_bench_cycle as exec_hourly_bench_cycle,
    spawn_hourly_net_bench as exec_spawn_hourly_net_bench,
};
use crate::worker::WorkerAgent;

/// Maximum buffered non-streaming response body collected from a Worker (2 MiB).
pub const MAX_OPENAI_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of recent `WaitingStatus` events retained in memory for diagnostics.
pub const MAX_RECENT_WAITING_EVENTS: usize = 64;

/// Default timeout waiting for response start + first token before triggering failover.
pub const DEFAULT_FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(30);

/// Default idle timeout between consecutive SSE chunks once streaming has started.
pub const DEFAULT_STREAM_CHUNK_TIMEOUT: Duration = Duration::from_secs(60);

/// Default maximum time a request may wait in the bounded queue when all candidates are busy.
pub const DEFAULT_QUEUE_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Default interval between background peer reconnection attempts.
pub const DEFAULT_RECONNECT_INTERVAL: Duration = Duration::from_secs(2);

const INITIAL_INVENTORY_WAIT: Duration = Duration::from_secs(2);
const MAX_CONCURRENT_PEER_RECONNECTS: usize = 8;

/// Runtime tuning configuration for [`Coordinator`].
#[derive(Debug, Clone)]
pub struct CoordinatorConfig {
    pub mtls_config: MtlsConfig,
    pub heartbeat: HeartbeatConfig,
    pub first_token_timeout: Duration,
    pub stream_chunk_timeout: Duration,
    pub queue_wait_timeout: Duration,
    pub reconnect_interval: Duration,
    pub ttft_saturation_ms: f64,
}

impl Default for CoordinatorConfig {
    fn default() -> Self {
        Self {
            mtls_config: MtlsConfig::default(),
            heartbeat: HeartbeatConfig::default(),
            first_token_timeout: DEFAULT_FIRST_TOKEN_TIMEOUT,
            stream_chunk_timeout: DEFAULT_STREAM_CHUNK_TIMEOUT,
            queue_wait_timeout: DEFAULT_QUEUE_WAIT_TIMEOUT,
            reconnect_interval: DEFAULT_RECONNECT_INTERVAL,
            ttft_saturation_ms: DEFAULT_TTFT_SATURATION_MS,
        }
    }
}

/// Errors produced by [`Coordinator`] mapped cleanly to OpenAI HTTP responses.
#[derive(Debug, Clone, Error)]
pub enum CoordinatorError {
    #[error(transparent)]
    Routing(#[from] RoutingError),

    #[error("request payload is invalid: {0}")]
    BadRequest(String),

    #[error("request body exceeds maximum allowed size of {max_bytes} bytes")]
    PayloadTooLarge { max_bytes: usize },

    #[error("router queue is full or timed out waiting for an available worker")]
    Busy,

    #[error("all candidate workers failed before producing a response: {0}")]
    UpstreamUnavailable(String),

    #[error("upstream worker returned an error ({status}): {message}")]
    UpstreamStatus { status: u16, message: String },
}

/// Execution output returned by [`Coordinator::execute_chat`] or [`Coordinator::execute_embeddings`].
pub enum CoordinatorExecution {
    /// Complete buffered HTTP response (non-streaming JSON or error payload).
    Buffered {
        status: u16,
        content_type: String,
        body: Bytes,
    },
    /// Active streaming SSE response whose `cancel_tx` immediately aborts upstream generation
    /// when dropped by the client HTTP connection.
    Stream {
        status: u16,
        content_type: String,
        rx: mpsc::Receiver<Bytes>,
        cancel_tx: watch::Sender<bool>,
    },
}

/// Summary of a connected Worker reported by [`Coordinator::status_snapshot`].
#[derive(Debug, Clone, Serialize)]
pub struct WorkerStatusSummary {
    pub node_id: String,
    pub display_name: String,
    pub is_local: bool,
    pub state: NodeRuntimeState,
    pub in_flight: usize,
    pub models_count: usize,
    pub rtt_ms: Option<f64>,
    pub ttft_ms: Option<f64>,
}

/// Point-in-time operational snapshot of a [`Coordinator`].
#[derive(Debug, Clone, Serialize)]
pub struct CoordinatorStatusSnapshot {
    pub node_id: String,
    pub preset: RoutingPreset,
    pub queued_requests: usize,
    pub peers_fail_closed: bool,
    pub agents_fail_closed: bool,
    pub workers: Vec<WorkerStatusSummary>,
}

type PendingMap = Arc<Mutex<HashMap<String, mpsc::Sender<WireMessage>>>>;

struct RemoteWorkerLink {
    outbound_tx: mpsc::Sender<OutboundWireFrame>,
    pending: PendingMap,
    alive: Arc<std::sync::atomic::AtomicBool>,
    hb_state: Arc<HeartbeatLinkState>,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
    heartbeat_task: JoinHandle<()>,
}

impl RemoteWorkerLink {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire) && !self.outbound_tx.is_closed()
    }

    fn disconnect(&self) {
        self.alive.store(false, Ordering::Release);
        self.heartbeat_task.abort();
        self.reader_task.abort();
        self.writer_task.abort();
        if let Ok(mut map) = self.pending.lock() {
            map.clear();
        }
    }

    fn unregister_pending(&self, request_id: &str) {
        if let Ok(mut map) = self.pending.lock() {
            map.remove(request_id);
        }
    }

    fn send_cancel_best_effort(&self, request_id: &str, reason: CancelReason) {
        let msg = WireMessage::Cancel(CancelRequest {
            request_id: request_id.to_owned(),
            reason,
        });
        let _ = self.outbound_tx.try_send(msg.into());
    }
}

impl Drop for RemoteWorkerLink {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[derive(Clone)]
enum WorkerBackend {
    Local(Arc<WorkerAgent>),
    Remote(Arc<RemoteWorkerLink>),
}

impl WorkerBackend {
    fn is_alive(&self) -> bool {
        match self {
            Self::Local(_) => true,
            Self::Remote(link) => link.is_alive(),
        }
    }
}

struct WorkerSlot {
    backend: WorkerBackend,
    display_name: String,
    inventory: WorkerInventory,
    metrics: NodeMetrics,
    in_flight_local: usize,
}

impl WorkerSlot {
    fn to_snapshot(&self) -> NodeSnapshot {
        let state = if !self.backend.is_alive() {
            NodeRuntimeState::Offline
        } else {
            self.inventory.state
        };
        let in_flight = self
            .in_flight_local
            .max(usize::from(self.inventory.in_flight))
            .min(usize::from(u16::MAX)) as u16;
        NodeSnapshot {
            node_id: self.inventory.node_id.clone(),
            display_name: self.display_name.clone(),
            is_local: matches!(self.backend, WorkerBackend::Local(_)),
            state,
            in_flight,
            models: self.inventory.models.clone(),
            hw_profile: self.inventory.hw_profile.clone(),
            metrics: self.metrics.clone(),
        }
    }
}

struct WorkerInFlightPermit {
    coordinator: Arc<Coordinator>,
    node_id: String,
}

impl Drop for WorkerInFlightPermit {
    fn drop(&mut self) {
        if let Ok(mut workers) = self.coordinator.workers.write()
            && let Some(slot) = workers.get_mut(&self.node_id)
        {
            slot.in_flight_local = slot.in_flight_local.saturating_sub(1);
        }
        self.coordinator.queue_notify.notify_waiters();
    }
}

struct QueueWaitGuard {
    coordinator: Arc<Coordinator>,
    node_id: Option<String>,
}

impl Drop for QueueWaitGuard {
    fn drop(&mut self) {
        self.coordinator
            .queued_requests
            .fetch_sub(1, Ordering::AcqRel);
        if let Some(ref node_id) = self.node_id {
            self.coordinator.metrics.decrement_queued(node_id);
        }
        self.coordinator.queue_notify.notify_waiters();
    }
}

enum DispatchHandle {
    Remote {
        link: Arc<RemoteWorkerLink>,
        request_id: String,
        rx: mpsc::Receiver<WireMessage>,
        completed: bool,
    },
    Local {
        cancel_tx: watch::Sender<bool>,
        rx: mpsc::Receiver<WireMessage>,
        task: JoinHandle<()>,
    },
}

impl DispatchHandle {
    async fn recv(&mut self) -> Option<WireMessage> {
        match self {
            Self::Remote { rx, .. } | Self::Local { rx, .. } => rx.recv().await,
        }
    }

    fn cancel_and_cleanup(&mut self, reason: CancelReason) {
        match self {
            Self::Remote {
                link,
                request_id,
                completed,
                ..
            } => {
                *completed = true;
                link.unregister_pending(request_id);
                link.send_cancel_best_effort(request_id, reason);
            }
            Self::Local { cancel_tx, .. } => {
                let _ = cancel_tx.send(true);
            }
        }
    }

    fn unregister_only(&mut self) {
        if let Self::Remote {
            link,
            request_id,
            completed,
            ..
        } = self
        {
            *completed = true;
            link.unregister_pending(request_id);
        }
    }
}

impl Drop for DispatchHandle {
    fn drop(&mut self) {
        match self {
            Self::Remote {
                link,
                request_id,
                completed,
                ..
            } => {
                if !*completed {
                    link.send_cancel_best_effort(request_id, CancelReason::ClientDisconnected);
                }
                link.unregister_pending(request_id);
            }
            Self::Local {
                cancel_tx, task, ..
            } => {
                let _ = cancel_tx.send(true);
                task.abort();
            }
        }
    }
}

/// Multi-node Coordinator routing OpenAI-compatible requests across local and mTLS Workers.
pub struct Coordinator {
    identity: Arc<NodeIdentity>,
    peers: Arc<PeerStore>,
    agents: Arc<AgentStore>,
    router_config: RwLock<RouterConfigV1>,
    coord_config: CoordinatorConfig,
    routing: Mutex<RoutingEngine>,
    metrics: MetricsRegistry,
    workers: RwLock<HashMap<String, WorkerSlot>>,
    queued_requests: AtomicUsize,
    waiting_tx: broadcast::Sender<WaitingStatus>,
    recent_waiting: Mutex<VecDeque<WaitingStatus>>,
    queue_notify: Notify,
    next_req_seq: AtomicU64,
}

impl Coordinator {
    /// Creates a new [`Coordinator`] wrapped in `Arc`.
    pub fn new(
        identity: Arc<NodeIdentity>,
        peers: Arc<PeerStore>,
        agents: Arc<AgentStore>,
        router_config: RouterConfigV1,
        coord_config: CoordinatorConfig,
    ) -> Arc<Self> {
        let (waiting_tx, _) = broadcast::channel(64);
        let ttft_cap = coord_config.ttft_saturation_ms;
        Arc::new(Self {
            identity,
            peers,
            agents,
            router_config: RwLock::new(router_config),
            coord_config,
            routing: Mutex::new(RoutingEngine::new(ttft_cap)),
            metrics: MetricsRegistry::new(),
            workers: RwLock::new(HashMap::new()),
            queued_requests: AtomicUsize::new(0),
            waiting_tx,
            recent_waiting: Mutex::new(VecDeque::with_capacity(MAX_RECENT_WAITING_EVENTS)),
            queue_notify: Notify::new(),
            next_req_seq: AtomicU64::new(1),
        })
    }

    /// Returns this Coordinator's node identity.
    pub fn identity(&self) -> &Arc<NodeIdentity> {
        &self.identity
    }

    /// Returns the paired-peer trust store.
    pub fn peers(&self) -> &Arc<PeerStore> {
        &self.peers
    }

    /// Returns the local agent API key store.
    pub fn agents(&self) -> &Arc<AgentStore> {
        &self.agents
    }

    /// Returns a clone of the active `RouterConfigV1`.
    pub fn router_config(&self) -> RouterConfigV1 {
        self.router_config
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Updates the active `RouterConfigV1` after validation.
    pub fn set_router_config(&self, cfg: RouterConfigV1) -> Result<(), NetError> {
        cfg.validate()?;
        if let Ok(mut guard) = self.router_config.write() {
            *guard = cfg;
        }
        Ok(())
    }

    /// Subscribes to live structured [`WaitingStatus`] events (queue, model load, failover).
    pub fn subscribe_waiting(&self) -> broadcast::Receiver<WaitingStatus> {
        self.waiting_tx.subscribe()
    }

    /// Returns a bounded snapshot of recent [`WaitingStatus`] notifications.
    pub fn recent_waiting_events(&self) -> Vec<WaitingStatus> {
        self.recent_waiting
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn emit_waiting(&self, status: WaitingStatus) {
        tracing::debug!(
            request_id = %status.request_id,
            reason = ?status.reason,
            node_id = status.node_id.as_deref().unwrap_or("-"),
            queue_position = status.queue_position,
            "routing wait event"
        );
        self.metrics.record_waiting(&status);
        if let Ok(mut recent) = self.recent_waiting.lock() {
            if recent.len() >= MAX_RECENT_WAITING_EVENTS {
                recent.pop_front();
            }
            recent.push_back(status.clone());
        }
        let _ = self.waiting_tx.send(status);
    }

    /// Returns a privacy-safe snapshot of live node/agent metrics and bounded recent activity.
    pub fn metrics_snapshot(&self) -> LiveMetricsSnapshot {
        let nodes = self.snapshot_nodes();
        let agents = self.agents.list_agents().unwrap_or_default();
        self.metrics.snapshot(
            now_unix_ms(),
            self.queued_requests.load(Ordering::Acquire),
            &nodes,
            &agents,
        )
    }

    pub(crate) fn mark_link_offline_if_same(
        &self,
        peer_id: &str,
        expected_alive: &Arc<std::sync::atomic::AtomicBool>,
    ) {
        let stale_link = self.workers.write().ok().and_then(|mut map| {
            let slot = map.get_mut(peer_id)?;
            match slot.backend {
                WorkerBackend::Remote(ref link) if Arc::ptr_eq(&link.alive, expected_alive) => {
                    slot.inventory.state = NodeRuntimeState::Offline;
                    Some(Arc::clone(link))
                }
                _ => None,
            }
        });
        if let Some(link) = stale_link {
            link.disconnect();
            self.queue_notify.notify_waiters();
        }
    }

    pub(crate) fn remote_worker_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .workers
            .read()
            .map(|map| {
                map.iter()
                    .filter(|(_, slot)| matches!(slot.backend, WorkerBackend::Remote(_)))
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids
    }

    /// Runs an active synthetic LAN benchmark against a connected remote Worker over mTLS.
    ///
    /// Refuses to interfere with active inference (`in_flight > 0`) by returning a `SkippedBusy`
    /// report and optionally persisting it in `store`.
    pub async fn bench_remote_worker(
        self: &Arc<Self>,
        node_id: &str,
        config: &NetBenchConfig,
        store: Option<&NetBenchStore>,
    ) -> Result<NetBenchReport, NetError> {
        let prep = {
            let workers = self
                .workers
                .read()
                .map_err(|_| NetError::Io("coordinator worker map lock poisoned".to_owned()))?;
            let Some(slot) = workers.get(node_id) else {
                return Err(NetError::InvalidAddress(format!(
                    "worker '{node_id}' is not connected to this coordinator"
                )));
            };
            let display_name = slot.display_name.clone();
            let WorkerBackend::Remote(ref link) = slot.backend else {
                return Err(NetError::InvalidAddress(format!(
                    "worker '{node_id}' is local in-process; LAN benchmark requires a remote mTLS worker"
                )));
            };
            if !link.is_alive() || slot.inventory.state == NodeRuntimeState::Offline {
                return Err(NetError::ConnectionClosed);
            }
            let busy = slot.in_flight_local > 0
                || slot.inventory.in_flight > 0
                || slot.inventory.state == NodeRuntimeState::Paused;
            if busy
                || link
                    .hb_state
                    .bench_active
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
            {
                None
            } else {
                Some((display_name, Arc::clone(link)))
            }
        };

        let Some((display_name, link)) = prep else {
            let display_name = self
                .workers
                .read()
                .ok()
                .and_then(|m| m.get(node_id).map(|s| s.display_name.clone()))
                .unwrap_or_else(|| node_id.to_owned());
            let report = NetBenchReport::skipped_busy(node_id, &display_name, now_unix_ms());
            self.record_bench_report(node_id, &report.sample, store);
            return Ok(report);
        };

        struct BenchGuard(Arc<HeartbeatLinkState>, Arc<Coordinator>);
        impl Drop for BenchGuard {
            fn drop(&mut self) {
                self.0.bench_active.store(false, Ordering::Release);
                self.1.queue_notify.notify_waiters();
            }
        }
        let _bench_guard = BenchGuard(Arc::clone(&link.hb_state), Arc::clone(self));

        let bench_id = generate_bench_id();
        let (tx, mut rx) = mpsc::channel::<WireMessage>(32);
        if let Ok(mut map) = link.pending.lock() {
            map.insert(bench_id.clone(), tx);
        }

        let mut transport = BenchTransport::Channel {
            outbound_tx: &link.outbound_tx,
            rx: &mut rx,
        };
        let report_res = execute_bench_protocol(
            node_id,
            &display_name,
            bench_id.clone(),
            &mut transport,
            config,
        )
        .await;
        link.unregister_pending(&bench_id);

        let report = report_res?;
        self.record_bench_report(node_id, &report.sample, store);
        Ok(report)
    }

    fn record_bench_report(
        &self,
        node_id: &str,
        sample: &NetBenchSampleV1,
        store: Option<&NetBenchStore>,
    ) {
        self.metrics.record_bench_sample(node_id, sample.clone());
        if let Some(s) = store
            && let Err(err) = s.record_sample(node_id, sample.clone())
        {
            tracing::warn!(
                node_id = %node_id,
                error = %err,
                "failed to persist net_bench sample"
            );
        }
    }

    /// Runs a single anti-interference hourly benchmark cycle across connected remote Workers.
    pub async fn run_hourly_bench_cycle(
        self: &Arc<Self>,
        store: &NetBenchStore,
        config: &NetBenchConfig,
    ) -> Vec<NetBenchReport> {
        exec_hourly_bench_cycle(self, store, config).await
    }

    /// Spawns the optional hourly LAN benchmark scheduler for this Coordinator.
    pub fn spawn_hourly_net_bench(
        self: &Arc<Self>,
        store: Arc<NetBenchStore>,
        config: NetBenchConfig,
        interval: Duration,
        shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        exec_spawn_hourly_net_bench(self, store, config, interval, shutdown_rx)
    }

    fn next_request_id(&self) -> String {
        let seq = self.next_req_seq.fetch_add(1, Ordering::Relaxed);
        format!("req-{seq}")
    }

    /// Returns the advertised model list (`auto`, `speedia/fast`, `speedia/heavy`, custom aliases,
    /// and real models from active Workers).
    pub fn list_models(&self) -> Vec<String> {
        let cfg = self.router_config();
        let snapshots = self.snapshot_nodes();
        RoutingEngine::advertised_models(&cfg, &snapshots)
    }

    /// Returns a live operational snapshot suitable for `status` and future `/api/*` endpoints.
    pub fn status_snapshot(&self) -> CoordinatorStatusSnapshot {
        let cfg = self.router_config();
        let workers = self
            .workers
            .read()
            .map(|map| {
                let mut list: Vec<WorkerStatusSummary> = map
                    .values()
                    .map(|slot| {
                        let snap = slot.to_snapshot();
                        WorkerStatusSummary {
                            node_id: snap.node_id,
                            display_name: snap.display_name,
                            is_local: snap.is_local,
                            state: snap.state,
                            in_flight: slot.in_flight_local,
                            models_count: snap.models.len(),
                            rtt_ms: snap.metrics.rtt_ms,
                            ttft_ms: snap.metrics.ttft_ms,
                        }
                    })
                    .collect();
                list.sort_by(|a, b| a.node_id.cmp(&b.node_id));
                list
            })
            .unwrap_or_default();

        CoordinatorStatusSnapshot {
            node_id: self.identity.node_id().to_owned(),
            preset: cfg.preset,
            queued_requests: self.queued_requests.load(Ordering::Acquire),
            peers_fail_closed: self.peers.is_fail_closed(),
            agents_fail_closed: self.agents.is_fail_closed(),
            workers,
        }
    }

    /// Registers an in-process local [`WorkerAgent`] (`mode = both`) and starts inventory polling.
    ///
    /// Holds only a [`Weak`](std::sync::Weak) reference to `Coordinator` so background polling
    /// never creates an `Arc` reference cycle and exits promptly on either `shutdown_rx` or
    /// `Coordinator` drop.
    pub async fn register_local_worker(
        self: &Arc<Self>,
        worker: Arc<WorkerAgent>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let inv = worker.probe_inventory().await;
        let node_id = inv.node_id.clone();
        let display_name = self.identity.display_name().to_owned();
        let refresh_interval = worker
            .inventory_refresh_interval()
            .max(Duration::from_millis(50));

        if let Ok(mut map) = self.workers.write() {
            map.insert(
                node_id.clone(),
                WorkerSlot {
                    backend: WorkerBackend::Local(Arc::clone(&worker)),
                    display_name,
                    inventory: inv,
                    metrics: NodeMetrics {
                        rtt_ms: Some(0.1),
                        ..NodeMetrics::default()
                    },
                    in_flight_local: 0,
                },
            );
        }
        self.queue_notify.notify_waiters();

        let weak_coord = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(refresh_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if weak_coord.strong_count() == 0 {
                            break;
                        }
                        let fresh = worker.probe_inventory().await;
                        let Some(coord) = weak_coord.upgrade() else {
                            break;
                        };
                        if let Ok(mut map) = coord.workers.write()
                            && let Some(slot) = map.get_mut(&node_id)
                        {
                            slot.inventory = fresh;
                        }
                        coord.queue_notify.notify_waiters();
                    }
                }
            }
        })
    }

    fn evict_remote_worker(&self, node_id: &str) -> bool {
        let removed_link = self.workers.write().ok().and_then(|mut map| {
            let is_remote = map
                .get(node_id)
                .is_some_and(|slot| matches!(slot.backend, WorkerBackend::Remote(_)));
            if !is_remote {
                return None;
            }
            match map.remove(node_id)?.backend {
                WorkerBackend::Remote(link) => Some(link),
                WorkerBackend::Local(_) => None,
            }
        });
        if let Some(link) = removed_link {
            link.disconnect();
            self.queue_notify.notify_waiters();
            true
        } else {
            false
        }
    }

    /// Atomically revokes `node_id` in `paired_peers.json`, immediately disconnects any active
    /// remote Worker mTLS session for `node_id`, removes its routing slot, and wakes queued callers.
    pub fn revoke_peer(
        &self,
        node_id: &str,
        revoked_at_unix_ms: u64,
    ) -> Result<PairedPeerV1, NetError> {
        let updated = self.peers.revoke_peer(node_id, revoked_at_unix_ms)?;
        let evicted = self.evict_remote_worker(node_id);
        tracing::info!(
            node_id = %node_id,
            evicted_active_slot = evicted,
            "revoked paired worker peer and disconnected active coordinator session"
        );
        Ok(updated)
    }

    /// Connects to a paired remote Worker over Stage 1 TLS 1.3 mTLS and registers it for routing.
    pub async fn connect_remote_worker(
        self: &Arc<Self>,
        target_addr: SocketAddr,
    ) -> Result<String, NetError> {
        let session = connect_mtls(
            target_addr,
            Arc::clone(&self.identity),
            Arc::clone(&self.peers),
            PeerRole::Coordinator,
            self.coord_config.mtls_config.clone(),
        )
        .await?;
        self.register_remote_session(session).await
    }

    /// Attaches an already-authenticated [`MtlsSession`] representing a remote Worker.
    ///
    /// Strictly enforces `PeerRole::Worker` on both the pinned peer record and `Hello`/`HelloAck`,
    /// verifies live `PeerStore` status, ignores spoofed `InventoryUpdate.node_id` values, and
    /// isolates outbound serialization/size failures per frame without dropping the mTLS link.
    pub async fn register_remote_session(
        self: &Arc<Self>,
        mut session: MtlsSession,
    ) -> Result<String, NetError> {
        let peer_id = session.peer().node_id.clone();
        let peer_role = session.peer().role;
        let hello_role = session.peer_hello().role;
        if peer_role != PeerRole::Worker || hello_role != PeerRole::Worker {
            tracing::warn!(
                node_id = %self.identity.node_id(),
                peer_node_id = %peer_id,
                ?peer_role,
                ?hello_role,
                "rejecting non-Worker peer role on Coordinator remote session"
            );
            let _ = session
                .send_message(&WireMessage::Error(WireError {
                    code: WireErrorCode::Unauthorized,
                    message: "Only peers with role 'worker' may register with the Coordinator."
                        .to_owned(),
                    request_id: None,
                    retryable: false,
                }))
                .await;
            session.shutdown().await;
            return Err(NetError::Unauthorized(format!(
                "peer '{peer_id}' role '{peer_role:?}' (hello '{hello_role:?}') is not authorized as a Worker"
            )));
        }

        if self.peers.is_fail_closed() {
            session.shutdown().await;
            return Err(NetError::TrustStoreFailClosed);
        }
        if let Some(stored) = self.peers.get_peer(&peer_id)? {
            if stored.status == PeerStatus::Revoked {
                session.shutdown().await;
                return Err(NetError::PeerRevoked { node_id: peer_id });
            }
            if stored.status != PeerStatus::Active || stored.role != PeerRole::Worker {
                session.shutdown().await;
                return Err(NetError::Unauthorized(format!(
                    "peer '{peer_id}' is not an active Worker in paired_peers.json"
                )));
            }
        }

        let peer_name = session.peer_hello().display_name.clone();
        let (mut reader, mut writer) = session.into_split();

        let (outbound_tx, mut outbound_rx) = mpsc::channel::<OutboundWireFrame>(128);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let hb_state = Arc::new(HeartbeatLinkState::new());
        let inv_ready = Arc::new(Notify::new());

        let writer_alive = Arc::clone(&alive);
        let writer_peer_id = peer_id.clone();
        let writer_pending = Arc::clone(&pending);
        let writer_task = tokio::spawn(async move {
            while let Some(frame) = outbound_rx.recv().await {
                match writer.send_outbound_frame(&frame).await {
                    Ok(()) => {}
                    Err(err @ (NetError::Protocol(_) | NetError::FrameTooLarge { .. })) => {
                        tracing::warn!(
                            peer_node_id = %writer_peer_id,
                            error = %err,
                            "dropping oversized or invalid outbound wire frame without closing worker link"
                        );
                        if let OutboundWireFrame::Message(WireMessage::InferenceRequest(ref req)) =
                            frame
                        {
                            let sender = writer_pending
                                .lock()
                                .ok()
                                .and_then(|mut map| map.remove(&req.request_id));
                            if let Some(tx) = sender {
                                let _ = tx.try_send(WireMessage::Error(WireError {
                                    code: WireErrorCode::PayloadTooLarge,
                                    message: "Outbound wire frame exceeded maximum allowed size."
                                        .to_owned(),
                                    request_id: Some(req.request_id.clone()),
                                    retryable: false,
                                }));
                            }
                        }
                        continue;
                    }
                    Err(_) => break,
                }
            }
            writer_alive.store(false, Ordering::Release);
            writer.shutdown().await;
        });

        let coord_ref = Arc::clone(self);
        let reader_peer_id = peer_id.clone();
        let reader_pending = Arc::clone(&pending);
        let reader_alive = Arc::clone(&alive);
        let reader_hb_state = Arc::clone(&hb_state);
        let reader_inv_ready = Arc::clone(&inv_ready);
        let reader_task = tokio::spawn(async move {
            loop {
                let msg = match reader.recv_message_idle().await {
                    Ok(m) => m,
                    Err(err) => {
                        tracing::info!(
                            peer_node_id = %reader_peer_id,
                            error = %err,
                            "remote worker mTLS session disconnected"
                        );
                        break;
                    }
                };
                match msg {
                    WireMessage::InventoryUpdate(inv) => {
                        if inv.node_id != reader_peer_id {
                            tracing::warn!(
                                authenticated_peer_id = %reader_peer_id,
                                claimed_node_id = %inv.node_id,
                                "ignoring spoofed InventoryUpdate with mismatched node_id"
                            );
                            continue;
                        }
                        if let Ok(mut map) = coord_ref.workers.write()
                            && let Some(slot) = map.get_mut(&reader_peer_id)
                        {
                            slot.inventory = inv;
                        }
                        reader_inv_ready.notify_waiters();
                        coord_ref.queue_notify.notify_waiters();
                    }
                    WireMessage::Waiting(mut wait) => {
                        if wait
                            .node_id
                            .as_deref()
                            .is_some_and(|id| id != reader_peer_id)
                        {
                            wait.node_id = Some(reader_peer_id.clone());
                        }
                        let req_id = wait.request_id.clone();
                        coord_ref.emit_waiting(wait.clone());
                        let sender = reader_pending
                            .lock()
                            .ok()
                            .and_then(|map| map.get(&req_id).cloned());
                        if let Some(tx) = sender {
                            let _ = tx.try_send(WireMessage::Waiting(wait));
                        }
                    }
                    WireMessage::Pong {
                        seq,
                        echoed_unix_ms,
                    } => {
                        let rtt = reader_hb_state.on_pong(seq, echoed_unix_ms);
                        coord_ref.metrics.record_passive_rtt(&reader_peer_id, rtt);
                        if let Ok(mut map) = coord_ref.workers.write()
                            && let Some(slot) = map.get_mut(&reader_peer_id)
                        {
                            slot.metrics.record_rtt_ms(rtt);
                        }
                    }
                    WireMessage::NetBenchReady(ref r) => {
                        let id = r.bench_id.clone();
                        route_pending(&reader_pending, &id, msg).await;
                    }
                    WireMessage::NetBenchProbeAck(ref a) => {
                        let id = a.bench_id.clone();
                        route_pending(&reader_pending, &id, msg).await;
                    }
                    WireMessage::NetBenchWindowAck(ref a) => {
                        let id = a.bench_id.clone();
                        route_pending(&reader_pending, &id, msg).await;
                    }
                    WireMessage::NetBenchResult(ref r) => {
                        let id = r.bench_id.clone();
                        let sender = reader_pending
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&id));
                        if let Some(tx) = sender {
                            let _ = tx.send(msg).await;
                        }
                    }
                    WireMessage::InferenceResponseStart(ref s) => {
                        let req_id = s.request_id.clone();
                        route_pending(&reader_pending, &req_id, msg).await;
                    }
                    WireMessage::InferenceChunk(ref c) => {
                        let req_id = c.request_id.clone();
                        route_pending(&reader_pending, &req_id, msg).await;
                    }
                    WireMessage::InferenceEnd(ref e) => {
                        let req_id = e.request_id.clone();
                        let sender = reader_pending
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&req_id));
                        if let Some(tx) = sender {
                            let _ = tx.send(msg).await;
                        }
                    }
                    WireMessage::Error(ref err) => {
                        if let Some(req_id) = err.request_id.clone() {
                            let sender = reader_pending
                                .lock()
                                .ok()
                                .and_then(|mut map| map.remove(&req_id));
                            if let Some(tx) = sender {
                                let _ = tx.send(msg).await;
                            }
                        }
                    }
                    _ => {}
                }
            }

            // Disconnect cleanup: mark slot offline and drop all pending senders immediately so
            // pre-first-token requests fail over and mid-stream requests close cleanly.
            reader_alive.store(false, Ordering::Release);
            if let Ok(mut map) = reader_pending.lock() {
                map.clear();
            }
            if let Ok(mut workers) = coord_ref.workers.write()
                && let Some(slot) = workers.get_mut(&reader_peer_id)
                && matches!(slot.backend, WorkerBackend::Remote(ref link) if Arc::ptr_eq(&link.alive, &reader_alive))
            {
                slot.inventory.state = NodeRuntimeState::Offline;
            }
            coord_ref.queue_notify.notify_waiters();
        });

        let heartbeat_task = spawn_link_heartbeat(
            Arc::downgrade(self),
            peer_id.clone(),
            outbound_tx.clone(),
            Arc::clone(&alive),
            Arc::clone(&hb_state),
            self.coord_config.heartbeat.clone(),
        );

        let link = Arc::new(RemoteWorkerLink {
            outbound_tx,
            pending,
            alive,
            hb_state,
            reader_task,
            writer_task,
            heartbeat_task,
        });

        let placeholder_inv = WorkerInventory {
            node_id: peer_id.clone(),
            state: NodeRuntimeState::Loading,
            in_flight: 0,
            models: Vec::new(),
            hw_profile: None,
        };

        let stale_link_to_disconnect = {
            let mut map = self.workers.write().map_err(|_| {
                link.disconnect();
                NetError::Io("coordinator worker map lock poisoned".to_owned())
            })?;

            // Guard against revocation racing with session registration.
            if self.peers.is_fail_closed() {
                link.disconnect();
                return Err(NetError::TrustStoreFailClosed);
            }
            if let Ok(Some(stored)) = self.peers.get_peer(&peer_id)
                && (stored.status != PeerStatus::Active || stored.role != PeerRole::Worker)
            {
                link.disconnect();
                return Err(NetError::PeerRevoked { node_id: peer_id });
            }

            let (metrics, in_flight_local, old_link) = if let Some(existing) = map.get(&peer_id) {
                let mut m = existing.metrics.clone();
                m.record_success();
                let old = match existing.backend {
                    WorkerBackend::Remote(ref l) if !Arc::ptr_eq(l, &link) => Some(Arc::clone(l)),
                    _ => None,
                };
                (m, existing.in_flight_local, old)
            } else {
                (NodeMetrics::default(), 0, None)
            };

            map.insert(
                peer_id.clone(),
                WorkerSlot {
                    backend: WorkerBackend::Remote(link),
                    display_name: peer_name,
                    inventory: placeholder_inv,
                    metrics,
                    in_flight_local,
                },
            );
            old_link
        };
        if let Some(old_link) = stale_link_to_disconnect {
            old_link.disconnect();
        }

        // Wait briefly for the Worker's initial pushed InventoryUpdate.
        let _ = timeout(INITIAL_INVENTORY_WAIT, inv_ready.notified()).await;
        Ok(peer_id)
    }

    /// Spawns a background task that reconciles revoked peers out of active routing slots and
    /// concurrently reconnects offline active Workers with a known `last_lan_addr`.
    pub fn spawn_peer_connector(
        self: &Arc<Self>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let coord = Arc::clone(self);
        let interval = coord
            .coord_config
            .reconnect_interval
            .max(Duration::from_millis(200));

        tokio::spawn(async move {
            let mut in_flight: JoinSet<String> = JoinSet::new();
            let mut connecting: HashSet<String> = HashSet::new();
            let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_PEER_RECONNECTS));
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                if *shutdown_rx.borrow() {
                    break;
                }

                // 1. Reconcile active remote slots against PeerStore so external revocations take effect.
                match coord.peers.list_peers() {
                    Ok(peers) => {
                        let active_worker_ids: HashSet<String> = peers
                            .iter()
                            .filter(|p| {
                                p.role == PeerRole::Worker && p.status == PeerStatus::Active
                            })
                            .map(|p| p.node_id.clone())
                            .collect();
                        let stale_ids: Vec<String> = coord
                            .workers
                            .read()
                            .map(|map| {
                                map.iter()
                                    .filter(|(id, slot)| {
                                        matches!(slot.backend, WorkerBackend::Remote(_))
                                            && !active_worker_ids.contains(id.as_str())
                                    })
                                    .map(|(id, _)| id.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        for stale_id in stale_ids {
                            if coord.evict_remote_worker(&stale_id) {
                                tracing::info!(
                                    node_id = %stale_id,
                                    "evicted remote worker slot no longer active in PeerStore"
                                );
                            }
                        }

                        // 2. Spawn bounded concurrent reconnects for offline active Workers.
                        for peer in peers {
                            if peer.role != PeerRole::Worker || peer.status != PeerStatus::Active {
                                continue;
                            }
                            let Some(addr_str) = peer.last_lan_addr.as_deref() else {
                                continue;
                            };
                            let Ok(addr) = addr_str.parse::<SocketAddr>() else {
                                continue;
                            };
                            if connecting.contains(&peer.node_id) {
                                continue;
                            }
                            let already_alive = coord
                                .workers
                                .read()
                                .ok()
                                .and_then(|map| {
                                    map.get(&peer.node_id).map(|s| s.backend.is_alive())
                                })
                                .unwrap_or(false);
                            if !already_alive {
                                let peer_id = peer.node_id.clone();
                                connecting.insert(peer_id.clone());
                                let c = Arc::clone(&coord);
                                let sem_ref = Arc::clone(&sem);
                                in_flight.spawn(async move {
                                    let Ok(_permit) = sem_ref.acquire_owned().await else {
                                        return peer_id;
                                    };
                                    let still_active = matches!(
                                        c.peers.get_peer(&peer_id),
                                        Ok(Some(ref p))
                                            if p.role == PeerRole::Worker
                                                && p.status == PeerStatus::Active
                                    );
                                    let now_alive = c
                                        .workers
                                        .read()
                                        .ok()
                                        .and_then(|map| {
                                            map.get(&peer_id).map(|s| s.backend.is_alive())
                                        })
                                        .unwrap_or(false);
                                    if still_active
                                        && !now_alive
                                        && let Err(err) = c.connect_remote_worker(addr).await
                                    {
                                        tracing::debug!(
                                            node_id = %peer_id,
                                            %addr,
                                            error = %err,
                                            "background worker reconnect attempt failed"
                                        );
                                    }
                                    peer_id
                                });
                            }
                        }
                    }
                    Err(_) => {
                        // Trust store failed closed: disconnect all active remote Worker slots.
                        let remote_ids: Vec<String> = coord
                            .workers
                            .read()
                            .map(|map| {
                                map.iter()
                                    .filter(|(_, slot)| {
                                        matches!(slot.backend, WorkerBackend::Remote(_))
                                    })
                                    .map(|(id, _)| id.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        for id in remote_ids {
                            coord.evict_remote_worker(&id);
                        }
                    }
                }

                // Wait until next tick, completion of an in-flight reconnect, or shutdown.
                loop {
                    tokio::select! {
                        changed = shutdown_rx.changed() => {
                            if changed.is_err() || *shutdown_rx.borrow() {
                                in_flight.abort_all();
                                return;
                            }
                        }
                        Some(joined) = in_flight.join_next(), if !in_flight.is_empty() => {
                            match joined {
                                Ok(peer_id) => {
                                    connecting.remove(&peer_id);
                                }
                                Err(_) => {
                                    // Clear stale set entries only if a task panicked/aborted unexpectedly.
                                    if in_flight.is_empty() {
                                        connecting.clear();
                                    }
                                }
                            }
                        }
                        _ = ticker.tick() => {
                            break;
                        }
                    }
                }
            }

            in_flight.abort_all();
        })
    }

    /// Returns a point-in-time snapshot of all registered Worker nodes (local and remote).
    pub fn nodes_snapshot(&self) -> Vec<NodeSnapshot> {
        self.snapshot_nodes()
    }

    /// Manually pauses or resumes acceptance of new inference requests on a connected Worker
    /// without altering `paired_peers.json` trust status.
    pub async fn set_node_paused(
        &self,
        node_id: &str,
        paused: bool,
    ) -> Result<NodeRuntimeState, NetError> {
        let backend = {
            let workers = self
                .workers
                .read()
                .map_err(|_| NetError::Io("coordinator worker map lock poisoned".to_owned()))?;
            let Some(slot) = workers.get(node_id) else {
                return Err(NetError::InvalidAddress(format!(
                    "worker '{node_id}' is not connected"
                )));
            };
            slot.backend.clone()
        };

        let new_state = match backend {
            WorkerBackend::Local(worker) => {
                worker.set_paused(paused);
                let fresh = worker.snapshot_inventory_cached();
                let st = fresh.state;
                if let Ok(mut workers) = self.workers.write()
                    && let Some(slot) = workers.get_mut(node_id)
                {
                    slot.inventory = fresh;
                }
                st
            }
            WorkerBackend::Remote(link) => {
                if !link.is_alive() {
                    return Err(NetError::ConnectionClosed);
                }
                timeout(
                    Duration::from_secs(2),
                    link.outbound_tx
                        .send(WireMessage::SetPaused(PauseControl { paused }).into()),
                )
                .await
                .map_err(|_| NetError::Timeout("sending SetPaused to worker timed out"))?
                .map_err(|_| NetError::ConnectionClosed)?;

                let mut st = if paused {
                    NodeRuntimeState::Paused
                } else {
                    NodeRuntimeState::Ready
                };
                if let Ok(mut workers) = self.workers.write()
                    && let Some(slot) = workers.get_mut(node_id)
                {
                    st = if paused {
                        NodeRuntimeState::Paused
                    } else if !slot.inventory.models.is_empty() {
                        NodeRuntimeState::Ready
                    } else {
                        NodeRuntimeState::Degraded
                    };
                    slot.inventory.state = st;
                }
                st
            }
        };

        self.queue_notify.notify_waiters();
        Ok(new_state)
    }

    fn snapshot_nodes(&self) -> Vec<NodeSnapshot> {
        self.workers
            .read()
            .map(|map| map.values().map(WorkerSlot::to_snapshot).collect())
            .unwrap_or_default()
    }

    fn try_acquire_worker_slot(
        self: &Arc<Self>,
        node_id: &str,
        max_in_flight: u16,
    ) -> Option<(WorkerBackend, WorkerInFlightPermit)> {
        let mut workers = self.workers.write().ok()?;
        let slot = workers.get_mut(node_id)?;
        if !slot.backend.is_alive() {
            return None;
        }
        // Mutual exclusion (C2): never dispatch inference onto a Worker running an active bench.
        let bench_active = match slot.backend {
            WorkerBackend::Remote(ref link) => link.hb_state.bench_active.load(Ordering::Acquire),
            WorkerBackend::Local(ref worker) => worker.is_bench_active(),
        };
        if bench_active {
            return None;
        }
        if matches!(
            slot.inventory.state,
            NodeRuntimeState::Paused | NodeRuntimeState::Offline
        ) {
            return None;
        }
        let cap = usize::from(max_in_flight.max(1));
        if slot.in_flight_local >= cap {
            return None;
        }
        slot.in_flight_local += 1;
        let backend = slot.backend.clone();
        Some((
            backend,
            WorkerInFlightPermit {
                coordinator: Arc::clone(self),
                node_id: node_id.to_owned(),
            },
        ))
    }

    fn record_worker_success(&self, node_id: &str, ttft_ms: f64) {
        if let Ok(mut workers) = self.workers.write()
            && let Some(slot) = workers.get_mut(node_id)
        {
            slot.metrics.record_success();
            slot.metrics.record_ttft_ms(ttft_ms);
        }
    }

    fn record_worker_tps(&self, node_id: &str, tps: f64) {
        if let Ok(mut workers) = self.workers.write()
            && let Some(slot) = workers.get_mut(node_id)
        {
            slot.metrics.record_tokens_per_sec(tps);
        }
    }

    fn record_worker_failure(&self, node_id: &str, now_ms: u64) {
        self.metrics.record_node_outcome(node_id, false);
        if let Ok(mut workers) = self.workers.write()
            && let Some(slot) = workers.get_mut(node_id)
        {
            slot.metrics.record_failure(now_ms);
        }
    }

    async fn dispatch_to_backend(
        &self,
        backend: WorkerBackend,
        req: InferenceRequest,
    ) -> Result<DispatchHandle, String> {
        let request_id = req.request_id.clone();
        match backend {
            WorkerBackend::Remote(link) => {
                if !link.is_alive() {
                    return Err("remote worker link is closed".to_owned());
                }
                let (tx, rx) = mpsc::channel::<WireMessage>(64);
                if let Ok(mut map) = link.pending.lock() {
                    map.insert(request_id.clone(), tx);
                }
                if let Err(err) = link
                    .outbound_tx
                    .send(WireMessage::InferenceRequest(req).into())
                    .await
                {
                    link.unregister_pending(&request_id);
                    return Err(format!("failed to send request over mTLS: {err}"));
                }
                Ok(DispatchHandle::Remote {
                    link,
                    request_id,
                    rx,
                    completed: false,
                })
            }
            WorkerBackend::Local(worker) => {
                let (cancel_tx, cancel_rx) = watch::channel(false);
                let (tx, rx) = mpsc::channel::<WireMessage>(64);
                let task = tokio::spawn(async move {
                    worker.execute_local_inference(req, cancel_rx, tx).await;
                });
                Ok(DispatchHandle::Local {
                    cancel_tx,
                    rx,
                    task,
                })
            }
        }
    }

    /// Executes `POST /v1/chat/completions` with routing, agent policy clamping, queueing,
    /// transparent pre-first-token failover, clean mid-stream SSE error closure, and cancel hook.
    pub async fn execute_chat(
        self: &Arc<Self>,
        mut body: Value,
        agent: Option<&ApiAgentV1>,
    ) -> Result<CoordinatorExecution, CoordinatorError> {
        if !body.is_object() {
            return Err(CoordinatorError::BadRequest(
                "request body must be a JSON object".to_owned(),
            ));
        }

        let pinned_model = agent.and_then(|a| apply_agent_policy_to_chat_body(&mut body, a));
        let requested_model = pinned_model.unwrap_or_else(|| {
            body.get("model")
                .and_then(Value::as_str)
                .unwrap_or("auto")
                .to_owned()
        });
        let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);

        let salt = self
            .routing
            .lock()
            .map(|r| *r.conversation_salt())
            .unwrap_or([0_u8; 32]);
        let shape = RequestShape::from_chat_json(&body, &salt);
        let cfg = self.router_config();
        let nodes = self.snapshot_nodes();
        let now_ms = now_unix_ms();

        let plan = {
            let mut routing = self.routing.lock().map_err(|_| {
                CoordinatorError::UpstreamUnavailable("routing engine lock poisoned".to_owned())
            })?;
            routing.plan_chat(&cfg, &nodes, &requested_model, &shape, now_ms)?
        };

        let agent_id = agent.map(|a| a.id.clone());
        let result = self
            .execute_plan(
                InferenceKind::ChatCompletions,
                body,
                stream,
                &cfg,
                plan,
                shape.conversation_key,
                agent_id,
            )
            .await;

        if let Some(a) = agent {
            let _ = self
                .agents
                .record_request(&a.id, result.is_err(), now_unix_ms(), false);
        }
        result
    }

    /// Executes `POST /v1/embeddings` routed to the best active embeddings-capable node.
    pub async fn execute_embeddings(
        self: &Arc<Self>,
        body: Value,
        agent: Option<&ApiAgentV1>,
    ) -> Result<CoordinatorExecution, CoordinatorError> {
        if !body.is_object() {
            return Err(CoordinatorError::BadRequest(
                "request body must be a JSON object".to_owned(),
            ));
        }
        let requested_model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_owned();
        let cfg = self.router_config();
        let nodes = self.snapshot_nodes();
        let now_ms = now_unix_ms();

        let plan = {
            let routing = self.routing.lock().map_err(|_| {
                CoordinatorError::UpstreamUnavailable("routing engine lock poisoned".to_owned())
            })?;
            routing.plan_embeddings(&cfg, &nodes, &requested_model, now_ms)?
        };

        let agent_id = agent.map(|a| a.id.clone());
        let result = self
            .execute_plan(
                InferenceKind::Embeddings,
                body,
                false,
                &cfg,
                plan,
                None,
                agent_id,
            )
            .await;

        if let Some(a) = agent {
            let _ = self
                .agents
                .record_request(&a.id, result.is_err(), now_unix_ms(), false);
        }
        result
    }

    async fn acquire_any_candidate(
        self: &Arc<Self>,
        request_id: &str,
        candidates: &[speedia_router_core::RouteCandidate],
        start_idx: usize,
        max_in_flight: u16,
        max_queue_depth: u16,
    ) -> Result<(usize, WorkerBackend, WorkerInFlightPermit), CoordinatorError> {
        // Fast path: pick the first candidate with an available slot.
        for (idx, cand) in candidates.iter().enumerate().skip(start_idx) {
            if let Some((backend, permit)) =
                self.try_acquire_worker_slot(&cand.node_id, max_in_flight)
            {
                return Ok((idx, backend, permit));
            }
        }

        // Bounded queue wait path.
        let max_q = usize::from(max_queue_depth);
        if max_q == 0 {
            return Err(CoordinatorError::Busy);
        }
        let prev = self.queued_requests.fetch_add(1, Ordering::AcqRel);
        if prev >= max_q {
            self.queued_requests.fetch_sub(1, Ordering::AcqRel);
            return Err(CoordinatorError::Busy);
        }
        let queued_node_id = candidates.get(start_idx).map(|c| c.node_id.clone());
        if let Some(ref node_id) = queued_node_id {
            self.metrics.increment_queued(node_id);
        }
        let _queue_guard = QueueWaitGuard {
            coordinator: Arc::clone(self),
            node_id: queued_node_id.clone(),
        };
        let queue_pos = u16::try_from(prev.saturating_add(1)).unwrap_or(u16::MAX);
        self.emit_waiting(WaitingStatus {
            request_id: request_id.to_owned(),
            reason: WaitingReason::Queued,
            node_id: queued_node_id,
            queue_position: Some(queue_pos),
            elapsed_ms: Some(0),
        });

        let wait_started = Instant::now();
        let deadline = wait_started + self.coord_config.queue_wait_timeout;
        loop {
            // Register and enable the notification BEFORE checking slots to prevent lost wakeups (C4).
            let notified = self.queue_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            for (idx, cand) in candidates.iter().enumerate().skip(start_idx) {
                if let Some((backend, permit)) =
                    self.try_acquire_worker_slot(&cand.node_id, max_in_flight)
                {
                    return Ok((idx, backend, permit));
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(CoordinatorError::Busy);
            }
            let _ = timeout(remaining, notified).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_plan(
        self: &Arc<Self>,
        kind: InferenceKind,
        base_body: Value,
        stream: bool,
        cfg: &RouterConfigV1,
        plan: RoutingPlan,
        conversation_key: Option<[u8; 32]>,
        agent_id: Option<String>,
    ) -> Result<CoordinatorExecution, CoordinatorError> {
        let mut last_error = "no candidate attempted".to_owned();
        let mut tried = vec![false; plan.candidates.len()];
        let overall_req_id = self.next_request_id();
        let total_candidates = plan.candidates.len();

        for attempt in 0..total_candidates {
            // Find the next untried candidate index (with bounded queueing if all remaining are busy).
            let untried_candidates: Vec<_> = plan
                .candidates
                .iter()
                .enumerate()
                .filter(|(idx, _)| !tried[*idx])
                .map(|(_, c)| c.clone())
                .collect();
            if untried_candidates.is_empty() {
                break;
            }
            let (rel_idx, backend, permit) = self
                .acquire_any_candidate(
                    &overall_req_id,
                    &untried_candidates,
                    0,
                    cfg.max_in_flight_per_worker,
                    cfg.max_queue_depth,
                )
                .await?;

            // Map back to original plan index.
            let target_cand = &untried_candidates[rel_idx];
            if let Some(orig_idx) = plan.candidates.iter().enumerate().position(|(i, c)| {
                !tried[i] && c.node_id == target_cand.node_id && c.model_id == target_cand.model_id
            }) {
                tried[orig_idx] = true;
            }

            let attempt_req_id = if attempt == 0 {
                overall_req_id.clone()
            } else {
                self.emit_waiting(WaitingStatus {
                    request_id: overall_req_id.clone(),
                    reason: WaitingReason::FailoverRetry,
                    node_id: Some(target_cand.node_id.clone()),
                    queue_position: None,
                    elapsed_ms: Some(0),
                });
                format!("{overall_req_id}-r{attempt}")
            };

            let mut forward_body = base_body.clone();
            if let Some(obj) = forward_body.as_object_mut() {
                obj.insert(
                    "model".to_owned(),
                    Value::String(target_cand.model_id.clone()),
                );
            }
            let body_json = serde_json::to_string(&forward_body)
                .map_err(|err| CoordinatorError::BadRequest(format!("invalid JSON body: {err}")))?;
            if body_json.len() > MAX_INFERENCE_BODY_BYTES {
                return Err(CoordinatorError::PayloadTooLarge {
                    max_bytes: MAX_INFERENCE_BODY_BYTES,
                });
            }

            let wire_msg = WireMessage::InferenceRequest(InferenceRequest {
                request_id: attempt_req_id.clone(),
                engine: Some(target_cand.engine),
                model: target_cand.model_id.clone(),
                kind,
                stream,
                body_json,
            });

            // Pre-validate the fully JSON-escaped framed size BEFORE enqueuing on outbound_tx (C2).
            match wire_msg.validate_framed_size() {
                Ok(_) => {}
                Err(ProtocolError::PayloadTooLarge { max_bytes, .. }) => {
                    return Err(CoordinatorError::PayloadTooLarge { max_bytes });
                }
                Err(err) => {
                    return Err(CoordinatorError::BadRequest(format!(
                        "invalid inference request: {err}"
                    )));
                }
            }
            let WireMessage::InferenceRequest(wire_req) = wire_msg else {
                return Err(CoordinatorError::BadRequest(
                    "unexpected wire message variant".to_owned(),
                ));
            };

            let started = Instant::now();
            let mut handle = match self.dispatch_to_backend(backend, wire_req).await {
                Ok(h) => h,
                Err(err) => {
                    self.record_worker_failure(&target_cand.node_id, now_unix_ms());
                    last_error = err;
                    continue;
                }
            };

            if stream {
                match self
                    .await_first_stream_chunk(
                        &mut handle,
                        &attempt_req_id,
                        &target_cand.node_id,
                        &target_cand.model_id,
                        started,
                    )
                    .await
                {
                    Ok(StreamCommit::Sse {
                        status,
                        content_type,
                        first_chunk,
                        already_ended,
                    }) => {
                        let ttft_ms = started.elapsed().as_secs_f64() * 1_000.0;
                        let first_token_at = Instant::now();
                        self.record_worker_success(&target_cand.node_id, ttft_ms);
                        if let Some(key) = conversation_key
                            && let Ok(mut routing) = self.routing.lock()
                        {
                            routing.record_affinity(
                                key,
                                &target_cand.node_id,
                                &target_cand.model_id,
                                plan.weight,
                                now_unix_ms(),
                            );
                        }

                        let (out_tx, out_rx) = mpsc::channel::<Bytes>(32);
                        let (cancel_tx, cancel_rx) = watch::channel(false);
                        let chunk_timeout = self.coord_config.stream_chunk_timeout;
                        let req_id_log = attempt_req_id.clone();
                        let coord_for_metrics = Arc::clone(self);
                        let node_id_metrics = target_cand.node_id.clone();
                        let model_id_metrics = target_cand.model_id.clone();
                        let agent_id_metrics = agent_id.clone();

                        tokio::spawn(async move {
                            let _permit = permit;
                            let mut delta_tokens = 0_u64;
                            let mut usage_tokens = None;

                            if let Some(chunk) = first_chunk {
                                let stats = count_sse_chunk_tokens(&chunk);
                                delta_tokens = delta_tokens.saturating_add(stats.delta_events);
                                if let Some(u) = stats.usage_completion_tokens {
                                    usage_tokens = Some(u);
                                }
                                if out_tx.send(Bytes::from(chunk)).await.is_err() {
                                    handle.cancel_and_cleanup(CancelReason::ClientDisconnected);
                                    coord_for_metrics.metrics.record_activity(ActivityRecord {
                                        timestamp_unix_ms: now_unix_ms(),
                                        agent_id: agent_id_metrics,
                                        node_id: node_id_metrics,
                                        model: model_id_metrics,
                                        ttft_ms: Some(ttft_ms),
                                        tokens_per_sec: None,
                                        status: ActivityOutcome::Cancelled,
                                    });
                                    return;
                                }
                            }
                            if already_ended {
                                handle.unregister_only();
                                let total_tokens = usage_tokens.unwrap_or(delta_tokens);
                                let tps = compute_tokens_per_sec(
                                    total_tokens,
                                    started.elapsed().as_secs_f64(),
                                );
                                if let Some(rate) = tps {
                                    coord_for_metrics.record_worker_tps(&node_id_metrics, rate);
                                }
                                coord_for_metrics
                                    .metrics
                                    .record_node_outcome(&node_id_metrics, true);
                                coord_for_metrics.metrics.record_activity(ActivityRecord {
                                    timestamp_unix_ms: now_unix_ms(),
                                    agent_id: agent_id_metrics,
                                    node_id: node_id_metrics,
                                    model: model_id_metrics,
                                    ttft_ms: Some(ttft_ms),
                                    tokens_per_sec: tps,
                                    status: ActivityOutcome::Ok,
                                });
                                return;
                            }
                            let stream_stats = pump_remaining_sse(
                                handle,
                                out_tx,
                                cancel_rx,
                                chunk_timeout,
                                &req_id_log,
                                delta_tokens,
                                usage_tokens,
                            )
                            .await;
                            let elapsed_secs = first_token_at
                                .elapsed()
                                .as_secs_f64()
                                .max(started.elapsed().as_secs_f64() * 0.1);
                            let total_tokens = stream_stats
                                .usage_tokens
                                .unwrap_or(stream_stats.delta_tokens);
                            let tps = compute_tokens_per_sec(total_tokens, elapsed_secs);
                            if stream_stats.outcome == ActivityOutcome::Ok {
                                if let Some(rate) = tps {
                                    coord_for_metrics.record_worker_tps(&node_id_metrics, rate);
                                }
                                coord_for_metrics
                                    .metrics
                                    .record_node_outcome(&node_id_metrics, true);
                            } else if stream_stats.outcome == ActivityOutcome::Error {
                                coord_for_metrics
                                    .metrics
                                    .record_node_outcome(&node_id_metrics, false);
                            }
                            coord_for_metrics.metrics.record_activity(ActivityRecord {
                                timestamp_unix_ms: now_unix_ms(),
                                agent_id: agent_id_metrics,
                                node_id: node_id_metrics,
                                model: model_id_metrics,
                                ttft_ms: Some(ttft_ms),
                                tokens_per_sec: tps,
                                status: stream_stats.outcome,
                            });
                        });

                        return Ok(CoordinatorExecution::Stream {
                            status,
                            content_type,
                            rx: out_rx,
                            cancel_tx,
                        });
                    }
                    Ok(StreamCommit::NonStreamBuffered {
                        status,
                        content_type,
                        body,
                    }) => {
                        let ttft_ms = started.elapsed().as_secs_f64() * 1_000.0;
                        let tokens = estimate_buffered_completion_tokens(&body).unwrap_or(0);
                        let tps = compute_tokens_per_sec(tokens, started.elapsed().as_secs_f64());
                        let ok = status < 400;
                        self.record_worker_success(&target_cand.node_id, ttft_ms);
                        if ok && let Some(rate) = tps {
                            self.record_worker_tps(&target_cand.node_id, rate);
                        }
                        self.metrics.record_node_outcome(&target_cand.node_id, ok);
                        self.metrics.record_activity(ActivityRecord {
                            timestamp_unix_ms: now_unix_ms(),
                            agent_id: agent_id.clone(),
                            node_id: target_cand.node_id.clone(),
                            model: target_cand.model_id.clone(),
                            ttft_ms: Some(ttft_ms),
                            tokens_per_sec: tps,
                            status: if ok {
                                ActivityOutcome::Ok
                            } else {
                                ActivityOutcome::Error
                            },
                        });
                        handle.unregister_only();
                        return Ok(CoordinatorExecution::Buffered {
                            status,
                            content_type,
                            body,
                        });
                    }
                    Err(AttemptFailure::Retryable(reason)) => {
                        handle.cancel_and_cleanup(CancelReason::Failover);
                        self.record_worker_failure(&target_cand.node_id, now_unix_ms());
                        last_error = reason;
                        continue;
                    }
                    Err(AttemptFailure::FatalStatus { status, message }) => {
                        handle.unregister_only();
                        return Err(CoordinatorError::UpstreamStatus { status, message });
                    }
                }
            } else {
                match self
                    .collect_buffered_response(&mut handle, &target_cand.node_id, started)
                    .await
                {
                    Ok((status, content_type, bytes)) => {
                        let ttft_ms = started.elapsed().as_secs_f64() * 1_000.0;
                        let tokens = estimate_buffered_completion_tokens(&bytes).unwrap_or(0);
                        let tps = compute_tokens_per_sec(tokens, started.elapsed().as_secs_f64());
                        let ok = status < 400;
                        self.record_worker_success(&target_cand.node_id, ttft_ms);
                        if ok && let Some(rate) = tps {
                            self.record_worker_tps(&target_cand.node_id, rate);
                        }
                        self.metrics.record_node_outcome(&target_cand.node_id, ok);
                        self.metrics.record_activity(ActivityRecord {
                            timestamp_unix_ms: now_unix_ms(),
                            agent_id: agent_id.clone(),
                            node_id: target_cand.node_id.clone(),
                            model: target_cand.model_id.clone(),
                            ttft_ms: Some(ttft_ms),
                            tokens_per_sec: tps,
                            status: if ok {
                                ActivityOutcome::Ok
                            } else {
                                ActivityOutcome::Error
                            },
                        });
                        if let Some(key) = conversation_key
                            && let Ok(mut routing) = self.routing.lock()
                        {
                            routing.record_affinity(
                                key,
                                &target_cand.node_id,
                                &target_cand.model_id,
                                plan.weight,
                                now_unix_ms(),
                            );
                        }
                        handle.unregister_only();
                        return Ok(CoordinatorExecution::Buffered {
                            status,
                            content_type,
                            body: bytes,
                        });
                    }
                    Err(AttemptFailure::Retryable(reason)) => {
                        handle.cancel_and_cleanup(CancelReason::Failover);
                        self.record_worker_failure(&target_cand.node_id, now_unix_ms());
                        last_error = reason;
                        continue;
                    }
                    Err(AttemptFailure::FatalStatus { status, message }) => {
                        handle.unregister_only();
                        return Err(CoordinatorError::UpstreamStatus { status, message });
                    }
                }
            }
        }

        Err(CoordinatorError::UpstreamUnavailable(last_error))
    }

    async fn await_first_stream_chunk(
        &self,
        handle: &mut DispatchHandle,
        _request_id: &str,
        node_id: &str,
        _model_id: &str,
        started: Instant,
    ) -> Result<StreamCommit, AttemptFailure> {
        let deadline = started + self.coord_config.first_token_timeout;
        let mut resp_start: Option<(u16, String, bool)> = None;
        let mut non_stream_buf = Vec::new();

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(AttemptFailure::Retryable(format!(
                    "worker '{node_id}' timed out before first token"
                )));
            }
            let next = match timeout(remaining, handle.recv()).await {
                Ok(Some(msg)) => msg,
                Ok(None) => {
                    return Err(AttemptFailure::Retryable(format!(
                        "worker '{node_id}' disconnected before first token"
                    )));
                }
                Err(_) => {
                    return Err(AttemptFailure::Retryable(format!(
                        "worker '{node_id}' timed out before first token"
                    )));
                }
            };

            match next {
                WireMessage::Waiting(wait) => {
                    self.emit_waiting(wait);
                }
                WireMessage::InferenceResponseStart(start) => {
                    if start.status >= 500 {
                        return Err(AttemptFailure::Retryable(format!(
                            "worker '{node_id}' returned HTTP {}",
                            start.status
                        )));
                    }
                    resp_start = Some((start.status, start.content_type, start.is_stream));
                }
                WireMessage::InferenceChunk(chunk) => {
                    let Some((status, content_type, is_stream)) = resp_start.clone() else {
                        return Err(AttemptFailure::Retryable(
                            "worker sent InferenceChunk before InferenceResponseStart".to_owned(),
                        ));
                    };
                    if is_stream && status < 400 {
                        return Ok(StreamCommit::Sse {
                            status,
                            content_type,
                            first_chunk: Some(chunk.data),
                            already_ended: false,
                        });
                    }
                    if non_stream_buf.len().saturating_add(chunk.data.len())
                        > MAX_OPENAI_RESPONSE_BYTES
                    {
                        return Err(AttemptFailure::FatalStatus {
                            status: 502,
                            message: "Upstream worker response exceeded maximum size".to_owned(),
                        });
                    }
                    non_stream_buf.extend_from_slice(chunk.data.as_bytes());
                }
                WireMessage::InferenceEnd(_) => {
                    let Some((status, content_type, is_stream)) = resp_start else {
                        return Err(AttemptFailure::Retryable(format!(
                            "worker '{node_id}' ended request before response headers"
                        )));
                    };
                    if is_stream && status < 400 {
                        return Ok(StreamCommit::Sse {
                            status,
                            content_type,
                            first_chunk: None,
                            already_ended: true,
                        });
                    }
                    return Ok(StreamCommit::NonStreamBuffered {
                        status,
                        content_type,
                        body: Bytes::from(non_stream_buf),
                    });
                }
                WireMessage::Error(err) => {
                    if err.retryable
                        || matches!(
                            err.code,
                            WireErrorCode::WorkerPaused
                                | WireErrorCode::WorkerBusy
                                | WireErrorCode::Timeout
                                | WireErrorCode::ModelNotFound
                                | WireErrorCode::InternalError
                        )
                    {
                        return Err(AttemptFailure::Retryable(err.message));
                    }
                    let status = match err.code {
                        WireErrorCode::ToolsUnsupported => 400,
                        WireErrorCode::Unauthorized | WireErrorCode::PeerRevoked => 401,
                        WireErrorCode::PayloadTooLarge => 413,
                        _ => 502,
                    };
                    return Err(AttemptFailure::FatalStatus {
                        status,
                        message: err.message,
                    });
                }
                _ => {}
            }
        }
    }

    async fn collect_buffered_response(
        &self,
        handle: &mut DispatchHandle,
        node_id: &str,
        started: Instant,
    ) -> Result<(u16, String, Bytes), AttemptFailure> {
        let first_deadline = started + self.coord_config.first_token_timeout;
        let mut resp_start: Option<(u16, String)> = None;
        let mut buf = Vec::new();

        loop {
            let wait_dur = if resp_start.is_none() {
                first_deadline.saturating_duration_since(Instant::now())
            } else {
                self.coord_config.stream_chunk_timeout
            };
            if wait_dur.is_zero() {
                return Err(AttemptFailure::Retryable(format!(
                    "worker '{node_id}' timed out before response"
                )));
            }
            let next = match timeout(wait_dur, handle.recv()).await {
                Ok(Some(msg)) => msg,
                Ok(None) => {
                    return Err(AttemptFailure::Retryable(format!(
                        "worker '{node_id}' disconnected before completing response"
                    )));
                }
                Err(_) => {
                    return Err(AttemptFailure::Retryable(format!(
                        "worker '{node_id}' timed out during response"
                    )));
                }
            };

            match next {
                WireMessage::Waiting(wait) => self.emit_waiting(wait),
                WireMessage::InferenceResponseStart(start) => {
                    if start.status >= 500 {
                        return Err(AttemptFailure::Retryable(format!(
                            "worker '{node_id}' returned HTTP {}",
                            start.status
                        )));
                    }
                    resp_start = Some((start.status, start.content_type));
                }
                WireMessage::InferenceChunk(chunk) => {
                    if buf.len().saturating_add(chunk.data.len()) > MAX_OPENAI_RESPONSE_BYTES {
                        return Err(AttemptFailure::FatalStatus {
                            status: 502,
                            message: "Upstream worker response exceeded maximum size".to_owned(),
                        });
                    }
                    buf.extend_from_slice(chunk.data.as_bytes());
                }
                WireMessage::InferenceEnd(_) => {
                    let Some((status, content_type)) = resp_start else {
                        return Err(AttemptFailure::Retryable(format!(
                            "worker '{node_id}' ended response without headers"
                        )));
                    };
                    return Ok((status, content_type, Bytes::from(buf)));
                }
                WireMessage::Error(err) => {
                    if err.retryable
                        || matches!(
                            err.code,
                            WireErrorCode::WorkerPaused
                                | WireErrorCode::WorkerBusy
                                | WireErrorCode::Timeout
                                | WireErrorCode::ModelNotFound
                                | WireErrorCode::InternalError
                        )
                    {
                        return Err(AttemptFailure::Retryable(err.message));
                    }
                    let status = match err.code {
                        WireErrorCode::ToolsUnsupported => 400,
                        WireErrorCode::Unauthorized | WireErrorCode::PeerRevoked => 401,
                        WireErrorCode::PayloadTooLarge => 413,
                        _ => 502,
                    };
                    return Err(AttemptFailure::FatalStatus {
                        status,
                        message: err.message,
                    });
                }
                _ => {}
            }
        }
    }
}

enum StreamCommit {
    Sse {
        status: u16,
        content_type: String,
        first_chunk: Option<String>,
        already_ended: bool,
    },
    NonStreamBuffered {
        status: u16,
        content_type: String,
        body: Bytes,
    },
}

enum AttemptFailure {
    Retryable(String),
    FatalStatus { status: u16, message: String },
}

async fn route_pending(pending: &PendingMap, request_id: &str, msg: WireMessage) {
    let sender = pending
        .lock()
        .ok()
        .and_then(|map| map.get(request_id).cloned());
    if let Some(tx) = sender {
        let _ = tx.send(msg).await;
    }
}

async fn wait_for_watch_true(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if *rx.borrow() {
            return;
        }
    }
}

fn format_mid_stream_sse_error(code: &str, message: &str) -> Bytes {
    let payload = serde_json::json!({
        "error": {
            "message": message,
            "type": "server_error",
            "code": code,
        }
    });
    Bytes::from(format!("event: error\ndata: {payload}\n\n"))
}

struct SseStreamStats {
    delta_tokens: u64,
    usage_tokens: Option<u64>,
    outcome: ActivityOutcome,
}

async fn pump_remaining_sse(
    mut handle: DispatchHandle,
    out_tx: mpsc::Sender<Bytes>,
    mut cancel_rx: watch::Receiver<bool>,
    chunk_timeout: Duration,
    request_id: &str,
    mut delta_tokens: u64,
    mut usage_tokens: Option<u64>,
) -> SseStreamStats {
    loop {
        tokio::select! {
            biased;
            () = wait_for_watch_true(&mut cancel_rx) => {
                tracing::debug!(request_id = %request_id, "client disconnected; sending Cancel to worker");
                handle.cancel_and_cleanup(CancelReason::ClientDisconnected);
                return SseStreamStats {
                    delta_tokens,
                    usage_tokens,
                    outcome: ActivityOutcome::Cancelled,
                };
            }
            () = out_tx.closed() => {
                tracing::debug!(request_id = %request_id, "downstream SSE channel closed; sending Cancel to worker");
                handle.cancel_and_cleanup(CancelReason::ClientDisconnected);
                return SseStreamStats {
                    delta_tokens,
                    usage_tokens,
                    outcome: ActivityOutcome::Cancelled,
                };
            }
            next = timeout(chunk_timeout, handle.recv()) => {
                match next {
                    Ok(Some(WireMessage::InferenceChunk(chunk))) => {
                        let stats = count_sse_chunk_tokens(&chunk.data);
                        delta_tokens = delta_tokens.saturating_add(stats.delta_events);
                        if let Some(u) = stats.usage_completion_tokens {
                            usage_tokens = Some(u);
                        }
                        if out_tx.send(Bytes::from(chunk.data)).await.is_err() {
                            handle.cancel_and_cleanup(CancelReason::ClientDisconnected);
                            return SseStreamStats {
                                delta_tokens,
                                usage_tokens,
                                outcome: ActivityOutcome::Cancelled,
                            };
                        }
                    }
                    Ok(Some(WireMessage::InferenceEnd(end))) => {
                        handle.unregister_only();
                        let outcome = if end.cancelled {
                            let _ = out_tx.send(format_mid_stream_sse_error(
                                "upstream_cancelled",
                                "Upstream worker cancelled the stream before completion",
                            )).await;
                            ActivityOutcome::Cancelled
                        } else {
                            ActivityOutcome::Ok
                        };
                        return SseStreamStats {
                            delta_tokens,
                            usage_tokens,
                            outcome,
                        };
                    }
                    Ok(Some(WireMessage::Error(err))) => {
                        handle.unregister_only();
                        let _ = out_tx.send(format_mid_stream_sse_error(
                            "upstream_error",
                            &err.message,
                        )).await;
                        return SseStreamStats {
                            delta_tokens,
                            usage_tokens,
                            outcome: ActivityOutcome::Error,
                        };
                    }
                    Ok(Some(_)) => continue,
                    Ok(None) => {
                        handle.unregister_only();
                        let _ = out_tx.send(format_mid_stream_sse_error(
                            "upstream_disconnected",
                            "Upstream worker disconnected mid-stream",
                        )).await;
                        return SseStreamStats {
                            delta_tokens,
                            usage_tokens,
                            outcome: ActivityOutcome::Error,
                        };
                    }
                    Err(_) => {
                        handle.cancel_and_cleanup(CancelReason::Timeout);
                        let _ = out_tx.send(format_mid_stream_sse_error(
                            "upstream_timeout",
                            "Upstream worker timed out mid-stream",
                        )).await;
                        return SseStreamStats {
                            delta_tokens,
                            usage_tokens,
                            outcome: ActivityOutcome::Error,
                        };
                    }
                }
            }
        }
    }
}
