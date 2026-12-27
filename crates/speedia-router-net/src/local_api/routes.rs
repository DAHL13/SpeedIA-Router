//! Scoped HTTP/SSE routes and security headers for the hardened local control API.
//!
//! Strict separation enforced on every `/api/v1/*` route:
//! - `observation`: read-only status, nodes, metrics, and SSE events (zero prompt text).
//! - `administration`: all mutations and agent key CRUD (`403 Forbidden` for `observation`).

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use hyper::body::{Body, Frame, Incoming};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use speedia_router_core::{CoreError, NetBenchStore, now_unix_ms, save_router_config};
use speedia_router_protocol::{
    AgentStatus, ApiAgentV1, EngineKind, NETWORK_VERSION, NetBenchSampleV1, NodeRuntimeState,
    PeerRole, PeerStatus, RoutingPreset, WaitingStatus, is_valid_node_id,
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use zeroize::Zeroize;

use crate::coordinator::Coordinator;
use crate::local_api::NetworkConfigHook;
use crate::local_api::advanced_routes::{
    handle_get_bench_history, handle_get_config, handle_patch_agent, handle_post_aliases,
    handle_post_doctor, handle_post_network_config, handle_post_session_bootstrap,
};
use crate::local_api::assets::{EmbeddedAsset, find_embedded_asset, serve_embedded_asset};
use crate::local_api::auth::{AuthRejection, LocalApiAuth, LocalApiScope};
use crate::mdns::{MdnsConfig, browse_lan_nodes};
use crate::net_bench::NetBenchConfig;
use crate::pairing::{PairingConfig, SasPromptContext, pair_join_cli_token, pair_join_manual};
use crate::{Clock, NetError};

pub(crate) type HttpBody = BoxBody<Bytes, Infallible>;

/// Strict CSP applied to every response emitted by the local API server.
pub const LOCAL_API_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'none'; frame-ancestors 'none'";

const MAX_PENDING_PAIRING_SESSIONS: usize = 4;
const PENDING_PAIRING_TTL_MS: u64 = 90_000;
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);
const MDNS_DISCOVER_TIMEOUT: Duration = Duration::from_millis(1_500);
const PAIRING_SESSION_ID_BYTES: usize = 16;

/// Lightweight server-sent event emitted over `GET /api/v1/events`.
#[derive(Debug, Clone, Serialize)]
pub struct LocalApiEvent {
    pub kind: String,
    pub data: Value,
}

pub(crate) struct PendingPairingSession {
    created_at_unix_ms: u64,
    decision_tx: oneshot::Sender<bool>,
    task: JoinHandle<Result<crate::pairing::PairingOutcome, NetError>>,
}

/// Shared state injected into every hyper request handler.
pub(crate) struct LocalApiState {
    pub(crate) coordinator: Arc<Coordinator>,
    pub(crate) bench_store: Option<Arc<NetBenchStore>>,
    pub(crate) embedded_ui_assets: Option<&'static [EmbeddedAsset]>,
    pub(crate) router_config_path: Option<PathBuf>,
    pub(crate) auth: Arc<LocalApiAuth>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) pairing_config: PairingConfig,
    pub(crate) net_bench_config: NetBenchConfig,
    pub(crate) enable_mdns_discovery: bool,
    pub(crate) force_disable_mdns: bool,
    pub(crate) network_config_hook: Option<NetworkConfigHook>,
    pub(crate) max_header_size: usize,
    pub(crate) max_body_bytes: usize,
    pub(crate) body_read_timeout: Duration,
    pub(crate) write_timeout: Duration,
    pub(crate) app_version: String,
    pub(crate) event_tx: broadcast::Sender<LocalApiEvent>,
    pub(crate) active_sse_clients: Arc<AtomicUsize>,
    pub(crate) pending_pairing: Mutex<HashMap<String, PendingPairingSession>>,
    pub(crate) shutdown_rx: watch::Receiver<bool>,
}

impl LocalApiState {
    pub(crate) fn is_mdns_effective(&self, cfg: &speedia_router_protocol::RouterConfigV1) -> bool {
        self.enable_mdns_discovery && !self.force_disable_mdns && cfg.mdns_enabled
    }

    pub(crate) fn emit_event(&self, kind: &str, data: Value) {
        if self.active_sse_clients.load(Ordering::Acquire) == 0 {
            return;
        }
        let _ = self.event_tx.send(LocalApiEvent {
            kind: kind.to_owned(),
            data,
        });
    }
}

/// Attaches mandatory security headers (CSP, `no-store`, `nosniff`, `DENY`, zero CORS) to every response.
pub(crate) fn apply_security_headers(resp: &mut Response<HttpBody>) {
    let headers = resp.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(LOCAL_API_CSP),
    );
    // Guarantee zero CORS headers ever escape.
    headers.remove(header::ACCESS_CONTROL_ALLOW_ORIGIN);
    headers.remove(header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    headers.remove(header::ACCESS_CONTROL_ALLOW_METHODS);
    headers.remove(header::ACCESS_CONTROL_ALLOW_HEADERS);
}

pub(crate) fn json_response(status: StatusCode, value: &Value) -> Response<HttpBody> {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Full::new(Bytes::from(bytes)).boxed())
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from_static(b"{}")).boxed()));
    apply_security_headers(&mut resp);
    resp
}

pub(crate) fn error_response(status: StatusCode, code: &str, message: &str) -> Response<HttpBody> {
    json_response(
        status,
        &json!({
            "error": {
                "code": code,
                "message": message,
            }
        }),
    )
}

pub(crate) fn service_unavailable_response() -> Response<HttpBody> {
    error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "server_busy",
        "Local API concurrent connection limit reached.",
    )
}

fn auth_rejection_response(rej: AuthRejection) -> Response<HttpBody> {
    match rej {
        AuthRejection::Unauthorized(msg) => {
            error_response(StatusCode::UNAUTHORIZED, "unauthorized", msg)
        }
        AuthRejection::Forbidden(msg) => error_response(StatusCode::FORBIDDEN, "forbidden", msg),
        AuthRejection::LockedOut { retry_after_secs } => {
            let mut resp = error_response(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "Too many failed authentication attempts; temporarily locked out.",
            );
            if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, val);
            }
            resp
        }
    }
}

fn estimate_header_bytes(req: &Request<Incoming>) -> usize {
    let mut total = req.method().as_str().len() + req.uri().to_string().len() + 16;
    for (name, value) in req.headers() {
        total = total.saturating_add(name.as_str().len() + value.as_bytes().len() + 4);
    }
    total
}

async fn read_limited_body(
    body: Incoming,
    max_bytes: usize,
    read_timeout: Duration,
) -> Result<Bytes, Response<HttpBody>> {
    let res = timeout(read_timeout, Limited::new(body, max_bytes).collect()).await;
    match res {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(err)) => {
            let msg = err.to_string();
            if msg.contains("length limit exceeded") {
                Err(error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "payload_too_large",
                    "Request body exceeds maximum allowed size.",
                ))
            } else {
                Err(error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_body",
                    "Failed to read request body.",
                ))
            }
        }
        Err(_) => Err(error_response(
            StatusCode::REQUEST_TIMEOUT,
            "body_timeout",
            "Timed out reading request body.",
        )),
    }
}

pub(crate) async fn parse_json_body<T: for<'de> Deserialize<'de>>(
    body: Incoming,
    max_bytes: usize,
    read_timeout: Duration,
) -> Result<T, Response<HttpBody>> {
    let bytes = read_limited_body(body, max_bytes, read_timeout).await?;
    serde_json::from_slice(&bytes).map_err(|_| {
        error_response(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            "Request body must be valid JSON matching the expected schema.",
        )
    })
}

pub(crate) async fn parse_optional_json_body<T: for<'de> Deserialize<'de> + Default>(
    body: Incoming,
    max_bytes: usize,
    read_timeout: Duration,
) -> Result<T, Response<HttpBody>> {
    let bytes = read_limited_body(body, max_bytes, read_timeout).await?;
    if bytes.is_empty() || bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        error_response(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            "Request body must be valid JSON matching the expected schema.",
        )
    })
}

fn extract_query_param(query: Option<&str>, key: &str) -> Option<String> {
    let q = query?;
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k == key {
            return Some(v.to_owned());
        }
    }
    None
}

pub(crate) fn require_scope(
    scope: LocalApiScope,
    required: LocalApiScope,
) -> Result<(), Response<HttpBody>> {
    if scope.allows(required) {
        Ok(())
    } else {
        Err(error_response(
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            "This session scope does not permit administrative actions.",
        ))
    }
}

struct ActiveSseBody {
    rx: mpsc::Receiver<Bytes>,
    _guard: ActiveSseGuard,
}

struct ActiveSseGuard {
    counter: Arc<AtomicUsize>,
    stop_tx: watch::Sender<bool>,
}

impl Drop for ActiveSseGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
        let _ = self.stop_tx.send(true);
    }
}

impl Body for ActiveSseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match Pin::new(&mut self.rx).poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

fn format_sse_frame(event_name: &str, payload: &Value) -> Bytes {
    let json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
    Bytes::from(format!("event: {event_name}\ndata: {json}\n\n"))
}

fn handle_events_sse(state: Arc<LocalApiState>) -> Response<HttpBody> {
    let (tx, rx) = mpsc::channel::<Bytes>(64);
    let (stop_tx, mut stop_rx) = watch::channel(false);
    state.active_sse_clients.fetch_add(1, Ordering::AcqRel);
    let guard = ActiveSseGuard {
        counter: Arc::clone(&state.active_sse_clients),
        stop_tx,
    };

    let mut waiting_rx = state.coordinator.subscribe_waiting();
    let mut event_rx = state.event_tx.subscribe();
    let mut generation_rx = state.auth.subscribe_generation();
    let initial_gen = *generation_rx.borrow();
    let mut shutdown_rx = state.shutdown_rx.clone();

    tokio::spawn(async move {
        let _ = tx
            .send(format_sse_frame(
                "connected",
                &json!({ "ok": true, "generation": initial_gen }),
            ))
            .await;

        let mut keepalive = tokio::time::interval(SSE_KEEPALIVE_INTERVAL);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        keepalive.tick().await;

        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                changed = generation_rx.changed() => {
                    if changed.is_err() || *generation_rx.borrow() != initial_gen {
                        // Hot token rotation invalidates every open SSE stream immediately.
                        break;
                    }
                }
                res = waiting_rx.recv() => {
                    match res {
                        Ok(wait_event) => {
                            let val = serde_json::to_value(&wait_event).unwrap_or(Value::Null);
                            if tx.send(format_sse_frame("waiting", &val)).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                res = event_rx.recv() => {
                    match res {
                        Ok(ev) => {
                            if tx.send(format_sse_frame(&ev.kind, &ev.data)).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    if tx.send(Bytes::from_static(b": keepalive\n\n")).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    let body = ActiveSseBody { rx, _guard: guard };
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CONNECTION, "close")
        .body(body.boxed())
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()));
    apply_security_headers(&mut resp);
    resp
}

#[derive(Serialize)]
pub(crate) struct SanitizedAgentSummary {
    id: String,
    label: String,
    key_prefix: String,
    status: AgentStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pinned_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens_cap: Option<u32>,
    requests_total: u64,
    requests_err: u64,
    created_at_unix_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_seen_unix_ms: Option<u64>,
}

impl From<ApiAgentV1> for SanitizedAgentSummary {
    fn from(a: ApiAgentV1) -> Self {
        Self {
            id: a.id,
            label: a.label,
            key_prefix: a.key_prefix,
            status: a.status,
            pinned_model: a.pinned_model,
            max_tokens_cap: a.max_tokens_cap,
            requests_total: a.requests_total,
            requests_err: a.requests_err,
            created_at_unix_ms: a.created_at_unix_ms,
            last_seen_unix_ms: a.last_seen_unix_ms,
        }
    }
}

#[derive(Serialize)]
struct NodeModelView {
    id: String,
    engine: EngineKind,
    supports_tools: bool,
    supports_embeddings: bool,
    loaded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_length: Option<u32>,
}

#[derive(Serialize)]
struct NodeCardView {
    node_id: String,
    display_name: String,
    is_local: bool,
    connected: bool,
    state: NodeRuntimeState,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer_status: Option<PeerStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<PeerRole>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_lan_addr: Option<String>,
    in_flight: usize,
    queued: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    rtt_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rtt_passive_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens_per_sec: Option<f64>,
    requests_ok: u64,
    requests_err: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_waiting: Option<WaitingStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_bench: Option<NetBenchSampleV1>,
    models: Vec<NodeModelView>,
}

fn build_nodes_payload(state: &LocalApiState) -> Value {
    let snapshots = state.coordinator.nodes_snapshot();
    let metrics = state.coordinator.metrics_snapshot();
    let peers = state.coordinator.peers().list_peers().unwrap_or_default();

    let mut metric_by_id: HashMap<&str, _> = HashMap::new();
    for m in &metrics.nodes {
        metric_by_id.insert(m.node_id.as_str(), m);
    }

    let mut peer_by_id: HashMap<&str, _> = HashMap::new();
    for p in &peers {
        peer_by_id.insert(p.node_id.as_str(), p);
    }

    let mut seen_ids = std::collections::BTreeSet::new();
    let mut nodes: Vec<NodeCardView> = Vec::new();

    for snap in snapshots {
        seen_ids.insert(snap.node_id.clone());
        let peer = peer_by_id.get(snap.node_id.as_str()).copied();
        let m = metric_by_id.get(snap.node_id.as_str()).copied();
        let last_bench = m.and_then(|x| x.last_bench.clone()).or_else(|| {
            state
                .bench_store
                .as_ref()
                .and_then(|s| s.latest_for_node(&snap.node_id))
        });
        let connected = snap.is_local || snap.state != NodeRuntimeState::Offline;
        let models = snap
            .models
            .into_iter()
            .map(|md| NodeModelView {
                id: md.id,
                engine: md.engine,
                supports_tools: md.supports_tools,
                supports_embeddings: md.supports_embeddings,
                loaded: md.loaded,
                context_length: md.context_length,
            })
            .collect();

        nodes.push(NodeCardView {
            node_id: snap.node_id,
            display_name: snap.display_name,
            is_local: snap.is_local,
            connected,
            state: snap.state,
            peer_status: peer.map(|p| p.status),
            role: peer.map(|p| p.role),
            last_lan_addr: peer.and_then(|p| p.last_lan_addr.clone()),
            in_flight: usize::from(snap.in_flight),
            queued: m.map_or(0, |x| x.queued),
            rtt_ms: snap.metrics.rtt_ms,
            rtt_passive_ms: m.and_then(|x| x.rtt_passive_ms),
            ttft_ms: snap.metrics.ttft_ms,
            tokens_per_sec: snap.metrics.tokens_per_sec,
            requests_ok: m.map_or(0, |x| x.requests_ok),
            requests_err: m.map_or(0, |x| x.requests_err),
            last_waiting: m.and_then(|x| x.last_waiting.clone()),
            last_bench,
            models,
        });
    }

    // Include paired peers not currently registered in the Coordinator's live map.
    for peer in peers {
        if seen_ids.contains(&peer.node_id) {
            continue;
        }
        let last_bench = state
            .bench_store
            .as_ref()
            .and_then(|s| s.latest_for_node(&peer.node_id));
        let state_val = match peer.status {
            PeerStatus::Paused => NodeRuntimeState::Paused,
            PeerStatus::Active | PeerStatus::Revoked => NodeRuntimeState::Offline,
        };
        nodes.push(NodeCardView {
            node_id: peer.node_id,
            display_name: peer.display_name,
            is_local: false,
            connected: false,
            state: state_val,
            peer_status: Some(peer.status),
            role: Some(peer.role),
            last_lan_addr: peer.last_lan_addr,
            in_flight: 0,
            queued: 0,
            rtt_ms: None,
            rtt_passive_ms: None,
            ttft_ms: None,
            tokens_per_sec: None,
            requests_ok: 0,
            requests_err: 0,
            last_waiting: None,
            last_bench,
            models: Vec::new(),
        });
    }

    nodes.sort_by(|a, b| {
        b.is_local
            .cmp(&a.is_local)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    json!({ "nodes": nodes })
}

fn build_status_payload(state: &LocalApiState) -> Value {
    let cfg = state.coordinator.router_config();
    let snap = state.coordinator.status_snapshot();
    let active_workers_count = snap
        .workers
        .iter()
        .filter(|w| w.state != NodeRuntimeState::Offline && w.state != NodeRuntimeState::Paused)
        .count();

    json!({
        "app_version": state.app_version,
        "network_version": NETWORK_VERSION,
        "node_id": state.coordinator.identity().node_id(),
        "display_name": state.coordinator.identity().display_name(),
        "mode": cfg.mode,
        "preset": cfg.preset,
        "preferred_node_id": cfg.preferred_node_id,
        "advanced_mode": cfg.advanced_mode,
        "openai_api_port": cfg.openai_api_port,
        "openai_api_addr": format!("http://127.0.0.1:{}/v1", cfg.openai_api_port),
        "web_panel_port": state.auth.bound_port(),
        "lan_port": cfg.lan_port,
        "require_agent_key": cfg.require_agent_key,
        "mdns_enabled": state.is_mdns_effective(&cfg),
        "hourly_net_bench": cfg.hourly_net_bench,
        "max_in_flight_per_worker": cfg.max_in_flight_per_worker,
        "max_queue_depth": cfg.max_queue_depth,
        "preferred_lan_interface": cfg.preferred_lan_interface,
        "model_aliases_count": cfg.model_aliases.len(),
        "queued_requests": snap.queued_requests,
        "peers_fail_closed": snap.peers_fail_closed,
        "agents_fail_closed": snap.agents_fail_closed,
        "workers_count": snap.workers.len(),
        "active_workers_count": active_workers_count,
    })
}

fn fallback_panel_html() -> &'static str {
    "<!doctype html><html lang=\"es\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>SpeedIA Router</title></head><body><main><h1>SpeedIA Router</h1><p>Local API is running on 127.0.0.1. UI static bundle will be embedded in Stage 6.</p></main></body></html>"
}

pub(crate) fn persist_router_config_if_set(
    state: &LocalApiState,
    cfg: &speedia_router_protocol::RouterConfigV1,
) -> Result<(), Response<HttpBody>> {
    // Disk-first persistence (Audit 2 C3): validate first, write atomically before mutating RAM.
    cfg.validate().map_err(|err| {
        error_response(StatusCode::BAD_REQUEST, "invalid_config", &err.to_string())
    })?;
    if let Some(ref path) = state.router_config_path {
        save_router_config(path, cfg).map_err(|err| match err {
            CoreError::NewerSchema { .. } => error_response(
                StatusCode::CONFLICT,
                "config_newer_schema",
                &err.to_string(),
            ),
            CoreError::Protocol(p) => {
                error_response(StatusCode::BAD_REQUEST, "invalid_config", &p.to_string())
            }
            other => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "config_persist_failed",
                &other.to_string(),
            ),
        })?;
    }
    state
        .coordinator
        .set_router_config(cfg.clone())
        .map_err(|err| {
            error_response(StatusCode::BAD_REQUEST, "invalid_config", &err.to_string())
        })?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetUpdateBody {
    preset: RoutingPreset,
    #[serde(default)]
    preferred_node_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdvancedModeBody {
    advanced_mode: bool,
}

#[derive(Deserialize)]
#[serde(tag = "flow", rename_all = "snake_case")]
enum PairingJoinBody {
    Manual { addr: String, code: String },
    CliToken { token: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingConfirmBody {
    pairing_session_id: String,
    approved: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchRunBody {
    #[serde(default)]
    node_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateAgentBody {
    id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    pinned_model: Option<String>,
    #[serde(default)]
    max_tokens_cap: Option<u32>,
}

fn generate_pairing_session_id() -> Result<String, NetError> {
    let mut raw = [0_u8; PAIRING_SESSION_ID_BYTES];
    getrandom::getrandom(&mut raw).map_err(|err| NetError::CryptoProvider(err.to_string()))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(PAIRING_SESSION_ID_BYTES * 2);
    for b in raw {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

fn prune_expired_pairing_sessions(map: &mut HashMap<String, PendingPairingSession>, now_ms: u64) {
    map.retain(|_, sess| {
        let expired = now_ms.saturating_sub(sess.created_at_unix_ms) > PENDING_PAIRING_TTL_MS;
        if expired {
            sess.task.abort();
        }
        !expired
    });
}

fn parse_node_action(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/v1/nodes/")?;
    let (node_id, action) = rest.split_once('/')?;
    if node_id.is_empty() || action.contains('/') {
        return None;
    }
    Some((node_id, action))
}

fn parse_agent_path(path: &str) -> Option<(&str, Option<&str>)> {
    let rest = path.strip_prefix("/api/v1/agents/")?;
    if rest.is_empty() {
        return None;
    }
    if let Some((agent_id, action)) = rest.split_once('/') {
        if agent_id.is_empty() || action.contains('/') {
            return None;
        }
        Some((agent_id, Some(action)))
    } else {
        Some((rest, None))
    }
}

pub(crate) async fn handle_local_request(
    req: Request<Incoming>,
    state: Arc<LocalApiState>,
) -> Result<Response<HttpBody>, Infallible> {
    // 1. Strict total header-size cap (before any auth work).
    if estimate_header_bytes(&req) > state.max_header_size {
        return Ok(error_response(
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            "headers_too_large",
            "Request headers exceed maximum allowed size.",
        ));
    }

    // 2. Strict Host / Origin / Sec-Fetch-Site boundary check (D41 mitigation).
    if let Err(rej) = state.auth.validate_request_boundaries(req.headers()) {
        return Ok(auth_rejection_response(rej));
    }

    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().map(str::to_owned);

    // 3. One-time bootstrap token exchange (`GET /?t=<token>` -> 302 to `/` + HttpOnly cookie).
    if method == Method::GET
        && path == "/"
        && let Some(tok) = extract_query_param(query.as_deref(), "t")
    {
        return match state.auth.exchange_bootstrap_token(req.headers(), &tok) {
            Ok(session) => {
                let cookie_val = LocalApiAuth::format_set_cookie(&session.sid);
                let mut resp = Response::builder()
                    .status(StatusCode::FOUND)
                    .header(header::LOCATION, "/")
                    .header(header::SET_COOKIE, cookie_val)
                    .body(Full::new(Bytes::new()).boxed())
                    .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()));
                apply_security_headers(&mut resp);
                Ok(resp)
            }
            Err(rej) => Ok(auth_rejection_response(rej)),
        };
    }

    // 4. Panel root (`GET /`) requires an active browser cookie session.
    if method == Method::GET && path == "/" {
        if !state.auth.has_valid_browser_session(req.headers()) {
            return Ok(error_response(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Authentication required. Launch the panel using the one-time token URL.",
            ));
        }
        if let Some(assets) = state.embedded_ui_assets
            && let Some(index_asset) = find_embedded_asset(assets, "/index.html")
        {
            return Ok(serve_embedded_asset(index_asset));
        }
        let mut resp = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Full::new(Bytes::from_static(fallback_panel_html().as_bytes())).boxed())
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()));
        apply_security_headers(&mut resp);
        return Ok(resp);
    }

    // 5. Non-`/api/` paths: serve compile-time embedded UI assets to authenticated browser sessions.
    if !path.starts_with("/api/") {
        if method == Method::GET
            && let Some(assets) = state.embedded_ui_assets
        {
            if !state.auth.has_valid_browser_session(req.headers()) {
                return Ok(error_response(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "Authentication required. Launch the panel using the one-time token URL.",
                ));
            }
            if let Some(asset) = find_embedded_asset(assets, &path) {
                return Ok(serve_embedded_asset(asset));
            }
        }
        return Ok(error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "Unknown local API route.",
        ));
    }

    let auth_ctx = match state
        .auth
        .authenticate_request(&method, req.headers(), true)
    {
        Ok(ctx) => ctx,
        Err(rej) => return Ok(auth_rejection_response(rej)),
    };

    // 6. Route dispatch with explicit `observation` vs `administration` scope enforcement.
    let resp = match (method.clone(), path.as_str()) {
        // --- Session ---
        (Method::GET, "/api/v1/session") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Observation) {
                r
            } else {
                json_response(
                    StatusCode::OK,
                    &json!({
                        "authenticated": true,
                        "scope": auth_ctx.scope,
                        "csrf_token": auth_ctx.csrf_token(),
                    }),
                )
            }
        }
        (Method::POST, "/api/v1/session/bootstrap") => {
            handle_post_session_bootstrap(&auth_ctx, &state)
        }
        (Method::POST, "/api/v1/session/rotate") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                match state.auth.rotate_tokens() {
                    Ok(_) => json_response(StatusCode::OK, &json!({ "rotated": true })),
                    Err(msg) => {
                        error_response(StatusCode::INTERNAL_SERVER_ERROR, "rotation_failed", &msg)
                    }
                }
            }
        }

        // --- Observation (read-only, zero prompt text) ---
        (Method::GET, "/api/v1/status") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Observation) {
                r
            } else {
                json_response(StatusCode::OK, &build_status_payload(&state))
            }
        }
        (Method::GET, "/api/v1/nodes") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Observation) {
                r
            } else {
                json_response(StatusCode::OK, &build_nodes_payload(&state))
            }
        }
        (Method::GET, "/api/v1/metrics") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Observation) {
                r
            } else {
                let metrics = state.coordinator.metrics_snapshot();
                let mut val = serde_json::to_value(&metrics).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "net_bench_history_read_only".to_owned(),
                        json!(state.bench_store.as_ref().is_some_and(|s| s.is_read_only())),
                    );
                }
                json_response(StatusCode::OK, &val)
            }
        }
        (Method::GET, "/api/v1/events") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Observation) {
                r
            } else {
                handle_events_sse(Arc::clone(&state))
            }
        }

        (Method::GET, "/api/v1/config") => handle_get_config(auth_ctx.scope, &state),
        (Method::POST, "/api/v1/config/aliases") => {
            handle_post_aliases(req.into_body(), auth_ctx.scope, &state).await
        }
        (Method::POST, "/api/v1/config/network") => {
            handle_post_network_config(req.into_body(), auth_ctx.scope, &state).await
        }
        (Method::GET, "/api/v1/bench-net/history") => {
            handle_get_bench_history(auth_ctx.scope, &state)
        }
        (Method::POST, "/api/v1/doctor") => {
            handle_post_doctor(req.into_body(), auth_ctx.scope, &state).await
        }
        // --- Administration (mutations & agent management) ---
        (Method::POST, "/api/v1/config/preset") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                match parse_json_body::<PresetUpdateBody>(
                    req.into_body(),
                    state.max_body_bytes,
                    state.body_read_timeout,
                )
                .await
                {
                    Ok(body) => {
                        let mut cfg = state.coordinator.router_config();
                        cfg.preset = body.preset;
                        cfg.preferred_node_id = body.preferred_node_id;
                        match persist_router_config_if_set(&state, &cfg) {
                            Ok(()) => {
                                state.emit_event(
                                    "config_changed",
                                    json!({
                                        "preset": cfg.preset,
                                        "preferred_node_id": cfg.preferred_node_id,
                                        "advanced_mode": cfg.advanced_mode,
                                    }),
                                );
                                json_response(
                                    StatusCode::OK,
                                    &json!({
                                        "preset": cfg.preset,
                                        "preferred_node_id": cfg.preferred_node_id,
                                        "advanced_mode": cfg.advanced_mode,
                                    }),
                                )
                            }
                            Err(r) => r,
                        }
                    }
                    Err(r) => r,
                }
            }
        }
        (Method::POST, "/api/v1/config/advanced-mode") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                match parse_json_body::<AdvancedModeBody>(
                    req.into_body(),
                    state.max_body_bytes,
                    state.body_read_timeout,
                )
                .await
                {
                    Ok(body) => {
                        let mut cfg = state.coordinator.router_config();
                        cfg.advanced_mode = body.advanced_mode;
                        match persist_router_config_if_set(&state, &cfg) {
                            Ok(()) => {
                                state.emit_event(
                                    "config_changed",
                                    json!({ "advanced_mode": cfg.advanced_mode }),
                                );
                                json_response(
                                    StatusCode::OK,
                                    &json!({ "advanced_mode": cfg.advanced_mode }),
                                )
                            }
                            Err(r) => r,
                        }
                    }
                    Err(r) => r,
                }
            }
        }
        (Method::POST, "/api/v1/pairing/start") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                let cfg = state.coordinator.router_config();
                let mdns_on = state.is_mdns_effective(&cfg);
                let discovered = if mdns_on {
                    let mdns_cfg = MdnsConfig {
                        enabled: true,
                        preferred_interface: cfg.preferred_lan_interface.clone(),
                        lan_policy: state.pairing_config.lan_policy,
                    };
                    browse_lan_nodes(&mdns_cfg, MDNS_DISCOVER_TIMEOUT)
                        .await
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                json_response(
                    StatusCode::OK,
                    &json!({
                        "mdns_enabled": mdns_on,
                        "discovered": discovered,
                        "firewall_port": cfg.lan_port,
                        "firewall_hint_en": format!("Allow TCP port {} on Private Networks only in Windows Firewall.", cfg.lan_port),
                        "firewall_hint_es": format!("Permite el puerto TCP {} solo en Red Privada en el Firewall de Windows.", cfg.lan_port),
                    }),
                )
            }
        }
        (Method::POST, "/api/v1/pairing/join") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                handle_pairing_join(req, &state).await
            }
        }
        (Method::POST, "/api/v1/pairing/confirm") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                handle_pairing_confirm(req, &state).await
            }
        }
        (Method::POST, "/api/v1/bench-net/run") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                match parse_optional_json_body::<BenchRunBody>(
                    req.into_body(),
                    state.max_body_bytes,
                    state.body_read_timeout,
                )
                .await
                {
                    Ok(body) => {
                        let targets = if let Some(id) = body.node_id {
                            if !is_valid_node_id(&id) {
                                return Ok(error_response(
                                    StatusCode::BAD_REQUEST,
                                    "invalid_node_id",
                                    "Invalid target node_id.",
                                ));
                            }
                            vec![id]
                        } else {
                            state.coordinator.remote_worker_ids()
                        };
                        let mut results = Vec::new();
                        let store_ref = state.bench_store.as_deref();
                        for node_id in targets {
                            match state
                                .coordinator
                                .bench_remote_worker(&node_id, &state.net_bench_config, store_ref)
                                .await
                            {
                                Ok(report) => results.push(report),
                                Err(err) => {
                                    return Ok(error_response(
                                        StatusCode::BAD_GATEWAY,
                                        "bench_failed",
                                        &err.to_string(),
                                    ));
                                }
                            }
                        }
                        state.emit_event("bench_completed", json!({ "count": results.len() }));
                        state.emit_event("nodes_changed", json!({}));
                        json_response(StatusCode::OK, &json!({ "results": results }))
                    }
                    Err(r) => r,
                }
            }
        }
        (Method::GET, "/api/v1/agents") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                match state.coordinator.agents().list_agents() {
                    Ok(list) => {
                        let sanitized: Vec<SanitizedAgentSummary> =
                            list.into_iter().map(SanitizedAgentSummary::from).collect();
                        json_response(StatusCode::OK, &json!({ "agents": sanitized }))
                    }
                    Err(err) => error_response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "agent_store_error",
                        &err.to_string(),
                    ),
                }
            }
        }
        (Method::POST, "/api/v1/agents") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                match parse_json_body::<CreateAgentBody>(
                    req.into_body(),
                    state.max_body_bytes,
                    state.body_read_timeout,
                )
                .await
                {
                    Ok(body) => {
                        let label = body.label.as_deref().unwrap_or(&body.id);
                        match state.coordinator.agents().create_agent(
                            &body.id,
                            label,
                            body.pinned_model,
                            body.max_tokens_cap,
                            now_unix_ms(),
                        ) {
                            Ok((agent, secret)) => {
                                let sanitized = SanitizedAgentSummary::from(agent);
                                state.emit_event(
                                    "agents_changed",
                                    json!({ "agent_id": sanitized.id }),
                                );
                                json_response(
                                    StatusCode::CREATED,
                                    &json!({
                                        "agent": sanitized,
                                        "api_key": secret.expose_secret(),
                                    }),
                                )
                            }
                            Err(err) => error_response(
                                StatusCode::BAD_REQUEST,
                                "agent_create_failed",
                                &err.to_string(),
                            ),
                        }
                    }
                    Err(r) => r,
                }
            }
        }
        _ => dispatch_dynamic_route(method, &path, req.into_body(), auth_ctx.scope, &state).await,
    };

    Ok(resp)
}

async fn handle_pairing_join(
    req: Request<Incoming>,
    state: &Arc<LocalApiState>,
) -> Response<HttpBody> {
    let body = match parse_json_body::<PairingJoinBody>(
        req.into_body(),
        state.max_body_bytes,
        state.body_read_timeout,
    )
    .await
    {
        Ok(b) => b,
        Err(r) => return r,
    };

    match body {
        PairingJoinBody::CliToken { mut token } => {
            let res = pair_join_cli_token(
                &token,
                Arc::clone(state.coordinator.identity()),
                Arc::clone(state.coordinator.peers()),
                PeerRole::Coordinator,
                Arc::clone(&state.clock),
                state.pairing_config.clone(),
            )
            .await;
            token.zeroize();
            match res {
                Ok(outcome) => {
                    if let Some(addr_str) = outcome.peer.last_lan_addr.as_deref()
                        && let Ok(addr) = addr_str.parse::<SocketAddr>()
                    {
                        let coord = Arc::clone(&state.coordinator);
                        tokio::spawn(async move {
                            let _ = coord.connect_remote_worker(addr).await;
                        });
                    }
                    state.emit_event("nodes_changed", json!({ "node_id": outcome.peer.node_id }));
                    json_response(
                        StatusCode::OK,
                        &json!({
                            "status": "paired",
                            "peer": outcome.peer,
                        }),
                    )
                }
                Err(err) => {
                    error_response(StatusCode::BAD_REQUEST, "pairing_failed", &err.to_string())
                }
            }
        }
        PairingJoinBody::Manual { addr, mut code } => {
            let target_addr = match addr.trim().parse::<SocketAddr>() {
                Ok(a) => a,
                Err(_) => {
                    code.zeroize();
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_address",
                        "Target address must be a valid IP:port.",
                    );
                }
            };

            let pairing_session_id = match generate_pairing_session_id() {
                Ok(id) => id,
                Err(err) => {
                    code.zeroize();
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "pairing_error",
                        &err.to_string(),
                    );
                }
            };

            {
                let mut map = match state.pending_pairing.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        code.zeroize();
                        return error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "pairing_error",
                            "Pairing state unavailable.",
                        );
                    }
                };
                prune_expired_pairing_sessions(&mut map, state.clock.now_unix_ms());
                if map.len() >= MAX_PENDING_PAIRING_SESSIONS {
                    code.zeroize();
                    return error_response(
                        StatusCode::TOO_MANY_REQUESTS,
                        "pairing_busy",
                        "Too many pending pairing confirmations.",
                    );
                }
            }

            let (sas_tx, sas_rx) = oneshot::channel::<SasPromptContext>();
            let (decision_tx, decision_rx) = oneshot::channel::<bool>();
            let identity = Arc::clone(state.coordinator.identity());
            let peers = Arc::clone(state.coordinator.peers());
            let clock = Arc::clone(&state.clock);
            let pairing_cfg = state.pairing_config.clone();

            let task = tokio::spawn(async move {
                let res = pair_join_manual(
                    target_addr,
                    &code,
                    identity,
                    peers,
                    PeerRole::Coordinator,
                    clock,
                    pairing_cfg,
                    move |ctx| async move {
                        if sas_tx.send(ctx).is_err() {
                            return false;
                        }
                        decision_rx.await.unwrap_or(false)
                    },
                )
                .await;
                code.zeroize();
                res
            });

            match timeout(Duration::from_secs(15), sas_rx).await {
                Ok(Ok(ctx)) => {
                    if let Ok(mut map) = state.pending_pairing.lock() {
                        map.insert(
                            pairing_session_id.clone(),
                            PendingPairingSession {
                                created_at_unix_ms: state.clock.now_unix_ms(),
                                decision_tx,
                                task,
                            },
                        );
                    } else {
                        task.abort();
                        return error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "pairing_error",
                            "Pairing state unavailable.",
                        );
                    }
                    json_response(
                        StatusCode::OK,
                        &json!({
                            "status": "awaiting_sas",
                            "pairing_session_id": pairing_session_id,
                            "sas_code": ctx.sas_code,
                            "peer_node_id": ctx.peer_node_id,
                            "peer_display_name": ctx.peer_display_name,
                            "peer_addr": ctx.peer_addr.to_string(),
                        }),
                    )
                }
                Ok(Err(_)) => match task.await {
                    Ok(Err(err)) => {
                        error_response(StatusCode::BAD_REQUEST, "pairing_failed", &err.to_string())
                    }
                    _ => error_response(
                        StatusCode::BAD_REQUEST,
                        "pairing_failed",
                        "Manual pairing handshake failed before SAS verification.",
                    ),
                },
                Err(_) => {
                    task.abort();
                    error_response(
                        StatusCode::GATEWAY_TIMEOUT,
                        "pairing_timeout",
                        "Timed out waiting for peer pairing response.",
                    )
                }
            }
        }
    }
}

async fn handle_pairing_confirm(
    req: Request<Incoming>,
    state: &Arc<LocalApiState>,
) -> Response<HttpBody> {
    let body = match parse_json_body::<PairingConfirmBody>(
        req.into_body(),
        state.max_body_bytes,
        state.body_read_timeout,
    )
    .await
    {
        Ok(b) => b,
        Err(r) => return r,
    };

    let pending = state
        .pending_pairing
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&body.pairing_session_id));

    let Some(sess) = pending else {
        return error_response(
            StatusCode::NOT_FOUND,
            "pairing_session_not_found",
            "Pending pairing confirmation session was not found or expired.",
        );
    };

    let _ = sess.decision_tx.send(body.approved);
    match timeout(Duration::from_secs(95), sess.task).await {
        Ok(Ok(Ok(outcome))) => {
            if let Some(addr_str) = outcome.peer.last_lan_addr.as_deref()
                && let Ok(addr) = addr_str.parse::<SocketAddr>()
            {
                let coord = Arc::clone(&state.coordinator);
                tokio::spawn(async move {
                    let _ = coord.connect_remote_worker(addr).await;
                });
            }
            state.emit_event("nodes_changed", json!({ "node_id": outcome.peer.node_id }));
            json_response(
                StatusCode::OK,
                &json!({
                    "status": "paired",
                    "peer": outcome.peer,
                }),
            )
        }
        Ok(Ok(Err(NetError::PairingSasRejected))) if !body.approved => {
            json_response(StatusCode::OK, &json!({ "status": "rejected" }))
        }
        Ok(Ok(Err(err))) => {
            error_response(StatusCode::BAD_REQUEST, "pairing_failed", &err.to_string())
        }
        Ok(Err(_)) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "pairing_error",
            "Pairing task terminated unexpectedly.",
        ),
        Err(_) => error_response(
            StatusCode::GATEWAY_TIMEOUT,
            "pairing_timeout",
            "Timed out waiting for peer confirmation.",
        ),
    }
}

async fn dispatch_dynamic_route(
    method: Method,
    path: &str,
    body: Incoming,
    scope: LocalApiScope,
    state: &Arc<LocalApiState>,
) -> Response<HttpBody> {
    if let Some((node_id, action)) = parse_node_action(path) {
        if let Err(r) = require_scope(scope, LocalApiScope::Administration) {
            return r;
        }
        if method != Method::POST {
            return error_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Node actions require HTTP POST.",
            );
        }
        if !is_valid_node_id(node_id) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_node_id",
                "Invalid node identifier.",
            );
        }
        return match action {
            "pause" => match state.coordinator.set_node_paused(node_id, true).await {
                Ok(new_state) => {
                    state.emit_event("nodes_changed", json!({ "node_id": node_id }));
                    json_response(
                        StatusCode::OK,
                        &json!({ "node_id": node_id, "state": new_state }),
                    )
                }
                Err(err) => {
                    error_response(StatusCode::NOT_FOUND, "node_pause_failed", &err.to_string())
                }
            },
            "resume" => match state.coordinator.set_node_paused(node_id, false).await {
                Ok(new_state) => {
                    state.emit_event("nodes_changed", json!({ "node_id": node_id }));
                    json_response(
                        StatusCode::OK,
                        &json!({ "node_id": node_id, "state": new_state }),
                    )
                }
                Err(err) => error_response(
                    StatusCode::NOT_FOUND,
                    "node_resume_failed",
                    &err.to_string(),
                ),
            },
            "revoke" => match state
                .coordinator
                .revoke_peer(node_id, state.clock.now_unix_ms())
            {
                Ok(peer) => {
                    state.emit_event("nodes_changed", json!({ "node_id": node_id }));
                    json_response(StatusCode::OK, &json!({ "peer": peer }))
                }
                Err(err) => error_response(
                    StatusCode::BAD_REQUEST,
                    "node_revoke_failed",
                    &err.to_string(),
                ),
            },
            _ => error_response(StatusCode::NOT_FOUND, "not_found", "Unknown node action."),
        };
    }

    if let Some((agent_id, action)) = parse_agent_path(path) {
        if let Err(r) = require_scope(scope, LocalApiScope::Administration) {
            return r;
        }
        return match (method, action) {
            (Method::PATCH, None) => handle_patch_agent(agent_id, body, state).await,
            (Method::POST, Some("revoke")) => {
                match state.coordinator.agents().revoke_agent(agent_id) {
                    Ok(agent) => {
                        state.emit_event("agents_changed", json!({ "agent_id": agent.id }));
                        json_response(
                            StatusCode::OK,
                            &json!({ "agent": SanitizedAgentSummary::from(agent) }),
                        )
                    }
                    Err(err) => error_response(
                        StatusCode::NOT_FOUND,
                        "agent_revoke_failed",
                        &err.to_string(),
                    ),
                }
            }
            (Method::DELETE, None) => match state.coordinator.agents().delete_agent(agent_id) {
                Ok(agent) => {
                    state.emit_event("agents_changed", json!({ "agent_id": agent.id }));
                    json_response(
                        StatusCode::OK,
                        &json!({ "agent": SanitizedAgentSummary::from(agent) }),
                    )
                }
                Err(err) => error_response(
                    StatusCode::NOT_FOUND,
                    "agent_delete_failed",
                    &err.to_string(),
                ),
            },
            _ => error_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Unsupported agent endpoint or method.",
            ),
        };
    }

    error_response(
        StatusCode::NOT_FOUND,
        "not_found",
        "Unknown local API route.",
    )
}
