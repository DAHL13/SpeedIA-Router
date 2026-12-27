//! Unified `speedia-router` CLI and daemon entrypoint.
//!
//! Stage 0–3 exposes `--version`, `info`, `pair listen`, `pair join`, `peers list`,
//! `peers revoke`, `doctor`, `discover`, `worker`, `serve`, `agents`, and `status` with strict
//! private-LAN enforcement, loopback-only local engine connectors and OpenAI API, virtual-adapter
//! filtering, and fail-closed peer/agent storage.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use speedia_router_core::{
    AgentStore, DesktopReadOnlyPaths, PeerStore, RouterPaths, load_router_config, now_unix_ms,
};
use speedia_router_net::{
    CheckStatus, Coordinator, CoordinatorConfig, DoctorOptions, LanPolicy, MdnsAnnouncer,
    MdnsConfig, MtlsConfig, MtlsServer, NetError, NodeIdentity, OpenAiApiServer,
    OpenAiServerConfig, PAIRING_WINDOW_TTL_SECS, PairingConfig, PairingServer,
    REQUIRED_TLS_VERSION, SasPromptContext, SystemClock, TLS_CRYPTO_PROVIDER_NAME, WorkerAgent,
    WorkerConfig, browse_lan_nodes, is_private_lan_ip, pair_join_cli_token, pair_join_manual,
    run_doctor, select_system_lan_interfaces,
};
use speedia_router_protocol::{
    AgentStatus, ApiAgentV1, DEFAULT_LAN_PORT, DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT,
    DEFAULT_OPENAI_API_PORT, DEFAULT_WEB_PANEL_PORT, EngineKind, MAX_DISPLAY_NAME_LEN,
    NETWORK_VERSION, NodeMode, NodeRuntimeState, PeerRole, PeerStatus, RoutingPreset,
    strip_control_chars, validate_display_name,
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

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliMode {
    Coordinator,
    Worker,
    Both,
}

impl From<CliMode> for NodeMode {
    fn from(value: CliMode) -> Self {
        match value {
            CliMode::Coordinator => Self::Coordinator,
            CliMode::Worker => Self::Worker,
            CliMode::Both => Self::Both,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPreset {
    Balanced,
    Fastest,
    PreferredNode,
}

impl From<CliPreset> for RoutingPreset {
    fn from(value: CliPreset) -> Self {
        match value {
            CliPreset::Balanced => Self::Balanced,
            CliPreset::Fastest => Self::Fastest,
            CliPreset::PreferredNode => Self::PreferredNode,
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
    /// Diagnose local loopback engines, physical LAN interfaces, and optional peer reachability.
    Doctor {
        /// Optional private-LAN `IP:PORT` peer to test TCP reachability and firewall status.
        #[arg(long, value_name = "IP:PORT")]
        peer: Option<String>,

        /// Override the loopback `llama-server` port (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        llama_port: Option<u16>,

        /// Override the loopback `ollama serve` port (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        ollama_port: Option<u16>,

        /// Preferred LAN interface name or private IP (overrides automatic virtual-adapter filter).
        #[arg(long, value_name = "NAME")]
        interface: Option<String>,

        /// Report mDNS as disabled (manual `IP:PORT` mode).
        #[arg(long)]
        no_mdns: bool,

        /// Optional read-only `SpeedIA-Desktop` configuration directory override.
        #[arg(long, value_name = "DIR")]
        desktop_dir: Option<PathBuf>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Discover SpeedIA Router nodes on the private LAN via optional mDNS (presence only).
    Discover {
        /// Scan duration in seconds.
        #[arg(long, default_value_t = 2, value_name = "SECS")]
        timeout: u64,

        /// Preferred LAN interface name or private IP (overrides automatic virtual-adapter filter).
        #[arg(long, value_name = "NAME")]
        interface: Option<String>,

        /// Disable mDNS discovery (returns immediately; use manual `IP:PORT` pairing instead).
        #[arg(long)]
        no_mdns: bool,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run the headless passive Worker agent bridging mTLS to local loopback inference engines.
    Worker {
        /// Local LAN bind address (`0.0.0.0:4668` or a specific private LAN `IP:PORT`).
        #[arg(long, value_name = "IP:PORT")]
        bind: Option<SocketAddr>,

        /// Display name for this node when generating a first-boot identity.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,

        /// Explicit loopback `llama-server` port (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        llama_port: Option<u16>,

        /// Explicit loopback `ollama serve` port (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        ollama_port: Option<u16>,

        /// Preferred LAN interface name or private IP (overrides automatic virtual-adapter filter).
        #[arg(long, value_name = "NAME")]
        interface: Option<String>,

        /// Disable mDNS presence announcement (manual `IP:PORT` mode).
        #[arg(long)]
        no_mdns: bool,

        /// Optional read-only `SpeedIA-Desktop` configuration directory override.
        #[arg(long, value_name = "DIR")]
        desktop_dir: Option<PathBuf>,
    },
    /// Run the SpeedIA Router daemon in `coordinator`, `worker`, or `both` mode.
    Serve {
        /// Operating mode (defaults to `router_config.json`, normally `both`).
        #[arg(long, value_enum, default_value_t = CliMode::Both)]
        mode: CliMode,

        /// Loopback port for the OpenAI-compatible API (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        openai_port: Option<u16>,

        /// Local LAN bind address for mTLS (`0.0.0.0:4668` or a private LAN `IP:PORT`).
        #[arg(long, value_name = "IP:PORT")]
        bind: Option<SocketAddr>,

        /// Display name for this node when generating a first-boot identity.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,

        /// Routing preset override (`balanced`, `fastest`, or `preferred-node`).
        #[arg(long, value_enum)]
        preset: Option<CliPreset>,

        /// Preferred peer node ID when using `--preset preferred-node`.
        #[arg(long, value_name = "NODE_ID")]
        preferred_node: Option<String>,

        /// Disable mandatory `spdr-*` API key enforcement for local quick testing.
        #[arg(long)]
        allow_no_agent_key: bool,

        /// Explicit loopback `llama-server` port (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        llama_port: Option<u16>,

        /// Explicit loopback `ollama serve` port (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        ollama_port: Option<u16>,

        /// Preferred LAN interface name or private IP (overrides automatic virtual-adapter filter).
        #[arg(long, value_name = "NAME")]
        interface: Option<String>,

        /// Disable mDNS presence announcement (manual `IP:PORT` mode).
        #[arg(long)]
        no_mdns: bool,

        /// Optional read-only `SpeedIA-Desktop` configuration directory override.
        #[arg(long, value_name = "DIR")]
        desktop_dir: Option<PathBuf>,

        /// Run headless without launching a local web panel UI.
        #[arg(long)]
        no_ui: bool,
    },
    /// Manage local OpenAI-compatible API agent keys (`api_agents.json`, fail-closed).
    Agents {
        #[command(subcommand)]
        command: AgentsCommands,
    },
    /// Inspect local configuration, trust stores, loopback engines, and API listener status.
    Status {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum AgentsCommands {
    /// Create a new local agent API key (plaintext secret is printed exactly once).
    Create {
        /// Lowercase slug identifier (e.g. `opencode`, `continue`, `cline`).
        id: String,

        /// Optional human-readable display label (defaults to `id`).
        #[arg(long, value_name = "LABEL")]
        label: Option<String>,

        /// Optional model ID pinned for every request sent by this agent.
        #[arg(long, value_name = "MODEL")]
        pinned_model: Option<String>,

        /// Optional maximum `max_tokens` ceiling enforced on requests from this agent.
        #[arg(long, value_name = "N")]
        max_tokens: Option<u32>,

        /// Output machine-readable JSON (includes `api_key` once).
        #[arg(long)]
        json: bool,
    },
    /// List all local agent API key records (hashes/prefixes only, never plaintext secrets).
    List {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rename an agent's display label.
    Rename {
        /// Target agent slug ID.
        id: String,

        /// New human-readable display label.
        new_label: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Immediately revoke an agent API key.
    Revoke {
        /// Target agent slug ID.
        id: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Permanently delete an agent API key record.
    Delete {
        /// Target agent slug ID.
        id: String,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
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

        /// Preferred LAN interface name or private IP (overrides automatic virtual-adapter filter).
        #[arg(long, value_name = "NAME")]
        interface: Option<String>,

        /// Disable mDNS presence announcement while waiting for pairing.
        #[arg(long)]
        no_mdns: bool,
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

#[derive(Debug, Serialize)]
struct DiscoverReport {
    mdns_enabled: bool,
    nodes: Vec<speedia_router_net::DiscoveredLanNode>,
    note: &'static str,
}

#[derive(Debug, Serialize)]
struct CreatedAgentOutput {
    agent: ApiAgentV1,
    api_key: String,
    warning: &'static str,
}

#[derive(Debug, Serialize)]
struct StatusReport {
    app_version: &'static str,
    network_version: &'static str,
    mode: NodeMode,
    preset: RoutingPreset,
    openai_api_addr: String,
    openai_api_listening: bool,
    require_agent_key: bool,
    peers_fail_closed: bool,
    paired_peers_total: usize,
    paired_peers_active: usize,
    agents_fail_closed: bool,
    agents_total: usize,
    agents_active: usize,
    warnings: Vec<String>,
    engines: Vec<speedia_router_net::EngineCheckReport>,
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

fn build_multi_thread_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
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
    interface: Option<String>,
    no_mdns: bool,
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
            None => {
                let selection = select_system_lan_interfaces(interface.as_deref())
                    .map_err(|err| err.to_string())?;
                match selection.primary_ip() {
                    Some(lan_ip) => SocketAddr::new(lan_ip, bound_port),
                    None => {
                        return Err(
                            "could not auto-detect an eligible physical private-LAN IP address; re-run with --advertise <PRIVATE_LAN_IP:PORT> or --interface <NAME>"
                                .to_owned(),
                        );
                    }
                }
            }
        };

        let _mdns = if !no_mdns {
            let mdns_cfg = MdnsConfig {
                enabled: true,
                preferred_interface: interface.clone(),
                lan_policy: policy,
            };
            let explicit_ip = [advertise_addr.ip()];
            match MdnsAnnouncer::start(
                &mdns_cfg,
                identity.node_id(),
                identity.display_name(),
                role,
                bound_port,
                Some(&explicit_ip),
            ) {
                Ok(announcer) => Some(announcer),
                Err(err) => {
                    tracing::warn!(error = %err, "mDNS announcement unavailable; continuing with manual pairing");
                    None
                }
            }
        } else {
            None
        };

        let opened = server
            .open_window(advertise_addr)
            .map_err(|err| err.to_string())?;

        println!("SpeedIA Router pairing window open ({PAIRING_WINDOW_TTL_SECS}s, max 5 attempts)");
        println!("Node ID          : {}", identity.node_id());
        println!("Listening on     : {}", server.local_addr());
        println!("LAN address      : {}", opened.advertise_addr);
        println!(
            "mDNS discovery   : {}",
            if no_mdns {
                "disabled (--no-mdns)"
            } else {
                "enabled (presence only)"
            }
        );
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
                        Err(NetError::PairingSasRejected) => {
                            return Err(
                                "pairing aborted because SAS verification was rejected; window closed"
                                    .to_owned(),
                            );
                        }
                        Err(NetError::PairingWindowClosed) => {
                            return Err("pairing window closed".to_owned());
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

struct DoctorCliArgs {
    peer: Option<String>,
    llama_port: Option<u16>,
    ollama_port: Option<u16>,
    interface: Option<String>,
    no_mdns: bool,
    desktop_dir: Option<PathBuf>,
    json: bool,
}

fn run_doctor_cmd(args: DoctorCliArgs) -> Result<(), String> {
    let policy = LanPolicy::strict_private_lan();
    let peer_addr = match args.peer {
        Some(raw) => {
            let parsed: SocketAddr = raw
                .parse()
                .map_err(|_| format!("invalid peer <IP:PORT> address '{raw}'"))?;
            policy
                .validate_connect_addr(parsed)
                .map_err(|err| err.to_string())?;
            Some(parsed)
        }
        None => None,
    };

    let options = DoctorOptions {
        llama_server_port_override: args.llama_port,
        ollama_port_override: args.ollama_port,
        preferred_interface: args.interface,
        mdns_enabled: !args.no_mdns,
        read_desktop_metadata: true,
        desktop_config_dir_override: args.desktop_dir,
        peer: peer_addr,
        lan_policy: policy,
        probe_timeout: Duration::from_secs(2),
    };

    let rt = build_async_runtime()?;
    let report = rt
        .block_on(run_doctor(options))
        .map_err(|err| err.to_string())?;

    if args.json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|err| format!("failed to serialize doctor report: {err}"))?;
        println!("{out}");
        return Ok(());
    }

    println!(
        "SpeedIA Router Doctor (network protocol {})",
        report.network_version
    );
    println!(
        "mDNS             : {}",
        if report.mdns_enabled {
            "enabled (presence only)"
        } else {
            "disabled (--no-mdns)"
        }
    );
    println!(
        "SpeedIA-Desktop  : {}",
        if report.desktop_detected {
            if report.desktop_hw_profile_loaded {
                "detected (read-only, hw_profile loaded)"
            } else {
                "detected (read-only)"
            }
        } else {
            "not detected"
        }
    );
    for warning in &report.desktop_warnings {
        println!("  [warn] {warning}");
    }

    println!("\nLocal loopback engines (strictly 127.0.0.1):");
    for eng in &report.engines {
        let kind = match eng.engine {
            EngineKind::LlamaCpp => "llama-server",
            EngineKind::Ollama => "ollama serve",
        };
        let state = match eng.state {
            NodeRuntimeState::Ready => "ready",
            NodeRuntimeState::Loading => "loading",
            NodeRuntimeState::Paused => "paused",
            NodeRuntimeState::Degraded => "degraded",
            NodeRuntimeState::Offline => "offline",
        };
        let status = match eng.status {
            CheckStatus::Ok => "OK",
            CheckStatus::Warning => "WARN",
            CheckStatus::Error => "ERR",
            CheckStatus::Skipped => "SKIP",
        };
        println!(
            "  [{status:<4}] {kind:<12} 127.0.0.1:{:<5} ({}) — {} ({} model(s))",
            eng.port, eng.port_source, state, eng.models_count
        );
    }

    println!("\nLAN interfaces:");
    if report.lan_interfaces.selected.is_empty() {
        println!("  (none selected)");
    } else {
        for iface in &report.lan_interfaces.selected {
            let route_tag = if iface.is_default_route {
                " [default-route]"
            } else {
                ""
            };
            let pref_tag = if iface.is_preferred {
                " [preferred]"
            } else {
                ""
            };
            println!(
                "  [USE ] {} — {}{route_tag}{pref_tag}",
                iface.name, iface.ip
            );
        }
    }
    for iface in &report.lan_interfaces.excluded {
        if let Some(reason) = iface.exclusion_reason {
            println!("  [SKIP] {} — {} ({reason:?})", iface.name, iface.ip);
        }
    }

    if let Some(peer) = &report.peer_check {
        println!("\nPeer reachability:");
        println!(
            "  [{}] {} — {}",
            if peer.reachable { "OK  " } else { "FAIL" },
            peer.target,
            peer.detail
        );
        if let Some(hint) = &peer.firewall_hint {
            println!("  Hint: {hint}");
        }
    }

    if !report.recommendations.is_empty() {
        println!("\nRecommendations:");
        for rec in &report.recommendations {
            println!("  - {rec}");
        }
    }

    Ok(())
}

fn run_discover(
    timeout_secs: u64,
    interface: Option<String>,
    no_mdns: bool,
    as_json: bool,
) -> Result<(), String> {
    let config = MdnsConfig {
        enabled: !no_mdns,
        preferred_interface: interface,
        lan_policy: LanPolicy::strict_private_lan(),
    };
    let duration = Duration::from_secs(timeout_secs.clamp(1, 30));

    let rt = build_async_runtime()?;
    let nodes = rt
        .block_on(browse_lan_nodes(&config, duration))
        .map_err(|err| err.to_string())?;

    let report = DiscoverReport {
        mdns_enabled: config.enabled,
        nodes,
        note: if config.enabled {
            "mDNS shows presence only; explicit pairing is required before trusting any node."
        } else {
            "mDNS discovery is disabled (--no-mdns). Connect manually with IP:PORT."
        },
    };

    if as_json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|err| format!("failed to serialize discovery report: {err}"))?;
        println!("{out}");
        return Ok(());
    }

    if !report.mdns_enabled {
        println!("{}", report.note);
        return Ok(());
    }
    if report.nodes.is_empty() {
        println!("No SpeedIA Router nodes discovered on the private LAN.");
        println!("{}", report.note);
        return Ok(());
    }

    println!(
        "{:<18} {:<24} {:<10} ADDRESSES",
        "NODE ID", "NAME", "NET VER"
    );
    for node in &report.nodes {
        let addrs: Vec<String> = node.addrs.iter().map(ToString::to_string).collect();
        println!(
            "{:<18} {:<24} {:<10} {}",
            node.node_id,
            node.display_name,
            node.network_version,
            addrs.join(", ")
        );
    }
    println!("\n{}", report.note);
    Ok(())
}

struct WorkerCliArgs {
    bind: Option<SocketAddr>,
    name: Option<String>,
    llama_port: Option<u16>,
    ollama_port: Option<u16>,
    interface: Option<String>,
    no_mdns: bool,
    desktop_dir: Option<PathBuf>,
}

fn run_worker(paths: &RouterPaths, args: WorkerCliArgs) -> Result<(), String> {
    let display_name = args
        .name
        .unwrap_or_else(|| default_node_display_name("SpeedIA Worker"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);

    let bind_addr = args
        .bind
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], DEFAULT_LAN_PORT)));
    let policy = LanPolicy::strict_private_lan();
    policy
        .validate_bind_addr(bind_addr)
        .map_err(|err| err.to_string())?;

    let worker_cfg = WorkerConfig {
        llama_server_port: args.llama_port.unwrap_or(DEFAULT_LLAMA_SERVER_PORT),
        llama_port_explicit: args.llama_port.is_some(),
        ollama_port: args.ollama_port.unwrap_or(DEFAULT_OLLAMA_PORT),
        ollama_port_explicit: args.ollama_port.is_some(),
        read_desktop_metadata: true,
        desktop_config_dir_override: args.desktop_dir,
        ..WorkerConfig::default()
    };
    let worker =
        Arc::new(WorkerAgent::new(Arc::clone(&identity), worker_cfg).map_err(|e| e.to_string())?);

    let rt = build_multi_thread_runtime()?;
    rt.block_on(async move {
        let server = MtlsServer::bind(
            bind_addr,
            Arc::clone(&identity),
            peers,
            PeerRole::Worker,
            MtlsConfig {
                lan_policy: policy,
                ..MtlsConfig::default()
            },
        )
        .await
        .map_err(|err| err.to_string())?;

        let bound_port = server.local_addr().port();
        let _mdns = if !args.no_mdns {
            let mdns_cfg = MdnsConfig {
                enabled: true,
                preferred_interface: args.interface.clone(),
                lan_policy: policy,
            };
            let explicit_ip = if is_private_lan_ip(bind_addr.ip()) {
                Some(vec![bind_addr.ip()])
            } else {
                None
            };
            match MdnsAnnouncer::start(
                &mdns_cfg,
                identity.node_id(),
                identity.display_name(),
                PeerRole::Worker,
                bound_port,
                explicit_ip.as_deref(),
            ) {
                Ok(announcer) => Some(announcer),
                Err(err) => {
                    tracing::warn!(error = %err, "mDNS announcement unavailable; continuing without mDNS");
                    None
                }
            }
        } else {
            None
        };

        let inv = worker.probe_inventory().await;
        println!("SpeedIA Router Worker running (headless mTLS, TLS 1.3 / ring)");
        println!("Node ID      : {}", identity.node_id());
        println!("Listening on : {}", server.local_addr());
        println!(
            "Engines      : llama-server 127.0.0.1:{} | ollama 127.0.0.1:{}",
            worker.effective_llama_port(),
            worker.effective_ollama_port()
        );
        println!("Models ready : {}", inv.models.len());
        println!(
            "mDNS         : {}",
            if args.no_mdns {
                "disabled (--no-mdns)"
            } else {
                "enabled (presence only)"
            }
        );
        println!("Press Ctrl+C to stop.");

        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    println!("\nShutting down worker...");
                    return Ok(());
                }
                res = server.accept_pending() => {
                    match res {
                        Ok(pending) => {
                            let worker_ref = Arc::clone(&worker);
                            tokio::spawn(async move {
                                match pending.complete_handshake().await {
                                    Ok(session) => {
                                        if let Err(err) = worker_ref.serve_session(session).await {
                                            tracing::info!(error = %err, "worker mTLS session ended");
                                        }
                                    }
                                    Err(err) => {
                                        tracing::warn!(error = %err, "rejected incoming LAN mTLS handshake");
                                    }
                                }
                            });
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "rejected incoming LAN mTLS connection");
                        }
                    }
                }
            }
        }
    })
}

fn run_agents_create(
    paths: &RouterPaths,
    id: &str,
    label: Option<String>,
    pinned_model: Option<String>,
    max_tokens: Option<u32>,
    as_json: bool,
) -> Result<(), String> {
    let store = AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?;
    let effective_label = label.unwrap_or_else(|| id.to_owned());
    let (record, key) = store
        .create_agent(
            id,
            &effective_label,
            pinned_model,
            max_tokens,
            now_unix_ms(),
        )
        .map_err(|err| err.to_string())?;

    if as_json {
        let out = CreatedAgentOutput {
            agent: record,
            api_key: key.expose_secret().to_owned(),
            warning: "Save this API key now; only its SHA-256 hash is stored on disk.",
        };
        let serialized = serde_json::to_string_pretty(&out)
            .map_err(|err| format!("failed to serialize created agent: {err}"))?;
        println!("{serialized}");
    } else {
        println!("Created agent '{}' ({})", record.id, record.label);
        println!("API key (shown once): {}", key.expose_secret());
        if let Some(model) = &record.pinned_model {
            println!("Pinned model        : {model}");
        }
        if let Some(cap) = record.max_tokens_cap {
            println!("max_tokens cap      : {cap}");
        }
        println!("Store this key securely; SpeedIA Router saves only its SHA-256 hash.");
    }
    Ok(())
}

fn run_agents_list(paths: &RouterPaths, as_json: bool) -> Result<(), String> {
    let store = AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?;
    let agents = store.list_agents().map_err(|err| err.to_string())?;

    if as_json {
        let out = serde_json::to_string_pretty(&agents)
            .map_err(|err| format!("failed to serialize agents: {err}"))?;
        println!("{out}");
        return Ok(());
    }

    if agents.is_empty() {
        println!("No local API agents configured.");
        return Ok(());
    }

    println!(
        "{:<18} {:<20} {:<9} {:<24} {:<12} {:<10}",
        "ID", "LABEL", "STATUS", "PREFIX", "MAX TOKENS", "MODEL"
    );
    for agent in agents {
        let status = match agent.status {
            AgentStatus::Active => "active",
            AgentStatus::Revoked => "revoked",
        };
        let cap = agent
            .max_tokens_cap
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".to_owned());
        let model = agent.pinned_model.as_deref().unwrap_or("-");
        println!(
            "{:<18} {:<20} {:<9} {:<24} {:<12} {:<10}",
            agent.id, agent.label, status, agent.key_prefix, cap, model
        );
    }
    Ok(())
}

fn run_agents_rename(
    paths: &RouterPaths,
    id: &str,
    new_label: &str,
    as_json: bool,
) -> Result<(), String> {
    let store = AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?;
    let updated = store
        .rename_agent(id, new_label)
        .map_err(|err| err.to_string())?;
    if as_json {
        let out = serde_json::to_string_pretty(&updated)
            .map_err(|err| format!("failed to serialize agent: {err}"))?;
        println!("{out}");
    } else {
        println!("Renamed agent '{}' to '{}'.", updated.id, updated.label);
    }
    Ok(())
}

fn run_agents_revoke(paths: &RouterPaths, id: &str, as_json: bool) -> Result<(), String> {
    let store = AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?;
    let updated = store.revoke_agent(id).map_err(|err| err.to_string())?;
    if as_json {
        let out = serde_json::to_string_pretty(&updated)
            .map_err(|err| format!("failed to serialize agent: {err}"))?;
        println!("{out}");
    } else {
        println!("Revoked agent '{}' ({}).", updated.id, updated.label);
    }
    Ok(())
}

fn run_agents_delete(paths: &RouterPaths, id: &str, as_json: bool) -> Result<(), String> {
    let store = AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?;
    let removed = store.delete_agent(id).map_err(|err| err.to_string())?;
    if as_json {
        let out = serde_json::to_string_pretty(&removed)
            .map_err(|err| format!("failed to serialize agent: {err}"))?;
        println!("{out}");
    } else {
        println!("Deleted agent '{}' ({}).", removed.id, removed.label);
    }
    Ok(())
}

fn run_status(paths: &RouterPaths, as_json: bool) -> Result<(), String> {
    let mut warnings = Vec::new();
    let (cfg, cfg_warn) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;
    if let Some(w) = cfg_warn {
        warnings.push(w);
    }

    let (peer_store, peer_err) = PeerStore::open_or_lock_fail_closed(paths.paired_peers_path());
    if let Some(err) = peer_err {
        warnings.push(err.to_string());
    }
    let peers_fail_closed = peer_store.is_fail_closed();
    let peers_list = peer_store.list_peers().unwrap_or_default();
    let paired_peers_total = peers_list.len();
    let paired_peers_active = peers_list
        .iter()
        .filter(|p| p.status == PeerStatus::Active)
        .count();

    let (agent_store, agent_err) = AgentStore::open_or_lock_fail_closed(paths.api_agents_path());
    if let Some(err) = agent_err {
        warnings.push(err.to_string());
    }
    let agents_fail_closed = agent_store.is_fail_closed();
    let agents_list = agent_store.list_agents().unwrap_or_default();
    let agents_total = agents_list.len();
    let agents_active = agents_list
        .iter()
        .filter(|a| a.status == AgentStatus::Active)
        .count();

    let openai_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, cfg.openai_api_port));
    let rt = build_async_runtime()?;
    let (openai_api_listening, doctor_report) = rt.block_on(async {
        let listening = tokio::time::timeout(
            Duration::from_millis(300),
            tokio::net::TcpStream::connect(openai_addr),
        )
        .await
        .is_ok_and(|res| res.is_ok());

        let report = run_doctor(DoctorOptions {
            llama_server_port_override: None,
            ollama_port_override: None,
            preferred_interface: cfg.preferred_lan_interface.clone(),
            mdns_enabled: cfg.mdns_enabled,
            read_desktop_metadata: cfg.local_engines.read_desktop_metadata,
            desktop_config_dir_override: None,
            peer: None,
            lan_policy: LanPolicy::strict_private_lan(),
            probe_timeout: Duration::from_secs(2),
        })
        .await;
        (listening, report)
    });

    let engines = doctor_report.map(|r| r.engines).unwrap_or_default();
    let report = StatusReport {
        app_version: APP_VERSION,
        network_version: NETWORK_VERSION,
        mode: cfg.mode,
        preset: cfg.preset,
        openai_api_addr: format!("http://{openai_addr}/v1"),
        openai_api_listening,
        require_agent_key: cfg.require_agent_key,
        peers_fail_closed,
        paired_peers_total,
        paired_peers_active,
        agents_fail_closed,
        agents_total,
        agents_active,
        warnings,
        engines,
    };

    if as_json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|err| format!("failed to serialize status report: {err}"))?;
        println!("{out}");
    } else {
        println!(
            "SpeedIA Router {} (network protocol {})",
            report.app_version, report.network_version
        );
        println!("Mode             : {:?}", report.mode);
        println!("Preset           : {:?}", report.preset);
        println!(
            "OpenAI API       : {} ({})",
            report.openai_api_addr,
            if report.openai_api_listening {
                "listening"
            } else {
                "stopped"
            }
        );
        println!(
            "Paired peers     : {}/{} active{}",
            report.paired_peers_active,
            report.paired_peers_total,
            if report.peers_fail_closed {
                " [FAIL-CLOSED]"
            } else {
                ""
            }
        );
        println!(
            "API agents       : {}/{} active{}",
            report.agents_active,
            report.agents_total,
            if report.agents_fail_closed {
                " [FAIL-CLOSED]"
            } else {
                ""
            }
        );
        for w in &report.warnings {
            println!("  [warn] {w}");
        }
    }
    Ok(())
}

struct ServeCliArgs {
    mode: NodeMode,
    openai_port: Option<u16>,
    bind: Option<SocketAddr>,
    name: Option<String>,
    preset: Option<RoutingPreset>,
    preferred_node: Option<String>,
    allow_no_agent_key: bool,
    llama_port: Option<u16>,
    ollama_port: Option<u16>,
    interface: Option<String>,
    no_mdns: bool,
    desktop_dir: Option<PathBuf>,
    no_ui: bool,
}

fn run_serve(paths: &RouterPaths, args: ServeCliArgs) -> Result<(), String> {
    if matches!(args.mode, NodeMode::Worker) {
        return run_worker(
            paths,
            WorkerCliArgs {
                bind: args.bind,
                name: args.name,
                llama_port: args.llama_port,
                ollama_port: args.ollama_port,
                interface: args.interface,
                no_mdns: args.no_mdns,
                desktop_dir: args.desktop_dir,
            },
        );
    }

    let (mut cfg, cfg_warn) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;
    if let Some(w) = cfg_warn {
        tracing::warn!(warning = %w, "router_config.json warning");
    }
    cfg.mode = args.mode;
    if let Some(p) = args.openai_port {
        cfg.openai_api_port = p;
    }
    if let Some(b) = args.bind
        && b.port() != 0
    {
        cfg.lan_port = b.port();
    }
    if let Some(lp) = args.llama_port {
        cfg.local_engines.llama_server_port = lp;
    }
    if let Some(op) = args.ollama_port {
        cfg.local_engines.ollama_port = op;
    }
    if let Some(preset) = args.preset {
        cfg.preset = preset;
    }
    if let Some(pref) = args.preferred_node {
        cfg.preferred_node_id = Some(pref);
    }
    if args.allow_no_agent_key {
        cfg.require_agent_key = false;
    }
    if args.no_mdns {
        cfg.mdns_enabled = false;
    }
    if let Some(iface) = args.interface.clone() {
        cfg.preferred_lan_interface = Some(iface);
    }
    cfg.validate().map_err(|err| err.to_string())?;

    let display_name = args
        .name
        .unwrap_or_else(|| default_node_display_name("SpeedIA Router"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);
    let agents =
        Arc::new(AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?);

    let policy = LanPolicy::strict_private_lan();
    let bind_addr = args
        .bind
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], cfg.lan_port)));
    if matches!(args.mode, NodeMode::Both) {
        policy
            .validate_bind_addr(bind_addr)
            .map_err(|err| err.to_string())?;
    }

    let rt = build_multi_thread_runtime()?;
    rt.block_on(async move {
        let coord = Coordinator::new(
            Arc::clone(&identity),
            Arc::clone(&peers),
            Arc::clone(&agents),
            cfg.clone(),
            CoordinatorConfig {
                mtls_config: MtlsConfig {
                    lan_policy: policy,
                    ..MtlsConfig::default()
                },
                ..CoordinatorConfig::default()
            },
        );

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let _connector = coord.spawn_peer_connector(shutdown_rx.clone());

        let mut _mdns_guard: Option<MdnsAnnouncer> = None;
        let mut mtls_server_opt: Option<MtlsServer> = None;
        let mut local_worker_opt: Option<Arc<WorkerAgent>> = None;
        let mut local_poller_opt: Option<tokio::task::JoinHandle<()>> = None;

        if matches!(args.mode, NodeMode::Both) {
            let worker_cfg = WorkerConfig {
                llama_server_port: args.llama_port.unwrap_or(cfg.local_engines.llama_server_port),
                llama_port_explicit: args.llama_port.is_some(),
                ollama_port: args.ollama_port.unwrap_or(cfg.local_engines.ollama_port),
                ollama_port_explicit: args.ollama_port.is_some(),
                read_desktop_metadata: cfg.local_engines.read_desktop_metadata,
                desktop_config_dir_override: args.desktop_dir,
                ..WorkerConfig::default()
            };
            let worker = Arc::new(
                WorkerAgent::new(Arc::clone(&identity), worker_cfg)
                    .map_err(|err| err.to_string())?,
            );
            local_poller_opt = Some(
                coord
                    .register_local_worker(Arc::clone(&worker), shutdown_rx.clone())
                    .await,
            );
            local_worker_opt = Some(worker);

            let server = MtlsServer::bind(
                bind_addr,
                Arc::clone(&identity),
                Arc::clone(&peers),
                PeerRole::Worker,
                MtlsConfig {
                    lan_policy: policy,
                    ..MtlsConfig::default()
                },
            )
            .await
            .map_err(|err| err.to_string())?;
            let bound_port = server.local_addr().port();

            if cfg.mdns_enabled {
                let mdns_cfg = MdnsConfig {
                    enabled: true,
                    preferred_interface: cfg.preferred_lan_interface.clone(),
                    lan_policy: policy,
                };
                let explicit_ip = if is_private_lan_ip(bind_addr.ip()) {
                    Some(vec![bind_addr.ip()])
                } else {
                    None
                };
                match MdnsAnnouncer::start(
                    &mdns_cfg,
                    identity.node_id(),
                    identity.display_name(),
                    PeerRole::Coordinator,
                    bound_port,
                    explicit_ip.as_deref(),
                ) {
                    Ok(announcer) => _mdns_guard = Some(announcer),
                    Err(err) => {
                        tracing::warn!(error = %err, "mDNS announcement unavailable; continuing without mDNS");
                    }
                }
            }
            mtls_server_opt = Some(server);
        }

        let api_server = OpenAiApiServer::bind(
            Arc::clone(&coord),
            OpenAiServerConfig {
                port: cfg.openai_api_port,
                require_agent_key: cfg.require_agent_key,
                ..OpenAiServerConfig::default()
            },
        )
        .await
        .map_err(|err| err.to_string())?;
        let api_addr = api_server.local_addr();
        let api_task = api_server.spawn(shutdown_rx.clone());

        println!(
            "SpeedIA Router running (mode: {:?}, ui: {})",
            args.mode,
            if args.no_ui { "headless" } else { "pending Stage 5" }
        );
        println!("Node ID      : {}", identity.node_id());
        println!("OpenAI API   : http://{api_addr}/v1 (strictly 127.0.0.1)");
        println!(
            "Agent auth   : {}",
            if cfg.require_agent_key {
                "required (spdr-*)"
            } else {
                "disabled (--allow-no-agent-key)"
            }
        );
        println!("Preset       : {:?}", cfg.preset);
        if let Some(ref srv) = mtls_server_opt {
            println!("LAN mTLS     : {}", srv.local_addr());
        }
        println!("Models       : {}", coord.list_models().join(", "));
        println!("Press Ctrl+C to stop.");

        if let (Some(server), Some(worker)) = (mtls_server_opt, local_worker_opt) {
            loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        println!("\nShutting down...");
                        break;
                    }
                    res = server.accept_pending() => {
                        match res {
                            Ok(pending) => {
                                let w_ref = Arc::clone(&worker);
                                tokio::spawn(async move {
                                    match pending.complete_handshake().await {
                                        Ok(session) => {
                                            if let Err(err) = w_ref.serve_session(session).await {
                                                tracing::info!(error = %err, "worker mTLS session ended");
                                            }
                                        }
                                        Err(err) => {
                                            tracing::warn!(error = %err, "rejected incoming LAN mTLS handshake");
                                        }
                                    }
                                });
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "rejected incoming LAN mTLS connection");
                            }
                        }
                    }
                }
            }
        } else {
            let _ = tokio::signal::ctrl_c().await;
            println!("\nShutting down...");
        }

        let _ = shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), api_task).await;
        if let Some(poller) = local_poller_opt {
            let _ = tokio::time::timeout(Duration::from_secs(2), poller).await;
        }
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
                interface,
                no_mdns,
            } => run_pair_listen(
                &paths,
                bind,
                advertise,
                name,
                role.into(),
                interface,
                no_mdns,
            ),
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
        Commands::Doctor {
            peer,
            llama_port,
            ollama_port,
            interface,
            no_mdns,
            desktop_dir,
            json,
        } => run_doctor_cmd(DoctorCliArgs {
            peer,
            llama_port,
            ollama_port,
            interface,
            no_mdns,
            desktop_dir,
            json,
        }),
        Commands::Discover {
            timeout,
            interface,
            no_mdns,
            json,
        } => run_discover(timeout, interface, no_mdns, json),
        Commands::Worker {
            bind,
            name,
            llama_port,
            ollama_port,
            interface,
            no_mdns,
            desktop_dir,
        } => run_worker(
            &paths,
            WorkerCliArgs {
                bind,
                name,
                llama_port,
                ollama_port,
                interface,
                no_mdns,
                desktop_dir,
            },
        ),
        Commands::Serve {
            mode,
            openai_port,
            bind,
            name,
            preset,
            preferred_node,
            allow_no_agent_key,
            llama_port,
            ollama_port,
            interface,
            no_mdns,
            desktop_dir,
            no_ui,
        } => run_serve(
            &paths,
            ServeCliArgs {
                mode: mode.into(),
                openai_port,
                bind,
                name,
                preset: preset.map(Into::into),
                preferred_node,
                allow_no_agent_key,
                llama_port,
                ollama_port,
                interface,
                no_mdns,
                desktop_dir,
                no_ui,
            },
        ),
        Commands::Agents { command } => match command {
            AgentsCommands::Create {
                id,
                label,
                pinned_model,
                max_tokens,
                json,
            } => run_agents_create(&paths, &id, label, pinned_model, max_tokens, json),
            AgentsCommands::List { json } => run_agents_list(&paths, json),
            AgentsCommands::Rename {
                id,
                new_label,
                json,
            } => run_agents_rename(&paths, &id, &new_label, json),
            AgentsCommands::Revoke { id, json } => run_agents_revoke(&paths, &id, json),
            AgentsCommands::Delete { id, json } => run_agents_delete(&paths, &id, json),
        },
        Commands::Status { json } => run_status(&paths, json),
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
    fn cli_parses_stage_1_and_stage_2_subcommands() {
        let parsed = Cli::try_parse_from([
            "speedia-router",
            "pair",
            "listen",
            "--no-mdns",
            "--interface",
            "Ethernet",
        ])
        .expect("parse pair listen");
        assert!(matches!(
            parsed.command,
            Commands::Pair {
                command: PairCommands::Listen {
                    no_mdns: true,
                    interface: Some(_),
                    ..
                }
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

        let parsed = Cli::try_parse_from([
            "speedia-router",
            "doctor",
            "--peer",
            "192.168.1.25:4668",
            "--no-mdns",
            "--json",
        ])
        .expect("parse doctor");
        assert!(matches!(
            parsed.command,
            Commands::Doctor {
                peer: Some(_),
                no_mdns: true,
                json: true,
                ..
            }
        ));

        let parsed = Cli::try_parse_from([
            "speedia-router",
            "discover",
            "--timeout",
            "3",
            "--no-mdns",
            "--json",
        ])
        .expect("parse discover");
        assert!(matches!(
            parsed.command,
            Commands::Discover {
                timeout: 3,
                no_mdns: true,
                json: true,
                ..
            }
        ));

        let parsed = Cli::try_parse_from([
            "speedia-router",
            "worker",
            "--llama-port",
            "8081",
            "--ollama-port",
            "11435",
            "--no-mdns",
        ])
        .expect("parse worker");
        assert!(matches!(
            parsed.command,
            Commands::Worker {
                llama_port: Some(8081),
                ollama_port: Some(11435),
                no_mdns: true,
                ..
            }
        ));

        let parsed = Cli::try_parse_from([
            "speedia-router",
            "serve",
            "--mode",
            "both",
            "--openai-port",
            "4667",
            "--preset",
            "fastest",
            "--no-mdns",
            "--no-ui",
        ])
        .expect("parse serve");
        assert!(matches!(
            parsed.command,
            Commands::Serve {
                mode: CliMode::Both,
                openai_port: Some(4667),
                preset: Some(CliPreset::Fastest),
                no_mdns: true,
                no_ui: true,
                ..
            }
        ));

        let parsed = Cli::try_parse_from([
            "speedia-router",
            "agents",
            "create",
            "opencode",
            "--max-tokens",
            "1024",
            "--json",
        ])
        .expect("parse agents create");
        assert!(matches!(
            parsed.command,
            Commands::Agents {
                command: AgentsCommands::Create {
                    max_tokens: Some(1024),
                    json: true,
                    ..
                }
            }
        ));

        let parsed =
            Cli::try_parse_from(["speedia-router", "status", "--json"]).expect("parse status");
        assert!(matches!(parsed.command, Commands::Status { json: true }));
    }
}
