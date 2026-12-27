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
