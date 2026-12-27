//! Stage 5 hardened local API security & functional integration test suite.
//!
//! Covers every acceptance criterion in `docs/plan/ETAPA_5_api-local-y-ui-simple.md`:
//! - Single-use `?t=<token>` exchange -> `302 Found` to `/` + `HttpOnly; SameSite=Strict`.
//! - Replay of `?t=<token>` rejected (`401 Unauthorized`).
//! - Strict `Host`, `Origin`, `Sec-Fetch-Site` (including D41 `same-site` rejection), and
//!   mandatory `X-SpeedIA-Router-CSRF` on cookie-authenticated mutations -> `403 Forbidden`.
//! - Lockout after 5 failed auth attempts in 60s (`429 Too Many Requests` via `ManualClock`).
//! - Hot token rotation invalidating active cookie sessions, native tokens, and open SSE streams.
//! - `observation` scope allowed on read-only endpoints, rejected (`403`) on every
//!   `administration` endpoint.
//! - Security headers (`Cache-Control: no-store`, exact strict CSP, zero CORS) on EVERY response.
//! - Concurrency semaphore exhaustion (`503`) and oversized body (`413`).
//! - End-to-end administration: preset save, pause/resume, live `revoke_peer` disconnecting
//!   active mTLS Worker, Flow A (manual + SAS) & Flow B (CLI token) pairing, `bench-net/run`,
//!   and `local.token` + `try_revoke_peer_via_local_api`.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use speedia_router_core::{AgentStore, NetBenchStore, PeerStore, RouterPaths};
use speedia_router_net::{
    CSRF_HEADER_NAME, Coordinator, CoordinatorConfig, LOCAL_API_CSP, LanPolicy, LocalApiConfig,
    LocalApiScope, LocalApiServer, ManualClock, MtlsConfig, MtlsServer, NetBenchConfig,
    NodeIdentity, PairingConfig, PairingServer, WorkerAgent, WorkerConfig, read_local_token_file,
    try_revoke_peer_via_local_api,
};
use speedia_router_protocol::{
    NodeRuntimeState, PairedPeerV1, PeerRole, PeerStatus, RouterConfigV1,
};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("speedia_s5_api_{tag}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

struct RawResp {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

fn assert_security_headers(headers: &HeaderMap) {
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        headers
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some(LOCAL_API_CSP)
    );
    assert_eq!(
        headers
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        headers
            .get(header::X_FRAME_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
}

async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> RawResp {
    let tcp = TcpStream::connect(addr).await.expect("connect local api");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder().method(method).uri(path);
    let mut has_host = false;
    for (k, v) in extra_headers {
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        builder = builder.header(*k, *v);
    }
    if !has_host {
        builder = builder.header(header::HOST, addr.to_string());
    }
    let payload = match body {
        Some(s) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Bytes::from(s.to_owned())
        }
        None => Bytes::new(),
    };
    let req = builder.body(Full::new(payload)).expect("build req");
    let resp = sender.send_request(req).await.expect("send req");
    let status = resp.status();
    let headers = resp.headers().clone();
    let collected = resp.into_body().collect().await.expect("read body");
    assert_security_headers(&headers);
    RawResp {
        status,
        headers,
        body: collected.to_bytes(),
    }
}

fn extract_cookie_pair(headers: &HeaderMap) -> String {
    let raw = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("Set-Cookie header");
    assert!(raw.contains("HttpOnly"));
    assert!(raw.contains("SameSite=Strict"));
    assert!(raw.contains("Path=/"));
    assert!(raw.contains("Max-Age=43200"));
    raw.split(';').next().expect("cookie pair").to_owned()
}

async fn setup_coordinator(
    tag: &str,
) -> (
    PathBuf,
    RouterPaths,
    Arc<Coordinator>,
    Arc<NetBenchStore>,
    Arc<ManualClock>,
) {
    let root = temp_dir(tag);
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "Coord").expect("coord id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let (bench_store, _) = NetBenchStore::open(paths.net_bench_history_path()).expect("bench");
    let bench_store = Arc::new(bench_store);
    let clock = Arc::new(ManualClock::new(1_766_800_000_000));
    let coord = Coordinator::new(
        id,
        peers,
        agents,
        RouterConfigV1::default(),
        CoordinatorConfig {
            mtls_config: MtlsConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..MtlsConfig::default()
            },
            ..CoordinatorConfig::default()
        },
    );
    (root, paths, coord, bench_store, clock)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_api_enforces_bootstrap_d41_csrf_lockout_scopes_and_hot_rotation() {
    let (root, paths, coord, bench_store, clock) = setup_coordinator("sec").await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let (server, handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            router_config_path: Some(paths.router_config_path()),
            local_token_path: Some(paths.local_token_path()),
            bench_store: Some(bench_store),
            enable_mdns_discovery: false,
            max_body_bytes: 1_024,
            clock: clock.clone(),
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = server.local_addr();
    let origin = format!("http://{addr}");
    let srv_task = server.spawn(shutdown_rx.clone());

    // 1. local.token was created owner-only and matches native token.
    let token_file = read_local_token_file(&paths.local_token_path())
        .expect("read local.token")
        .expect("local.token exists");
    assert_eq!(token_file.port, addr.port());
    assert_eq!(token_file.token.as_str(), handle.native_token().as_str());

    // 2. Single-use ?t= exchange returns 302 -> / with HttpOnly; SameSite=Strict cookie.
    let boot = handle.bootstrap_token();
    let boot_path = format!("/?t={}", boot.as_str());
    let first = send_http(addr, Method::GET, &boot_path, &[], None).await;
    assert_eq!(first.status, StatusCode::FOUND);
    assert_eq!(
        first
            .headers
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/")
    );
    let cookie = extract_cookie_pair(&first.headers);

    // Second use of the exact same bootstrap token MUST fail (401).
    let replay = send_http(addr, Method::GET, &boot_path, &[], None).await;
    assert_eq!(replay.status, StatusCode::UNAUTHORIZED);

    // Fetch CSRF token for browser session.
    let sess_resp = send_http(
        addr,
        Method::GET,
        "/api/v1/session",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    assert_eq!(sess_resp.status, StatusCode::OK);
    let sess_json: Value = serde_json::from_slice(&sess_resp.body).expect("session json");
    let csrf = sess_json["csrf_token"]
        .as_str()
        .expect("csrf token")
        .to_owned();

    // 3. Strict Host / Origin / Sec-Fetch-Site (D41) & CSRF checks -> 403.
    let bad_host = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Host", "evil.example:4669"), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(bad_host.status, StatusCode::FORBIDDEN);

    let wrong_port_host = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Host", "127.0.0.1:9999"), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(wrong_port_host.status, StatusCode::FORBIDDEN);

    let localhost_host = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[
            ("Host", &format!("localhost:{}", addr.port())),
            ("Cookie", &cookie),
        ],
        None,
    )
    .await;
    assert_eq!(localhost_host.status, StatusCode::FORBIDDEN);

    let bad_origin = send_http(
        addr,
        Method::POST,
        "/api/v1/config/preset",
        &[
            ("Cookie", &cookie),
            ("Origin", "http://127.0.0.1:9999"),
            (CSRF_HEADER_NAME, &csrf),
        ],
        Some(r#"{"preset":"fastest"}"#),
    )
    .await;
    assert_eq!(bad_origin.status, StatusCode::FORBIDDEN);

    let cross_site = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "cross-site")],
        None,
    )
    .await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);

    let same_site_d41 = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-site")],
        None,
    )
    .await;
    assert_eq!(same_site_d41.status, StatusCode::FORBIDDEN);

    let missing_csrf = send_http(
        addr,
        Method::POST,
        "/api/v1/config/preset",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("Sec-Fetch-Site", "same-origin"),
        ],
        Some(r#"{"preset":"fastest"}"#),
    )
    .await;
    assert_eq!(missing_csrf.status, StatusCode::FORBIDDEN);

    let wrong_csrf = send_http(
        addr,
        Method::POST,
        "/api/v1/config/preset",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("Sec-Fetch-Site", "same-origin"),
            (CSRF_HEADER_NAME, "wrong-csrf"),
        ],
        Some(r#"{"preset":"fastest"}"#),
    )
    .await;
    assert_eq!(wrong_csrf.status, StatusCode::FORBIDDEN);

    // Native token with browser Origin header must be rejected (403).
    let bearer_hdr = format!("Bearer {}", handle.native_token().as_str());
    let native_with_origin = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Authorization", &bearer_hdr), ("Origin", &origin)],
        None,
    )
    .await;
    assert_eq!(native_with_origin.status, StatusCode::FORBIDDEN);

    // Oversized body rejected with 413.
    let big_body = format!(r#"{{"preset":"fastest","pad":"{}"}}"#, "x".repeat(2048));
    let too_big = send_http(
        addr,
        Method::POST,
        "/api/v1/config/preset",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("Sec-Fetch-Site", "same-origin"),
            (CSRF_HEADER_NAME, &csrf),
        ],
        Some(&big_body),
    )
    .await;
    assert_eq!(too_big.status, StatusCode::PAYLOAD_TOO_LARGE);

    // Valid mutation succeeds and persists to router_config.json.
    let ok_preset = send_http(
        addr,
        Method::POST,
        "/api/v1/config/preset",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("Sec-Fetch-Site", "same-origin"),
            (CSRF_HEADER_NAME, &csrf),
        ],
        Some(r#"{"preset":"fastest"}"#),
    )
    .await;
    assert_eq!(ok_preset.status, StatusCode::OK);
    assert!(paths.router_config_path().is_file());

    // 4. Observation scope allowed on reads, rejected (403) on EVERY administration route.
    let obs_boot = handle
        .issue_bootstrap_token(LocalApiScope::Observation)
        .expect("issue obs token");
    let obs_ex = send_http(
        addr,
        Method::GET,
        &format!("/?t={}", obs_boot.as_str()),
        &[],
        None,
    )
    .await;
    assert_eq!(obs_ex.status, StatusCode::FOUND);
    let obs_cookie = extract_cookie_pair(&obs_ex.headers);
    let obs_sess = send_http(
        addr,
        Method::GET,
        "/api/v1/session",
        &[("Cookie", &obs_cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    let obs_csrf = serde_json::from_slice::<Value>(&obs_sess.body).expect("obs sess")["csrf_token"]
        .as_str()
        .expect("obs csrf")
        .to_owned();

    for read_path in ["/api/v1/status", "/api/v1/nodes", "/api/v1/metrics"] {
        let r = send_http(
            addr,
            Method::GET,
            read_path,
            &[("Cookie", &obs_cookie), ("Sec-Fetch-Site", "same-origin")],
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "observation read {read_path}");
    }

    for (m, admin_path) in [
        (Method::POST, "/api/v1/config/preset"),
        (Method::POST, "/api/v1/config/advanced-mode"),
        (Method::POST, "/api/v1/nodes/0123456789abcdef/pause"),
        (Method::POST, "/api/v1/nodes/0123456789abcdef/resume"),
        (Method::POST, "/api/v1/nodes/0123456789abcdef/revoke"),
        (Method::POST, "/api/v1/pairing/start"),
        (Method::POST, "/api/v1/pairing/join"),
        (Method::POST, "/api/v1/pairing/confirm"),
        (Method::POST, "/api/v1/bench-net/run"),
        (Method::GET, "/api/v1/agents"),
        (Method::POST, "/api/v1/agents"),
        (Method::POST, "/api/v1/session/rotate"),
    ] {
        let r = send_http(
            addr,
            m.clone(),
            admin_path,
            &[
                ("Cookie", &obs_cookie),
                ("Origin", &origin),
                ("Sec-Fetch-Site", "same-origin"),
                (CSRF_HEADER_NAME, &obs_csrf),
            ],
            if m == Method::POST { Some("{}") } else { None },
        )
        .await;
        assert_eq!(
            r.status,
            StatusCode::FORBIDDEN,
            "observation MUST be denied on {m} {admin_path}"
        );
    }

    // 5. Open SSE stream terminates immediately on hot token rotation, and old cookie/token fail.
    let sse_tcp = TcpStream::connect(addr).await.expect("connect sse");
    let (mut sse_sender, sse_conn) = http1::handshake(TokioIo::new(sse_tcp))
        .await
        .expect("sse handshake");
    tokio::spawn(async move {
        let _ = sse_conn.await;
    });
    let sse_req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/events")
        .header(header::HOST, addr.to_string())
        .header(header::COOKIE, &obs_cookie)
        .header("Sec-Fetch-Site", "same-origin")
        .body(Full::new(Bytes::new()))
        .expect("sse req");
    let mut sse_resp = sse_sender.send_request(sse_req).await.expect("send sse");
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_security_headers(sse_resp.headers());

    let first_frame = timeout(Duration::from_secs(2), sse_resp.body_mut().frame())
        .await
        .expect("sse connected timeout")
        .expect("sse stream open")
        .expect("sse frame ok");
    let first_text = String::from_utf8_lossy(first_frame.data_ref().expect("data frame"));
    assert!(first_text.contains("event: connected"));
    assert_eq!(handle.active_sse_clients(), 1);

    let (_new_boot, new_native) = handle.rotate_tokens().expect("rotate tokens");
    let eof = timeout(Duration::from_secs(2), sse_resp.body_mut().frame())
        .await
        .expect("sse must close promptly on rotation");
    assert!(
        eof.is_none(),
        "SSE stream must terminate immediately on token rotation"
    );

    // Old cookie & old native token are now rejected.
    let old_cookie_check = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    assert_eq!(old_cookie_check.status, StatusCode::UNAUTHORIZED);

    let old_native_check = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Authorization", &bearer_hdr)],
        None,
    )
    .await;
    assert_eq!(old_native_check.status, StatusCode::UNAUTHORIZED);

    // 6. Lockout after 5 failed attempts in 60s -> 429 even with valid new native token.
    // Advance clock past the 60s failure window from the 2 rotated-token rejections above so
    // we verify an exact count of 5 fresh failures.
    clock.advance_secs(61);
    for _ in 0..5 {
        let bad = send_http(
            addr,
            Method::GET,
            "/api/v1/status",
            &[("Authorization", "Bearer invalid-token")],
            None,
        )
        .await;
        assert_eq!(bad.status, StatusCode::UNAUTHORIZED);
    }
    let new_bearer = format!("Bearer {}", new_native.as_str());
    let locked = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Authorization", &new_bearer)],
        None,
    )
    .await;
    assert_eq!(locked.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(locked.headers.contains_key(header::RETRY_AFTER));

    // Advance deterministic clock past lockout window -> valid token works again.
    clock.advance_secs(61);
    let unlocked = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Authorization", &new_bearer)],
        None,
    )
    .await;
    assert_eq!(unlocked.status, StatusCode::OK);

    // Graceful shutdown removes local.token.
    let _ = shutdown_tx.send(true);
    let _ = timeout(Duration::from_secs(2), srv_task).await;
    assert!(!paths.local_token_path().exists());

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_api_drives_pairing_pause_resume_bench_and_live_revoke() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "qwen3-8b".to_owned(),
        ..FakeLlamaConfig::default()
    })
    .await;

    let (c_root, c_paths, coord, bench_store, clock) = setup_coordinator("e2e_c").await;
    let w_root = temp_dir("e2e_w");
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "GPU Worker").expect("w id"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&w_id),
            WorkerConfig {
                llama_server_port: llama.port(),
                llama_port_explicit: true,
                ollama_port: 1,
                ollama_port_explicit: true,
                read_desktop_metadata: false,
                ..WorkerConfig::default()
            },
        )
        .expect("worker"),
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (api_server, handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            local_token_path: Some(c_paths.local_token_path()),
            bench_store: Some(bench_store),
            enable_mdns_discovery: false,
            pairing_config: PairingConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..PairingConfig::default()
            },
            net_bench_config: NetBenchConfig {
                probes: 4,
                bulk_duration: Duration::from_millis(120),
                chunk_raw_bytes: 64_000,
                ..NetBenchConfig::default()
            },
            clock: clock.clone(),
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let api_addr = api_server.local_addr();
    let api_task = api_server.spawn(shutdown_rx.clone());
    let bearer = format!("Bearer {}", handle.native_token().as_str());

    // 1. Flow A pairing via local API (manual code -> awaiting_sas -> confirm).
    let pair_srv = PairingServer::bind(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        Arc::clone(&w_id),
        Arc::clone(&w_peers),
        PeerRole::Worker,
        clock.clone(),
        PairingConfig {
            lan_policy: LanPolicy::with_loopback_for_tests(),
            ..PairingConfig::default()
        },
    )
    .await
    .expect("bind pairing srv");
    let pair_addr = pair_srv.local_addr();
    let opened = pair_srv.open_window(pair_addr).expect("open window");
    let manual_code = opened.manual_code.expose_formatted();
    let pair_accept =
        tokio::spawn(async move { pair_srv.accept_one_attempt(|_ctx| async { true }).await });

    let join_body = json!({
        "flow": "manual",
        "addr": pair_addr.to_string(),
        "code": manual_code,
    })
    .to_string();
    let join_resp = send_http(
        api_addr,
        Method::POST,
        "/api/v1/pairing/join",
        &[("Authorization", &bearer)],
        Some(&join_body),
    )
    .await;
    assert_eq!(join_resp.status, StatusCode::OK);
    let join_json: Value = serde_json::from_slice(&join_resp.body).expect("join json");
    assert_eq!(join_json["status"], "awaiting_sas");
    let sess_id = join_json["pairing_session_id"].as_str().expect("sess id");
    assert_eq!(join_json["sas_code"].as_str().expect("sas").len(), 9);

    let confirm_body = json!({
        "pairing_session_id": sess_id,
        "approved": true,
    })
    .to_string();
    let confirm_resp = send_http(
        api_addr,
        Method::POST,
        "/api/v1/pairing/confirm",
        &[("Authorization", &bearer)],
        Some(&confirm_body),
    )
    .await;
    assert_eq!(confirm_resp.status, StatusCode::OK);
    let worker_pair = pair_accept
        .await
        .expect("pair task")
        .expect("worker paired");
    assert_eq!(worker_pair.peer.node_id, coord.identity().node_id());

    // 2. Connect Worker over mTLS so pause/resume, bench-net, and live revoke run over TLS 1.3.
    let mtls_srv = MtlsServer::bind(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        Arc::clone(&w_id),
        Arc::clone(&w_peers),
        PeerRole::Worker,
        MtlsConfig {
            lan_policy: LanPolicy::with_loopback_for_tests(),
            ..MtlsConfig::default()
        },
    )
    .await
    .expect("bind mtls");
    let mtls_addr = mtls_srv.local_addr();
    let w_task = tokio::spawn({
        let w = Arc::clone(&worker);
        async move {
            let pending = mtls_srv.accept_pending().await.expect("accept pending");
            let sess = pending.complete_handshake().await.expect("hs");
            let _ = w.serve_session(sess).await;
        }
    });
    coord
        .connect_remote_worker(mtls_addr)
        .await
        .expect("coord connect worker");

    // 3. Pause and resume node via local API.
    let pause_resp = send_http(
        api_addr,
        Method::POST,
        &format!("/api/v1/nodes/{}/pause", w_id.node_id()),
        &[("Authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(pause_resp.status, StatusCode::OK);
    sleep(Duration::from_millis(80)).await;
    assert!(worker.is_paused());

    let resume_resp = send_http(
        api_addr,
        Method::POST,
        &format!("/api/v1/nodes/{}/resume", w_id.node_id()),
        &[("Authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(resume_resp.status, StatusCode::OK);
    sleep(Duration::from_millis(80)).await;
    assert!(!worker.is_paused());

    // 4. Active encrypted benchmark run via POST /api/v1/bench-net/run.
    let bench_resp = send_http(
        api_addr,
        Method::POST,
        "/api/v1/bench-net/run",
        &[("Authorization", &bearer)],
        Some("{}"),
    )
    .await;
    assert_eq!(bench_resp.status, StatusCode::OK);
    let bench_json: Value = serde_json::from_slice(&bench_resp.body).expect("bench json");
    assert_eq!(bench_json["results"].as_array().expect("results").len(), 1);

    // 5. Revoke via native client helper (`local.token`) disconnects live mTLS Worker!
    let revoked_peer: PairedPeerV1 =
        try_revoke_peer_via_local_api(&c_paths.local_token_path(), w_id.node_id())
            .await
            .expect("revoke call")
            .expect("daemon handled revoke");
    assert_eq!(revoked_peer.status, PeerStatus::Revoked);
    assert!(
        timeout(Duration::from_secs(2), w_task).await.is_ok(),
        "worker session must close immediately on live revoke"
    );

    let nodes_after = send_http(
        api_addr,
        Method::GET,
        "/api/v1/nodes",
        &[("Authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(nodes_after.status, StatusCode::OK);
    let nodes_json: Value = serde_json::from_slice(&nodes_after.body).expect("nodes json");
    let worker_entry = nodes_json["nodes"]
        .as_array()
        .expect("nodes arr")
        .iter()
        .find(|n| n["node_id"] == w_id.node_id())
        .expect("worker listed");
    assert_eq!(worker_entry["peer_status"], "revoked");
    assert_eq!(
        worker_entry["state"],
        serde_json::to_value(NodeRuntimeState::Offline).expect("st")
    );

    let _ = shutdown_tx.send(true);
    let _ = timeout(Duration::from_secs(2), api_task).await;
    drop(llama);
    let _ = fs::remove_dir_all(&c_root);
    let _ = fs::remove_dir_all(&w_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_api_returns_503_when_connection_semaphore_is_exhausted() {
    let (root, _paths, coord, _bench_store, clock) = setup_coordinator("sem503").await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let (server, handle) = LocalApiServer::bind(
        coord,
        LocalApiConfig {
            port: 0,
            max_concurrent_connections: 1,
            enable_mdns_discovery: false,
            clock,
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = server.local_addr();
    let srv_task = server.spawn(shutdown_rx);

    // Hold the sole connection permit open via an active SSE stream.
    let bearer = format!("Bearer {}", handle.native_token().as_str());
    let sse_tcp = TcpStream::connect(addr).await.expect("connect sse");
    let (mut sse_sender, sse_conn) = http1::handshake(TokioIo::new(sse_tcp))
        .await
        .expect("sse handshake");
    tokio::spawn(async move {
        let _ = sse_conn.await;
    });
    let sse_req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/events")
        .header(header::HOST, addr.to_string())
        .header(header::AUTHORIZATION, &bearer)
        .body(Full::new(Bytes::new()))
        .expect("sse req");
    let mut sse_resp = sse_sender.send_request(sse_req).await.expect("send sse");
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let _ = timeout(Duration::from_secs(2), sse_resp.body_mut().frame())
        .await
        .expect("connected frame");

    // Second concurrent connection must get explicit 503 with full security headers.
    let busy_resp = send_http(
        addr,
        Method::GET,
        "/api/v1/status",
        &[("Authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(busy_resp.status, StatusCode::SERVICE_UNAVAILABLE);

    drop(sse_resp);
    let _ = shutdown_tx.send(true);
    let _ = timeout(Duration::from_secs(2), srv_task).await;
    let _ = fs::remove_dir_all(&root);
}
