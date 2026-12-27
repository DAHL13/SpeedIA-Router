//! Stage 5 anti-log-leak test for the hardened local control API.
//!
//! Verifies in a dedicated test binary with a global `TRACE`-level subscriber that bootstrap
//! tokens (`?t=`), session cookies, CSRF tokens, `local.token`, and newly issued `spdr-*`
//! agent keys never appear in logs.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use speedia_router_core::{AgentStore, PeerStore, RouterPaths};
use speedia_router_net::{
    CSRF_HEADER_NAME, Coordinator, CoordinatorConfig, LocalApiConfig, LocalApiServer, NodeIdentity,
};
use speedia_router_protocol::RouterConfigV1;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tracing_subscriber::fmt::MakeWriter;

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
    let dir = std::env::temp_dir().join(format!("speedia_s5_privacy_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage5_trace_logs_never_leak_local_api_secrets() {
    let log_buf = SharedLogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(log_buf.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("install TRACE subscriber");

    let root = temp_dir("api");
    let paths = RouterPaths::from_base_dir(&root);
    let id = Arc::new(NodeIdentity::load_or_create(&paths, "PrivacyCoord").expect("id"));
    let peers = Arc::new(PeerStore::open(paths.paired_peers_path()).expect("peers"));
    let agents = Arc::new(AgentStore::open(paths.api_agents_path()).expect("agents"));
    let coord = Coordinator::new(
        id,
        peers,
        agents,
        RouterConfigV1::default(),
        CoordinatorConfig::default(),
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (server, handle) = LocalApiServer::bind(
        coord,
        LocalApiConfig {
            port: 0,
            local_token_path: Some(paths.local_token_path()),
            enable_mdns_discovery: false,
            ..LocalApiConfig::default()
        },
        shutdown_rx.clone(),
    )
    .await
    .expect("bind local api");
    let addr = server.local_addr();
    let srv_task = server.spawn(shutdown_rx);

    let boot_secret = handle.bootstrap_token().as_str().to_owned();
    let native_secret = handle.native_token().as_str().to_owned();

    // Exchange bootstrap token.
    let tcp = TcpStream::connect(addr).await.expect("connect");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp)).await.expect("hs");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("/?t={boot_secret}"))
        .header(header::HOST, addr.to_string())
        .body(Full::new(Bytes::new()))
        .expect("req");
    let resp = sender.send_request(req).await.expect("resp");
    assert_eq!(resp.status(), StatusCode::FOUND);
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("cookie")
        .split(';')
        .next()
        .expect("pair")
        .to_owned();
    let sid_secret = cookie.split_once('=').expect("sid").1.to_owned();

    // Fetch CSRF token.
    let tcp2 = TcpStream::connect(addr).await.expect("connect2");
    let (mut s2, c2) = http1::handshake(TokioIo::new(tcp2)).await.expect("hs2");
    tokio::spawn(async move {
        let _ = c2.await;
    });
    let req2 = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/session")
        .header(header::HOST, addr.to_string())
        .header(header::COOKIE, &cookie)
        .header("Sec-Fetch-Site", "same-origin")
        .body(Full::new(Bytes::new()))
        .expect("req2");
    let resp2 = s2.send_request(req2).await.expect("resp2");
    let b2 = resp2.into_body().collect().await.expect("b2").to_bytes();
    let csrf_secret = serde_json::from_slice::<Value>(&b2).expect("json2")["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();

    // Create an agent API key and rotate tokens.
    let tcp3 = TcpStream::connect(addr).await.expect("connect3");
    let (mut s3, c3) = http1::handshake(TokioIo::new(tcp3)).await.expect("hs3");
    tokio::spawn(async move {
        let _ = c3.await;
    });
    let req3 = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/agents")
        .header(header::HOST, addr.to_string())
        .header(header::ORIGIN, format!("http://{addr}"))
        .header("Sec-Fetch-Site", "same-origin")
        .header(header::COOKIE, &cookie)
        .header(CSRF_HEADER_NAME, &csrf_secret)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from_static(
            br#"{"id":"privacy-app","label":"Privacy Test"}"#,
        )))
        .expect("req3");
    let resp3 = s3.send_request(req3).await.expect("resp3");
    assert_eq!(resp3.status(), StatusCode::CREATED);
    let b3 = resp3.into_body().collect().await.expect("b3").to_bytes();
    let agent_key_secret = serde_json::from_slice::<Value>(&b3).expect("json3")["api_key"]
        .as_str()
        .expect("api_key")
        .to_owned();

    let (rotated_boot, rotated_native) = handle.rotate_tokens().expect("rotate");

    let _ = shutdown_tx.send(true);
    let _ = srv_task.await;

    let logs = String::from_utf8_lossy(&log_buf.buf.lock().expect("lock")).into_owned();
    for secret in [
        boot_secret.as_str(),
        native_secret.as_str(),
        sid_secret.as_str(),
        csrf_secret.as_str(),
        agent_key_secret.as_str(),
        rotated_boot.as_str(),
        rotated_native.as_str(),
    ] {
        assert!(!logs.contains(secret), "secret leaked into TRACE logs!");
    }

    let _ = fs::remove_dir_all(&root);
}
