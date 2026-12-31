//! Stage 8 end-to-end TRACE-level privacy & local-path non-leakage audit test.
//!
//! Verifies in an isolated test binary with a global `TRACE` subscriber that NONE of:
//! - Prompt text or model output text
//! - `spdr-*` agent API keys
//! - Bootstrap token (`?t=`), native `local.token`, session cookie, or CSRF token
//! - Pairing manual code, CLI pairing token, or TLS 1.3 exporter SAS code
//! - Unique local filesystem directory path sentinel (e.g. username-bearing path)
//!
//! ever appear in TRACE logs, `LocalApiServer` HTTP error JSON responses, `DoctorReport`,
//! or `LiveMetricsSnapshot`.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use speedia_router_core::{AgentStore, PeerStore, RouterPaths};
use speedia_router_net::{
    CSRF_HEADER_NAME, Clock, Coordinator, CoordinatorConfig, LanPolicy, LocalApiConfig,
    LocalApiServer, ManualClock, MtlsConfig, NodeIdentity, OpenAiApiServer, OpenAiServerConfig,
    PairingConfig, PairingServer, WorkerAgent, WorkerConfig, pair_join_manual,
};
use speedia_router_protocol::{PeerRole, RouterConfigV1};
use tokio::net::TcpStream;
use tokio::sync::{oneshot, watch};
use tracing_subscriber::fmt::MakeWriter;

const PATH_SENTINEL: &str = "SPEEDIA_PRIVATE_USERDIR_88421";
const PROMPT_SENTINEL: &str = "PROMPT_SENTINEL_STAGE8_991144";
const REPLY_SENTINEL: &str = "REPLY_SENTINEL_STAGE8_772255";
const BRIDGE_API_KEY_SENTINEL: &str =
    "deadbeefcafebabe0123456789abcdef0123456789abcdefdeadbeefcafebabe";
const BRIDGE_API_KEY_ROTATED: &str =
    "9999999999999999999999999999999999999999999999999999999999999999";

#[derive(Clone, Default)]
struct SharedLogBuffer {
    buf: Arc<Mutex<Vec<u8>>>,
}

struct BufferGuardWriter {
    buf: Arc<Mutex<Vec<u8>>>,
}

impl Write for BufferGuardWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if let Ok(mut guard) = self.buf.lock() {
            guard.extend_from_slice(data);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedLogBuffer {
    type Writer = BufferGuardWriter;

    fn make_writer(&'a self) -> Self::Writer {
        BufferGuardWriter {
            buf: Arc::clone(&self.buf),
        }
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{PATH_SENTINEL}_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create sentinel temp dir");
    dir
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage8_zero_secrets_prompts_or_local_paths_leak_in_trace_logs_or_http_errors() {
    let log_buf = SharedLogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(log_buf.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("install TRACE subscriber");

    let c_root = temp_dir("coord");
    let w_root = temp_dir("worker");
    let c_paths = RouterPaths::from_base_dir(&c_root);
    let w_paths = RouterPaths::from_base_dir(&w_root);
    let c_id = Arc::new(NodeIdentity::load_or_create(&c_paths, "Coord").expect("c id"));
    let w_id = Arc::new(NodeIdentity::load_or_create(&w_paths, "Worker").expect("w id"));
    let c_peers = Arc::new(PeerStore::open(c_paths.paired_peers_path()).expect("c peers"));
    let w_peers = Arc::new(PeerStore::open(w_paths.paired_peers_path()).expect("w peers"));
    let c_agents = Arc::new(AgentStore::open(c_paths.api_agents_path()).expect("c agents"));
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(1_766_800_000_000));

    // 1. Run full Flow A pairing and capture manual code, CLI token, and SAS code sentinels.
    let pair_cfg = PairingConfig {
        lan_policy: LanPolicy::with_loopback_for_tests(),
        handshake_timeout: Duration::from_secs(5),
        confirmation_timeout: Duration::from_secs(5),
        ..PairingConfig::default()
    };
    let pair_srv = PairingServer::bind(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        Arc::clone(&w_id),
        Arc::clone(&w_peers),
        PeerRole::Worker,
        Arc::clone(&clock),
        pair_cfg.clone(),
    )
    .await
    .expect("bind pair");
    let pair_addr = pair_srv.local_addr();
    let opened = pair_srv.open_window(pair_addr).expect("open window");
    let manual_code_sentinel = opened.manual_code.expose_formatted();
    let cli_token_sentinel = opened.cli_token.expose_token_str().to_owned();

    let (sas_tx, sas_rx) = oneshot::channel::<String>();
    let srv_task = tokio::spawn(async move {
        pair_srv
            .accept_one_attempt(move |ctx| async move {
                let _ = sas_tx.send(ctx.sas_code);
                true
            })
            .await
            .expect("pair server ok")
    });
    let _coord_pair = pair_join_manual(
        pair_addr,
        &manual_code_sentinel,
        Arc::clone(&c_id),
        Arc::clone(&c_peers),
        PeerRole::Coordinator,
        Arc::clone(&clock),
        pair_cfg,
        |_ctx| async move { true },
    )
    .await
    .expect("pair client ok");
    let _ = srv_task.await.expect("join pair");
    let sas_sentinel = sas_rx.await.expect("receive sas");

    // 2. Run local inference + Desktop bridge Bearer auth + LocalApiServer auth/agent creation + doctor.
    let fake_llama = FakeLlamaServer::spawn(FakeLlamaConfig {
        model_id: "audit-model".to_owned(),
        stream_tokens: 1,
        token_text_prefix: REPLY_SENTINEL.to_owned(),
        api_key: Some(BRIDGE_API_KEY_SENTINEL.to_owned()),
        ..FakeLlamaConfig::default()
    })
    .await;

    let desktop_dir = temp_dir("desktop");
    let session_json = json!({
        "schema": "speedia.engine_session.v1",
        "engine_kind": "llama_cpp",
        "host": "127.0.0.1",
        "port": fake_llama.port(),
        "pid": std::process::id(),
        "api_key": BRIDGE_API_KEY_SENTINEL,
        "started_at_unix_ms": 1_798_687_691_000_u64
    });
    fs::write(
        desktop_dir.join("engine_session.json"),
        serde_json::to_vec(&session_json).expect("serialize engine_session.json"),
    )
    .expect("write engine_session.json");

    let (sd_tx, sd_rx) = watch::channel(false);
    let coord = Coordinator::new(
        Arc::clone(&c_id),
        Arc::clone(&c_peers),
        Arc::clone(&c_agents),
        RouterConfigV1 {
            desktop_config_dir: Some(desktop_dir.to_string_lossy().into_owned()),
            ..RouterConfigV1::default()
        },
        CoordinatorConfig {
            mtls_config: MtlsConfig {
                lan_policy: LanPolicy::with_loopback_for_tests(),
                ..MtlsConfig::default()
            },
            ..CoordinatorConfig::default()
        },
    );
    let local_worker = Arc::new(
        WorkerAgent::new(
            Arc::clone(&c_id),
            WorkerConfig {
                llama_server_port: 59994,
                llama_port_explicit: false,
                ollama_port: 59993,
                ollama_port_explicit: true,
                read_desktop_metadata: true,
                desktop_config_dir_override: Some(desktop_dir.clone()),
                ..WorkerConfig::default()
            },
        )
        .expect("local worker"),
    );
    let poller = coord
        .register_local_worker(local_worker, sd_rx.clone())
        .await;

    let openai_srv = OpenAiApiServer::bind(
        Arc::clone(&coord),
        OpenAiServerConfig {
            port: 0,
            require_agent_key: true,
            ..OpenAiServerConfig::default()
        },
    )
    .await
    .expect("bind openai");
    let openai_addr = openai_srv.local_addr();
    let openai_task = openai_srv.spawn(sd_rx.clone());

    let (local_srv, local_handle) = LocalApiServer::bind(
        Arc::clone(&coord),
        LocalApiConfig {
            port: 0,
            local_token_path: Some(c_paths.local_token_path()),
            router_config_path: Some(c_paths.router_config_path()),
            enable_mdns_discovery: false,
            ..LocalApiConfig::default()
        },
        sd_rx.clone(),
    )
    .await
    .expect("bind local api");
    let local_addr = local_srv.local_addr();
    let local_task = local_srv.spawn(sd_rx);

    let boot_sentinel = local_handle.bootstrap_token().as_str().to_owned();
    let native_sentinel = local_handle.native_token().as_str().to_owned();

    // Exchange bootstrap -> cookie -> CSRF -> create spdr-* agent -> chat inference -> doctor.
    let tcp1 = TcpStream::connect(local_addr).await.expect("c1");
    let (mut s1, c1) = http1::handshake(TokioIo::new(tcp1)).await.expect("hs1");
    tokio::spawn(async move {
        let _ = c1.await;
    });
    let r1 = s1
        .send_request(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/?t={boot_sentinel}"))
                .header(header::HOST, local_addr.to_string())
                .body(Full::new(Bytes::new()))
                .expect("r1"),
        )
        .await
        .expect("send r1");
    assert_eq!(r1.status(), StatusCode::FOUND);
    let cookie = r1
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("cookie")
        .split(';')
        .next()
        .expect("pair")
        .to_owned();
    let sid_sentinel = cookie.split_once('=').expect("sid").1.to_owned();

    let tcp2 = TcpStream::connect(local_addr).await.expect("c2");
    let (mut s2, c2) = http1::handshake(TokioIo::new(tcp2)).await.expect("hs2");
    tokio::spawn(async move {
        let _ = c2.await;
    });
    let r2 = s2
        .send_request(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/session")
                .header(header::HOST, local_addr.to_string())
                .header(header::COOKIE, &cookie)
                .header("Sec-Fetch-Site", "same-origin")
                .body(Full::new(Bytes::new()))
                .expect("r2"),
        )
        .await
        .expect("send r2");
    let b2 = r2.into_body().collect().await.expect("b2").to_bytes();
    let csrf_sentinel = serde_json::from_slice::<Value>(&b2).expect("j2")["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();

    let tcp3 = TcpStream::connect(local_addr).await.expect("c3");
    let (mut s3, c3) = http1::handshake(TokioIo::new(tcp3)).await.expect("hs3");
    tokio::spawn(async move {
        let _ = c3.await;
    });
    let r3 = s3
        .send_request(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/agents")
                .header(header::HOST, local_addr.to_string())
                .header(header::ORIGIN, format!("http://{local_addr}"))
                .header("Sec-Fetch-Site", "same-origin")
                .header(header::COOKIE, &cookie)
                .header(CSRF_HEADER_NAME, &csrf_sentinel)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from_static(
                    br#"{"id":"audit-app","label":"Audit App"}"#,
                )))
                .expect("r3"),
        )
        .await
        .expect("send r3");
    assert_eq!(r3.status(), StatusCode::CREATED);
    let b3 = r3.into_body().collect().await.expect("b3").to_bytes();
    let agent_key_sentinel = serde_json::from_slice::<Value>(&b3).expect("j3")["api_key"]
        .as_str()
        .expect("api_key")
        .to_owned();

    // Perform authenticated chat completion with prompt & reply sentinels.
    let tcp4 = TcpStream::connect(openai_addr).await.expect("c4");
    let (mut s4, c4) = http1::handshake(TokioIo::new(tcp4)).await.expect("hs4");
    tokio::spawn(async move {
        let _ = c4.await;
    });
    let chat_body = json!({
        "model": "audit-model",
        "stream": false,
        "messages": [{ "role": "user", "content": PROMPT_SENTINEL }]
    })
    .to_string();
    let r4 = s4
        .send_request(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/chat/completions")
                .header(header::HOST, openai_addr.to_string())
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {agent_key_sentinel}"),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(chat_body.clone())))
                .expect("r4"),
        )
        .await
        .expect("send r4");
    assert_eq!(r4.status(), StatusCode::OK);
    let b4 = r4.into_body().collect().await.expect("b4").to_bytes();
    assert!(String::from_utf8_lossy(&b4).contains(REPLY_SENTINEL));

    // Trigger a 401 error path through /v1/chat/completions to ensure error responses never leak Bearer/api_key.
    fake_llama.set_api_key(Some(BRIDGE_API_KEY_ROTATED.to_owned()));
    let tcp_err = TcpStream::connect(openai_addr).await.expect("c_err");
    let (mut s_err, c_err) = http1::handshake(TokioIo::new(tcp_err))
        .await
        .expect("hs_err");
    tokio::spawn(async move {
        let _ = c_err.await;
    });
    let r_err = s_err
        .send_request(
            Request::builder()
                .method(Method::POST)
                .uri("/v1/chat/completions")
                .header(header::HOST, openai_addr.to_string())
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {agent_key_sentinel}"),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(chat_body.clone())))
                .expect("r_err"),
        )
        .await
        .expect("send r_err");
    let v1_err_json =
        String::from_utf8_lossy(&r_err.into_body().collect().await.expect("b_err").to_bytes())
            .into_owned();

    // Trigger /api/v1/nodes, doctor & metrics endpoints and verify zero leakage in JSON responses too.
    let tcp_nodes = TcpStream::connect(local_addr).await.expect("c_nodes");
    let (mut s_nodes, c_nodes) = http1::handshake(TokioIo::new(tcp_nodes))
        .await
        .expect("hs_nodes");
    tokio::spawn(async move {
        let _ = c_nodes.await;
    });
    let r_nodes = s_nodes
        .send_request(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/nodes")
                .header(header::HOST, local_addr.to_string())
                .header(header::AUTHORIZATION, format!("Bearer {native_sentinel}"))
                .body(Full::new(Bytes::new()))
                .expect("r_nodes"),
        )
        .await
        .expect("send r_nodes");
    assert_eq!(r_nodes.status(), StatusCode::OK);
    let nodes_json = String::from_utf8_lossy(
        &r_nodes
            .into_body()
            .collect()
            .await
            .expect("b_nodes")
            .to_bytes(),
    )
    .into_owned();

    let tcp5 = TcpStream::connect(local_addr).await.expect("c5");
    let (mut s5, c5) = http1::handshake(TokioIo::new(tcp5)).await.expect("hs5");
    tokio::spawn(async move {
        let _ = c5.await;
    });
    let r5 = s5
        .send_request(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/doctor")
                .header(header::HOST, local_addr.to_string())
                .header(header::AUTHORIZATION, format!("Bearer {native_sentinel}"))
                .body(Full::new(Bytes::new()))
                .expect("r5"),
        )
        .await
        .expect("send r5");
    assert_eq!(r5.status(), StatusCode::OK);
    let doctor_json =
        String::from_utf8_lossy(&r5.into_body().collect().await.expect("b5").to_bytes())
            .into_owned();
    let metrics_json = serde_json::to_string(&coord.metrics_snapshot()).expect("metrics json");

    let _ = sd_tx.send(true);
    let _ = poller.await;
    let _ = openai_task.await;
    let _ = local_task.await;
    drop(fake_llama);

    let captured_logs = String::from_utf8_lossy(&log_buf.buf.lock().expect("log buf")).into_owned();
    assert!(
        !captured_logs.is_empty(),
        "TRACE subscriber must capture logs"
    );

    for (name, sentinel) in [
        ("prompt", PROMPT_SENTINEL),
        ("reply", REPLY_SENTINEL),
        ("agent_api_key", agent_key_sentinel.as_str()),
        ("bridge_api_key", BRIDGE_API_KEY_SENTINEL),
        ("bridge_api_key_rotated", BRIDGE_API_KEY_ROTATED),
        ("bearer_prefix", "Bearer "),
        ("bootstrap_token", boot_sentinel.as_str()),
        ("native_token", native_sentinel.as_str()),
        ("session_cookie", sid_sentinel.as_str()),
        ("csrf_token", csrf_sentinel.as_str()),
        ("manual_code", manual_code_sentinel.as_str()),
        ("cli_token", cli_token_sentinel.as_str()),
        ("sas_code", sas_sentinel.as_str()),
        ("local_path_sentinel", PATH_SENTINEL),
    ] {
        assert!(
            !captured_logs.contains(sentinel),
            "TRACE logs leaked {name}!"
        );
        assert!(
            !metrics_json.contains(sentinel),
            "LiveMetricsSnapshot leaked {name}!"
        );
        assert!(
            !doctor_json.contains(sentinel),
            "DoctorReport leaked {name}!"
        );
        assert!(
            !nodes_json.contains(sentinel),
            "/api/v1/nodes leaked {name}!"
        );
        assert!(
            !v1_err_json.contains(sentinel),
            "/v1/chat/completions error leaked {name}!"
        );
    }

    let _ = fs::remove_dir_all(&c_root);
    let _ = fs::remove_dir_all(&w_root);
    let _ = fs::remove_dir_all(&desktop_dir);
}
