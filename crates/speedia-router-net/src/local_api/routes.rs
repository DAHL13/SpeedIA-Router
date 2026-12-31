//! Scoped HTTP/SSE routes and security headers for the hardened local control API.
//!
//! Strict separation enforced on every `/api/v1/*` route:
//! - `observation`: read-only status, nodes, metrics, and SSE events (zero prompt text).
//! - `administration`: all mutations and agent key CRUD (`403 Forbidden` for `observation`).

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use hyper::body::Incoming;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use speedia_router_core::{CoreError, NetBenchStore, now_unix_ms, save_router_config};
use speedia_router_protocol::{RoutingPreset, is_valid_node_id};
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;

use crate::Clock;
use crate::coordinator::Coordinator;
use crate::local_api::NetworkConfigHook;
use crate::local_api::advanced_routes::{
    handle_get_bench_history, handle_get_config, handle_patch_agent, handle_post_aliases,
    handle_post_daemon_shutdown, handle_post_doctor, handle_post_network_config,
    handle_post_session_bootstrap,
};
use crate::local_api::assets::{EmbeddedAsset, find_embedded_asset, serve_embedded_asset};
use crate::local_api::auth::{AuthRejection, LocalApiAuth, LocalApiScope};
use crate::local_api::pairing_routes::{
    PendingPairingSession, handle_pairing_confirm, handle_pairing_join, handle_pairing_start,
};
use crate::local_api::sse::handle_events_sse;
use crate::local_api::views::{build_nodes_payload, build_status_payload};
use crate::net_bench::NetBenchConfig;
use crate::pairing::PairingConfig;

pub(crate) use crate::local_api::views::SanitizedAgentSummary;

pub(crate) type HttpBody = BoxBody<Bytes, Infallible>;

/// Strict CSP applied to every response emitted by the local API server.
pub const LOCAL_API_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'none'; frame-ancestors 'none'";

/// Lightweight server-sent event emitted over `GET /api/v1/events`.
#[derive(Debug, Clone, Serialize)]
pub struct LocalApiEvent {
    pub kind: String,
    pub data: Value,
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
    pub(crate) in_flight_pairing: Arc<AtomicUsize>,
    pub(crate) config_write_lock: Mutex<()>,
    pub(crate) shutdown_tx: Option<watch::Sender<bool>>,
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
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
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
                &err.public_message(),
            ),
            CoreError::Protocol(p) => {
                error_response(StatusCode::BAD_REQUEST, "invalid_config", &p.to_string())
            }
            other => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "config_persist_failed",
                &other.public_message(),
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

/// Serializes read -> mutate -> validate -> disk-write -> RAM-commit for `router_config.json`
/// to prevent concurrent config mutations from losing updates or diverging disk from RAM.
pub(crate) fn update_router_config_serialized<F>(
    state: &LocalApiState,
    mutate: F,
) -> Result<
    (
        speedia_router_protocol::RouterConfigV1,
        speedia_router_protocol::RouterConfigV1,
    ),
    Response<HttpBody>,
>
where
    F: FnOnce(&mut speedia_router_protocol::RouterConfigV1),
{
    let _guard = state.config_write_lock.lock().map_err(|_| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_lock_error",
            "Configuration state is temporarily unavailable.",
        )
    })?;
    let prev = state.coordinator.router_config();
    let mut next = prev.clone();
    mutate(&mut next);
    persist_router_config_if_set(state, &next)?;
    Ok((prev, next))
}

pub(crate) fn core_error_response(
    err: &CoreError,
    default_status: StatusCode,
    code: &str,
) -> Response<HttpBody> {
    let status = match err {
        CoreError::FailClosedCorrupt { .. } => StatusCode::SERVICE_UNAVAILABLE,
        CoreError::NewerSchema { .. } => StatusCode::CONFLICT,
        CoreError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        _ => default_status,
    };
    error_response(status, code, &err.public_message())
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
        (Method::POST, "/api/v1/daemon/shutdown") => handle_post_daemon_shutdown(&auth_ctx, &state),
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
        (Method::POST, "/api/v1/nodes/refresh") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                let _ = state.coordinator.refresh_inventory_now().await;
                state.emit_event("nodes_changed", json!({}));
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
                    Ok(body) => match update_router_config_serialized(&state, |cfg| {
                        cfg.preset = body.preset;
                        cfg.preferred_node_id = body.preferred_node_id;
                    }) {
                        Ok((_, cfg)) => {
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
                    },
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
                    Ok(body) => match update_router_config_serialized(&state, |cfg| {
                        cfg.advanced_mode = body.advanced_mode;
                    }) {
                        Ok((_, cfg)) => {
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
                    },
                    Err(r) => r,
                }
            }
        }
        (Method::POST, "/api/v1/pairing/start") => {
            if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
                r
            } else {
                handle_pairing_start(&state).await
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
                    Err(err) => core_error_response(
                        &err,
                        StatusCode::SERVICE_UNAVAILABLE,
                        "agent_store_error",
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
                            Err(err) => core_error_response(
                                &err,
                                StatusCode::BAD_REQUEST,
                                "agent_create_failed",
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
                Err(crate::NetError::Core(core_err)) => {
                    core_error_response(&core_err, StatusCode::BAD_REQUEST, "node_revoke_failed")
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
                    Err(err) => {
                        core_error_response(&err, StatusCode::NOT_FOUND, "agent_revoke_failed")
                    }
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
                Err(err) => core_error_response(&err, StatusCode::NOT_FOUND, "agent_delete_failed"),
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
