//! Unified `speedia-router` CLI and daemon entrypoint.
//!
//! Stage 0–1 exposes `--version`, `info`, `pair listen`, `pair join`, `peers list`,
//! and `peers revoke` with strict private-LAN enforcement and fail-closed peer storage.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use speedia_router_core::{DesktopReadOnlyPaths, PeerStore, RouterPaths, now_unix_ms};
use speedia_router_net::{
    LanPolicy, NetError, NodeIdentity, PAIRING_WINDOW_TTL_SECS, PairingConfig, PairingServer,
    REQUIRED_TLS_VERSION, SasPromptContext, SystemClock, TLS_CRYPTO_PROVIDER_NAME,
    is_private_lan_ip, pair_join_cli_token, pair_join_manual,
};
use speedia_router_protocol::{
    DEFAULT_LAN_PORT, DEFAULT_OPENAI_API_PORT, DEFAULT_WEB_PANEL_PORT, MAX_DISPLAY_NAME_LEN,
    NETWORK_VERSION, PeerRole, PeerStatus, strip_control_chars, validate_display_name,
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

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliRole {
    Worker,
    Coordinator,
}

impl From<CliRole> for PeerRole {
    fn from(value: CliRole) -> Self {
        match value {
            CliRole::Worker => Self::Worker,
            CliRole::Coordinator => Self::Coordinator,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "speedia-router",
    about = "SpeedIA Router — Private LAN AI Router & Multi-Node Orchestrator",
    long_about = None
)]
struct Cli {
    /// Override the data directory (uses standard per-user or portable.flag layout when omitted).
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,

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
    /// Pair LAN nodes securely over TLS 1.3 (manual code + SAS or 1-line CLI token).
    Pair {
        #[command(subcommand)]
        command: PairCommands,
    },
    /// Manage paired LAN peers and per-node revocation.
    Peers {
        #[command(subcommand)]
        command: PeersCommands,
    },
}

#[derive(Debug, Subcommand)]
enum PairCommands {
    /// Open an ephemeral 120-second pairing window and print both manual code and 1-line CLI token.
    Listen {
        /// Local LAN bind address (`0.0.0.0:4668` or a specific private LAN `IP:PORT`).
        #[arg(long, value_name = "IP:PORT")]
        bind: Option<SocketAddr>,

        /// Private LAN `IP:PORT` embedded in the 1-line CLI token (auto-detected when omitted).
        #[arg(long, value_name = "IP:PORT")]
        advertise: Option<SocketAddr>,

        /// Display name for this node when generating a first-boot identity.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,

        /// Role advertised by this listening node during pairing.
        #[arg(long, value_enum, default_value_t = CliRole::Worker)]
        role: CliRole,
    },
    /// Join a listening LAN node via `<IP:PORT>` (manual code + SAS) or `--token <TOKEN>`.
    Join {
        /// Private LAN `IP:PORT` of the listening node (Flow A: manual code + SAS confirmation).
        #[arg(
            value_name = "IP:PORT",
            conflicts_with = "token",
            required_unless_present = "token"
        )]
        target: Option<String>,

        /// Single-use 1-line CLI pairing token `spdr-pair-v1:...` (Flow B: pinned fingerprint).
        #[arg(
            long,
            value_name = "TOKEN",
            conflicts_with = "target",
            required_unless_present = "target"
        )]
        token: Option<String>,

        /// Display name for this node when generating a first-boot identity.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,

        /// Role advertised by this joining node during pairing.
        #[arg(long, value_enum, default_value_t = CliRole::Coordinator)]
        role: CliRole,
    },
}

#[derive(Debug, Subcommand)]
enum PeersCommands {
    /// List all paired LAN peers from `paired_peers.json` (fail-closed if corrupt).
    List {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Immediately revoke a paired peer by `node_id`.
    Revoke {
        /// Target peer `node_id` to revoke.
        node_id: String,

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

fn resolve_paths(data_dir: Option<&PathBuf>) -> Result<RouterPaths, String> {
    match data_dir {
        Some(dir) => Ok(RouterPaths::from_base_dir(dir)),
        None => RouterPaths::resolve().map_err(|err| err.to_string()),
    }
}

fn default_node_display_name(fallback: &str) -> String {
    let raw = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| fallback.to_owned());
    let cleaned: String = strip_control_chars(&raw)
        .trim()
        .chars()
        .take(MAX_DISPLAY_NAME_LEN)
        .collect();
    if validate_display_name("display_name", &cleaned).is_ok() {
        cleaned
    } else {
        fallback.to_owned()
    }
}

/// Detects a local private LAN IPv4 address using only RFC 1918 route probes (zero internet
/// addresses, zero packets sent on the wire).
fn detect_private_lan_ip() -> Option<IpAddr> {
    for probe in ["10.255.255.254:1", "192.168.0.1:1", "172.16.0.1:1"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
            && sock.connect(probe).is_ok()
            && let Ok(local) = sock.local_addr()
            && is_private_lan_ip(local.ip())
        {
            return Some(local.ip());
        }
    }
    None
}

fn run_info(paths: &RouterPaths, as_json: bool) -> Result<(), String> {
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

fn run_peers_list(paths: &RouterPaths, as_json: bool) -> Result<(), String> {
    let store = PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?;
    let peers = store.list_peers().map_err(|err| err.to_string())?;

    if as_json {
        let out = serde_json::to_string_pretty(&peers)
            .map_err(|err| format!("failed to serialize peers: {err}"))?;
        println!("{out}");
        return Ok(());
    }

    if peers.is_empty() {
        println!("No paired LAN peers.");
        return Ok(());
    }

    println!(
        "{:<18} {:<20} {:<12} {:<9} {:<22} SHA-256",
        "NODE ID", "NAME", "ROLE", "STATUS", "LAST LAN ADDR"
    );
    for peer in peers {
        let status = match peer.status {
            PeerStatus::Active => "active",
            PeerStatus::Paused => "paused",
            PeerStatus::Revoked => "revoked",
        };
        let role = match peer.role {
            PeerRole::Worker => "worker",
            PeerRole::Coordinator => "coordinator",
            PeerRole::Observer => "observer",
            PeerRole::Controller => "controller",
        };
        let addr = peer.last_lan_addr.as_deref().unwrap_or("-");
        let fp_short = &peer.cert_sha256[..16];
        println!(
            "{:<18} {:<20} {:<12} {:<9} {:<22} {}...",
            peer.node_id, peer.display_name, role, status, addr, fp_short
        );
    }
    Ok(())
}

fn run_peers_revoke(paths: &RouterPaths, node_id: &str, as_json: bool) -> Result<(), String> {
    let store = PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?;
    let updated = store
        .revoke_peer(node_id, now_unix_ms())
        .map_err(|err| err.to_string())?;

    if as_json {
        let out = serde_json::to_string_pretty(&updated)
            .map_err(|err| format!("failed to serialize revoked peer: {err}"))?;
        println!("{out}");
    } else {
        println!(
            "Revoked peer '{}' ({}). Future LAN connections from this node will be rejected.",
            updated.node_id, updated.display_name
        );
    }
    Ok(())
}

fn prompt_line_blocking(prompt: &str) -> io::Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line)
}

async fn confirm_sas_interactive(ctx: SasPromptContext) -> bool {
    tokio::task::spawn_blocking(move || {
        println!();
        println!("Incoming pairing peer:");
        println!("  Name    : {}", ctx.peer_display_name);
        println!("  Node ID : {}", ctx.peer_node_id);
        println!("  Address : {}", ctx.peer_addr);
        println!("  SAS code: {}", ctx.sas_code);
        match prompt_line_blocking("Confirm this SAS code matches the other PC? [y/N]: ") {
            Ok(answer) => matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
            Err(_) => false,
        }
    })
    .await
    .unwrap_or(false)
}

fn build_async_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))
}

fn run_pair_listen(
    paths: &RouterPaths,
    bind: Option<SocketAddr>,
    advertise: Option<SocketAddr>,
    name: Option<String>,
    role: PeerRole,
) -> Result<(), String> {
    let display_name = name.unwrap_or_else(|| default_node_display_name("SpeedIA Worker"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);

    let bind_addr = bind.unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], DEFAULT_LAN_PORT)));
    let policy = LanPolicy::strict_private_lan();
    policy
        .validate_bind_addr(bind_addr)
        .map_err(|err| err.to_string())?;

    let rt = build_async_runtime()?;
    rt.block_on(async move {
        let clock = Arc::new(SystemClock);
        let config = PairingConfig {
            lan_policy: policy,
            ..PairingConfig::default()
        };
        let server = PairingServer::bind(bind_addr, identity.clone(), peers, role, clock, config)
            .await
            .map_err(|err| err.to_string())?;

        let bound_port = server.local_addr().port();
        let advertise_addr = match advertise {
            Some(addr) => addr,
            None if is_private_lan_ip(bind_addr.ip()) => SocketAddr::new(bind_addr.ip(), bound_port),
            None => match detect_private_lan_ip() {
                Some(lan_ip) => SocketAddr::new(lan_ip, bound_port),
                None => {
                    return Err(
                        "could not auto-detect a private LAN IPv4 address; re-run with --advertise <PRIVATE_LAN_IP:PORT>"
                            .to_owned(),
                    );
                }
            },
        };

        let opened = server
            .open_window(advertise_addr)
            .map_err(|err| err.to_string())?;

        println!("SpeedIA Router pairing window open ({PAIRING_WINDOW_TTL_SECS}s, max 5 attempts)");
        println!("Node ID          : {}", identity.node_id());
        println!("Listening on     : {}", server.local_addr());
        println!("LAN address      : {}", opened.advertise_addr);
        println!("Manual code      : {}", opened.manual_code.expose_formatted());
        println!("1-line CLI token : {}", opened.cli_token.expose_token_str());
        println!("Waiting for peer on private LAN... (Ctrl+C to cancel)");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(PAIRING_WINDOW_TTL_SECS);
        loop {
            if !server.is_window_open() {
                return Err("pairing window closed (expired or locked out)".to_owned());
            }

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err("pairing window expired after 120 seconds".to_owned());
            }

            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    return Err("pairing cancelled by user".to_owned());
                }
                _ = tokio::time::sleep(remaining) => {
                    return Err("pairing window expired after 120 seconds".to_owned());
                }
                res = server.accept_one_attempt(confirm_sas_interactive) => {
                    match res {
                        Ok(outcome) => {
                            println!(
                                "Paired successfully with '{}' (node_id: {}, flow: {:?}).",
                                outcome.peer.display_name, outcome.peer.node_id, outcome.flow
                            );
                            return Ok(());
                        }
                        Err(NetError::PairingLockedOut { remaining_secs }) => {
                            return Err(format!(
                                "pairing locked out after 5 failed attempts ({remaining_secs}s)"
                            ));
                        }
                        Err(NetError::PairingWindowExpired) => {
                            return Err("pairing window expired after 120 seconds".to_owned());
                        }
                        Err(err) => {
                            eprintln!("Pairing attempt rejected: {err}");
                        }
                    }
                }
            }
        }
    })
}

fn run_pair_join(
    paths: &RouterPaths,
    target: Option<String>,
    token: Option<String>,
    name: Option<String>,
    role: PeerRole,
) -> Result<(), String> {
    let display_name = name.unwrap_or_else(|| default_node_display_name("SpeedIA Coordinator"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);

    let policy = LanPolicy::strict_private_lan();
    let config = PairingConfig {
        lan_policy: policy,
        ..PairingConfig::default()
    };
    let clock = Arc::new(SystemClock);
    let rt = build_async_runtime()?;

    if let Some(token_str) = token {
        return rt.block_on(async move {
            let outcome = pair_join_cli_token(&token_str, identity, peers, role, clock, config)
                .await
                .map_err(|err| err.to_string())?;
            println!(
                "Paired successfully via CLI token with '{}' (node_id: {}).",
                outcome.peer.display_name, outcome.peer.node_id
            );
            Ok(())
        });
    }

    let raw_target = target.ok_or_else(|| "missing <IP:PORT> or --token <TOKEN>".to_owned())?;
    let target_addr: SocketAddr = raw_target
        .parse()
        .map_err(|_| format!("invalid <IP:PORT> address '{raw_target}'"))?;
    policy
        .validate_connect_addr(target_addr)
        .map_err(|err| err.to_string())?;

    let manual_code = prompt_line_blocking("Enter 8-character pairing code (XXXX-XXXX): ")
        .map_err(|err| format!("failed to read pairing code from stdin: {err}"))?;

    rt.block_on(async move {
        let outcome = pair_join_manual(
            target_addr,
            &manual_code,
            identity,
            peers,
            role,
            clock,
            config,
            confirm_sas_interactive,
        )
        .await
        .map_err(|err| err.to_string())?;
        println!(
            "Paired successfully with '{}' (node_id: {}).",
            outcome.peer.display_name, outcome.peer.node_id
        );
        Ok(())
    })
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

    let paths = match resolve_paths(cli.data_dir.as_ref()) {
        Ok(p) => p,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::FAILURE;
        }
    };

    let result = match cli.command {
        Commands::Info { json } => run_info(&paths, json),
        Commands::Pair { command } => match command {
            PairCommands::Listen {
                bind,
                advertise,
                name,
                role,
            } => run_pair_listen(&paths, bind, advertise, name, role.into()),
            PairCommands::Join {
                target,
                token,
                name,
                role,
            } => run_pair_join(&paths, target, token, name, role.into()),
        },
        Commands::Peers { command } => match command {
            PeersCommands::List { json } => run_peers_list(&paths, json),
            PeersCommands::Revoke { node_id, json } => run_peers_revoke(&paths, &node_id, json),
        },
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

    #[test]
    fn cli_parses_all_stage_1_subcommands() {
        let parsed =
            Cli::try_parse_from(["speedia-router", "pair", "listen"]).expect("parse pair listen");
        assert!(matches!(
            parsed.command,
            Commands::Pair {
                command: PairCommands::Listen { .. }
            }
        ));

        let parsed = Cli::try_parse_from(["speedia-router", "pair", "join", "192.168.1.25:4668"])
            .expect("parse pair join <ip:port>");
        assert!(matches!(
            parsed.command,
            Commands::Pair {
                command: PairCommands::Join {
                    target: Some(_),
                    token: None,
                    ..
                }
            }
        ));

        let parsed = Cli::try_parse_from([
            "speedia-router",
            "pair",
            "join",
            "--token",
            "spdr-pair-v1:abc",
        ])
        .expect("parse pair join --token");
        assert!(matches!(
            parsed.command,
            Commands::Pair {
                command: PairCommands::Join {
                    target: None,
                    token: Some(_),
                    ..
                }
            }
        ));

        let parsed =
            Cli::try_parse_from(["speedia-router", "peers", "list"]).expect("parse peers list");
        assert!(matches!(
            parsed.command,
            Commands::Peers {
                command: PeersCommands::List { .. }
            }
        ));

        let parsed = Cli::try_parse_from(["speedia-router", "peers", "revoke", "abcd1234ef567890"])
            .expect("parse peers revoke");
        assert!(matches!(
            parsed.command,
            Commands::Peers {
                command: PeersCommands::Revoke { .. }
            }
        ));
    }
}
