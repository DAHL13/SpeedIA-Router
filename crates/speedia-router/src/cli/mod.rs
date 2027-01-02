//! CLI definitions, shared helpers, and subcommand modules for `speedia-router`.

pub(crate) mod agents;
pub(crate) mod bench;
pub(crate) mod info_status;
pub(crate) mod interactive;
pub(crate) mod pair;
pub(crate) mod peers;
pub(crate) mod serve;

#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::OnceLock;

use clap::{Parser, Subcommand, ValueEnum};
use speedia_router_core::RouterPaths;
use speedia_router_protocol::{
    MAX_DISPLAY_NAME_LEN, NETWORK_VERSION, NodeMode, PeerRole, RoutingPreset, strip_control_chars,
    validate_display_name,
};

/// Application crate version from `Cargo.toml`.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

static VERSION_BANNER: OnceLock<String> = OnceLock::new();

/// Formats the combined application and network protocol version string for `--version`.
pub fn formatted_version() -> String {
    format!("{APP_VERSION} (network protocol {NETWORK_VERSION})")
}

pub(crate) fn version_banner() -> &'static str {
    VERSION_BANNER.get_or_init(formatted_version).as_str()
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliRole {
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
pub(crate) enum CliMode {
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
pub(crate) enum CliPreset {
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

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliLang {
    Es,
    En,
}

impl From<CliLang> for interactive::Lang {
    fn from(value: CliLang) -> Self {
        match value {
            CliLang::Es => Self::Es,
            CliLang::En => Self::En,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "speedia-router",
    about = "SpeedIA Router — Private LAN AI Router & Multi-Node Orchestrator",
    long_about = None
)]
pub(crate) struct Cli {
    /// Override the data directory (uses standard per-user or portable.flag layout when omitted).
    #[arg(long, global = true, value_name = "DIR")]
    pub(crate) data_dir: Option<PathBuf>,

    /// Override interactive CLI language (`es` or `en`; defaults to system locale).
    #[arg(long, global = true, value_enum)]
    pub(crate) lang: Option<CliLang>,

    #[command(subcommand)]
    pub(crate) command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    /// Launch the interactive terminal assistant (default when run in a terminal without arguments).
    Menu,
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
        #[arg(long, value_enum)]
        mode: Option<CliMode>,

        /// Loopback port for the OpenAI-compatible API (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        openai_port: Option<u16>,

        /// Loopback port for the hardened local control API / web panel (`127.0.0.1:<PORT>`).
        #[arg(long, value_name = "PORT")]
        web_panel_port: Option<u16>,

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
        #[arg(long, conflicts_with = "open_panel")]
        no_ui: bool,

        /// Open the one-time local Web Panel URL in the system default browser.
        #[arg(long, conflicts_with = "no_ui")]
        open_panel: bool,

        /// Internal flag used by `speedia-router-app` to exit cleanly when parent stdin closes.
        #[arg(long, hide = true)]
        parent_stdin_watchdog: bool,
    },
    /// Manually pause this local node (or a named paired node) so no new requests are routed to it.
    Pause {
        /// Optional target `node_id` (defaults to this local node).
        #[arg(long, value_name = "NODE_ID")]
        node: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Resume routing new requests to this local node (or a named paired node).
    Resume {
        /// Optional target `node_id` (defaults to this local node).
        #[arg(long, value_name = "NODE_ID")]
        node: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage local OpenAI-compatible API agent keys (`api_agents.json`, fail-closed).
    Agents {
        #[command(subcommand)]
        command: AgentsCommands,
    },
    /// Measure encrypted LAN latency, jitter, and throughput against paired Workers over mTLS.
    BenchNet {
        /// Optional target Worker `node_id` (measures all active paired Workers when omitted).
        #[arg(long, value_name = "NODE_ID")]
        node: Option<String>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect local configuration, trust stores, loopback engines, and API listener status.
    Status {
        /// Include privacy-safe benchmark history summary and per-agent aggregate counters.
        #[arg(long)]
        metrics: bool,

        /// Continuously refresh status in the terminal until Ctrl+C.
        #[arg(long)]
        watch: bool,

        /// Refresh interval in seconds when `--watch` is enabled (clamped to 1..=60).
        #[arg(long, default_value_t = 2, value_name = "SECS")]
        interval: u64,

        /// Internal snapshot limit for deterministic `--watch` testing.
        #[arg(long, hide = true)]
        count: Option<u32>,

        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum AgentsCommands {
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
pub(crate) enum PairCommands {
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
pub(crate) enum PeersCommands {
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

pub(crate) fn resolve_paths(data_dir: Option<&PathBuf>) -> Result<RouterPaths, String> {
    match data_dir {
        Some(dir) => Ok(RouterPaths::from_base_dir(dir)),
        None => RouterPaths::resolve().map_err(|err| err.to_string()),
    }
}

pub(crate) fn default_node_display_name(fallback: &str) -> String {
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

pub(crate) fn build_async_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))
}

pub(crate) fn build_multi_thread_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))
}
