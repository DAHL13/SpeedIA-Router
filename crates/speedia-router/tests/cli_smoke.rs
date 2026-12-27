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

    let _ = fs::remove_dir_all(&data_dir);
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
