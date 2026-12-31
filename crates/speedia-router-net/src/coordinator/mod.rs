//! Coordinator orchestrator managing local and mTLS-connected Worker nodes, bounded queues,
//! transparent pre-first-token failover, clean mid-stream SSE error termination, client
//! cancellation propagation, and structured `Waiting` events.
//!
//! Zero prompt bodies, model outputs, or API key secrets are ever logged.

#![deny(clippy::unwrap_used)]

mod bench;
mod dispatch;
mod session;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use bytes::Bytes;
use serde::Serialize;
use speedia_router_core::{
    AgentStore, DEFAULT_TTFT_SATURATION_MS, LiveMetricsSnapshot, MetricsRegistry, NodeMetrics,
    NodeSnapshot, PeerStore, RoutingEngine, RoutingError, now_unix_ms,
};
use speedia_router_protocol::{
    NodeRuntimeState, RouterConfigV1, RoutingPreset, WaitingStatus, WorkerInventory,
};
use thiserror::Error;
use tokio::sync::{Notify, broadcast};

use crate::NetError;
use crate::heartbeat::HeartbeatConfig;
use crate::identity::NodeIdentity;
use crate::mtls::{InboundSessionTerminator, MtlsConfig};
use crate::worker::{LocalEngineHint, WorkerAgent};

use self::session::RemoteWorkerLink;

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
        rx: tokio::sync::mpsc::Receiver<Bytes>,
        cancel_tx: tokio::sync::watch::Sender<bool>,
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
    in_flight_local: Arc<AtomicUsize>,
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
            .load(Ordering::Acquire)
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
    inbound_terminator: Mutex<Option<InboundSessionTerminator>>,
    queued_requests: AtomicUsize,
    waiting_tx: broadcast::Sender<WaitingStatus>,
    nodes_changed_tx: broadcast::Sender<()>,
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
        let (nodes_changed_tx, _) = broadcast::channel(64);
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
            inbound_terminator: Mutex::new(None),
            queued_requests: AtomicUsize::new(0),
            waiting_tx,
            nodes_changed_tx,
            recent_waiting: Mutex::new(VecDeque::with_capacity(MAX_RECENT_WAITING_EVENTS)),
            queue_notify: Notify::new(),
            next_req_seq: AtomicU64::new(1),
        })
    }

    /// Attaches the local [`MtlsServer`](crate::mtls::MtlsServer) session terminator (`mode = both`)
    /// so [`Self::revoke_peer`] terminates both outbound Worker links and inbound mTLS sessions.
    pub fn attach_inbound_terminator(&self, terminator: InboundSessionTerminator) {
        if let Ok(mut guard) = self.inbound_terminator.lock() {
            *guard = Some(terminator);
        }
    }

    pub(crate) fn terminate_inbound_peer_sessions(&self, node_id: &str) -> usize {
        self.inbound_terminator
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|t| t.terminate_peer(node_id)))
            .unwrap_or(0)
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

    /// Subscribes to local/remote node inventory or hint change notifications for SSE clients.
    pub fn subscribe_nodes_changed(&self) -> broadcast::Receiver<()> {
        self.nodes_changed_tx.subscribe()
    }

    /// Returns the local Worker's purely local diagnostic hint (when running in `mode = both`).
    pub fn local_engine_hint(&self) -> Option<LocalEngineHint> {
        self.workers.read().ok().and_then(|map| {
            map.values().find_map(|slot| match &slot.backend {
                WorkerBackend::Local(worker) => Some(worker.local_engine_hint()),
                WorkerBackend::Remote(_) => None,
            })
        })
    }

    /// Updates the local Worker's portable `SpeedIA-Desktop` config directory override live.
    pub fn set_local_desktop_config_dir(&self, dir: Option<std::path::PathBuf>) {
        let local_worker = self.workers.read().ok().and_then(|map| {
            map.values().find_map(|slot| match &slot.backend {
                WorkerBackend::Local(worker) => Some(Arc::clone(worker)),
                WorkerBackend::Remote(_) => None,
            })
        });
        if let Some(worker) = local_worker {
            worker.set_desktop_config_dir_override(dir);
        }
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
                            in_flight: slot.in_flight_local.load(Ordering::Acquire),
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

    /// Returns a point-in-time snapshot of all registered Worker nodes (local and remote).
    pub fn nodes_snapshot(&self) -> Vec<NodeSnapshot> {
        self.snapshot_nodes()
    }

    fn snapshot_nodes(&self) -> Vec<NodeSnapshot> {
        self.workers
            .read()
            .map(|map| map.values().map(WorkerSlot::to_snapshot).collect())
            .unwrap_or_default()
    }
}
