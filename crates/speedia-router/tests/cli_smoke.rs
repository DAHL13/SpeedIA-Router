//! CLI integration tests verifying `--version`, `info`, `peers`, `pair`, `doctor`, and `discover` guardrails.

#[path = "../../../tests/fixtures/mod.rs"]
mod fixtures;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use fixtures::fake_llama_server::{FakeLlamaConfig, FakeLlamaServer};
use fixtures::fake_ollama::{FakeOllama, FakeOllamaConfig};
use speedia_router_core::{PeerStore, RouterPaths, encode_sha256_hex};
use speedia_router_net::{ManualClock, PairingStateMachine};
use speedia_router_protocol::{NETWORK_VERSION, PairedPeerV1, PeerRole, PeerStatus};

static CLI_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_speedia-router")
}

fn temp_data_dir(tag: &str) -> PathBuf {
    let seq = CLI_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("speedia_cli_{tag}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp data dir");
    dir
}

#[test]
fn version_flag_prints_app_version_and_network_version() {
    let output = Command::new(bin_path())
        .arg("--version")
        .output()
        .expect("run speedia-router --version");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(env!("CARGO_PKG_VERSION")),
        "expected app version in '{stdout}'"
    );
    assert!(
        stdout.contains(NETWORK_VERSION),
        "expected NETWORK_VERSION '{NETWORK_VERSION}' in '{stdout}'"
    );
}

#[test]
fn info_json_reports_versions_and_ring_provider() {
    let output = Command::new(bin_path())
        .args(["info", "--json"])
        .output()
        .expect("run speedia-router info --json");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("info --json must be valid JSON");
    assert_eq!(parsed["app_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(parsed["network_version"], NETWORK_VERSION);
    assert_eq!(parsed["tls_crypto_provider"], "ring");
    assert_eq!(parsed["tls_version"], "TLS 1.3");
}

#[test]
fn peers_list_and_revoke_operate_on_isolated_data_dir() {
    let data_dir = temp_data_dir("peers_cli");
    let paths = RouterPaths::from_base_dir(&data_dir);
    let store = PeerStore::open(paths.paired_peers_path()).expect("open peer store");
    store
        .upsert_active_peer(PairedPeerV1 {
            node_id: "abcd1234ef567890".to_owned(),
            display_name: "Garage GPU".to_owned(),
            role: PeerRole::Worker,
            cert_sha256: encode_sha256_hex(&[0x42; 32]),
            last_lan_addr: Some("192.168.1.44:4668".to_owned()),
            status: PeerStatus::Active,
            paired_at_unix_ms: 1_766_800_000_000,
            revoked_at_unix_ms: None,
        })
        .expect("seed active peer");

    let list_out = Command::new(bin_path())
        .args([
            "--data-dir",
            data_dir.to_str().expect("utf8"),
            "peers",
            "list",
            "--json",
        ])
        .output()
        .expect("run peers list --json");
    assert!(
        list_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let peers_json: serde_json::Value =
        serde_json::from_slice(&list_out.stdout).expect("parse peers list json");
    assert_eq!(peers_json[0]["node_id"], "abcd1234ef567890");
    assert_eq!(peers_json[0]["status"], "active");

    let revoke_out = Command::new(bin_path())
        .args([
            "--data-dir",
            data_dir.to_str().expect("utf8"),
            "peers",
            "revoke",
            "abcd1234ef567890",
            "--json",
        ])
        .output()
        .expect("run peers revoke");
    assert!(
        revoke_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&revoke_out.stderr)
    );
    let revoked_json: serde_json::Value =
        serde_json::from_slice(&revoke_out.stdout).expect("parse revoke json");
    assert_eq!(revoked_json["status"], "revoked");

    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
fn peers_list_fails_closed_on_corrupt_paired_peers_json() {
    let data_dir = temp_data_dir("corrupt_cli");
    let paths = RouterPaths::from_base_dir(&data_dir);
    paths.ensure_dirs().expect("ensure dirs");
    fs::write(paths.paired_peers_path(), b"{corrupt").expect("write corrupt peers");

    let out = Command::new(bin_path())
        .args([
            "--data-dir",
            data_dir.to_str().expect("utf8"),
            "peers",
            "list",
        ])
        .output()
        .expect("run peers list on corrupt store");
    assert!(
        !out.status.success(),
        "corrupt paired_peers.json must fail closed with non-zero exit code"
    );
    assert!(
        !paths.paired_peers_path().exists(),
        "corrupt file must be quarantined aside"
    );

    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
fn pair_join_rejects_public_wan_and_loopback_ips_in_production_cli() {
    let data_dir = temp_data_dir("lan_guard_cli");
    for disallowed in ["8.8.8.8:4668", "[2001:4860::8888]:4668", "127.0.0.1:4668"] {
        let out = Command::new(bin_path())
            .args([
                "--data-dir",
                data_dir.to_str().expect("utf8"),
                "pair",
                "join",
                disallowed,
            ])
            .output()
            .expect("run pair join with disallowed IP");
        assert!(
            !out.status.success(),
            "production CLI must reject {disallowed}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("private LAN"),
            "expected private LAN error for {disallowed}, got: {stderr}"
        );
    }

    // Flow B token targeting a public WAN IP (8.8.8.8:4668) must be rejected before connecting.
    let mut sm = PairingStateMachine::new(Arc::new(ManualClock::new(1_766_800_000_000)));
    let opened = sm
        .open_window("8.8.8.8:4668".parse().expect("wan addr"), &"a".repeat(64))
        .expect("build WAN test token");
    let wan_token = opened.cli_token.expose_token_str();
    let token_out = Command::new(bin_path())
        .args([
            "--data-dir",
            data_dir.to_str().expect("utf8"),
            "pair",
            "join",
            "--token",
            wan_token,
        ])
        .output()
        .expect("run pair join --token with WAN IP");
    assert!(
        !token_out.status.success(),
        "CLI --token targeting public WAN IP must fail"
    );
    let stderr = String::from_utf8_lossy(&token_out.stderr);
    assert!(
        stderr.contains("private LAN"),
        "expected private LAN error for WAN token, got: {stderr}"
    );

    let _ = fs::remove_dir_all(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_and_discover_produce_structured_output_and_enforce_lan_guardrails() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig::default()).await;
    let ollama = FakeOllama::spawn(FakeOllamaConfig::default()).await;

    let desktop_dir = temp_data_dir("doctor_desktop");
    fs::write(
        desktop_dir.join("hw_profile.json"),
        r#"{"schema":"speedia-hw-profile","schemaVersion":1,"ramGb":16,"gpuMemoryType":"uma"}"#,
    )
    .expect("write hw_profile.json");

    // 1. Human-readable `doctor` exits cleanly.
    let text_out = Command::new(bin_path())
        .args([
            "doctor",
            "--llama-port",
            &llama.port().to_string(),
            "--ollama-port",
            &ollama.port().to_string(),
            "--no-mdns",
        ])
        .output()
        .expect("run doctor text");
    assert!(
        text_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(stdout.contains("SpeedIA Router Doctor"));
    assert!(stdout.contains("llama-server"));
    assert!(stdout.contains("ollama serve"));

    // 2. JSON `doctor --json` detects both fake engines and read-only Desktop hw_profile.
    let json_out = Command::new(bin_path())
        .args([
            "doctor",
            "--llama-port",
            &llama.port().to_string(),
            "--ollama-port",
            &ollama.port().to_string(),
            "--desktop-dir",
            desktop_dir.to_str().expect("utf8"),
            "--no-mdns",
            "--json",
        ])
        .output()
        .expect("run doctor --json");
    assert!(
        json_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_out.stdout).expect("doctor --json must be valid JSON");
    assert_eq!(parsed["mdns_enabled"], false);
    assert_eq!(parsed["desktop_detected"], true);
    assert_eq!(parsed["desktop_hw_profile_loaded"], true);
    assert_eq!(parsed["engines"][0]["status"], "ok");
    assert_eq!(parsed["engines"][1]["status"], "ok");

    // 3. `doctor --peer` rejects public WAN and loopback IPs in production CLI.
    for disallowed in ["8.8.8.8:4668", "127.0.0.1:4668"] {
        let out = Command::new(bin_path())
            .args(["doctor", "--peer", disallowed])
            .output()
            .expect("run doctor --peer with disallowed IP");
        assert!(
            !out.status.success(),
            "doctor --peer must reject {disallowed}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("private LAN"), "got: {stderr}");
    }

    // 4. `discover --no-mdns --json` returns empty nodes list cleanly.
    let disc_out = Command::new(bin_path())
        .args(["discover", "--no-mdns", "--json"])
        .output()
        .expect("run discover --no-mdns --json");
    assert!(
        disc_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&disc_out.stderr)
    );
    let disc_json: serde_json::Value =
        serde_json::from_slice(&disc_out.stdout).expect("parse discover json");
    assert_eq!(disc_json["mdns_enabled"], false);
    assert_eq!(disc_json["nodes"].as_array().expect("nodes array").len(), 0);

    let _ = fs::remove_dir_all(&desktop_dir);
}

#[test]
fn agents_cli_crud_fail_closed_status_and_serve_help() {
    let data_dir = temp_data_dir("agents_cli");
    let dir_arg = data_dir.to_str().expect("utf8");

    // 1. Create agent.
    let create_out = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "agents",
            "create",
            "continue",
            "--label",
            "Continue IDE",
            "--max-tokens",
            "1024",
            "--pinned-model",
            "qwen3-8b",
            "--json",
        ])
        .output()
        .expect("agents create");
    assert!(
        create_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&create_out.stderr)
    );
    let created: serde_json::Value =
        serde_json::from_slice(&create_out.stdout).expect("parse create json");
    let plaintext_key = created["api_key"].as_str().expect("api_key string");
    assert!(plaintext_key.starts_with("spdr-continue-"));
    assert_eq!(created["agent"]["max_tokens_cap"], 1024);

    // 2. List never contains plaintext secret.
    let list_out = Command::new(bin_path())
        .args(["--data-dir", dir_arg, "agents", "list", "--json"])
        .output()
        .expect("agents list");
    assert!(list_out.status.success());
    let list_text = String::from_utf8_lossy(&list_out.stdout);
    assert!(!list_text.contains(plaintext_key));

    // 3. Rename & revoke.
    let rename_out = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "agents",
            "rename",
            "continue",
            "Continue Work",
            "--json",
        ])
        .output()
        .expect("agents rename");
    assert!(rename_out.status.success());
    let renamed: serde_json::Value = serde_json::from_slice(&rename_out.stdout).expect("json");
    assert_eq!(renamed["label"], "Continue Work");

    let revoke_out = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "agents",
            "revoke",
            "continue",
            "--json",
        ])
        .output()
        .expect("agents revoke");
    assert!(revoke_out.status.success());
    let revoked: serde_json::Value = serde_json::from_slice(&revoke_out.stdout).expect("json");
    assert_eq!(revoked["status"], "revoked");

    // 4. Status --json reports counts cleanly.
    let status_out = Command::new(bin_path())
        .args(["--data-dir", dir_arg, "status", "--json"])
        .output()
        .expect("status --json");
    assert!(
        status_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout).expect("json");
    assert_eq!(status_json["agents_total"], 1);
    assert_eq!(status_json["agents_active"], 0);
    assert_eq!(status_json["agents_fail_closed"], false);

    // 5. Delete agent.
    let del_out = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "agents",
            "delete",
            "continue",
            "--json",
        ])
        .output()
        .expect("agents delete");
    assert!(del_out.status.success());

    // 6. Corrupt api_agents.json fails closed on `agents list`.
    let paths = RouterPaths::from_base_dir(&data_dir);
    fs::write(paths.api_agents_path(), b"{corrupt").expect("write corrupt");
    let fail_out = Command::new(bin_path())
        .args(["--data-dir", dir_arg, "agents", "list"])
        .output()
        .expect("agents list corrupt");
    assert!(!fail_out.status.success());
    assert!(!paths.api_agents_path().exists());

    // 7. `serve --help` works cleanly.
    let help_out = Command::new(bin_path())
        .args(["serve", "--help"])
        .output()
        .expect("serve --help");
    assert!(help_out.status.success());
    let help_text = String::from_utf8_lossy(&help_out.stdout);
    assert!(help_text.contains("--mode"));
    assert!(help_text.contains("--openai-port"));
    assert!(help_text.contains("--web-panel-port"));
    assert!(help_text.contains("--no-ui"));
    assert!(help_text.contains("--open-panel"));

    let _ = fs::remove_dir_all(&data_dir);
}

struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

async fn http_get_or_post(
    addr: std::net::SocketAddr,
    method: http::Method,
    path: &str,
    headers: &[(&str, &str)],
) -> (http::StatusCode, http::HeaderMap, bytes::Bytes) {
    use http_body_util::{BodyExt, Full};
    use hyper::client::conn::http1;
    use hyper_util::rt::TokioIo;

    let tcp = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect server");
    let (mut sender, conn) = http1::handshake(TokioIo::new(tcp))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = http::Request::builder()
        .method(method)
        .uri(path)
        .header(http::header::HOST, addr.to_string());
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Full::new(bytes::Bytes::new()))
        .expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let body = resp.into_body().collect().await.expect("body").to_bytes();
    (status, hdrs, body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_embeds_ui_from_memory_and_no_ui_disables_panel_listener() {
    let data_dir = temp_data_dir("embed_data");
    let empty_cwd = temp_data_dir("embed_cwd");
    let openai_port = free_loopback_port();
    let panel_port = free_loopback_port();
    let paths = RouterPaths::from_base_dir(&data_dir);

    let child = Command::new(bin_path())
        .current_dir(&empty_cwd)
        .args([
            "--data-dir",
            data_dir.to_str().expect("utf8"),
            "serve",
            "--mode",
            "coordinator",
            "--openai-port",
            &openai_port.to_string(),
            "--web-panel-port",
            &panel_port.to_string(),
            "--no-mdns",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn speedia-router serve");
    let _guard = ChildGuard(child);

    // Wait up to 8s for local.token to appear.
    let mut token_opt = None;
    for _ in 0..80 {
        if let Ok(Some(tf)) = speedia_router_net::read_local_token_file(&paths.local_token_path()) {
            token_opt = Some(tf);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let token_file = token_opt.expect("local.token must be created when UI is enabled");
    let panel_addr: std::net::SocketAddr = format!("127.0.0.1:{panel_port}").parse().expect("addr");
    let bearer = format!("Bearer {}", token_file.token.as_str());

    let (boot_status, _, boot_body) = http_get_or_post(
        panel_addr,
        http::Method::POST,
        "/api/v1/session/bootstrap",
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(boot_status, http::StatusCode::OK);
    let boot_json: serde_json::Value = serde_json::from_slice(&boot_body).expect("bootstrap json");
    let boot_tok = boot_json["token"].as_str().expect("token");

    let (ex_status, ex_hdrs, _) = http_get_or_post(
        panel_addr,
        http::Method::GET,
        &format!("/?t={boot_tok}"),
        &[],
    )
    .await;
    assert_eq!(ex_status, http::StatusCode::FOUND);
    let cookie = ex_hdrs
        .get(http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("Set-Cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();

    let (root_status, root_hdrs, root_body) = http_get_or_post(
        panel_addr,
        http::Method::GET,
        "/",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
    )
    .await;
    assert_eq!(root_status, http::StatusCode::OK);
    assert_eq!(
        root_hdrs
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let html = String::from_utf8_lossy(&root_body);
    assert!(
        html.contains("id=\"root\"") && html.contains("/theme-init.js"),
        "expected embedded Vite index.html, got: {html}"
    );

    let (ti_status, ti_hdrs, _) = http_get_or_post(
        panel_addr,
        http::Method::GET,
        "/theme-init.js",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
    )
    .await;
    assert_eq!(ti_status, http::StatusCode::OK);
    assert_eq!(
        ti_hdrs
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/javascript; charset=utf-8")
    );

    let (fav_status, fav_hdrs, _) = http_get_or_post(
        panel_addr,
        http::Method::GET,
        "/favicon.svg",
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
    )
    .await;
    assert_eq!(fav_status, http::StatusCode::OK);
    assert_eq!(
        fav_hdrs
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/svg+xml")
    );

    // Locate the hashed JS bundle referenced by index.html and verify it serves from memory.
    let js_path = html
        .split("src=\"")
        .skip(1)
        .find_map(|rest| {
            let candidate = rest.split('"').next()?;
            candidate.starts_with("/assets/").then_some(candidate)
        })
        .expect("hashed /assets/*.js reference in index.html");
    let (js_status, js_hdrs, js_body) = http_get_or_post(
        panel_addr,
        http::Method::GET,
        js_path,
        &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
    )
    .await;
    assert_eq!(js_status, http::StatusCode::OK);
    assert_eq!(
        js_hdrs
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/javascript; charset=utf-8")
    );
    assert!(!js_body.is_empty());

    drop(_guard);

    // Second check: --no-ui MUST NOT bind the web panel port or create local.token.
    let headless_dir = temp_data_dir("headless_data");
    let headless_paths = RouterPaths::from_base_dir(&headless_dir);
    let hl_openai = free_loopback_port();
    let hl_panel = free_loopback_port();
    let hl_child = Command::new(bin_path())
        .args([
            "--data-dir",
            headless_dir.to_str().expect("utf8"),
            "serve",
            "--mode",
            "coordinator",
            "--openai-port",
            &hl_openai.to_string(),
            "--web-panel-port",
            &hl_panel.to_string(),
            "--no-mdns",
            "--no-ui",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn headless serve");
    let _hl_guard = ChildGuard(hl_child);

    let mut api_up = false;
    for _ in 0..80 {
        if tokio::net::TcpStream::connect(format!("127.0.0.1:{hl_openai}"))
            .await
            .is_ok()
        {
            api_up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(api_up, "OpenAI API must bind in --no-ui mode");
    assert!(
        tokio::net::TcpStream::connect(format!("127.0.0.1:{hl_panel}"))
            .await
            .is_err(),
        "web panel port must NOT listen when --no-ui is passed"
    );
    assert!(
        !headless_paths.local_token_path().exists(),
        "local.token must NOT be created when --no-ui is passed"
    );

    drop(_hl_guard);
    let _ = fs::remove_dir_all(&data_dir);
    let _ = fs::remove_dir_all(&empty_cwd);
    let _ = fs::remove_dir_all(&headless_dir);
}

#[test]
fn o3_serve_rejects_port_collision_and_invalid_overrides() {
    let data_dir = temp_data_dir("o3_serve_validate");
    let dir_arg = data_dir.to_str().expect("utf8");

    let port_collision = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "serve",
            "--openai-port",
            "4668",
            "--no-mdns",
        ])
        .output()
        .expect("run serve with colliding openai-port");
    assert!(
        !port_collision.status.success(),
        "serve --openai-port 4668 must fail validation"
    );
    let stderr = String::from_utf8_lossy(&port_collision.stderr);
    assert!(
        stderr.contains("must be distinct"),
        "expected distinct port error, got: {stderr}"
    );

    let invalid_pref = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "serve",
            "--preferred-node",
            "INVALID NODE!",
            "--no-mdns",
        ])
        .output()
        .expect("run serve with invalid preferred-node");
    assert!(
        !invalid_pref.status.success(),
        "serve --preferred-node 'INVALID NODE!' must fail validation"
    );
    let stderr_pref = String::from_utf8_lossy(&invalid_pref.stderr);
    assert!(
        stderr_pref.contains("preferred_node_id"),
        "expected preferred_node_id error, got: {stderr_pref}"
    );

    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
fn bench_net_and_status_metrics_cli_guardrails() {
    let data_dir = temp_data_dir("stage4_cli");
    let dir_arg = data_dir.to_str().expect("utf8");

    // 1. `bench-net --help` works cleanly.
    let help_out = Command::new(bin_path())
        .args(["bench-net", "--help"])
        .output()
        .expect("bench-net --help");
    assert!(help_out.status.success());
    let help_text = String::from_utf8_lossy(&help_out.stdout);
    assert!(help_text.contains("--node"));
    assert!(help_text.contains("--json"));

    // 2. `bench-net --json` on empty store returns empty results cleanly.
    let empty_out = Command::new(bin_path())
        .args(["--data-dir", dir_arg, "bench-net", "--json"])
        .output()
        .expect("bench-net --json empty");
    assert!(
        empty_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&empty_out.stderr)
    );
    let empty_json: serde_json::Value =
        serde_json::from_slice(&empty_out.stdout).expect("parse empty bench-net json");
    assert_eq!(
        empty_json["results"]
            .as_array()
            .expect("results array")
            .len(),
        0
    );

    // 3. `bench-net --node unknown --json` fails cleanly.
    let unknown_out = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "bench-net",
            "--node",
            "unknown01",
            "--json",
        ])
        .output()
        .expect("bench-net unknown node");
    assert!(!unknown_out.status.success());

    // 4. Seed one agent and verify `status --metrics --json` exposes only aggregate counters (no secret/hash).
    let create_out = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "agents",
            "create",
            "bench-app",
            "--json",
        ])
        .output()
        .expect("create agent");
    assert!(create_out.status.success());
    let created: serde_json::Value =
        serde_json::from_slice(&create_out.stdout).expect("parse create json");
    let secret = created["api_key"].as_str().expect("api_key");
    let hash = created["agent"]["key_sha256"].as_str().expect("key_sha256");

    let status_out = Command::new(bin_path())
        .args(["--data-dir", dir_arg, "status", "--metrics", "--json"])
        .output()
        .expect("status --metrics --json");
    assert!(
        status_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_text = String::from_utf8_lossy(&status_out.stdout);
    assert!(!status_text.contains(secret));
    assert!(!status_text.contains(hash));

    let status_json: serde_json::Value =
        serde_json::from_str(&status_text).expect("parse status metrics json");
    assert_eq!(status_json["metrics"]["hourly_net_bench_enabled"], false);
    assert_eq!(status_json["metrics"]["net_bench_history_read_only"], false);
    assert_eq!(status_json["metrics"]["agents"][0]["agent_id"], "bench-app");
    assert_eq!(status_json["metrics"]["agents"][0]["requests_total"], 0);

    let _ = fs::remove_dir_all(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r3_peers_revoke_falls_back_to_disk_on_corrupt_or_unauthorized_local_token_and_o2_conflict()
{
    // O2: binary CLI rejects --no-ui combined with --open-panel.
    let conflict_out = Command::new(bin_path())
        .args(["serve", "--no-ui", "--open-panel"])
        .output()
        .expect("run serve --no-ui --open-panel");
    assert!(!conflict_out.status.success());
    let conflict_err = String::from_utf8_lossy(&conflict_out.stderr);
    assert!(
        conflict_err.contains("cannot be used with"),
        "expected clap conflict message, got: {conflict_err}"
    );

    // R3a: corrupt local.token falls back to disk revocation with stderr warning and pure JSON stdout.
    let data_dir = temp_data_dir("r3_revoke_fallback");
    let dir_arg = data_dir.to_str().expect("utf8");
    let paths = RouterPaths::from_base_dir(&data_dir);
    let store = PeerStore::open(paths.paired_peers_path()).expect("open store");
    store
        .upsert_active_peer(PairedPeerV1 {
            node_id: "1111111111111111".to_owned(),
            display_name: "Crash Leftover".to_owned(),
            role: PeerRole::Worker,
            cert_sha256: encode_sha256_hex(&[0x11; 32]),
            last_lan_addr: Some("192.168.1.41:4668".to_owned()),
            status: PeerStatus::Active,
            paired_at_unix_ms: 1_766_800_000_000,
            revoked_at_unix_ms: None,
        })
        .expect("seed peer 1");
    store
        .upsert_active_peer(PairedPeerV1 {
            node_id: "2222222222222222".to_owned(),
            display_name: "Unauth Port".to_owned(),
            role: PeerRole::Worker,
            cert_sha256: encode_sha256_hex(&[0x22; 32]),
            last_lan_addr: Some("192.168.1.42:4668".to_owned()),
            status: PeerStatus::Active,
            paired_at_unix_ms: 1_766_800_000_000,
            revoked_at_unix_ms: None,
        })
        .expect("seed peer 2");

    fs::write(paths.local_token_path(), b"{not-json-at-all").expect("write corrupt local.token");
    let out1 = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "peers",
            "revoke",
            "1111111111111111",
            "--json",
        ])
        .output()
        .expect("peers revoke with corrupt local.token");
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let err1 = String::from_utf8_lossy(&out1.stderr);
    assert!(err1.contains("[warn]"), "expected [warn], got: {err1}");
    let json1: serde_json::Value =
        serde_json::from_slice(&out1.stdout).expect("stdout must remain valid JSON");
    assert_eq!(json1["status"], "revoked");

    // R3b: local.token pointing to a port returning 401 Unauthorized also warns and falls back.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake 401 server");
    let unauth_port = listener.local_addr().expect("local addr").port();
    let fake_srv = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0_u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                )
                .await;
        }
    });
    speedia_router_net::write_local_token_file(
        &paths.local_token_path(),
        unauth_port,
        "stale-dummy-token",
    )
    .expect("write stale local.token");

    let out2 = tokio::task::spawn_blocking({
        let dir_arg = dir_arg.to_owned();
        move || {
            Command::new(bin_path())
                .args([
                    "--data-dir",
                    &dir_arg,
                    "peers",
                    "revoke",
                    "2222222222222222",
                ])
                .output()
                .expect("peers revoke with 401 local API")
        }
    })
    .await
    .expect("join revoke command");
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let err2 = String::from_utf8_lossy(&out2.stderr);
    assert!(err2.contains("[warn]"), "expected [warn], got: {err2}");
    let reloaded = PeerStore::open(paths.paired_peers_path()).expect("reopen store");
    assert_eq!(
        reloaded
            .get_peer("2222222222222222")
            .expect("get peer 2")
            .expect("peer 2 exists")
            .status,
        PeerStatus::Revoked
    );

    fake_srv.abort();
    let _ = fs::remove_dir_all(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage7_headless_worker_no_ui_pause_resume_status_watch_and_doctor() {
    let llama = FakeLlamaServer::spawn(FakeLlamaConfig::default()).await;
    let data_dir = temp_data_dir("s7_headless_worker");
    let dir_arg = data_dir.to_str().expect("utf8");
    let paths = RouterPaths::from_base_dir(&data_dir);

    let child = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "serve",
            "--mode",
            "worker",
            "--no-ui",
            "--bind",
            "0.0.0.0:0",
            "--llama-port",
            &llama.port().to_string(),
            "--no-mdns",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn headless worker");
    let _guard = ChildGuard(child);

    // Wait for runtime_state.json to appear.
    let mut started = false;
    for _ in 0..80 {
        if let Ok(Some(snap)) = speedia_router_core::read_runtime_state(&paths.runtime_state_path())
            && snap.web_panel_port.is_none()
            && snap.lan_addr.is_some()
        {
            started = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(started, "headless worker runtime_state.json must appear");
    assert!(
        !paths.local_token_path().exists(),
        "--mode worker --no-ui must never write local.token"
    );

    // 1. status --json
    let st_out = tokio::task::spawn_blocking({
        let dir_arg = dir_arg.to_owned();
        move || {
            Command::new(bin_path())
                .args(["--data-dir", &dir_arg, "status", "--json"])
                .output()
                .expect("status --json")
        }
    })
    .await
    .expect("join status");
    assert!(
        st_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&st_out.stderr)
    );
    let st_json: serde_json::Value = serde_json::from_slice(&st_out.stdout).expect("status json");
    assert_eq!(st_json["daemon_running"], true);
    assert_eq!(st_json["web_panel_listening"], false);
    assert_eq!(st_json["local_worker_paused"], false);
    assert_eq!(st_json["local_worker_state"], "ready");
    assert!(st_json["lan_listening_addr"].as_str().is_some());

    // 2. pause --json -> status --json
    let pause_out = tokio::task::spawn_blocking({
        let dir_arg = dir_arg.to_owned();
        move || {
            Command::new(bin_path())
                .args(["--data-dir", &dir_arg, "pause", "--json"])
                .output()
                .expect("pause --json")
        }
    })
    .await
    .expect("join pause");
    assert!(
        pause_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pause_out.stderr)
    );
    let pause_json: serde_json::Value =
        serde_json::from_slice(&pause_out.stdout).expect("pause json");
    assert_eq!(pause_json["paused"], true);
    assert_eq!(pause_json["applied_live"], true);
    assert_eq!(pause_json["state"], "paused");

    let st_paused = tokio::task::spawn_blocking({
        let dir_arg = dir_arg.to_owned();
        move || {
            Command::new(bin_path())
                .args(["--data-dir", &dir_arg, "status", "--json"])
                .output()
                .expect("status after pause")
        }
    })
    .await
    .expect("join status paused");
    let st_paused_json: serde_json::Value =
        serde_json::from_slice(&st_paused.stdout).expect("status paused json");
    assert_eq!(st_paused_json["local_worker_paused"], true);
    assert_eq!(st_paused_json["local_worker_state"], "paused");

    // 3. resume --json -> status --json
    let resume_out = tokio::task::spawn_blocking({
        let dir_arg = dir_arg.to_owned();
        move || {
            Command::new(bin_path())
                .args(["--data-dir", &dir_arg, "resume", "--json"])
                .output()
                .expect("resume --json")
        }
    })
    .await
    .expect("join resume");
    assert!(
        resume_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&resume_out.stderr)
    );
    let resume_json: serde_json::Value =
        serde_json::from_slice(&resume_out.stdout).expect("resume json");
    assert_eq!(resume_json["paused"], false);
    assert_eq!(resume_json["applied_live"], true);
    assert_eq!(resume_json["state"], "ready");

    let st_resumed = tokio::task::spawn_blocking({
        let dir_arg = dir_arg.to_owned();
        move || {
            Command::new(bin_path())
                .args(["--data-dir", &dir_arg, "status", "--json"])
                .output()
                .expect("status after resume")
        }
    })
    .await
    .expect("join status resumed");
    let st_resumed_json: serde_json::Value =
        serde_json::from_slice(&st_resumed.stdout).expect("status resumed json");
    assert_eq!(st_resumed_json["local_worker_paused"], false);
    assert_eq!(st_resumed_json["local_worker_state"], "ready");

    // 4. status --watch --interval 1 --count 2 --json emits 2 valid JSON snapshots.
    let watch_out = tokio::task::spawn_blocking({
        let dir_arg = dir_arg.to_owned();
        move || {
            Command::new(bin_path())
                .args([
                    "--data-dir",
                    &dir_arg,
                    "status",
                    "--watch",
                    "--interval",
                    "1",
                    "--count",
                    "2",
                    "--json",
                ])
                .output()
                .expect("status --watch")
        }
    })
    .await
    .expect("join watch");
    assert!(
        watch_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&watch_out.stderr)
    );
    let watch_stdout = String::from_utf8_lossy(&watch_out.stdout);
    let stream = serde_json::Deserializer::from_str(&watch_stdout).into_iter::<serde_json::Value>();
    let snapshots: Vec<serde_json::Value> = stream
        .collect::<Result<Vec<_>, _>>()
        .expect("watch output must contain valid JSON objects");
    assert_eq!(snapshots.len(), 2);

    // 5. doctor --no-mdns --json succeeds.
    let doc_out = tokio::task::spawn_blocking({
        let llama_port = llama.port().to_string();
        move || {
            Command::new(bin_path())
                .args(["doctor", "--llama-port", &llama_port, "--no-mdns", "--json"])
                .output()
                .expect("doctor --json")
        }
    })
    .await
    .expect("join doctor");
    assert!(doc_out.status.success());

    drop(_guard);
    let _ = fs::remove_dir_all(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage7_single_instance_lock_rejects_second_daemon_without_corrupting_state() {
    let data_dir = temp_data_dir("s7_single_instance");
    let dir_arg = data_dir.to_str().expect("utf8");
    let paths = RouterPaths::from_base_dir(&data_dir);

    let cfg = speedia_router_protocol::RouterConfigV1::default();
    speedia_router_core::save_router_config(&paths.router_config_path(), &cfg).expect("save cfg");
    let peer_store = PeerStore::open(paths.paired_peers_path()).expect("open peers");
    peer_store
        .upsert_active_peer(PairedPeerV1 {
            node_id: "3333333333333333".to_owned(),
            display_name: "Keep Intact".to_owned(),
            role: PeerRole::Worker,
            cert_sha256: encode_sha256_hex(&[0x33; 32]),
            last_lan_addr: Some("192.168.1.33:4668".to_owned()),
            status: PeerStatus::Active,
            paired_at_unix_ms: 1_766_800_000_000,
            revoked_at_unix_ms: None,
        })
        .expect("seed peer");

    let cfg_before = fs::read_to_string(paths.router_config_path()).expect("read cfg before");
    let peers_before = fs::read_to_string(paths.paired_peers_path()).expect("read peers before");

    let first = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "serve",
            "--mode",
            "worker",
            "--no-ui",
            "--bind",
            "0.0.0.0:0",
            "--no-mdns",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn first daemon");
    let _guard = ChildGuard(first);

    let mut held = false;
    for _ in 0..80 {
        if speedia_router_core::InstanceLock::is_held(&paths.config_dir) {
            held = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(held, "first daemon must hold InstanceLock");

    let second_worker = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "serve",
            "--mode",
            "worker",
            "--no-ui",
            "--bind",
            "0.0.0.0:0",
            "--no-mdns",
        ])
        .output()
        .expect("run second worker");
    assert!(!second_worker.status.success());
    let err_w = String::from_utf8_lossy(&second_worker.stderr);
    assert!(
        err_w.contains("already running"),
        "expected already running error, got: {err_w}"
    );

    let openai_p = free_loopback_port();
    let panel_p = free_loopback_port();
    let second_coord = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "serve",
            "--mode",
            "coordinator",
            "--openai-port",
            &openai_p.to_string(),
            "--web-panel-port",
            &panel_p.to_string(),
            "--no-mdns",
        ])
        .output()
        .expect("run second coordinator");
    assert!(!second_coord.status.success());
    let err_c = String::from_utf8_lossy(&second_coord.stderr);
    assert!(
        err_c.contains("already running"),
        "expected already running error, got: {err_c}"
    );

    assert_eq!(
        fs::read_to_string(paths.router_config_path()).expect("read cfg after"),
        cfg_before
    );
    assert_eq!(
        fs::read_to_string(paths.paired_peers_path()).expect("read peers after"),
        peers_before
    );

    drop(_guard);
    let _ = fs::remove_dir_all(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stage7a_pause_control_syncs_with_local_api_across_restart() {
    let data_dir = temp_data_dir("s7a_pause_sync");
    let dir_arg = data_dir.to_str().expect("utf8");
    let paths = RouterPaths::from_base_dir(&data_dir);
    let openai_port = free_loopback_port();
    let lan_port = free_loopback_port();
    let panel_port = free_loopback_port();

    let cfg = speedia_router_protocol::RouterConfigV1 {
        mode: speedia_router_protocol::NodeMode::Both,
        openai_api_port: openai_port,
        lan_port,
        web_panel_port: panel_port,
        mdns_enabled: false,
        ..speedia_router_protocol::RouterConfigV1::default()
    };
    speedia_router_core::save_router_config(&paths.router_config_path(), &cfg).expect("save cfg");
    speedia_router_core::write_pause_control(&paths.pause_control_path(), true, 1_766_800_000_000)
        .expect("seed paused control");

    let child = Command::new(bin_path())
        .args([
            "--data-dir",
            dir_arg,
            "serve",
            "--mode",
            "both",
            "--bind",
            &format!("0.0.0.0:{lan_port}"),
            "--no-mdns",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn serve --mode both");
    let _guard = ChildGuard(child);

    let mut token_opt = None;
    for _ in 0..80 {
        if let Ok(Some(tf)) = speedia_router_net::read_local_token_file(&paths.local_token_path()) {
            token_opt = Some(tf);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let token_file = token_opt.expect("local.token must appear");
    let panel_addr: std::net::SocketAddr = format!("127.0.0.1:{panel_port}").parse().expect("addr");
    let bearer = format!("Bearer {}", token_file.token.as_str());

    // Fetch local node_id and verify persisted pause_control.json was applied BEFORE
    // local.token was published, then resume via the Local API (simulating Tray / Web Panel).
    let (st_status, _, status_body) = http_get_or_post(
        panel_addr,
        http::Method::GET,
        "/api/v1/status",
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(st_status, http::StatusCode::OK);
    let status_json: serde_json::Value = serde_json::from_slice(&status_body).expect("status json");
    let node_id = status_json["node_id"].as_str().expect("node_id");

    let (nodes_status, _, nodes_body) = http_get_or_post(
        panel_addr,
        http::Method::GET,
        "/api/v1/nodes",
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(nodes_status, http::StatusCode::OK);
    let nodes_json: serde_json::Value = serde_json::from_slice(&nodes_body).expect("nodes json");
    let local_node = nodes_json["nodes"]
        .as_array()
        .expect("nodes array")
        .iter()
        .find(|n| n["node_id"].as_str() == Some(node_id))
        .expect("local node present");
    assert_eq!(
        local_node["state"].as_str(),
        Some("paused"),
        "persisted pause_control.json must take effect before Local API starts accepting requests"
    );

    let (res_status, _, _) = http_get_or_post(
        panel_addr,
        http::Method::POST,
        &format!("/api/v1/nodes/{node_id}/resume"),
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(res_status, http::StatusCode::OK);

    // Wait for pause_control.json to reflect paused: false automatically.
    let mut synced = false;
    for _ in 0..40 {
        if let Ok(Some(ctrl)) = speedia_router_core::read_pause_control(&paths.pause_control_path())
            && !ctrl.paused
        {
            synced = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        synced,
        "pause_control.json must update to paused=false after Local API resume"
    );

    // Graceful shutdown via native token must keep pause_control.json unpaused.
    let (sd_status, _, _) = http_get_or_post(
        panel_addr,
        http::Method::POST,
        "/api/v1/daemon/shutdown",
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(sd_status, http::StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;

    let final_ctrl = speedia_router_core::read_pause_control(&paths.pause_control_path())
        .expect("read final pause_control")
        .expect("pause_control exists");
    assert!(!final_ctrl.paused);

    drop(_guard);
    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
fn interactive_cli_falls_back_cleanly_without_tty() {
    let bare = Command::new(bin_path())
        .output()
        .expect("run speedia-router with no args in non-tty");
    assert_eq!(
        bare.status.code(),
        Some(2),
        "bare invocation without TTY must exit 2 with help instead of hanging"
    );
    let stderr = String::from_utf8_lossy(&bare.stderr);
    assert!(
        stderr.contains("Usage:") && stderr.contains("menu"),
        "expected standard CLI help mentioning `menu`, got: {stderr}"
    );
    assert!(
        !stderr.contains("\x1b["),
        "non-TTY fallback help must not emit raw ANSI sequences"
    );

    let explicit_menu = Command::new(bin_path())
        .args(["menu", "--lang", "es"])
        .output()
        .expect("run speedia-router menu in non-tty");
    assert!(
        !explicit_menu.status.success(),
        "explicit `menu` without TTY must exit non-zero cleanly"
    );
    let menu_err = String::from_utf8_lossy(&explicit_menu.stderr);
    assert!(
        menu_err.contains("TTY"),
        "expected clear TTY error message, got: {menu_err}"
    );

    let info_with_lang = Command::new(bin_path())
        .args(["--lang", "es", "info", "--json"])
        .output()
        .expect("run speedia-router --lang es info --json");
    assert!(
        info_with_lang.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&info_with_lang.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&info_with_lang.stdout).expect("valid json with --lang");
    assert_eq!(parsed["app_version"], env!("CARGO_PKG_VERSION"));
}
