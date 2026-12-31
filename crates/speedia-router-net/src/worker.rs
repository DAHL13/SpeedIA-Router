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
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use speedia_router_core::{
    DesktopEnginePorts, DesktopReadOnlyPaths, DesktopSnapshot, parse_desktop_engine_ports,
};
use speedia_router_protocol::{
    DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, EngineKind, InferenceKind, InferenceRequest,
    ModelCapabilityOverride, ModelDescriptor, NodeRuntimeState, PeerRole, WaitingReason,
    WaitingStatus, WireError, WireErrorCode, WireMessage, WorkerInventory,
};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::NetError;
use crate::engines::{
    LlamaServerClient, LoopbackEngineEndpoint, OllamaClient, OllamaShowCaps, request_requires_tools,
};
use crate::identity::NodeIdentity;
use crate::mtls::{InboundWireFrame, MtlsSession};
use crate::net_bench::WorkerNetBenchSession;

/// Purely local diagnostic hint surfaced over the loopback control API and CLI `doctor`.
///
/// Intentionally NOT part of the `v0.1.0` mTLS `WorkerInventory` wire frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalEngineHint {
    Ready,
    DesktopBridgeReady,
    NoEngineRunning,
    DesktopAuthRequired,
    EngineDegraded,
}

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

type FileStamp = (u64, Option<SystemTime>);

struct LlamaTargetSnapshot {
    port: u16,
    api_key: Option<Zeroizing<String>>,
    started_at: Option<u64>,
    session_engine_kind: Option<EngineKind>,
    session_port: Option<u16>,
}

struct DynamicDesktopState {
    desktop_config_dir_override: Option<PathBuf>,
    resolved_desktop_paths: Option<DesktopReadOnlyPaths>,
    desktop_snapshot: DesktopSnapshot,
    engine_json_stamp: Option<FileStamp>,
    engine_json_warnings: Vec<String>,
    hw_profile_warnings: Vec<String>,
    active_llama_port: u16,
    active_ollama_port: u16,
    active_llama_api_key: Option<Zeroizing<String>>,
    last_session_started_at: Option<u64>,
    active_session_engine_kind: Option<EngineKind>,
    active_session_port: Option<u16>,
    local_engine_hint: LocalEngineHint,
    last_session_warning: Option<String>,
}

/// Passive Worker agent bridging Stage 1 mTLS sessions to local loopback engines.
pub struct WorkerAgent {
    identity: Arc<NodeIdentity>,
    configured_llama_port: u16,
    llama_port_explicit: bool,
    configured_ollama_port: u16,
    ollama_port_explicit: bool,
    read_desktop_metadata: bool,
    engine_probe_timeout: Duration,
    engine_request_timeout: Duration,
    model_overrides: BTreeMap<String, ModelCapabilityOverride>,
    dynamic_state: RwLock<DynamicDesktopState>,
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
            .field("llama_port", &self.effective_llama_port())
            .field("ollama_port", &self.effective_ollama_port())
            .field("local_engine_hint", &self.local_engine_hint())
            .field("paused", &self.is_paused())
            .field("in_flight", &self.in_flight())
            .field("max_active_requests", &self.max_active_requests)
            .finish()
    }
}

fn file_stamp(path: &std::path::Path) -> Option<FileStamp> {
    let meta = fs::symlink_metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn is_existing_real_dir(path: &std::path::Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| !speedia_router_core::is_symlink_or_junction(&meta) && meta.is_dir())
}

fn compute_effective_ports_and_key(
    configured_llama_port: u16,
    llama_port_explicit: bool,
    configured_ollama_port: u16,
    ollama_port_explicit: bool,
    snapshot: &DesktopSnapshot,
) -> (u16, u16, Option<Zeroizing<String>>) {
    let session = snapshot.active_session.as_ref();

    let effective_llama_port = if llama_port_explicit {
        configured_llama_port
    } else if let Some(s) = session.filter(|s| s.engine_kind == EngineKind::LlamaCpp) {
        s.port
    } else {
        snapshot
            .engine_ports
            .llama_server_port
            .unwrap_or(configured_llama_port)
    };

    let effective_ollama_port = if ollama_port_explicit {
        configured_ollama_port
    } else if let Some(s) = session.filter(|s| s.engine_kind == EngineKind::Ollama) {
        s.port
    } else {
        snapshot
            .engine_ports
            .ollama_port
            .unwrap_or(configured_ollama_port)
    };

    let active_llama_api_key = session
        .filter(|s| s.engine_kind == EngineKind::LlamaCpp && s.port == effective_llama_port)
        .and_then(|s| s.api_key.clone());

    (
        effective_llama_port,
        effective_ollama_port,
        active_llama_api_key,
    )
}

impl WorkerAgent {
    /// Creates a new [`WorkerAgent`], optionally loading read-only `SpeedIA-Desktop` metadata.
    pub fn new(identity: Arc<NodeIdentity>, config: WorkerConfig) -> Result<Self, NetError> {
        let configured_llama_port = LoopbackEngineEndpoint::new(config.llama_server_port)?.port();
        let configured_ollama_port = LoopbackEngineEndpoint::new(config.ollama_port)?.port();

        let (resolved_desktop_paths, desktop_snapshot, engine_json_stamp) =
            if config.read_desktop_metadata {
                let paths = match &config.desktop_config_dir_override {
                    Some(dir) => Some(DesktopReadOnlyPaths::from_config_dir(dir.clone())),
                    None => DesktopReadOnlyPaths::detect(),
                };
                let (snap, stamp) = match &paths {
                    Some(p) => (
                        p.load_snapshot_tolerant(),
                        file_stamp(&p.engine_json_path()),
                    ),
                    None => (DesktopSnapshot::default(), None),
                };
                (paths, snap, stamp)
            } else {
                (None, DesktopSnapshot::default(), None)
            };

        for warn in &desktop_snapshot.warnings {
            tracing::warn!(node_id = %identity.node_id(), warning = %warn, "desktop metadata warning");
        }

        let (effective_llama_port, effective_ollama_port, active_llama_api_key) =
            compute_effective_ports_and_key(
                configured_llama_port,
                config.llama_port_explicit,
                configured_ollama_port,
                config.ollama_port_explicit,
                &desktop_snapshot,
            );
        let last_session_started_at = desktop_snapshot
            .active_session
            .as_ref()
            .map(|s| s.started_at_unix_ms);
        let active_session_engine_kind = desktop_snapshot
            .active_session
            .as_ref()
            .map(|s| s.engine_kind);
        let active_session_port = desktop_snapshot.active_session.as_ref().map(|s| s.port);

        let (pause_tx, _pause_rx) = watch::channel(false);

        tracing::info!(
            node_id = %identity.node_id(),
            llama_port = effective_llama_port,
            ollama_port = effective_ollama_port,
            desktop_detected = desktop_snapshot.detected,
            has_hw_profile = desktop_snapshot.hw_profile.is_some(),
            has_desktop_session = desktop_snapshot.active_session.is_some(),
            "initialized passive Worker agent (loopback engines only)"
        );

        let dynamic_state = DynamicDesktopState {
            desktop_config_dir_override: config.desktop_config_dir_override,
            resolved_desktop_paths,
            engine_json_stamp,
            engine_json_warnings: Vec::new(),
            hw_profile_warnings: Vec::new(),
            active_llama_port: effective_llama_port,
            active_ollama_port: effective_ollama_port,
            active_llama_api_key,
            last_session_started_at,
            active_session_engine_kind,
            active_session_port,
            local_engine_hint: LocalEngineHint::NoEngineRunning,
            last_session_warning: None,
            desktop_snapshot,
        };

        Ok(Self {
            identity,
            configured_llama_port,
            llama_port_explicit: config.llama_port_explicit,
            configured_ollama_port,
            ollama_port_explicit: config.ollama_port_explicit,
            read_desktop_metadata: config.read_desktop_metadata,
            engine_probe_timeout: config.engine_probe_timeout,
            engine_request_timeout: config.engine_request_timeout,
            model_overrides: config.model_overrides,
            dynamic_state: RwLock::new(dynamic_state),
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
        self.dynamic_state
            .read()
            .map(|g| g.active_llama_port)
            .unwrap_or(self.configured_llama_port)
    }

    /// Returns the effective loopback port probed for `ollama serve`.
    pub fn effective_ollama_port(&self) -> u16 {
        self.dynamic_state
            .read()
            .map(|g| g.active_ollama_port)
            .unwrap_or(self.configured_ollama_port)
    }

    /// Returns a cloned read-only `SpeedIA-Desktop` snapshot (`active_session` key is redacted in `Debug` and skipped in `serde`).
    pub fn desktop_snapshot(&self) -> DesktopSnapshot {
        self.dynamic_state
            .read()
            .map(|g| g.desktop_snapshot.clone())
            .unwrap_or_default()
    }

    /// Returns the latest local-only diagnostic hint for `Esta PC`.
    pub fn local_engine_hint(&self) -> LocalEngineHint {
        self.dynamic_state
            .read()
            .map(|g| g.local_engine_hint)
            .unwrap_or(LocalEngineHint::NoEngineRunning)
    }

    /// Updates the optional portable `SpeedIA-Desktop` config directory override and refreshes immediately.
    pub fn set_desktop_config_dir_override(&self, dir: Option<PathBuf>) {
        if let Ok(mut guard) = self.dynamic_state.write() {
            guard.desktop_config_dir_override = dir;
            guard.resolved_desktop_paths = None;
            guard.engine_json_stamp = None;
            guard.engine_json_warnings.clear();
            guard.hw_profile_warnings.clear();
            guard.desktop_snapshot.hw_profile = None;
        }
        self.refresh_desktop_state();
    }

    /// Strictly read-only refresh of `SpeedIA-Desktop`'s `engine_session.json` and changed `engine.json`.
    fn refresh_desktop_state(&self) {
        if !self.read_desktop_metadata {
            return;
        }

        let (override_dir, cached_paths, prev_engine_stamp, need_hw_profile) =
            match self.dynamic_state.read() {
                Ok(g) => (
                    g.desktop_config_dir_override.clone(),
                    g.resolved_desktop_paths.clone(),
                    g.engine_json_stamp,
                    g.desktop_snapshot.hw_profile.is_none(),
                ),
                Err(_) => return,
            };

        let paths = if let Some(dir) = override_dir {
            Some(DesktopReadOnlyPaths::from_config_dir(dir))
        } else if let Some(existing) = cached_paths.filter(|p| is_existing_real_dir(p.config_dir()))
        {
            Some(existing)
        } else {
            DesktopReadOnlyPaths::detect()
        };

        let dir_valid = paths
            .as_ref()
            .is_some_and(|p| is_existing_real_dir(p.config_dir()));

        let (new_engine_update, new_hw_update, new_session, session_warnings) = if dir_valid {
            if let Some(ref p) = paths {
                let engine_path = p.engine_json_path();
                let current_stamp = file_stamp(&engine_path);
                let engine_update = if current_stamp != prev_engine_stamp {
                    match current_stamp {
                        Some(_) => match p.read_engine_json_bounded() {
                            Ok(Some(raw)) => {
                                let (ports, warns) = parse_desktop_engine_ports(&raw);
                                Some((current_stamp, ports, warns))
                            }
                            Ok(None) => Some((None, DesktopEnginePorts::default(), Vec::new())),
                            Err(err) => Some((
                                current_stamp,
                                DesktopEnginePorts::default(),
                                vec![format!(
                                    "Ignored SpeedIA-Desktop engine.json (read error): {err}"
                                )],
                            )),
                        },
                        None => Some((None, DesktopEnginePorts::default(), Vec::new())),
                    }
                } else {
                    None
                };

                let hw_update =
                    if need_hw_profile && fs::symlink_metadata(p.hw_profile_path()).is_ok() {
                        match p.read_hw_profile() {
                            Ok(Some(profile)) => Some((Some(profile), Vec::new())),
                            Ok(None) => None,
                            Err(err) => Some((
                                None,
                                vec![format!(
                                    "Ignored SpeedIA-Desktop hw_profile.json (invalid): {err}"
                                )],
                            )),
                        }
                    } else {
                        None
                    };

                let (session, s_warns) = p.load_engine_session_tolerant();
                (engine_update, hw_update, session, s_warns)
            } else {
                (None, None, None, Vec::new())
            }
        } else {
            (
                Some((None, DesktopEnginePorts::default(), Vec::new())),
                None,
                None,
                Vec::new(),
            )
        };

        let mut warning_to_log: Option<String> = None;
        if let Ok(mut guard) = self.dynamic_state.write() {
            guard.resolved_desktop_paths = if dir_valid { paths.clone() } else { None };
            guard.desktop_snapshot.detected = dir_valid;
            guard.desktop_snapshot.config_dir = if dir_valid {
                paths.map(|p| p.config_dir().to_path_buf())
            } else {
                None
            };

            if let Some((stamp, ports, warns)) = new_engine_update {
                guard.engine_json_stamp = stamp;
                guard.desktop_snapshot.engine_ports = ports;
                guard.engine_json_warnings = warns;
            }
            if let Some((hw, warns)) = new_hw_update {
                if hw.is_some() {
                    guard.desktop_snapshot.hw_profile = hw;
                }
                guard.hw_profile_warnings = warns;
            }

            guard.desktop_snapshot.active_session = new_session;
            let mut combined_warnings = guard.engine_json_warnings.clone();
            combined_warnings.extend(guard.hw_profile_warnings.clone());
            combined_warnings.extend(session_warnings.clone());
            guard.desktop_snapshot.warnings = combined_warnings;

            let session_warn_joined = if session_warnings.is_empty() {
                None
            } else {
                Some(session_warnings.join("; "))
            };
            if session_warn_joined != guard.last_session_warning {
                warning_to_log = session_warn_joined.clone();
                guard.last_session_warning = session_warn_joined;
            }

            let (llama_port, ollama_port, llama_key) = compute_effective_ports_and_key(
                self.configured_llama_port,
                self.llama_port_explicit,
                self.configured_ollama_port,
                self.ollama_port_explicit,
                &guard.desktop_snapshot,
            );
            guard.active_llama_port = llama_port;
            guard.active_ollama_port = ollama_port;
            guard.active_llama_api_key = llama_key;
            guard.last_session_started_at = guard
                .desktop_snapshot
                .active_session
                .as_ref()
                .map(|s| s.started_at_unix_ms);
            guard.active_session_engine_kind = guard
                .desktop_snapshot
                .active_session
                .as_ref()
                .map(|s| s.engine_kind);
            guard.active_session_port = guard
                .desktop_snapshot
                .active_session
                .as_ref()
                .map(|s| s.port);
        }

        if let Some(warning) = warning_to_log {
            tracing::warn!(node_id = %self.identity.node_id(), warning = %warning, "desktop engine_session.json warning");
        }
    }

    fn snapshot_llama_target(&self) -> LlamaTargetSnapshot {
        self.dynamic_state
            .read()
            .map(|g| LlamaTargetSnapshot {
                port: g.active_llama_port,
                api_key: g.active_llama_api_key.clone(),
                started_at: g.last_session_started_at,
                session_engine_kind: g.active_session_engine_kind,
                session_port: g.active_session_port,
            })
            .unwrap_or(LlamaTargetSnapshot {
                port: self.configured_llama_port,
                api_key: None,
                started_at: None,
                session_engine_kind: None,
                session_port: None,
            })
    }

    fn build_llama_client(
        &self,
        port: u16,
        bearer_token: Option<Zeroizing<String>>,
    ) -> Result<LlamaServerClient, NetError> {
        Ok(
            LlamaServerClient::new(port, self.engine_probe_timeout, self.engine_request_timeout)?
                .with_bearer_token(bearer_token),
        )
    }

    fn build_ollama_client(&self, port: u16) -> Result<OllamaClient, NetError> {
        OllamaClient::new(port, self.engine_probe_timeout, self.engine_request_timeout)
    }

    async fn forward_to_llama_with_auth_retry(
        &self,
        kind: InferenceKind,
        request_id: &str,
        body_json: &str,
        cancel_rx: watch::Receiver<bool>,
        outbound_tx: mpsc::Sender<WireMessage>,
    ) -> Result<crate::engines::StreamOutcome, NetError> {
        let target = self.snapshot_llama_target();
        let client = self.build_llama_client(target.port, target.api_key.clone())?;
        let mut outcome = client
            .execute_inference(
                kind,
                request_id,
                body_json,
                cancel_rx.clone(),
                outbound_tx.clone(),
            )
            .await?;

        if outcome.auth_rejected {
            if self.read_desktop_metadata && !*cancel_rx.borrow() {
                self.refresh_desktop_state();
                let next = self.snapshot_llama_target();
                if next.port != target.port
                    || next.api_key != target.api_key
                    || next.started_at != target.started_at
                {
                    let retry_client = self.build_llama_client(next.port, next.api_key)?;
                    outcome = retry_client
                        .execute_inference(
                            kind,
                            request_id,
                            body_json,
                            cancel_rx,
                            outbound_tx.clone(),
                        )
                        .await?;
                    if !outcome.auth_rejected {
                        return Ok(outcome);
                    }
                }
            }

            if let Ok(mut guard) = self.dynamic_state.write() {
                guard.local_engine_hint = LocalEngineHint::DesktopAuthRequired;
            }
            let _ = outbound_tx
                .send(WireMessage::Error(WireError {
                    code: WireErrorCode::Unauthorized,
                    message: "Local llama-server rejected authentication (HTTP 401). Enable the SpeedIA Router bridge in SpeedIA Desktop.".to_owned(),
                    request_id: Some(request_id.to_owned()),
                    retryable: true,
                }))
                .await;
        }

        Ok(outcome)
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
        self.refresh_desktop_state();
        let initial = self.snapshot_llama_target();
        let mut used_llama_port = initial.port;
        let llama_key = initial.api_key;
        let session_started_at = initial.started_at;
        let mut session_engine_kind = initial.session_engine_kind;
        let mut session_port = initial.session_port;
        let used_ollama_port = self.effective_ollama_port();

        let llama_client = self.build_llama_client(used_llama_port, llama_key.clone());
        let ollama_client = self.build_ollama_client(used_ollama_port);

        let (mut llama_report, ollama_report) = match (llama_client, ollama_client) {
            (Ok(lc), Ok(oc)) => {
                tokio::join!(
                    lc.probe(&self.model_overrides),
                    oc.probe(&self.model_overrides, &self.ollama_show_cache)
                )
            }
            (Err(err), Ok(oc)) => (
                crate::engines::EngineProbeReport {
                    engine: EngineKind::LlamaCpp,
                    port: used_llama_port,
                    state: NodeRuntimeState::Degraded,
                    models: Vec::new(),
                    slots_total: None,
                    slots_busy: None,
                    auth_required: false,
                    error: Some(err.to_string()),
                },
                oc.probe(&self.model_overrides, &self.ollama_show_cache)
                    .await,
            ),
            (Ok(lc), Err(err)) => (
                lc.probe(&self.model_overrides).await,
                crate::engines::EngineProbeReport {
                    engine: EngineKind::Ollama,
                    port: used_ollama_port,
                    state: NodeRuntimeState::Degraded,
                    models: Vec::new(),
                    slots_total: None,
                    slots_busy: None,
                    auth_required: false,
                    error: Some(err.to_string()),
                },
            ),
            (Err(e1), Err(e2)) => (
                crate::engines::EngineProbeReport {
                    engine: EngineKind::LlamaCpp,
                    port: used_llama_port,
                    state: NodeRuntimeState::Degraded,
                    models: Vec::new(),
                    slots_total: None,
                    slots_busy: None,
                    auth_required: false,
                    error: Some(e1.to_string()),
                },
                crate::engines::EngineProbeReport {
                    engine: EngineKind::Ollama,
                    port: used_ollama_port,
                    state: NodeRuntimeState::Degraded,
                    models: Vec::new(),
                    slots_total: None,
                    slots_busy: None,
                    auth_required: false,
                    error: Some(e2.to_string()),
                },
            ),
        };

        // Single immediate retry if llama-server returned 401 and Desktop rotated the session key.
        if llama_report.auth_required && self.read_desktop_metadata {
            self.refresh_desktop_state();
            let next = self.snapshot_llama_target();
            if next.port != used_llama_port
                || next.api_key != llama_key
                || next.started_at != session_started_at
            {
                used_llama_port = next.port;
                session_engine_kind = next.session_engine_kind;
                session_port = next.session_port;
                if let Ok(retry_client) = self.build_llama_client(next.port, next.api_key) {
                    llama_report = retry_client.probe(&self.model_overrides).await;
                }
            }
        }

        let bridge_ready = (llama_report.state == NodeRuntimeState::Ready
            && session_engine_kind == Some(EngineKind::LlamaCpp)
            && session_port == Some(used_llama_port))
            || (ollama_report.state == NodeRuntimeState::Ready
                && session_engine_kind == Some(EngineKind::Ollama)
                && session_port == Some(used_ollama_port));

        let local_engine_hint = if llama_report.state == NodeRuntimeState::Ready
            || ollama_report.state == NodeRuntimeState::Ready
        {
            if bridge_ready {
                LocalEngineHint::DesktopBridgeReady
            } else {
                LocalEngineHint::Ready
            }
        } else if llama_report.auth_required {
            LocalEngineHint::DesktopAuthRequired
        } else if llama_report.state == NodeRuntimeState::Offline
            && ollama_report.state == NodeRuntimeState::Offline
        {
            LocalEngineHint::NoEngineRunning
        } else {
            LocalEngineHint::EngineDegraded
        };

        let hw_profile = if let Ok(mut guard) = self.dynamic_state.write() {
            guard.local_engine_hint = local_engine_hint;
            guard.desktop_snapshot.hw_profile.clone()
        } else {
            None
        };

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
            hw_profile,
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
        let hw_profile = self
            .dynamic_state
            .read()
            .ok()
            .and_then(|g| g.desktop_snapshot.hw_profile.clone());
        WorkerInventory {
            node_id: self.identity.node_id().to_owned(),
            state: if self.is_paused() {
                NodeRuntimeState::Paused
            } else {
                NodeRuntimeState::Degraded
            },
            in_flight: self.in_flight(),
            models: Vec::new(),
            hw_profile,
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
                self.forward_to_llama_with_auth_retry(
                    req.kind,
                    &request_id,
                    &req.body_json,
                    cancel_rx,
                    outbound_tx,
                )
                .await
            }
            EngineKind::Ollama => match self.build_ollama_client(self.effective_ollama_port()) {
                Ok(client) => {
                    client
                        .execute_inference(
                            req.kind,
                            &request_id,
                            &req.body_json,
                            cancel_rx,
                            outbound_tx,
                        )
                        .await
                }
                Err(err) => Err(err),
            },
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

        // Run `recv_inbound_frame_idle` on a dedicated reader task so `tokio::select!` never
        // cancels a multi-byte TLS frame read mid-payload when pause/inventory/watchdog events fire.
        let (inbound_tx, mut inbound_rx) = mpsc::channel::<Result<InboundWireFrame, NetError>>(64);
        let _reader_guard = AbortTaskGuard(tokio::spawn(async move {
            loop {
                let res = reader.recv_inbound_frame_idle().await;
                let is_err = res.is_err();
                if inbound_tx.send(res).await.is_err() || is_err {
                    break;
                }
            }
        }));

        let exit_result: Result<(), NetError> = loop {
            tokio::select! {
                incoming = inbound_rx.recv() => {
                    let frame = match incoming {
                        Some(Ok(f)) => f,
                        Some(Err(NetError::ConnectionClosed)) | None => break Ok(()),
                        Some(Err(err)) => break Err(err),
                    };
                    match frame {
                        InboundWireFrame::NetBenchBulkMeta {
                            bench_id,
                            seq,
                            payload_bytes,
                        } => {
                            bench_session
                                .handle_bulk_meta(&bench_id, seq, payload_bytes, &outbound_tx)
                                .await;
                        }
                        InboundWireFrame::Message(msg) => {
                            self.handle_incoming_message(
                                msg,
                                &outbound_tx,
                                &active_requests,
                                &probe_notify,
                                &mut bench_session,
                            )
                            .await;
                        }
                    }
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
                        .forward_to_llama_with_auth_retry(
                            req.kind,
                            &request_id,
                            &req.body_json,
                            cancel_rx,
                            tx,
                        )
                        .await
                }
                EngineKind::Ollama => {
                    match worker.build_ollama_client(worker.effective_ollama_port()) {
                        Ok(client) => {
                            client
                                .execute_inference(
                                    req.kind,
                                    &request_id,
                                    &req.body_json,
                                    cancel_rx,
                                    tx,
                                )
                                .await
                        }
                        Err(err) => Err(err),
                    }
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
