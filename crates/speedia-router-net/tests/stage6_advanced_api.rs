//! Stage 6 Advanced Mode local API & embedded static UI asset integration tests.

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
use serde_json::Value;
use speedia_router_core::{
    AgentStore, NetBenchInput, NetBenchStore, PeerStore, RouterPaths, build_bench_sample,
};
use speedia_router_net::{
    CSRF_HEADER_NAME, Coordinator, CoordinatorConfig, EmbeddedAsset, LOCAL_API_CSP, LanPolicy,
    LocalApiConfig, LocalApiScope, LocalApiServer, ManualClock, MtlsConfig, NodeIdentity,
    PairingConfig,
};
use speedia_router_protocol::RouterConfigV1;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

static MOCK_UI_ASSETS: &[EmbeddedAsset] = &[
    EmbeddedAsset {
        path: "/index.html",
        content_type: "text/html; charset=utf-8",
        bytes: b"<!doctype html><html><body>mock-panel</body></html>",
    },
    EmbeddedAsset {
        path: "/assets/app.js",
        content_type: "application/javascript; charset=utf-8",
        bytes: b"console.log('speedia');",
    },
    EmbeddedAsset {
        path: "/favicon.svg",
        content_type: "image/svg+xml",
        bytes: b"<svg xmlns='http://www.w3.org/2000/svg'></svg>",
    },
];

fn temp_dir(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("speedia_s6_api_{tag}_{}_{seq}", std::process::id()));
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
    headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("Set-Cookie header")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn advanced_routes_persist_validate_enforce_scopes_and_serve_embedded_assets() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig::default()).await;
    let peer_listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind fake peer");
    let _peer_addr = peer_listener.local_addr().expect("peer addr");

    let root = temp_dir("adv");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "Coord").expect("coord id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let (bench_store, _) = NetBenchStore::open(paths.net_bench_history_path()).expect("bench");
    bench_store
        .record_sample(
            "worker0000000001",
            build_bench_sample(
                1_766_800_000_000,
                &NetBenchInput {
                    rtt_p50_ms: 0.9,
                    rtt_p95_ms: 1.5,
                    jitter_ms: 0.2,
                    bandwidth_mbps: 940.0,
                    lost_probes: 0,
                    had_errors: false,
                },
            ),
        )
        .expect("seed bench sample");
    let bench_store = Arc::new(bench_store);

    let mut cfg = RouterConfigV1::default();
    cfg.local_engines.llama_server_port = llama.port();
    cfg.local_engines.ollama_port = 1;
    let coord = Coordinator::new(
        id,
        peers,
        agents,
        cfg,
        CoordinatorConfig {
            mtls_config: MtlsConfig {
                lan_policy: LanPolicy::strict_private_lan(),
                ..MtlsConfig::default()
            },
            ..CoordinatorConfig::default()
        },
    );

    let clock = Arc::new(ManualClock::new(1_766_800_000_000));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (server, handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            router_config_path: Some(paths.router_config_path()),
            local_token_path: Some(paths.local_token_path()),
            bench_store: Some(bench_store),
            embedded_ui_assets: Some(MOCK_UI_ASSETS),
            pairing_config: PairingConfig {
                lan_policy: LanPolicy::strict_private_lan(),
                ..PairingConfig::default()
            },
            enable_mdns_discovery: false,
            clock,
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = server.local_addr();
    let origin = format!("http://{addr}");
    let srv_task = server.spawn(shutdown_rx.clone());
    let bearer = format!("Bearer {}", handle.native_token().as_str());

    // 1. Embedded UI static assets require authentication and reject traversal.
    let unauth_root = send_http(addr, Method::GET, "/", &[], None).await;
    assert_eq!(unauth_root.status, StatusCode::UNAUTHORIZED);
    let unauth_js = send_http(addr, Method::GET, "/assets/app.js", &[], None).await;
    assert_eq!(unauth_js.status, StatusCode::UNAUTHORIZED);

    // Native token issues fresh browser bootstrap token.
    let boot_resp = send_http(
        addr,
        Method::POST,
        "/api/v1/session/bootstrap",
        &[("Authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(boot_resp.status, StatusCode::OK);
    let boot_json: Value = serde_json::from_slice(&boot_resp.body).expect("boot json");
    let boot_tok = boot_json["token"].as_str().expect("token");

    let ex = send_http(addr, Method::GET, &format!("/?t={boot_tok}"), &[], None).await;
    assert_eq!(ex.status, StatusCode::FOUND);
    let cookie = extract_cookie_pair(&ex.headers);

    let index_resp = send_http(
        addr,
        Method::GET,
        "/",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    assert_eq!(index_resp.status, StatusCode::OK);
    assert_eq!(
        index_resp
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    assert!(String::from_utf8_lossy(&index_resp.body).contains("mock-panel"));

    let js_resp = send_http(
        addr,
        Method::GET,
        "/assets/app.js",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    assert_eq!(js_resp.status, StatusCode::OK);
    assert_eq!(
        js_resp
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/javascript; charset=utf-8")
    );

    let svg_resp = send_http(
        addr,
        Method::GET,
        "/favicon.svg",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    assert_eq!(svg_resp.status, StatusCode::OK);
    assert_eq!(
        svg_resp
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/svg+xml")
    );

    let traversal_resp = send_http(
        addr,
        Method::GET,
        "/../secret",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    assert_eq!(traversal_resp.status, StatusCode::NOT_FOUND);

    // Browser cookie session MUST NOT be allowed to call POST /api/v1/session/bootstrap.
    let sess_resp = send_http(
        addr,
        Method::GET,
        "/api/v1/session",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
        None,
    )
    .await;
    let csrf = serde_json::from_slice::<Value>(&sess_resp.body).expect("sess")["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();
    let cookie_boot = send_http(
        addr,
        Method::POST,
        "/api/v1/session/bootstrap",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("Sec-Fetch-Site", "same-origin"),
            (CSRF_HEADER_NAME, &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(cookie_boot.status, StatusCode::FORBIDDEN);

    // 2. GET /api/v1/config & GET /api/v1/bench-net/history.
    let cfg_resp = send_http(
        addr,
        Method::GET,
        "/api/v1/config",
        &[("Authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(cfg_resp.status, StatusCode::OK);
    let cfg_json: Value = serde_json::from_slice(&cfg_resp.body).expect("cfg json");
    assert_eq!(
        cfg_json["builtin_aliases"].as_array().expect("arr").len(),
        3
    );

    let hist_resp = send_http(
        addr,
        Method::GET,
        "/api/v1/bench-net/history",
        &[("Authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(hist_resp.status, StatusCode::OK);
    let hist_json: Value = serde_json::from_slice(&hist_resp.body).expect("hist json");
    assert_eq!(hist_json["nodes"][0]["node_id"], "worker0000000001");
    assert_eq!(hist_json["nodes"][0]["samples"][0]["verdict"], "green");

    // 3. POST /api/v1/config/aliases: rejects reserved alias, persists valid custom rule.
    let reserved = send_http(
        addr,
        Method::POST,
        "/api/v1/config/aliases",
        &[("Authorization", &bearer)],
        Some(r#"{"model_aliases":[{"alias":"auto","fallback_chain":[{"model":"qwen3-8b"}]}]}"#),
    )
    .await;
    assert_eq!(reserved.status, StatusCode::BAD_REQUEST);

    let valid_alias = send_http(
        addr,
        Method::POST,
        "/api/v1/config/aliases",
        &[("Authorization", &bearer)],
        Some(r#"{"model_aliases":[{"alias":"coding","fallback_chain":[{"node_id":"worker0000000001","model":"qwen3-8b"}]}]}"#),
    )
    .await;
    assert_eq!(valid_alias.status, StatusCode::OK);
    assert_eq!(coord.router_config().model_aliases.len(), 1);

    // 4. POST /api/v1/config/network: rejects out-of-range, persists valid values.
    let bad_net = send_http(
        addr,
        Method::POST,
        "/api/v1/config/network",
        &[("Authorization", &bearer)],
        Some(r#"{"max_in_flight_per_worker":0,"max_queue_depth":16,"mdns_enabled":true,"hourly_net_bench":false}"#),
    )
    .await;
    assert_eq!(bad_net.status, StatusCode::BAD_REQUEST);

    let ok_net = send_http(
        addr,
        Method::POST,
        "/api/v1/config/network",
        &[("Authorization", &bearer)],
        Some(r#"{"max_in_flight_per_worker":2,"max_queue_depth":32,"preferred_lan_interface":"Ethernet","mdns_enabled":false,"hourly_net_bench":true}"#),
    )
    .await;
    assert_eq!(ok_net.status, StatusCode::OK);
    let updated_cfg = coord.router_config();
    assert_eq!(updated_cfg.max_in_flight_per_worker, 2);
    assert_eq!(updated_cfg.max_queue_depth, 32);
    assert!(!updated_cfg.mdns_enabled);
    assert!(updated_cfg.hourly_net_bench);

    // 5. PATCH /api/v1/agents/{id}: create, update, clear, reject invalid bounds.
    let create_ag = send_http(
        addr,
        Method::POST,
        "/api/v1/agents",
        &[("Authorization", &bearer)],
        Some(r#"{"id":"opencode","label":"OpenCode","pinned_model":"qwen3-8b","max_tokens_cap":1024}"#),
    )
    .await;
    assert_eq!(create_ag.status, StatusCode::CREATED);

    let patch_ok = send_http(
        addr,
        Method::PATCH,
        "/api/v1/agents/opencode",
        &[("Authorization", &bearer)],
        Some(r#"{"label":"OpenCode Pro","max_tokens_cap":2048,"pinned_model":null}"#),
    )
    .await;
    assert_eq!(patch_ok.status, StatusCode::OK);
    let patch_json: Value = serde_json::from_slice(&patch_ok.body).expect("patch json");
    assert_eq!(patch_json["agent"]["label"], "OpenCode Pro");
    assert_eq!(patch_json["agent"]["max_tokens_cap"], 2048);
    assert!(
        patch_json["agent"].get("pinned_model").is_none()
            || patch_json["agent"]["pinned_model"].is_null()
    );

    let patch_bad = send_http(
        addr,
        Method::PATCH,
        "/api/v1/agents/opencode",
        &[("Authorization", &bearer)],
        Some(r#"{"max_tokens_cap":0}"#),
    )
    .await;
    assert_eq!(patch_bad.status, StatusCode::BAD_REQUEST);

    // 6. POST /api/v1/doctor: rejects WAN peer under strict policy, inspects loopback engines.
    let doc_wan = send_http(
        addr,
        Method::POST,
        "/api/v1/doctor",
        &[("Authorization", &bearer)],
        Some(r#"{"peer":"8.8.8.8:4668"}"#),
    )
    .await;
    assert_eq!(doc_wan.status, StatusCode::BAD_REQUEST);

    let doc_ok = send_http(
        addr,
        Method::POST,
        "/api/v1/doctor",
        &[("Authorization", &bearer)],
        Some("{}"),
    )
    .await;
    assert_eq!(doc_ok.status, StatusCode::OK);
    let doc_json: Value = serde_json::from_slice(&doc_ok.body).expect("doc json");
    assert_eq!(doc_json["engines"][0]["status"], "ok");

    // 7. Observation scope allowed on GET config/history, forbidden (403) on new mutations.
    let obs_tok = handle
        .issue_native_token(LocalApiScope::Observation)
        .expect("issue obs");
    let obs_bearer = format!("Bearer {}", obs_tok.as_str());

    for ro in ["/api/v1/config", "/api/v1/bench-net/history"] {
        let r = send_http(
            addr,
            Method::GET,
            ro,
            &[("Authorization", &obs_bearer)],
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "obs read {ro}");
    }
    for (m, path, body) in [
        (
            Method::POST,
            "/api/v1/config/aliases",
            r#"{"model_aliases":[]}"#,
        ),
        (
            Method::POST,
            "/api/v1/config/network",
            r#"{"max_in_flight_per_worker":1,"max_queue_depth":16,"mdns_enabled":true,"hourly_net_bench":false}"#,
        ),
        (
            Method::PATCH,
            "/api/v1/agents/opencode",
            r#"{"label":"Hacked"}"#,
        ),
        (Method::POST, "/api/v1/doctor", "{}"),
        (Method::POST, "/api/v1/session/bootstrap", "{}"),
    ] {
        let r = send_http(
            addr,
            m.clone(),
            path,
            &[("Authorization", &obs_bearer)],
            Some(body),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "obs denied on {m} {path}");
    }

    let _ = shutdown_tx.send(true);
    let _ = timeout(Duration::from_secs(2), srv_task).await;
    drop(llama);
    let _ = fs::remove_dir_all(&root);
}
