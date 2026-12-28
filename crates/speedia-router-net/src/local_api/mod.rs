//! Strictly loopback (`127.0.0.1`) hardened local observation/administration HTTP & SSE server
//! built on `hyper 1.x`.
//!
//! Enforces:
//! - Loopback-only binding (`Ipv4Addr::LOCALHOST`).
//! - Single-use 32-byte RAM bootstrap token (`?t=<token>`) -> `302 Found` + `HttpOnly; SameSite=Strict`.
//! - Mandatory CSRF header (`X-SpeedIA-Router-CSRF`) on cookie-authenticated mutations.
//! - Exact `Host`, `Origin`, and `Sec-Fetch-Site` D41 validation; zero CORS headers.
//! - Strict CSP, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`.
//! - Bounded `Semaphore` (returns `503`), `header_read_timeout`, `max_headers`, `max_header_size`,
//!   `max_buf_size >= 8192`, `Limited` body cap (`413`), body read timeout (`408`), write timeout.
//! - Lockout after 5 failed auth attempts per minute (`429`).
//! - Hot token rotation invalidating active sessions and open SSE streams immediately.
//! - Explicit `observation` vs `administration` scopes.

pub mod advanced_routes;
pub mod assets;
pub mod auth;
pub mod client;
mod pairing_routes;
pub mod routes;
mod sse;
mod views;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::Value;
use speedia_router_core::NetBenchStore;
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::coordinator::Coordinator;
use crate::net_bench::NetBenchConfig;
use crate::pairing::PairingConfig;
use crate::{Clock, NetError, SystemClock};

pub use assets::EmbeddedAsset;
pub use auth::{
    AUTH_FAILURE_WINDOW_MS, AUTH_LOCKOUT_MS, AUTH_MAX_FAILED_ATTEMPTS, AuthContext, AuthKind,
    AuthRejection, CSRF_HEADER_NAME, IssuedBrowserSession, LocalApiAuth, LocalApiScope,
    NATIVE_TOKEN_HEADER_NAME, SESSION_COOKIE_NAME, SESSION_MAX_AGE_SECS,
};
pub use client::{
    LocalRevokeAttempt, LocalTokenFile, read_local_token_file, remove_local_token_file,
    revoke_peer_via_local_api_or_fallback, try_query_local_api_port_alive,
    try_revoke_peer_via_local_api, try_set_node_paused_via_local_api, write_local_token_file,
};
pub use routes::{LOCAL_API_CSP, LocalApiEvent};

use routes::{LocalApiState, handle_local_request, service_unavailable_response};

/// Default maximum concurrent local API HTTP/SSE connections.
pub const DEFAULT_LOCAL_API_MAX_CONNS: usize = 32;

/// Default maximum concurrent `503 Service Unavailable` saturation responses (Audit 2 `R1`).
pub const DEFAULT_LOCAL_API_MAX_BUSY_CONNS: usize = 16;

/// Hook invoked when `mdns_enabled` or `preferred_lan_interface` changes via the local API.
/// Returns `true` if a daemon restart is required, or `false` when reconciled live.
pub type NetworkConfigHook =
    Arc<dyn Fn(&speedia_router_protocol::RouterConfigV1) -> bool + Send + Sync>;

/// Computes the per-route timeout budget for `LocalApiServer` (Audit 2 `C1`).
///
/// - `/api/v1/events`: `None` (unbounded SSE stream).
/// - `/api/v1/pairing/confirm`: waits for remote SAS confirmation (`>= 100 s`).
/// - `/api/v1/pairing/join`: waits for remote mTLS pairing handshake (`>= 30 s`).
/// - `/api/v1/bench-net/run`: scaled across connected remote Workers (`90..=300 s`).
/// - All other routes: `write_timeout`.
pub(crate) fn route_timeout(
    path: &str,
    write_timeout: Duration,
    remote_workers: usize,
) -> Option<Duration> {
    match path {
        "/api/v1/events" => None,
        "/api/v1/pairing/confirm" => Some(write_timeout.max(Duration::from_secs(100))),
        "/api/v1/pairing/join" => Some(write_timeout.max(Duration::from_secs(30))),
        "/api/v1/bench-net/run" => {
            let scaled = Duration::from_secs(
                (15_u64.saturating_mul(remote_workers.max(1) as u64)).clamp(90, 300),
            );
            Some(write_timeout.max(scaled))
        }
        _ => Some(write_timeout),
    }
}

/// Default maximum HTTP/1.1 header count per request.
pub const DEFAULT_LOCAL_API_MAX_HEADERS: usize = 64;

/// Default maximum total HTTP header bytes accepted before returning `431`.
pub const DEFAULT_LOCAL_API_MAX_HEADER_SIZE: usize = 16 * 1024;

/// Default maximum HTTP/1.1 read buffer size (16 KiB; clamped to `>= 8 KiB`).
pub const DEFAULT_LOCAL_API_MAX_BUF_SIZE: usize = 16 * 1024;

/// Minimum buffer size mandated by `hyper::server::conn::http1::Builder::max_buf_size`.
const MIN_LOCAL_API_HTTP1_BUF_SIZE: usize = 8 * 1024;

/// Default maximum JSON request body size accepted by `/api/v1/*` (`64 KiB`).
pub const DEFAULT_LOCAL_API_MAX_BODY_BYTES: usize = 64 * 1024;

/// Default timeout reading request headers.
pub const DEFAULT_LOCAL_API_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Default timeout reading request bodies.
pub const DEFAULT_LOCAL_API_BODY_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Default timeout serving a single non-SSE HTTP/1.1 connection.
pub const DEFAULT_LOCAL_API_WRITE_TIMEOUT: Duration = Duration::from_secs(15);

/// Configuration for [`LocalApiServer`].
#[derive(Clone)]
pub struct LocalApiConfig {
    pub port: u16,
    pub max_concurrent_connections: usize,
    pub max_busy_connections: usize,
    pub max_headers: usize,
    pub max_header_size: usize,
    pub max_buf_size: usize,
    pub max_body_bytes: usize,
    pub header_read_timeout: Duration,
    pub body_read_timeout: Duration,
    pub write_timeout: Duration,
    pub app_version: String,
    pub router_config_path: Option<PathBuf>,
    pub local_token_path: Option<PathBuf>,
    pub bench_store: Option<Arc<NetBenchStore>>,
    pub embedded_ui_assets: Option<&'static [EmbeddedAsset]>,
    pub pairing_config: PairingConfig,
    pub net_bench_config: NetBenchConfig,
    pub enable_mdns_discovery: bool,
    pub force_disable_mdns: bool,
    pub network_config_hook: Option<NetworkConfigHook>,
    pub shutdown_tx: Option<watch::Sender<bool>>,
    pub clock: Arc<dyn Clock>,
}

impl Default for LocalApiConfig {
    fn default() -> Self {
        Self {
            port: speedia_router_protocol::DEFAULT_WEB_PANEL_PORT,
            max_concurrent_connections: DEFAULT_LOCAL_API_MAX_CONNS,
            max_busy_connections: DEFAULT_LOCAL_API_MAX_BUSY_CONNS,
            max_headers: DEFAULT_LOCAL_API_MAX_HEADERS,
            max_header_size: DEFAULT_LOCAL_API_MAX_HEADER_SIZE,
            max_buf_size: DEFAULT_LOCAL_API_MAX_BUF_SIZE,
            max_body_bytes: DEFAULT_LOCAL_API_MAX_BODY_BYTES,
            header_read_timeout: DEFAULT_LOCAL_API_HEADER_READ_TIMEOUT,
            body_read_timeout: DEFAULT_LOCAL_API_BODY_READ_TIMEOUT,
            write_timeout: DEFAULT_LOCAL_API_WRITE_TIMEOUT,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            router_config_path: None,
            local_token_path: None,
            bench_store: None,
            embedded_ui_assets: None,
            pairing_config: PairingConfig::default(),
            net_bench_config: NetBenchConfig::default(),
            enable_mdns_discovery: true,
            force_disable_mdns: false,
            network_config_hook: None,
            shutdown_tx: None,
            clock: Arc::new(SystemClock),
        }
    }
}

/// Control handle returned alongside [`LocalApiServer`] for token issuance, rotation, and events.
#[derive(Clone)]
pub struct LocalApiHandle {
    local_addr: SocketAddr,
    auth: Arc<LocalApiAuth>,
    initial_bootstrap: Arc<Mutex<Zeroizing<String>>>,
    initial_native: Arc<Mutex<Zeroizing<String>>>,
    active_sse_clients: Arc<AtomicUsize>,
    event_tx: broadcast::Sender<LocalApiEvent>,
}

impl LocalApiHandle {
    /// Returns the bound loopback socket address (`127.0.0.1:<port>`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the initial single-use bootstrap token (never logged).
    pub fn bootstrap_token(&self) -> Zeroizing<String> {
        self.initial_bootstrap
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| Zeroizing::new(String::new()))
    }

    /// Returns the initial native client token (never logged).
    pub fn native_token(&self) -> Zeroizing<String> {
        self.initial_native
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| Zeroizing::new(String::new()))
    }

    /// Formats the one-time local panel launch URL (`http://127.0.0.1:<port>/?t=<token>`).
    pub fn bootstrap_url(&self) -> Zeroizing<String> {
        let tok = self.bootstrap_token();
        Zeroizing::new(format!("http://{}/?t={}", self.local_addr, tok.as_str()))
    }

    /// Issues a new single-use bootstrap token with the specified scope (`Observation`/`Administration`).
    pub fn issue_bootstrap_token(
        &self,
        scope: LocalApiScope,
    ) -> Result<Zeroizing<String>, NetError> {
        self.auth
            .issue_bootstrap_token(scope)
            .map_err(NetError::Unauthorized)
    }

    /// Issues a new native client token with the specified scope (`Observation`/`Administration`).
    pub fn issue_native_token(&self, scope: LocalApiScope) -> Result<Zeroizing<String>, NetError> {
        self.auth
            .issue_native_token(scope)
            .map_err(NetError::Unauthorized)
    }

    /// Hot-rotates tokens, invalidating all browser sessions and open SSE streams immediately.
    pub fn rotate_tokens(&self) -> Result<(Zeroizing<String>, Zeroizing<String>), NetError> {
        let (new_boot, new_native) = self.auth.rotate_tokens().map_err(NetError::Unauthorized)?;
        if let Ok(mut g) = self.initial_bootstrap.lock() {
            *g = new_boot.clone();
        }
        if let Ok(mut g) = self.initial_native.lock() {
            *g = new_native.clone();
        }
        Ok((new_boot, new_native))
    }

    /// Returns the count of currently connected `GET /api/v1/events` SSE clients.
    pub fn active_sse_clients(&self) -> usize {
        self.active_sse_clients.load(Ordering::Acquire)
    }

    /// Broadcasts a structured event to active SSE listeners (no-op when 0 clients connected).
    pub fn emit_event(&self, kind: &str, data: Value) {
        if self.active_sse_clients.load(Ordering::Acquire) == 0 {
            return;
        }
        let _ = self.event_tx.send(LocalApiEvent {
            kind: kind.to_owned(),
            data,
        });
    }
}

/// Hardened loopback-only (`127.0.0.1`) HTTP/SSE control server.
pub struct LocalApiServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    state: Arc<LocalApiState>,
    conn_semaphore: Arc<Semaphore>,
    busy_semaphore: Arc<Semaphore>,
    header_read_timeout: Duration,
    max_headers: usize,
    max_buf_size: usize,
}

impl LocalApiServer {
    /// Binds strictly on `127.0.0.1:<config.port>` and initializes RAM/owner-only tokens.
    pub async fn bind(
        coordinator: Arc<Coordinator>,
        config: LocalApiConfig,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(Self, LocalApiHandle), NetError> {
        let bind_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, config.port));
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|err| NetError::Io(format!("failed to bind {bind_addr}: {err}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| NetError::Io(err.to_string()))?;

        let (auth, bootstrap_tok, native_tok) = LocalApiAuth::new(
            local_addr.port(),
            config.local_token_path,
            Arc::clone(&config.clock),
        )
        .map_err(NetError::Unauthorized)?;
        let auth = Arc::new(auth);
        let (event_tx, _) = broadcast::channel(64);
        let active_sse_clients = Arc::new(AtomicUsize::new(0));

        let state = Arc::new(LocalApiState {
            coordinator,
            bench_store: config.bench_store,
            embedded_ui_assets: config.embedded_ui_assets,
            router_config_path: config.router_config_path,
            auth: Arc::clone(&auth),
            clock: config.clock,
            pairing_config: config.pairing_config,
            net_bench_config: config.net_bench_config,
            enable_mdns_discovery: config.enable_mdns_discovery,
            force_disable_mdns: config.force_disable_mdns,
            network_config_hook: config.network_config_hook,
            max_header_size: config.max_header_size.max(1_024),
            max_body_bytes: config.max_body_bytes.max(1_024),
            body_read_timeout: config.body_read_timeout,
            write_timeout: config.write_timeout,
            app_version: config.app_version,
            event_tx: event_tx.clone(),
            active_sse_clients: Arc::clone(&active_sse_clients),
            pending_pairing: Mutex::new(HashMap::new()),
            shutdown_tx: config.shutdown_tx,
            shutdown_rx,
        });

        let handle = LocalApiHandle {
            local_addr,
            auth,
            initial_bootstrap: Arc::new(Mutex::new(bootstrap_tok)),
            initial_native: Arc::new(Mutex::new(native_tok)),
            active_sse_clients,
            event_tx,
        };

        tracing::info!(
            %local_addr,
            "hardened local control API bound (strictly loopback 127.0.0.1)"
        );

        let max_conns = config.max_concurrent_connections.max(1);
        let max_busy = config.max_busy_connections.max(1);
        let server = Self {
            listener,
            local_addr,
            state,
            conn_semaphore: Arc::new(Semaphore::new(max_conns)),
            busy_semaphore: Arc::new(Semaphore::new(max_busy)),
            header_read_timeout: config.header_read_timeout,
            max_headers: config.max_headers.max(1),
            max_buf_size: config.max_buf_size.max(MIN_LOCAL_API_HTTP1_BUF_SIZE),
        };
        Ok((server, handle))
    }

    /// Returns the actual bound loopback socket address (`127.0.0.1:<port>`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Serves incoming loopback HTTP/SSE connections until `shutdown_rx` becomes `true`.
    pub async fn serve(self, mut shutdown_rx: watch::Receiver<bool>) -> Result<(), NetError> {
        let state = self.state;
        let sem = self.conn_semaphore;
        let busy_sem = self.busy_semaphore;
        let header_read_timeout = self.header_read_timeout;
        let max_headers = self.max_headers;
        let max_buf_size = self.max_buf_size;

        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = self.listener.accept() => {
                    let (tcp, _) = match accepted {
                        Ok(pair) => pair,
                        Err(err) => {
                            tracing::warn!(error = %err, "accept failed on local control API server");
                            continue;
                        }
                    };
                    let _ = tcp.set_nodelay(true);

                    let Ok(permit) = sem.clone().try_acquire_owned() else {
                        // Bound secondary 503 tasks so saturation cannot spawn unbounded tasks (R1).
                        let Ok(busy_permit) = busy_sem.clone().try_acquire_owned() else {
                            drop(tcp);
                            continue;
                        };
                        let write_timeout = Duration::from_secs(2);
                        tokio::spawn(async move {
                            let _busy_permit: OwnedSemaphorePermit = busy_permit;
                            let mut builder = http1::Builder::new();
                            builder
                                .timer(TokioTimer::new())
                                .header_read_timeout(Duration::from_secs(2))
                                .keep_alive(false);
                            let svc = service_fn(|_req| async move {
                                Ok::<_, std::convert::Infallible>(service_unavailable_response())
                            });
                            let _ = timeout(
                                write_timeout,
                                builder.serve_connection(TokioIo::new(tcp), svc),
                            )
                            .await;
                        });
                        continue;
                    };

                    let st = Arc::clone(&state);
                    let mut builder = http1::Builder::new();
                    builder
                        .timer(TokioTimer::new())
                        .header_read_timeout(header_read_timeout)
                        .max_headers(max_headers)
                        .max_buf_size(max_buf_size)
                        .keep_alive(false);

                    tokio::spawn(async move {
                        let _permit: OwnedSemaphorePermit = permit;
                        let svc = service_fn(move |req| {
                            let remote_workers = st.coordinator.remote_worker_ids().len();
                            let req_timeout =
                                route_timeout(req.uri().path(), st.write_timeout, remote_workers);
                            let st_inner = Arc::clone(&st);
                            async move {
                                match req_timeout {
                                    None => handle_local_request(req, st_inner).await,
                                    Some(wt) => {
                                        match timeout(wt, handle_local_request(req, st_inner)).await
                                        {
                                            Ok(res) => res,
                                            Err(_) => Ok(routes::error_response(
                                                http::StatusCode::REQUEST_TIMEOUT,
                                                "request_timeout",
                                                "Local API request timed out.",
                                            )),
                                        }
                                    }
                                }
                            }
                        });
                        let _ = builder.serve_connection(TokioIo::new(tcp), svc).await;
                    });
                }
            }
        }

        state.auth.cleanup_local_token_file();
        Ok(())
    }

    /// Spawns [`Self::serve`] onto the Tokio runtime and returns its handle.
    pub fn spawn(self, shutdown_rx: watch::Receiver<bool>) -> JoinHandle<Result<(), NetError>> {
        tokio::spawn(self.serve(shutdown_rx))
    }
}
