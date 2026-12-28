//! Stage 7 local API tests: native-only `POST /api/v1/daemon/shutdown` and pause/alive client helpers.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use speedia_router_core::{AgentStore, PeerStore, RouterPaths};
use speedia_router_net::{
    CSRF_HEADER_NAME, Coordinator, CoordinatorConfig, LanPolicy, LocalApiConfig, LocalApiScope,
    LocalApiServer, ManualClock, MtlsConfig, NodeIdentity, PairingConfig, WorkerAgent,
    WorkerConfig, try_query_local_api_port_alive, try_set_node_paused_via_local_api,
};
use speedia_router_protocol::{NodeRuntimeState, RouterConfigV1};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("speedia_s7_api_{tag}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn free_port() -> u16 {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .expect("bind ephemeral port")
        .local_addr()
        .expect("local addr")
        .port()
}

async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Bytes) {
    let tcp = TcpStream::connect(addr).await.expect("connect local api");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, addr.to_string());
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let payload = match body {
        Some(s) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Bytes::from(s.to_owned())
        }
        None => Bytes::new(),
    };
    let req = builder.body(Full::new(payload)).expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let headers = resp.headers().clone();
    let collected = resp.into_body().collect().await.expect("collect body");
    (status, headers, collected.to_bytes())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_shutdown_requires_admin_native_token_and_pause_helpers_work() {
    let data_dir = temp_dir("shutdown_auth");
    let paths = RouterPaths::from_base_dir(&data_dir);
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig::default()).await;

    let identity = Arc::new(NodeIdentity::load_or_create(&paths, "Main PC").expect("identity"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let cfg = RouterConfigV1 {
        openai_api_port: free_port(),
        lan_port: free_port(),
        web_panel_port: free_port(),
        ..RouterConfigV1::default()
    };
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));

    let coord = Coordinator::new(
        Arc::clone(&identity),
        Arc::clone(&peers),
        Arc::clone(&agents),
        cfg,
        CoordinatorConfig {
            mtls_config: MtlsConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..MtlsConfig::default()
            },
            ..CoordinatorConfig::default()
        },
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&identity),
            WorkerConfig {
                llama_server_port: llama.port(),
                llama_port_explicit: true,
                ollama_port: free_port(),
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );
    let _poller = coord
        .register_local_worker(Arc::clone(&worker), shutdown_rx.clone())
        .await;

    let (server, handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            local_token_path: Some(paths.local_token_path()),
            pairing_config: PairingConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..PairingConfig::default()
            },
            enable_mdns_discovery: false,
            shutdown_tx: Some(shutdown_tx),
            clock,
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = server.local_addr();
    let srv_task = server.spawn(shutdown_rx.clone());

    // 1. Live helper checks against owner-only local.token.
    assert_eq!(
        try_query_local_api_port_alive(&paths.local_token_path()).await,
        Some(addr.port())
    );
    let (paused_id, paused_state) =
        try_set_node_paused_via_local_api(&paths.local_token_path(), None, true)
            .await
            .expect("pause ok")
            .expect("daemon alive");
    assert_eq!(paused_id, identity.node_id());
    assert_eq!(paused_state, NodeRuntimeState::Paused);
    assert!(worker.is_paused());

    let (_, resumed_state) =
        try_set_node_paused_via_local_api(&paths.local_token_path(), None, false)
            .await
            .expect("resume ok")
            .expect("daemon alive");
    assert_eq!(resumed_state, NodeRuntimeState::Ready);
    assert!(!worker.is_paused());

    // 2. Browser cookie session MUST be rejected with 403 native_token_required.
    let boot = handle.bootstrap_token();
    let (_, ex_hdrs, _) = send_http(
        addr,
        Method::GET,
        &format!("/?t={}", boot.as_str()),
        &[],
        None,
    )
    .await;
    let cookie = ex_hdrs
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("set-cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();
    let (_, _, sess_body) = send_http(
        addr,
        Method::GET,
        "/api/v1/session",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    let sess_json: Value = serde_json::from_slice(&sess_body).expect("session json");
    let csrf = sess_json["csrf_token"].as_str().expect("csrf token");
    let origin = format!("http://{addr}");

    let (st_cookie, _, body_cookie) = send_http(
        addr,
        Method::POST,
        "/api/v1/daemon/shutdown",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("Sec-Fetch-Site", "same-origin"),
            (CSRF_HEADER_NAME, csrf),
        ],
        None,
    )
    .await;
    assert_eq!(st_cookie, StatusCode::FORBIDDEN);
    let err_cookie: Value = serde_json::from_slice(&body_cookie).expect("json");
    assert_eq!(err_cookie["error"]["code"], "native_token_required");
    assert!(!*shutdown_rx.borrow());

    // 3. Observation-scoped native token MUST be rejected with 403 insufficient_scope.
    let obs_tok = handle
        .issue_native_token(LocalApiScope::Observation)
        .expect("obs token");
    let obs_auth = format!("Bearer {}", obs_tok.as_str());
    let (st_obs, _, body_obs) = send_http(
        addr,
        Method::POST,
        "/api/v1/daemon/shutdown",
        &[("Authorization", &obs_auth)],
        None,
    )
    .await;
    assert_eq!(st_obs, StatusCode::FORBIDDEN);
    let err_obs: Value = serde_json::from_slice(&body_obs).expect("json");
    assert_eq!(err_obs["error"]["code"], "insufficient_scope");
    assert!(!*shutdown_rx.borrow());

    // 4. Administration-scoped native token succeeds and flips shutdown_rx.
    let admin_tok = handle.native_token();
    let admin_auth = format!("Bearer {}", admin_tok.as_str());
    let (st_ok, _, body_ok) = send_http(
        addr,
        Method::POST,
        "/api/v1/daemon/shutdown",
        &[("Authorization", &admin_auth)],
        None,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK);
    let ok_json: Value = serde_json::from_slice(&body_ok).expect("json");
    assert_eq!(ok_json["shutting_down"], true);
    assert!(*shutdown_rx.borrow());

    let _ = srv_task.await;
    assert!(!paths.local_token_path().exists());

    // Ensure dummy listener port is never left open.
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, addr.port()))
            .await
            .is_ok()
    );
    let _ = fs::remove_dir_all(&data_dir);
}
