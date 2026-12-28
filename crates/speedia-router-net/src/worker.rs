//! Worker agent exposing strictly loopback (`127.0.0.1`) `llama-server` and `ollama serve`
//! backends over authenticated Stage 1 TLS 1.3 mTLS sessions.
//!
//! Features enforced here:
//! - Strictly passive connection to local engines (never starts, stops, or kills engine processes).
//! - Optional read-only `SpeedIA-Desktop` metadata detection (`engine.json` + `speedia-hw-profile` v1).
//! - No automatic battery detection (Decision R8): assumes AC and provides manual pause/resume
//!   (`set_paused`) with graceful drain (in-flight requests finish; new ones get `WorkerPaused`).
//! - Immediate real cancellation: `WireMessage::Cancel` or mTLS session drop/revocation immediately
//!   aborts the underlying loopback HTTP connection to free VRAM/slots.
//! - Zero prompt or response logging (Invariant 7).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use speedia_router_core::DesktopSnapshot;
use speedia_router_protocol::{
    DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, EngineKind, InferenceKind, InferenceRequest,
    ModelCapabilityOverride, ModelDescriptor, NodeRuntimeState, PeerRole, WaitingReason,
    WaitingStatus, WireError, WireErrorCode, WireMessage, WorkerInventory,
};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;

use crate::NetError;
use crate::engines::{LlamaServerClient, OllamaClient, OllamaShowCaps, request_requires_tools};
use crate::identity::NodeIdentity;
use crate::mtls::MtlsSession;
use crate::net_bench::WorkerNetBenchSession;

/// Default timeout for individual loopback engine metadata probes (`/health`, `/api/tags`, etc.).
pub const DEFAULT_ENGINE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Default timeout for an individual forwarded inference request.
pub const DEFAULT_ENGINE_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Default interval between periodic `InventoryUpdate` refreshes on an active mTLS session.
pub const DEFAULT_INVENTORY_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

/// Default maximum number of concurrent inference requests accepted by a [`WorkerAgent`].
pub const DEFAULT_MAX_ACTIVE_WORKER_REQUESTS: usize = 8;

/// Configuration for a [`WorkerAgent`].
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub llama_server_port: u16,
    pub llama_port_explicit: bool,
    pub ollama_port: u16,
    pub ollama_port_explicit: bool,
    pub read_desktop_metadata: bool,
    pub desktop_config_dir_override: Option<PathBuf>,
    pub model_overrides: BTreeMap<String, ModelCapabilityOverride>,
    pub engine_probe_timeout: Duration,
    pub engine_request_timeout: Duration,
    pub inventory_refresh_interval: Duration,
    pub max_active_requests: usize,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            llama_server_port: DEFAULT_LLAMA_SERVER_PORT,
            llama_port_explicit: false,
            ollama_port: DEFAULT_OLLAMA_PORT,
            ollama_port_explicit: false,
            read_desktop_metadata: true,
            desktop_config_dir_override: None,
            model_overrides: BTreeMap::new(),
            engine_probe_timeout: DEFAULT_ENGINE_PROBE_TIMEOUT,
            engine_request_timeout: DEFAULT_ENGINE_REQUEST_TIMEOUT,
            inventory_refresh_interval: DEFAULT_INVENTORY_REFRESH_INTERVAL,
            max_active_requests: DEFAULT_MAX_ACTIVE_WORKER_REQUESTS,
        }
    }
}

type ActiveRequestMap = Arc<Mutex<HashMap<String, watch::Sender<bool>>>>;

struct AbortTaskGuard(JoinHandle<()>);

impl Drop for AbortTaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct SessionCancelGuard {
    active_requests: ActiveRequestMap,
}

impl Drop for SessionCancelGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.active_requests.lock() {
            for (_, tx) in map.drain() {
                let _ = tx.send(true);
            }
        }
    }
}

struct InFlightGuard {
    worker: Arc<WorkerAgent>,
    active_requests: ActiveRequestMap,
    request_id: String,
    outbound_tx: mpsc::Sender<WireMessage>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.worker.in_flight.fetch_sub(1, Ordering::AcqRel);
        if let Ok(mut map) = self.active_requests.lock() {
            map.remove(&self.request_id);
        }
        // Best-effort inventory refresh so the Coordinator promptly sees updated `in_flight`.
        let worker = Arc::clone(&self.worker);
        let tx = self.outbound_tx.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let inv = worker.snapshot_inventory_cached();
                let _ = tx.try_send(WireMessage::InventoryUpdate(inv));
            });
        }
    }
}

/// Passive Worker agent bridging Stage 1 mTLS sessions to local loopback engines.
pub struct WorkerAgent {
    identity: Arc<NodeIdentity>,
    llama: LlamaServerClient,
    ollama: OllamaClient,
    model_overrides: BTreeMap<String, ModelCapabilityOverride>,
    desktop_snapshot: DesktopSnapshot,
    paused: AtomicBool,
    pause_tx: watch::Sender<bool>,
    in_flight: AtomicU16,
    bench_in_progress: Arc<AtomicBool>,
    last_inventory: RwLock<Option<WorkerInventory>>,
    ollama_show_cache: Mutex<HashMap<String, OllamaShowCaps>>,
    inventory_refresh_interval: Duration,
    max_active_requests: usize,
}

impl std::fmt::Debug for WorkerAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerAgent")
            .field("node_id", &self.identity.node_id())
            .field("llama_port", &self.llama.port())
            .field("ollama_port", &self.ollama.port())
            .field("paused", &self.is_paused())
            .field("in_flight", &self.in_flight())
            .field("max_active_requests", &self.max_active_requests)
            .finish()
    }
}

impl WorkerAgent {
    /// Creates a new [`WorkerAgent`], optionally loading read-only `SpeedIA-Desktop` metadata.
    pub fn new(identity: Arc<NodeIdentity>, config: WorkerConfig) -> Result<Self, NetError> {
        let desktop_snapshot = if config.read_desktop_metadata {
            DesktopSnapshot::load_from_optional_dir(config.desktop_config_dir_override)
        } else {
            DesktopSnapshot::default()
        };

        for warn in &desktop_snapshot.warnings {
            tracing::warn!(node_id = %identity.node_id(), warning = %warn, "desktop metadata warning");
        }

        let effective_llama_port = if config.llama_port_explicit {
            config.llama_server_port
        } else {
            desktop_snapshot
                .engine_ports
                .llama_server_port
                .unwrap_or(config.llama_server_port)
        };

        let effective_ollama_port = if config.ollama_port_explicit {
            config.ollama_port
        } else {
            desktop_snapshot
                .engine_ports
                .ollama_port
                .unwrap_or(config.ollama_port)
        };

        let llama = LlamaServerClient::new(
            effective_llama_port,
            config.engine_probe_timeout,
            config.engine_request_timeout,
        )?;
        let ollama = OllamaClient::new(
            effective_ollama_port,
            config.engine_probe_timeout,
            config.engine_request_timeout,
        )?;

        let (pause_tx, _pause_rx) = watch::channel(false);

        tracing::info!(
            node_id = %identity.node_id(),
            llama_port = effective_llama_port,
            ollama_port = effective_ollama_port,
            desktop_detected = desktop_snapshot.detected,
            has_hw_profile = desktop_snapshot.hw_profile.is_some(),
            "initialized passive Worker agent (loopback engines only)"
        );

        Ok(Self {
            identity,
            llama,
            ollama,
            model_overrides: config.model_overrides,
            desktop_snapshot,
            paused: AtomicBool::new(false),
            pause_tx,
            in_flight: AtomicU16::new(0),
            bench_in_progress: Arc::new(AtomicBool::new(false)),
            last_inventory: RwLock::new(None),
            ollama_show_cache: Mutex::new(HashMap::new()),
            inventory_refresh_interval: config
                .inventory_refresh_interval
                .max(Duration::from_millis(100)),
            max_active_requests: config.max_active_requests.max(1),
        })
    }

    /// Returns this Worker's node ID.
    pub fn node_id(&self) -> &str {
        self.identity.node_id()
    }

    /// Returns the effective loopback port probed for `llama-server`.
    pub fn effective_llama_port(&self) -> u16 {
        self.llama.port()
    }

    /// Returns the effective loopback port probed for `ollama serve`.
    pub fn effective_ollama_port(&self) -> u16 {
        self.ollama.port()
    }

    /// Returns the read-only `SpeedIA-Desktop` snapshot loaded at startup.
    pub fn desktop_snapshot(&self) -> &DesktopSnapshot {
        &self.desktop_snapshot
    }

    /// Returns `true` when the Worker is manually paused ("Pause node" / graceful drain).
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// Returns `true` when an active LAN benchmark is running on this Worker.
    pub fn is_bench_active(&self) -> bool {
        self.bench_in_progress.load(Ordering::Acquire)
    }

    /// Returns the maximum number of concurrent inference requests accepted by this Worker.
    pub fn max_active_requests(&self) -> usize {
        self.max_active_requests
    }

    /// Returns the configured background inventory refresh interval for this Worker.
    pub fn inventory_refresh_interval(&self) -> Duration {
        self.inventory_refresh_interval
    }

    /// Atomically reserves one in-flight slot if below `max_active_requests` and no LAN
    /// benchmark is currently active (race-free `SeqCst` handshake with `WorkerNetBenchSession`).
    fn try_acquire_in_flight(&self) -> bool {
        if self.bench_in_progress.load(Ordering::SeqCst) {
            return false;
        }
        let cap = u16::try_from(self.max_active_requests).unwrap_or(u16::MAX);
        let mut current = self.in_flight.load(Ordering::SeqCst);
        loop {
            if current >= cap {
                return false;
            }
            match self.in_flight.compare_exchange_weak(
                current,
                current.saturating_add(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    if self.bench_in_progress.load(Ordering::SeqCst) {
                        self.in_flight.fetch_sub(1, Ordering::SeqCst);
                        return false;
                    }
                    return true;
                }
                Err(observed) => current = observed,
            }
        }
    }

    /// Pauses or resumes acceptance of new inference requests on this Worker.
    ///
    /// Existing in-flight requests continue to drain cleanly until completion.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
        let _ = self.pause_tx.send(paused);
        if let Ok(mut guard) = self.last_inventory.write()
            && let Some(inv) = guard.as_mut()
        {
            inv.state = if paused {
                NodeRuntimeState::Paused
            } else if !inv.models.is_empty() {
                NodeRuntimeState::Ready
            } else {
                NodeRuntimeState::Degraded
            };
        }
        tracing::info!(
            node_id = %self.identity.node_id(),
            paused,
            in_flight = self.in_flight(),
            "worker pause state updated"
        );
    }

    /// Returns the current number of active in-flight inference requests.
    pub fn in_flight(&self) -> u16 {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Probes both loopback engines concurrently and updates the cached [`WorkerInventory`].
    pub async fn probe_inventory(&self) -> WorkerInventory {
        let (llama_report, ollama_report) = tokio::join!(
            self.llama.probe(&self.model_overrides),
            self.ollama
                .probe(&self.model_overrides, &self.ollama_show_cache)
        );

        let mut models = Vec::with_capacity(llama_report.models.len() + ollama_report.models.len());
        models.extend(llama_report.models);
        models.extend(ollama_report.models);
        if models.len() > speedia_router_protocol::MAX_MODELS_PER_INVENTORY {
            let total_discovered = models.len();
            // Prioritize actively loaded models before truncating to wire protocol cap.
            models.sort_by_key(|m| !m.loaded);
            models.truncate(speedia_router_protocol::MAX_MODELS_PER_INVENTORY);
            tracing::warn!(
                node_id = %self.identity.node_id(),
                total_discovered,
                cap = speedia_router_protocol::MAX_MODELS_PER_INVENTORY,
                "truncated local engine model inventory to protocol limit"
            );
        }

        let state = if self.is_paused() {
            NodeRuntimeState::Paused
        } else if llama_report.state == NodeRuntimeState::Ready
            || ollama_report.state == NodeRuntimeState::Ready
        {
            NodeRuntimeState::Ready
        } else if llama_report.state == NodeRuntimeState::Loading
            || ollama_report.state == NodeRuntimeState::Loading
        {
            NodeRuntimeState::Loading
        } else {
            NodeRuntimeState::Degraded
        };

        let inv = WorkerInventory {
            node_id: self.identity.node_id().to_owned(),
            state,
            in_flight: self.in_flight(),
            models,
            hw_profile: self.desktop_snapshot.hw_profile.clone(),
        };

        if let Ok(mut guard) = self.last_inventory.write() {
            *guard = Some(inv.clone());
        }
        inv
    }

    /// Returns the latest cached inventory (updating live `state` and `in_flight`).
    pub fn snapshot_inventory_cached(&self) -> WorkerInventory {
        if let Ok(guard) = self.last_inventory.read()
            && let Some(mut inv) = guard.clone()
        {
            if self.is_paused() {
                inv.state = NodeRuntimeState::Paused;
            }
            inv.in_flight = self.in_flight();
            return inv;
        }
        WorkerInventory {
            node_id: self.identity.node_id().to_owned(),
            state: if self.is_paused() {
                NodeRuntimeState::Paused
            } else {
                NodeRuntimeState::Degraded
            },
            in_flight: self.in_flight(),
            models: Vec::new(),
            hw_profile: self.desktop_snapshot.hw_profile.clone(),
        }
    }

    /// Resolves which local engine and model descriptor should handle `req`.
    async fn resolve_target(
        &self,
        req: &InferenceRequest,
    ) -> Result<(EngineKind, Option<ModelDescriptor>), WireError> {
        let mut cached_models = self
            .last_inventory
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|inv| inv.models.clone()))
            .unwrap_or_default();

        if cached_models.is_empty() {
            cached_models = self.probe_inventory().await.models;
        }

        if let Some(desc) = find_model(&cached_models, &req.model, req.engine) {
            return Ok((desc.engine, Some(desc)));
        }

        // Retry once with a fresh probe in case a model was just loaded locally.
        let refreshed = self.probe_inventory().await.models;
        if let Some(desc) = find_model(&refreshed, &req.model, req.engine) {
            return Ok((desc.engine, Some(desc)));
        }

        // If caller explicitly specified an engine, forward directly (supports pass-through tags).
        if let Some(explicit_engine) = req.engine {
            return Ok((explicit_engine, None));
        }

        Err(WireError {
            code: WireErrorCode::ModelNotFound,
            message: format!("Model '{}' is not available on this worker.", req.model),
            request_id: Some(req.request_id.clone()),
            retryable: true,
        })
    }

    /// Executes an inference request directly inside the local process (for `mode = both`).
    ///
    /// Reuses the exact same pause check, capability check, `in_flight` guard, cold-load
    /// `Waiting(LoadingModel)` notification, and loopback cancellation mechanics as mTLS sessions.
    pub async fn execute_local_inference(
        self: &Arc<Self>,
        req: InferenceRequest,
        cancel_rx: watch::Receiver<bool>,
        outbound_tx: mpsc::Sender<WireMessage>,
    ) {
        if self.is_paused() {
            let _ = outbound_tx
                .send(WireMessage::Error(WireError {
                    code: WireErrorCode::WorkerPaused,
                    message: "Worker is paused and draining; refusing new requests.".to_owned(),
                    request_id: Some(req.request_id),
                    retryable: true,
                }))
                .await;
            return;
        }

        if !self.try_acquire_in_flight() {
            let bench_busy = self.is_bench_active();
            let message = if bench_busy {
                "Worker is running an active LAN benchmark; refusing new inference requests."
                    .to_owned()
            } else {
                format!(
                    "Worker has reached its maximum concurrent request limit ({}).",
                    self.max_active_requests
                )
            };
            let _ = outbound_tx
                .send(WireMessage::Error(WireError {
                    code: WireErrorCode::WorkerBusy,
                    message,
                    request_id: Some(req.request_id),
                    retryable: true,
                }))
                .await;
            return;
        }

        struct LocalInFlightGuard {
            worker: Arc<WorkerAgent>,
        }
        impl Drop for LocalInFlightGuard {
            fn drop(&mut self) {
                self.worker.in_flight.fetch_sub(1, Ordering::SeqCst);
            }
        }

        let _guard = LocalInFlightGuard {
            worker: Arc::clone(self),
        };

        let (engine, descriptor) = match self.resolve_target(&req).await {
            Ok(target) => target,
            Err(wire_err) => {
                let _ = outbound_tx.send(WireMessage::Error(wire_err)).await;
                return;
            }
        };

        if req.kind == InferenceKind::ChatCompletions
            && request_requires_tools(&req.body_json)
            && descriptor.as_ref().is_some_and(|desc| !desc.supports_tools)
        {
            let _ = outbound_tx
                .send(WireMessage::Error(WireError {
                    code: WireErrorCode::ToolsUnsupported,
                    message: format!(
                        "Model '{}' on this worker does not advertise tool calling support.",
                        req.model
                    ),
                    request_id: Some(req.request_id),
                    retryable: false,
                }))
                .await;
            return;
        }

        if engine == EngineKind::Ollama && descriptor.as_ref().is_some_and(|desc| !desc.loaded) {
            let _ = outbound_tx
                .send(WireMessage::Waiting(WaitingStatus {
                    request_id: req.request_id.clone(),
                    reason: WaitingReason::LoadingModel,
                    node_id: Some(self.identity.node_id().to_owned()),
                    queue_position: None,
                    elapsed_ms: Some(0),
                }))
                .await;
        }

        let request_id = req.request_id.clone();
        tracing::debug!(
            node_id = %self.identity.node_id(),
            request_id = %request_id,
            model = %req.model,
            ?engine,
            kind = ?req.kind,
            stream = req.stream,
            "dispatching local in-process inference request to loopback engine"
        );

        let result = match engine {
            EngineKind::LlamaCpp => {
                self.llama
                    .execute_inference(
                        req.kind,
                        &request_id,
                        &req.body_json,
                        cancel_rx,
                        outbound_tx,
                    )
                    .await
            }
            EngineKind::Ollama => {
                self.ollama
                    .execute_inference(
                        req.kind,
                        &request_id,
                        &req.body_json,
                        cancel_rx,
                        outbound_tx,
                    )
                    .await
            }
        };

        if let Err(err) = result {
            tracing::warn!(
                node_id = %self.identity.node_id(),
                request_id = %request_id,
                error = %err,
                "local in-process inference forwarding failed"
            );
        }
    }

    /// Serves an authenticated Stage 1 mTLS session until disconnect, error, or peer revocation.
    ///
    /// Enforces `PeerRole::Coordinator` (Invariant C3) and runs all loopback inventory probes on
    /// a background task publishing via `watch` (R4) so slow or closed local ports never block
    /// `Ping`, `Cancel`, or incoming request dispatch.
    pub async fn serve_session(self: Arc<Self>, mut session: MtlsSession) -> Result<(), NetError> {
        let peer_role = session.peer().role;
        if peer_role != PeerRole::Coordinator {
            let peer_node_id = session.peer().node_id.clone();
            tracing::warn!(
                node_id = %self.identity.node_id(),
                %peer_node_id,
                ?peer_role,
                "rejecting unauthorized peer role on Worker mTLS session"
            );
            let _ = session
                .send_message(&WireMessage::Error(WireError {
                    code: WireErrorCode::Unauthorized,
                    message: format!(
                        "Peer role '{peer_role:?}' is not authorized to control a Worker session."
                    ),
                    request_id: None,
                    retryable: false,
                }))
                .await;
            session.shutdown().await;
            return Err(NetError::Unauthorized(format!(
                "peer '{peer_node_id}' role '{peer_role:?}' is not authorized for Worker control"
            )));
        }

        let (mut reader, mut writer) = session.into_split();
        let (outbound_tx, mut outbound_rx) = mpsc::channel::<WireMessage>(128);
        let active_requests: ActiveRequestMap = Arc::new(Mutex::new(HashMap::new()));
        let _cancel_guard = SessionCancelGuard {
            active_requests: Arc::clone(&active_requests),
        };
        let mut pause_rx = self.pause_tx.subscribe();

        let writer_node_id = self.identity.node_id().to_owned();
        let writer_task = tokio::spawn(async move {
            while let Some(msg) = outbound_rx.recv().await {
                match writer.send_message(&msg).await {
                    Ok(()) => {}
                    Err(NetError::Protocol(err)) => {
                        tracing::warn!(
                            node_id = %writer_node_id,
                            error = %err,
                            "dropped invalid outbound worker wire frame without closing mTLS session"
                        );
                    }
                    Err(NetError::FrameTooLarge {
                        max_bytes,
                        actual_bytes,
                    }) => {
                        tracing::warn!(
                            node_id = %writer_node_id,
                            max_bytes,
                            actual_bytes,
                            "dropped oversized outbound worker wire frame without closing mTLS session"
                        );
                    }
                    Err(_) => break,
                }
            }
            writer.shutdown().await;
        });

        let probe_notify = Arc::new(Notify::new());
        let (inv_tx, mut inv_rx) = watch::channel::<Option<WorkerInventory>>(None);
        let probe_worker = Arc::clone(&self);
        let probe_trigger = Arc::clone(&probe_notify);
        let refresh_interval = self.inventory_refresh_interval;
        let _probe_guard = AbortTaskGuard(tokio::spawn(async move {
            let initial = probe_worker.probe_inventory().await;
            if inv_tx.send(Some(initial)).is_err() {
                return;
            }

            let mut ticker = tokio::time::interval(refresh_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume immediate first tick since we just probed.
            ticker.tick().await;

            loop {
                tokio::select! {
                    () = inv_tx.closed() => break,
                    () = probe_trigger.notified() => {}
                    _ = ticker.tick() => {}
                }
                let fresh = probe_worker.probe_inventory().await;
                if inv_tx.send(Some(fresh)).is_err() {
                    break;
                }
            }
        }));

        let mut bench_session = WorkerNetBenchSession::new(Arc::clone(&self.bench_in_progress));
        let mut bench_watchdog = tokio::time::interval(Duration::from_secs(5));
        bench_watchdog.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        bench_watchdog.tick().await;

        // Run `recv_message_idle` on a dedicated reader task so `tokio::select!` never cancels
        // a multi-byte TLS frame read mid-payload when pause/inventory/watchdog events fire.
        let (inbound_tx, mut inbound_rx) = mpsc::channel::<Result<WireMessage, NetError>>(64);
        let _reader_guard = AbortTaskGuard(tokio::spawn(async move {
            loop {
                let res = reader.recv_message_idle().await;
                let is_err = res.is_err();
                if inbound_tx.send(res).await.is_err() || is_err {
                    break;
                }
            }
        }));

        let exit_result: Result<(), NetError> = loop {
            tokio::select! {
                incoming = inbound_rx.recv() => {
                    let msg = match incoming {
                        Some(Ok(m)) => m,
                        Some(Err(NetError::ConnectionClosed)) | None => break Ok(()),
                        Some(Err(err)) => break Err(err),
                    };
                    self.handle_incoming_message(
                        msg,
                        &outbound_tx,
                        &active_requests,
                        &probe_notify,
                        &mut bench_session,
                    )
                    .await;
                }
                _ = bench_watchdog.tick() => {
                    if bench_session.expire_if_idle(crate::net_bench::WORKER_BENCH_IDLE_TIMEOUT) {
                        tracing::warn!(
                            node_id = %self.identity.node_id(),
                            "expired stale idle LAN benchmark session on worker and released bench lock"
                        );
                    }
                }
                changed = pause_rx.changed() => {
                    if changed.is_err() {
                        continue;
                    }
                    let inv = self.snapshot_inventory_cached();
                    let _ = outbound_tx.try_send(WireMessage::InventoryUpdate(inv));
                    probe_notify.notify_one();
                }
                changed = inv_rx.changed() => {
                    if changed.is_err() {
                        continue;
                    }
                    let maybe_inv = inv_rx.borrow_and_update().clone();
                    if let Some(inv) = maybe_inv {
                        let _ = outbound_tx.try_send(WireMessage::InventoryUpdate(inv));
                    }
                }
            }
        };

        // Ensure all active upstream loopback calls are aborted immediately before closing.
        if let Ok(mut map) = active_requests.lock() {
            for (_, tx) in map.drain() {
                let _ = tx.send(true);
            }
        }
        drop(outbound_tx);
        let _ = tokio::time::timeout(Duration::from_secs(2), writer_task).await;

        exit_result
    }

    async fn handle_incoming_message(
        self: &Arc<Self>,
        msg: WireMessage,
        outbound_tx: &mpsc::Sender<WireMessage>,
        active_requests: &ActiveRequestMap,
        probe_notify: &Arc<Notify>,
        bench_session: &mut WorkerNetBenchSession,
    ) {
        let Some(msg) = bench_session
            .handle_message(msg, self.is_paused(), &self.in_flight, outbound_tx)
            .await
        else {
            return;
        };
        match msg {
            WireMessage::Ping { seq, sent_unix_ms } => {
                let _ = outbound_tx.try_send(WireMessage::Pong {
                    seq,
                    echoed_unix_ms: sent_unix_ms,
                });
            }
            WireMessage::RequestInventory => {
                probe_notify.notify_one();
            }
            WireMessage::SetPaused(ctrl) => {
                self.set_paused(ctrl.paused);
                let inv = self.snapshot_inventory_cached();
                let _ = outbound_tx.try_send(WireMessage::InventoryUpdate(inv));
                probe_notify.notify_one();
            }
            WireMessage::Cancel(cancel) => {
                let sender = active_requests
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&cancel.request_id).cloned());
                if let Some(cancel_tx) = sender {
                    let _ = cancel_tx.send(true);
                    tracing::debug!(
                        node_id = %self.identity.node_id(),
                        request_id = %cancel.request_id,
                        reason = ?cancel.reason,
                        "propagated cancel to loopback upstream engine"
                    );
                }
            }
            WireMessage::InferenceRequest(req) => {
                if bench_session.is_active() || self.is_bench_active() {
                    let _ = outbound_tx
                        .send(WireMessage::Error(WireError {
                            code: WireErrorCode::WorkerBusy,
                            message:
                                "Worker is running an active LAN benchmark; refusing new inference requests."
                                    .to_owned(),
                            request_id: Some(req.request_id),
                            retryable: true,
                        }))
                        .await;
                    return;
                }
                self.dispatch_inference(req, outbound_tx, active_requests)
                    .await;
            }
            _ => {
                let _ = outbound_tx.try_send(WireMessage::Error(WireError {
                    code: WireErrorCode::InvalidMessage,
                    message: "Unexpected wire message sent to Worker.".to_owned(),
                    request_id: None,
                    retryable: false,
                }));
            }
        }
    }

    async fn dispatch_inference(
        self: &Arc<Self>,
        req: InferenceRequest,
        outbound_tx: &mpsc::Sender<WireMessage>,
        active_requests: &ActiveRequestMap,
    ) {
        // Decision R8: when paused, refuse new requests while in-flight requests drain cleanly.
        if self.is_paused() {
            let _ = outbound_tx
                .send(WireMessage::Error(WireError {
                    code: WireErrorCode::WorkerPaused,
                    message: "Worker is paused and draining; refusing new requests.".to_owned(),
                    request_id: Some(req.request_id),
                    retryable: true,
                }))
                .await;
            return;
        }

        // Prevent duplicate concurrent request IDs inside the same session.
        let duplicate = active_requests
            .lock()
            .ok()
            .is_some_and(|map| map.contains_key(&req.request_id));
        if duplicate {
            let _ = outbound_tx
                .send(WireMessage::Error(WireError {
                    code: WireErrorCode::InvalidMessage,
                    message: format!("Duplicate active request_id '{}'.", req.request_id),
                    request_id: Some(req.request_id),
                    retryable: false,
                }))
                .await;
            return;
        }

        // Enforce bench mutual exclusion and max_active_requests cap atomically before spawning.
        if !self.try_acquire_in_flight() {
            let bench_busy = self.is_bench_active();
            let message = if bench_busy {
                "Worker is running an active LAN benchmark; refusing new inference requests."
                    .to_owned()
            } else {
                format!(
                    "Worker has reached its maximum concurrent request limit ({}).",
                    self.max_active_requests
                )
            };
            let _ = outbound_tx
                .send(WireMessage::Error(WireError {
                    code: WireErrorCode::WorkerBusy,
                    message,
                    request_id: Some(req.request_id),
                    retryable: true,
                }))
                .await;
            return;
        }

        // Register cancel channel BEFORE spawning so Cancel can abort even during target lookup.
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        if let Ok(mut map) = active_requests.lock() {
            map.insert(req.request_id.clone(), cancel_tx);
        }

        let worker = Arc::clone(self);
        let active_ref = Arc::clone(active_requests);
        let tx = outbound_tx.clone();
        let request_id = req.request_id.clone();

        tokio::spawn(async move {
            let _guard = InFlightGuard {
                worker: Arc::clone(&worker),
                active_requests: active_ref,
                request_id: request_id.clone(),
                outbound_tx: tx.clone(),
            };

            // Resolve model/engine off the serve_session loop so slow loopback probes never stall
            // Ping or Cancel handling.
            let target_res = tokio::select! {
                biased;
                _ = cancel_rx.changed() => {
                    return;
                }
                res = worker.resolve_target(&req) => res,
            };
            let (engine, descriptor) = match target_res {
                Ok(target) => target,
                Err(wire_err) => {
                    let _ = tx.send(WireMessage::Error(wire_err)).await;
                    return;
                }
            };

            // Check tool-calling capability when metadata is known.
            if req.kind == InferenceKind::ChatCompletions
                && request_requires_tools(&req.body_json)
                && descriptor.as_ref().is_some_and(|desc| !desc.supports_tools)
            {
                let _ = tx
                    .send(WireMessage::Error(WireError {
                        code: WireErrorCode::ToolsUnsupported,
                        message: format!(
                            "Model '{}' on this worker does not advertise tool calling support.",
                            req.model
                        ),
                        request_id: Some(req.request_id),
                        retryable: false,
                    }))
                    .await;
                return;
            }

            // Emit explicit `Waiting(LoadingModel)` notification when Ollama must cold-load the model.
            if engine == EngineKind::Ollama && descriptor.as_ref().is_some_and(|desc| !desc.loaded)
            {
                let _ = tx
                    .send(WireMessage::Waiting(WaitingStatus {
                        request_id: req.request_id.clone(),
                        reason: WaitingReason::LoadingModel,
                        node_id: Some(worker.identity.node_id().to_owned()),
                        queue_position: None,
                        elapsed_ms: Some(0),
                    }))
                    .await;
            }

            tracing::debug!(
                node_id = %worker.identity.node_id(),
                request_id = %request_id,
                model = %req.model,
                ?engine,
                kind = ?req.kind,
                stream = req.stream,
                "dispatching inference request to loopback engine"
            );

            let result = match engine {
                EngineKind::LlamaCpp => {
                    worker
                        .llama
                        .execute_inference(req.kind, &request_id, &req.body_json, cancel_rx, tx)
                        .await
                }
                EngineKind::Ollama => {
                    worker
                        .ollama
                        .execute_inference(req.kind, &request_id, &req.body_json, cancel_rx, tx)
                        .await
                }
            };

            if let Err(err) = result {
                tracing::warn!(
                    node_id = %worker.identity.node_id(),
                    request_id = %request_id,
                    error = %err,
                    "loopback inference forwarding failed"
                );
            }
        });
    }
}

fn find_model(
    models: &[ModelDescriptor],
    model_id: &str,
    engine_filter: Option<EngineKind>,
) -> Option<ModelDescriptor> {
    models
        .iter()
        .find(|m| m.id == model_id && engine_filter.is_none_or(|wanted| m.engine == wanted))
        .cloned()
}
