//! Unified `speedia-router` CLI and daemon entrypoint.
//!
//! Stage 0 exposes `info` and `--version` reporting both the application crate version
//! and the independent wire protocol `NETWORK_VERSION`.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::process::ExitCode;
use std::sync::OnceLock;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use serde::Serialize;
use speedia_router_core::{DesktopReadOnlyPaths, RouterPaths};
use speedia_router_net::{REQUIRED_TLS_VERSION, TLS_CRYPTO_PROVIDER_NAME};
use speedia_router_protocol::{
    DEFAULT_LAN_PORT, DEFAULT_OPENAI_API_PORT, DEFAULT_WEB_PANEL_PORT, NETWORK_VERSION,
};

/// Application crate version from `Cargo.toml`.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

static VERSION_BANNER: OnceLock<String> = OnceLock::new();

/// Formats the combined application and network protocol version string for `--version`.
pub fn formatted_version() -> String {
    format!("{APP_VERSION} (network protocol {NETWORK_VERSION})")
}

fn version_banner() -> &'static str {
    VERSION_BANNER.get_or_init(formatted_version).as_str()
}

#[derive(Debug, Parser)]
#[command(
    name = "speedia-router",
    about = "SpeedIA Router — Private LAN AI Router & Multi-Node Orchestrator",
    long_about = None
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show application version, wire protocol version, TLS provider, and resolved data paths.
    Info {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Serialize)]
struct InfoReport {
    app_name: &'static str,
    app_version: &'static str,
    network_version: &'static str,
    tls_version: &'static str,
    tls_crypto_provider: &'static str,
    default_openai_api_port: u16,
    default_lan_port: u16,
    default_web_panel_port: u16,
    portable_mode: bool,
    config_dir: String,
    cache_dir: String,
    logs_dir: String,
    speedia_desktop_detected: bool,
}

fn run_info(as_json: bool) -> Result<(), String> {
    let paths = RouterPaths::resolve().map_err(|err| err.to_string())?;
    let desktop_detected = DesktopReadOnlyPaths::detect().is_some();

    let report = InfoReport {
        app_name: "SpeedIA Router",
        app_version: APP_VERSION,
        network_version: NETWORK_VERSION,
        tls_version: REQUIRED_TLS_VERSION,
        tls_crypto_provider: TLS_CRYPTO_PROVIDER_NAME,
        default_openai_api_port: DEFAULT_OPENAI_API_PORT,
        default_lan_port: DEFAULT_LAN_PORT,
        default_web_panel_port: DEFAULT_WEB_PANEL_PORT,
        portable_mode: paths.portable,
        config_dir: paths.config_dir.display().to_string(),
        cache_dir: paths.cache_dir.display().to_string(),
        logs_dir: paths.logs_dir.display().to_string(),
        speedia_desktop_detected: desktop_detected,
    };

    if as_json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|err| format!("failed to serialize info report: {err}"))?;
        println!("{out}");
    } else {
        println!("SpeedIA Router {}", report.app_version);
        println!("Network protocol : {}", report.network_version);
        println!(
            "LAN TLS          : {} ({})",
            report.tls_version, report.tls_crypto_provider
        );
        println!(
            "Default ports    : OpenAI 127.0.0.1:{} | LAN :{} | Web Panel 127.0.0.1:{}",
            report.default_openai_api_port, report.default_lan_port, report.default_web_panel_port
        );
        println!(
            "Storage mode     : {}",
            if report.portable_mode {
                "portable"
            } else {
                "standard"
            }
        );
        println!("Config dir       : {}", report.config_dir);
        println!("Cache dir        : {}", report.cache_dir);
        println!("Logs dir         : {}", report.logs_dir);
        println!(
            "SpeedIA-Desktop  : {}",
            if report.speedia_desktop_detected {
                "detected (read-only)"
            } else {
                "not detected"
            }
        );
    }

    Ok(())
}

fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let matches = Cli::command().version(version_banner()).get_matches();
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };

    let result = match cli.command {
        Commands::Info { json } => run_info(json),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_banner_includes_app_and_network_versions() {
        let banner = formatted_version();
        assert!(banner.contains(APP_VERSION));
        assert!(banner.contains(NETWORK_VERSION));
    }
}
