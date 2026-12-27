//! CLI smoke tests verifying `--version` and `info` outputs.

use std::process::Command;

use speedia_router_protocol::NETWORK_VERSION;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_speedia-router")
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
