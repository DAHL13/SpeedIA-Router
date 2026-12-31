//! Versioned persisted JSON contracts (`speedia.router_*.v1`) with strict validation.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{
    DEFAULT_LAN_PORT, DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, DEFAULT_OPENAI_API_PORT,
    DEFAULT_WEB_PANEL_PORT, MAX_MODEL_ID_LEN, MAX_MODELS_PER_INVENTORY, ProtocolError,
    contains_unsafe_text_chars, from_bounded_json_str, is_lower_hex_sha256, is_valid_node_id,
    is_valid_slug, validate_display_name, validate_identifier_text, validate_schema,
};

// ---------------------------------------------------------------------------
// Schema identifiers and strict payload bounds
// ---------------------------------------------------------------------------

pub const ROUTER_CONFIG_SCHEMA_KIND: &str = "router_config";
pub const ROUTER_CONFIG_SCHEMA_VERSION: u32 = 1;
pub const ROUTER_CONFIG_SCHEMA_V1: &str = "speedia.router_config.v1";
pub const MAX_ROUTER_CONFIG_BYTES: usize = 65_536;
pub const MAX_MODEL_ALIAS_RULES: usize = 64;
pub const MAX_ALIAS_FALLBACK_TARGETS: usize = 16;

pub const NODE_IDENTITY_SCHEMA_KIND: &str = "router_identity";
pub const NODE_IDENTITY_SCHEMA_VERSION: u32 = 1;
pub const NODE_IDENTITY_SCHEMA_V1: &str = "speedia.router_identity.v1";
pub const MAX_NODE_IDENTITY_BYTES: usize = 32_768;

pub const PAIRED_PEERS_SCHEMA_KIND: &str = "router_peers";
pub const PAIRED_PEERS_SCHEMA_VERSION: u32 = 1;
pub const PAIRED_PEERS_SCHEMA_V1: &str = "speedia.router_peers.v1";
pub const MAX_PAIRED_PEERS_BYTES: usize = 131_072;
pub const MAX_PAIRED_PEERS: usize = 64;

pub const API_AGENTS_SCHEMA_KIND: &str = "router_agents";
pub const API_AGENTS_SCHEMA_VERSION: u32 = 1;
pub const API_AGENTS_SCHEMA_V1: &str = "speedia.router_agents.v1";
pub const MAX_API_AGENTS_BYTES: usize = 131_072;
pub const MAX_API_AGENTS: usize = 64;

pub const NET_BENCH_SCHEMA_KIND: &str = "router_net_bench";
pub const NET_BENCH_SCHEMA_VERSION: u32 = 1;
pub const NET_BENCH_SCHEMA_V1: &str = "speedia.router_net_bench.v1";
pub const MAX_NET_BENCH_BYTES: usize = 524_288;
pub const MAX_NET_BENCH_NODES: usize = 64;
pub const MAX_NET_BENCH_SAMPLES_PER_NODE: usize = 168;

// ---------------------------------------------------------------------------
// 1. router_config.json (`speedia.router_config.v1`)
// ---------------------------------------------------------------------------

/// Operating mode of a `speedia-router` instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeMode {
    Coordinator,
    Worker,
    #[default]
    Both,
}

/// Simple Mode routing preset (Decision R10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingPreset {
    #[default]
    Balanced,
    Fastest,
    PreferredNode,
}

/// Target entry inside a custom model alias `fallback_chain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub model: String,
}

/// Advanced Mode custom model alias pointing to an ordered fallback chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelAliasRule {
    pub alias: String,
    pub fallback_chain: Vec<AliasTarget>,
}

/// Optional operator override for capabilities declared by a local model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelCapabilityOverride {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_embeddings: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
}

/// Loopback (`127.0.0.1`) ports used by a Worker to talk to local inference engines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalEnginesConfig {
    pub llama_server_port: u16,
    pub ollama_port: u16,
    pub read_desktop_metadata: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_overrides: Vec<ModelCapabilityOverride>,
}

impl Default for LocalEnginesConfig {
    fn default() -> Self {
        Self {
            llama_server_port: DEFAULT_LLAMA_SERVER_PORT,
            ollama_port: DEFAULT_OLLAMA_PORT,
            read_desktop_metadata: true,
            model_overrides: Vec::new(),
        }
    }
}

/// Persisted router configuration (`speedia.router_config.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouterConfigV1 {
    pub schema: String,
    pub mode: NodeMode,
    pub openai_api_port: u16,
    pub lan_port: u16,
    pub web_panel_port: u16,
    pub preset: RoutingPreset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_node_id: Option<String>,
    pub advanced_mode: bool,
    pub require_agent_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_lan_interface: Option<String>,
    pub mdns_enabled: bool,
    pub hourly_net_bench: bool,
    pub max_in_flight_per_worker: u16,
    pub max_queue_depth: u16,
    #[serde(default)]
    pub local_engines: LocalEnginesConfig,
    #[serde(default)]
    pub model_aliases: Vec<ModelAliasRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_config_dir: Option<String>,
}

impl Default for RouterConfigV1 {
    fn default() -> Self {
        Self {
            schema: ROUTER_CONFIG_SCHEMA_V1.to_owned(),
            mode: NodeMode::Both,
            openai_api_port: DEFAULT_OPENAI_API_PORT,
            lan_port: DEFAULT_LAN_PORT,
            web_panel_port: DEFAULT_WEB_PANEL_PORT,
            preset: RoutingPreset::Balanced,
            preferred_node_id: None,
            advanced_mode: false,
            require_agent_key: true,
            preferred_lan_interface: None,
            mdns_enabled: true,
            hourly_net_bench: false,
            max_in_flight_per_worker: 1,
            max_queue_depth: 16,
            local_engines: LocalEnginesConfig::default(),
            model_aliases: Vec::new(),
            desktop_config_dir: None,
        }
    }
}

impl RouterConfigV1 {
    /// Parses and validates a `router_config.json` document under the strict byte cap.
    pub fn from_bounded_json(raw: &str) -> Result<Self, ProtocolError> {
        let cfg: Self = from_bounded_json_str(raw, MAX_ROUTER_CONFIG_BYTES)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validates schema identifier, ports, limits, identifiers, and alias rules.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_schema(&self.schema, ROUTER_CONFIG_SCHEMA_V1)?;

        if self.openai_api_port == 0 || self.lan_port == 0 || self.web_panel_port == 0 {
            return Err(ProtocolError::Validation(
                "openai_api_port, lan_port, and web_panel_port must be in 1..=65535".to_owned(),
            ));
        }

        if self.openai_api_port == self.lan_port
            || self.openai_api_port == self.web_panel_port
            || self.lan_port == self.web_panel_port
        {
            return Err(ProtocolError::Validation(
                "openai_api_port, lan_port, and web_panel_port must be distinct".to_owned(),
            ));
        }

        if self.local_engines.llama_server_port == 0 || self.local_engines.ollama_port == 0 {
            return Err(ProtocolError::Validation(
                "local engine ports must be in 1..=65535".to_owned(),
            ));
        }

        if self.local_engines.model_overrides.len() > MAX_MODELS_PER_INVENTORY {
            return Err(ProtocolError::Validation(format!(
                "local_engines.model_overrides exceeds maximum of {MAX_MODELS_PER_INVENTORY} entries"
            )));
        }

        let mut seen_override_models = BTreeSet::new();
        for ov in &self.local_engines.model_overrides {
            validate_identifier_text(
                "local_engines.model_overrides.model",
                &ov.model,
                MAX_MODEL_ID_LEN,
                false,
            )?;
            if !seen_override_models.insert(ov.model.as_str()) {
                return Err(ProtocolError::Validation(format!(
                    "duplicate model override '{}'",
                    ov.model
                )));
            }
            if let Some(ctx) = ov.context_length
                && ctx == 0
            {
                return Err(ProtocolError::Validation(format!(
                    "model override '{}' context_length must be > 0",
                    ov.model
                )));
            }
        }

        if let Some(preferred_node_id) = &self.preferred_node_id
            && !is_valid_node_id(preferred_node_id)
        {
            return Err(ProtocolError::Validation(
                "preferred_node_id must be a valid node identifier".to_owned(),
            ));
        }

        if let Some(iface) = &self.preferred_lan_interface {
            validate_identifier_text("preferred_lan_interface", iface, 128, true)?;
        }

        if !(1..=64).contains(&self.max_in_flight_per_worker) {
            return Err(ProtocolError::Validation(
                "max_in_flight_per_worker must be in 1..=64".to_owned(),
            ));
        }

        if self.max_queue_depth > 256 {
            return Err(ProtocolError::Validation(
                "max_queue_depth must be in 0..=256".to_owned(),
            ));
        }

        if self.model_aliases.len() > MAX_MODEL_ALIAS_RULES {
            return Err(ProtocolError::Validation(format!(
                "model_aliases exceeds maximum of {MAX_MODEL_ALIAS_RULES} rules"
            )));
        }

        let mut seen_aliases = BTreeSet::new();
        for rule in &self.model_aliases {
            validate_identifier_text("model_aliases.alias", &rule.alias, 64, false)?;
            if !seen_aliases.insert(rule.alias.as_str()) {
                return Err(ProtocolError::Validation(format!(
                    "duplicate model alias '{}'",
                    rule.alias
                )));
            }
            if rule.fallback_chain.is_empty()
                || rule.fallback_chain.len() > MAX_ALIAS_FALLBACK_TARGETS
            {
                return Err(ProtocolError::Validation(format!(
                    "fallback_chain for '{}' must have 1..={MAX_ALIAS_FALLBACK_TARGETS} targets",
                    rule.alias
                )));
            }
            for target in &rule.fallback_chain {
                if let Some(node_id) = &target.node_id
                    && !is_valid_node_id(node_id)
                {
                    return Err(ProtocolError::Validation(format!(
                        "invalid node_id in alias '{}' fallback target",
                        rule.alias
                    )));
                }
                validate_identifier_text(
                    "model_aliases.fallback_chain.model",
                    &target.model,
                    MAX_MODEL_ID_LEN,
                    false,
                )?;
            }
        }

        if let Some(ref desktop_dir) = self.desktop_config_dir {
            validate_local_desktop_config_dir(desktop_dir)?;
        }

        Ok(())
    }
}

/// Purely syntactic validation for an optional local absolute `desktop_config_dir` path.
///
/// Rejects empty or oversized values, control/BiDi characters, UNC/network prefixes, `..`
/// traversal segments, and non-absolute paths without echoing the raw path in errors.
pub fn validate_local_desktop_config_dir(value: &str) -> Result<(), ProtocolError> {
    if value.is_empty() || value.chars().count() > 512 {
        return Err(ProtocolError::Validation(
            "desktop_config_dir must be between 1 and 512 characters".to_owned(),
        ));
    }
    if contains_unsafe_text_chars(value) {
        return Err(ProtocolError::Validation(
            "desktop_config_dir must not contain control or bidirectional override characters"
                .to_owned(),
        ));
    }
    if value.starts_with("\\\\") || value.starts_with("//") {
        return Err(ProtocolError::Validation(
            "desktop_config_dir must be a local path, not a UNC or network path".to_owned(),
        ));
    }
    if value.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(ProtocolError::Validation(
            "desktop_config_dir must not contain parent-directory traversal segments".to_owned(),
        ));
    }
    let bytes = value.as_bytes();
    let is_unix_abs = value.starts_with('/') && !value.starts_with("//");
    let is_win_abs = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if !is_unix_abs && !is_win_abs {
        return Err(ProtocolError::Validation(
            "desktop_config_dir must be an absolute local directory path".to_owned(),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. node_identity.json (`speedia.router_identity.v1`)
// ---------------------------------------------------------------------------

/// Persisted node public identity metadata (`speedia.router_identity.v1`).
///
/// The Ed25519 private key is stored separately in an owner-only file referenced by
/// `private_key_file` (never containing path separators or traversal segments).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeIdentityV1 {
    pub schema: String,
    pub node_id: String,
    pub display_name: String,
    pub cert_sha256: String,
    pub cert_pem: String,
    pub private_key_file: String,
    pub created_at_unix_ms: u64,
}

impl NodeIdentityV1 {
    /// Parses and validates a `node_identity.json` document under the strict byte cap.
    pub fn from_bounded_json(raw: &str) -> Result<Self, ProtocolError> {
        let identity: Self = from_bounded_json_str(raw, MAX_NODE_IDENTITY_BYTES)?;
        identity.validate()?;
        Ok(identity)
    }

    /// Validates schema, node ID, display name, SHA-256 fingerprint, PEM envelope, and key filename.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_schema(&self.schema, NODE_IDENTITY_SCHEMA_V1)?;

        if !is_valid_node_id(&self.node_id) {
            return Err(ProtocolError::Validation(
                "node_id must be 4..=64 lowercase alphanumeric, '-', or '_' characters".to_owned(),
            ));
        }

        validate_display_name("display_name", &self.display_name)?;

        if !is_lower_hex_sha256(&self.cert_sha256) {
            return Err(ProtocolError::Validation(
                "cert_sha256 must be a 64-character lowercase hexadecimal SHA-256 digest"
                    .to_owned(),
            ));
        }

        if self.cert_pem.is_empty()
            || self.cert_pem.len() > 16_384
            || !self.cert_pem.contains("-----BEGIN CERTIFICATE-----")
            || !self.cert_pem.contains("-----END CERTIFICATE-----")
        {
            return Err(ProtocolError::Validation(
                "cert_pem must be a non-empty PEM X.509 certificate up to 16 KiB".to_owned(),
            ));
        }

        validate_single_filename("private_key_file", &self.private_key_file)?;
        Ok(())
    }
}

fn validate_single_filename(field: &str, value: &str) -> Result<(), ProtocolError> {
    if value.is_empty()
        || value.len() > 64
        || contains_unsafe_text_chars(value)
        || value.contains('/')
        || value.contains('\\')
        || value.contains("..")
        || value == "."
    {
        return Err(ProtocolError::Validation(format!(
            "{field} must be a safe single filename without path separators or traversal"
        )));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(ProtocolError::Validation(format!(
            "{field} contains unsupported filename characters"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. paired_peers.json (`speedia.router_peers.v1`)
// ---------------------------------------------------------------------------

/// Authorized peer role in the mTLS trust store (including future Stage 9 mobile roles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerRole {
    Worker,
    Coordinator,
    Observer,
    Controller,
}

/// Trust lifecycle state of a paired peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerStatus {
    Active,
    Paused,
    Revoked,
}

/// Single pinned peer entry in `paired_peers.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedPeerV1 {
    pub node_id: String,
    pub display_name: String,
    pub role: PeerRole,
    pub cert_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_lan_addr: Option<String>,
    pub status: PeerStatus,
    pub paired_at_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at_unix_ms: Option<u64>,
}

/// Strict allowlist of mTLS-pinned LAN peers (`speedia.router_peers.v1`).
///
/// Must always be treated as **fail-closed** when corrupt or unreadable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedPeersV1 {
    pub schema: String,
    pub peers: Vec<PairedPeerV1>,
}

impl Default for PairedPeersV1 {
    fn default() -> Self {
        Self {
            schema: PAIRED_PEERS_SCHEMA_V1.to_owned(),
            peers: Vec::new(),
        }
    }
}

impl PairedPeersV1 {
    /// Parses and validates a `paired_peers.json` document under the strict byte cap.
    pub fn from_bounded_json(raw: &str) -> Result<Self, ProtocolError> {
        let peers: Self = from_bounded_json_str(raw, MAX_PAIRED_PEERS_BYTES)?;
        peers.validate()?;
        Ok(peers)
    }

    /// Validates schema, peer cap, uniqueness of node IDs and fingerprints, and field formats.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_schema(&self.schema, PAIRED_PEERS_SCHEMA_V1)?;

        if self.peers.len() > MAX_PAIRED_PEERS {
            return Err(ProtocolError::Validation(format!(
                "paired peers count exceeds maximum of {MAX_PAIRED_PEERS}"
            )));
        }

        let mut seen_ids = BTreeSet::new();
        let mut seen_fps = BTreeSet::new();

        for peer in &self.peers {
            if !is_valid_node_id(&peer.node_id) {
                return Err(ProtocolError::Validation(
                    "peer node_id must be a valid node identifier".to_owned(),
                ));
            }
            if !seen_ids.insert(peer.node_id.as_str()) {
                return Err(ProtocolError::Validation(format!(
                    "duplicate peer node_id '{}'",
                    peer.node_id
                )));
            }
            validate_display_name("peer.display_name", &peer.display_name)?;
            if !is_lower_hex_sha256(&peer.cert_sha256) {
                return Err(ProtocolError::Validation(format!(
                    "peer '{}' cert_sha256 must be 64 lowercase hex characters",
                    peer.node_id
                )));
            }
            if !seen_fps.insert(peer.cert_sha256.as_str()) {
                return Err(ProtocolError::Validation(
                    "duplicate peer cert_sha256 fingerprint".to_owned(),
                ));
            }
            if let Some(addr) = &peer.last_lan_addr {
                validate_identifier_text("peer.last_lan_addr", addr, 64, false)?;
            }
            if peer.status != PeerStatus::Revoked && peer.revoked_at_unix_ms.is_some() {
                return Err(ProtocolError::Validation(format!(
                    "non-revoked peer '{}' must not set revoked_at_unix_ms",
                    peer.node_id
                )));
            }
        }

        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 4. api_agents.json (`speedia.router_agents.v1`)
// ---------------------------------------------------------------------------

/// Lifecycle state of a local OpenAI-compatible API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Active,
    Revoked,
}

/// Single local client API key record (storing only SHA-256 hash, never plaintext secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiAgentV1 {
    pub id: String,
    pub label: String,
    pub key_prefix: String,
    pub key_sha256: String,
    pub status: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens_cap: Option<u32>,
    pub requests_total: u64,
    pub requests_err: u64,
    pub created_at_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_unix_ms: Option<u64>,
}

/// Local agent API key registry (`speedia.router_agents.v1`).
///
/// Must always be treated as **fail-closed** when corrupt or unreadable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiAgentsV1 {
    pub schema: String,
    pub agents: Vec<ApiAgentV1>,
}

impl Default for ApiAgentsV1 {
    fn default() -> Self {
        Self {
            schema: API_AGENTS_SCHEMA_V1.to_owned(),
            agents: Vec::new(),
        }
    }
}

impl ApiAgentsV1 {
    /// Parses and validates an `api_agents.json` document under the strict byte cap.
    pub fn from_bounded_json(raw: &str) -> Result<Self, ProtocolError> {
        let agents: Self = from_bounded_json_str(raw, MAX_API_AGENTS_BYTES)?;
        agents.validate()?;
        Ok(agents)
    }

    /// Validates schema, agent cap, uniqueness of IDs and key hashes, prefix format, and bounds.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_schema(&self.schema, API_AGENTS_SCHEMA_V1)?;

        if self.agents.len() > MAX_API_AGENTS {
            return Err(ProtocolError::Validation(format!(
                "api agents count exceeds maximum of {MAX_API_AGENTS}"
            )));
        }

        let mut seen_ids = BTreeSet::new();
        let mut seen_hashes = BTreeSet::new();

        for agent in &self.agents {
            if !is_valid_slug(&agent.id) {
                return Err(ProtocolError::Validation(
                    "agent id must be a valid lowercase slug".to_owned(),
                ));
            }
            if !seen_ids.insert(agent.id.as_str()) {
                return Err(ProtocolError::Validation(format!(
                    "duplicate agent id '{}'",
                    agent.id
                )));
            }
            validate_display_name("agent.label", &agent.label)?;
            validate_identifier_text("agent.key_prefix", &agent.key_prefix, 32, false)?;
            if !agent.key_prefix.starts_with("spdr-") || agent.key_prefix.len() < 7 {
                return Err(ProtocolError::Validation(format!(
                    "agent '{}' key_prefix must start with 'spdr-' and be 7..=32 characters",
                    agent.id
                )));
            }
            if !is_lower_hex_sha256(&agent.key_sha256) {
                return Err(ProtocolError::Validation(format!(
                    "agent '{}' key_sha256 must be 64 lowercase hex characters",
                    agent.id
                )));
            }
            if !seen_hashes.insert(agent.key_sha256.as_str()) {
                return Err(ProtocolError::Validation(
                    "duplicate agent key_sha256 hash".to_owned(),
                ));
            }
            if let Some(model) = &agent.pinned_model {
                validate_identifier_text("agent.pinned_model", model, MAX_MODEL_ID_LEN, false)?;
            }
            if let Some(cap) = agent.max_tokens_cap
                && !(1..=1_048_576).contains(&cap)
            {
                return Err(ProtocolError::Validation(format!(
                    "agent '{}' max_tokens_cap must be in 1..=1048576",
                    agent.id
                )));
            }
            if agent.requests_err > agent.requests_total {
                return Err(ProtocolError::Validation(format!(
                    "agent '{}' requests_err cannot exceed requests_total",
                    agent.id
                )));
            }
        }

        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 5. net_bench_history.json (`speedia.router_net_bench.v1`)
// ---------------------------------------------------------------------------

/// Honest traffic-light verdict for a LAN link measurement (Section 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetVerdict {
    Green,
    Yellow,
    Red,
}

/// Localizable machine-readable reason explaining a [`NetVerdict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetVerdictReason {
    OptimalLan,
    WifiOrLimitedBandwidth,
    HighLatency,
    HighJitter,
    PacketLossOrErrors,
    SkippedBusy,
}

/// Single measured LAN benchmark sample over mTLS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchSampleV1 {
    pub measured_at_unix_ms: u64,
    pub rtt_p50_ms: f64,
    pub rtt_p95_ms: f64,
    pub jitter_ms: f64,
    pub bandwidth_mbps: f64,
    pub verdict: NetVerdict,
    pub reason: NetVerdictReason,
    pub phase2_eligible: bool,
}

/// Bounded per-node history of LAN measurements (max 168 samples = 7 days hourly).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeNetBenchHistoryV1 {
    pub node_id: String,
    pub samples: Vec<NetBenchSampleV1>,
}

/// Persisted LAN benchmark history (`speedia.router_net_bench.v1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetBenchHistoryV1 {
    pub schema: String,
    pub nodes: Vec<NodeNetBenchHistoryV1>,
}

impl Default for NetBenchHistoryV1 {
    fn default() -> Self {
        Self {
            schema: NET_BENCH_SCHEMA_V1.to_owned(),
            nodes: Vec::new(),
        }
    }
}

impl NetBenchHistoryV1 {
    /// Parses and validates a `net_bench_history.json` document under the strict byte cap.
    pub fn from_bounded_json(raw: &str) -> Result<Self, ProtocolError> {
        let history: Self = from_bounded_json_str(raw, MAX_NET_BENCH_BYTES)?;
        history.validate()?;
        Ok(history)
    }

    /// Validates schema, node and sample caps, finite non-negative numbers, and verdict consistency.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_schema(&self.schema, NET_BENCH_SCHEMA_V1)?;

        if self.nodes.len() > MAX_NET_BENCH_NODES {
            return Err(ProtocolError::Validation(format!(
                "net_bench nodes count exceeds maximum of {MAX_NET_BENCH_NODES}"
            )));
        }

        let mut seen_nodes = BTreeSet::new();
        for node in &self.nodes {
            if !is_valid_node_id(&node.node_id) {
                return Err(ProtocolError::Validation(
                    "net_bench node_id must be a valid node identifier".to_owned(),
                ));
            }
            if !seen_nodes.insert(node.node_id.as_str()) {
                return Err(ProtocolError::Validation(format!(
                    "duplicate net_bench node_id '{}'",
                    node.node_id
                )));
            }
            if node.samples.len() > MAX_NET_BENCH_SAMPLES_PER_NODE {
                return Err(ProtocolError::Validation(format!(
                    "node '{}' sample count exceeds maximum of {MAX_NET_BENCH_SAMPLES_PER_NODE}",
                    node.node_id
                )));
            }
            for sample in &node.samples {
                validate_net_bench_sample(sample)?;
            }
        }

        Ok(())
    }
}

fn validate_net_bench_sample(sample: &NetBenchSampleV1) -> Result<(), ProtocolError> {
    let valid_range = |v: f64, max: f64| v.is_finite() && v >= 0.0 && v <= max;
    if !valid_range(sample.rtt_p50_ms, 600_000.0)
        || !valid_range(sample.rtt_p95_ms, 600_000.0)
        || !valid_range(sample.jitter_ms, 600_000.0)
        || !valid_range(sample.bandwidth_mbps, 1_000_000.0)
    {
        return Err(ProtocolError::Validation(
            "net_bench sample metrics must be finite non-negative numbers within bounds".to_owned(),
        ));
    }
    if sample.rtt_p95_ms < sample.rtt_p50_ms {
        return Err(ProtocolError::Validation(
            "net_bench rtt_p95_ms cannot be less than rtt_p50_ms".to_owned(),
        ));
    }
    if sample.phase2_eligible && sample.verdict != NetVerdict::Green {
        return Err(ProtocolError::Validation(
            "phase2_eligible can only be true when verdict is 'green'".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_sha256(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    #[test]
    fn router_config_defaults_and_unknown_field_rejection() {
        let cfg = RouterConfigV1::default();
        assert_eq!(cfg.schema, ROUTER_CONFIG_SCHEMA_V1);
        assert_eq!(cfg.mode, NodeMode::Both);
        assert_eq!(cfg.preset, RoutingPreset::Balanced);
        assert!(!cfg.advanced_mode);
        assert!(cfg.mdns_enabled);
        assert!(!cfg.hourly_net_bench);
        assert_eq!(cfg.max_in_flight_per_worker, 1);
        assert!(cfg.validate().is_ok());

        let json = serde_json::to_string(&cfg).expect("serialize default config");
        let parsed = RouterConfigV1::from_bounded_json(&json).expect("parse default config");
        assert_eq!(parsed, cfg);

        let with_unknown = json.replacen('}', r#","rogue_field":true}"#, 1);
        assert!(matches!(
            RouterConfigV1::from_bounded_json(&with_unknown),
            Err(ProtocolError::InvalidJson(_))
        ));
    }

    #[test]
    fn router_config_rejects_oversized_and_invalid_ports() {
        let oversized = " ".repeat(MAX_ROUTER_CONFIG_BYTES + 1);
        assert!(matches!(
            RouterConfigV1::from_bounded_json(&oversized),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));

        let mut cfg = RouterConfigV1::default();
        cfg.lan_port = cfg.openai_api_port;
        assert!(matches!(cfg.validate(), Err(ProtocolError::Validation(_))));
    }

    #[test]
    fn node_identity_validates_fields_and_rejects_traversal_and_unknown() {
        let identity = NodeIdentityV1 {
            schema: NODE_IDENTITY_SCHEMA_V1.to_owned(),
            node_id: "a1b2c3d4e5f60718".to_owned(),
            display_name: "Desktop GPU".to_owned(),
            cert_sha256: sample_sha256('a'),
            cert_pem: "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n".to_owned(),
            private_key_file: "node_identity.key".to_owned(),
            created_at_unix_ms: 1_766_800_000_000,
        };
        let raw = serde_json::to_string(&identity).expect("serialize identity");
        assert_eq!(
            NodeIdentityV1::from_bounded_json(&raw).expect("parse identity"),
            identity
        );

        let mut bad = identity.clone();
        bad.private_key_file = "../escape.key".to_owned();
        assert!(bad.validate().is_err());

        let with_unknown = raw.replacen('}', r#","extra":1}"#, 1);
        assert!(NodeIdentityV1::from_bounded_json(&with_unknown).is_err());
    }

    #[test]
    fn paired_peers_supports_all_roles_and_rejects_duplicates_and_unknown() {
        let peers = PairedPeersV1 {
            schema: PAIRED_PEERS_SCHEMA_V1.to_owned(),
            peers: vec![
                PairedPeerV1 {
                    node_id: "worker01".to_owned(),
                    display_name: "Workstation".to_owned(),
                    role: PeerRole::Worker,
                    cert_sha256: sample_sha256('1'),
                    last_lan_addr: Some("192.168.1.40:4668".to_owned()),
                    status: PeerStatus::Active,
                    paired_at_unix_ms: 100,
                    revoked_at_unix_ms: None,
                },
                PairedPeerV1 {
                    node_id: "phone01".to_owned(),
                    display_name: "Mobile Observer".to_owned(),
                    role: PeerRole::Observer,
                    cert_sha256: sample_sha256('2'),
                    last_lan_addr: None,
                    status: PeerStatus::Paused,
                    paired_at_unix_ms: 200,
                    revoked_at_unix_ms: None,
                },
                PairedPeerV1 {
                    node_id: "ctrl01".to_owned(),
                    display_name: "Controller".to_owned(),
                    role: PeerRole::Controller,
                    cert_sha256: sample_sha256('3'),
                    last_lan_addr: None,
                    status: PeerStatus::Revoked,
                    paired_at_unix_ms: 200,
                    revoked_at_unix_ms: Some(300),
                },
            ],
        };
        let raw = serde_json::to_string(&peers).expect("serialize peers");
        assert_eq!(
            PairedPeersV1::from_bounded_json(&raw).expect("parse peers"),
            peers
        );

        let mut dup = peers.clone();
        dup.peers[1].cert_sha256 = dup.peers[0].cert_sha256.clone();
        assert!(dup.validate().is_err());

        let with_unknown = raw.replacen('}', r#","unexpected":true}"#, 1);
        assert!(PairedPeersV1::from_bounded_json(&with_unknown).is_err());
    }

    #[test]
    fn api_agents_validates_prefix_hash_and_caps() {
        let agents = ApiAgentsV1 {
            schema: API_AGENTS_SCHEMA_V1.to_owned(),
            agents: vec![ApiAgentV1 {
                id: "opencode".to_owned(),
                label: "OpenCode CLI".to_owned(),
                key_prefix: "spdr-opencode-a1b2".to_owned(),
                key_sha256: sample_sha256('f'),
                status: AgentStatus::Active,
                pinned_model: Some("auto".to_owned()),
                max_tokens_cap: Some(2048),
                requests_total: 10,
                requests_err: 1,
                created_at_unix_ms: 1000,
                last_seen_unix_ms: Some(2000),
            }],
        };
        let raw = serde_json::to_string(&agents).expect("serialize agents");
        assert_eq!(
            ApiAgentsV1::from_bounded_json(&raw).expect("parse agents"),
            agents
        );

        let mut bad_prefix = agents.clone();
        bad_prefix.agents[0].key_prefix = "invalid-key".to_owned();
        assert!(bad_prefix.validate().is_err());

        let mut bad_counts = agents.clone();
        bad_counts.agents[0].requests_err = 99;
        assert!(bad_counts.validate().is_err());

        let with_unknown = raw.replacen('}', r#","secret_plaintext":"nope"}"#, 1);
        assert!(ApiAgentsV1::from_bounded_json(&with_unknown).is_err());
    }

    #[test]
    fn net_bench_history_enforces_sample_cap_and_verdict_consistency() {
        let sample = NetBenchSampleV1 {
            measured_at_unix_ms: 1000,
            rtt_p50_ms: 0.7,
            rtt_p95_ms: 1.2,
            jitter_ms: 0.2,
            bandwidth_mbps: 920.0,
            verdict: NetVerdict::Green,
            reason: NetVerdictReason::OptimalLan,
            phase2_eligible: true,
        };
        let history = NetBenchHistoryV1 {
            schema: NET_BENCH_SCHEMA_V1.to_owned(),
            nodes: vec![NodeNetBenchHistoryV1 {
                node_id: "worker01".to_owned(),
                samples: vec![sample.clone()],
            }],
        };
        let raw = serde_json::to_string(&history).expect("serialize history");
        assert_eq!(
            NetBenchHistoryV1::from_bounded_json(&raw).expect("parse history"),
            history
        );

        let mut inconsistent = history.clone();
        inconsistent.nodes[0].samples[0].verdict = NetVerdict::Yellow;
        assert!(inconsistent.validate().is_err());

        let mut too_many = history;
        too_many.nodes[0].samples = vec![sample; MAX_NET_BENCH_SAMPLES_PER_NODE + 1];
        assert!(too_many.validate().is_err());
    }

    #[test]
    fn router_config_validates_model_capability_overrides_and_backwards_compat() {
        let mut cfg = RouterConfigV1::default();
        assert!(cfg.local_engines.model_overrides.is_empty());

        // Ensure JSON omitting `model_overrides` still parses cleanly.
        let legacy_json = serde_json::to_string(&cfg).expect("serialize default config");
        assert!(!legacy_json.contains("model_overrides"));
        let decoded = RouterConfigV1::from_bounded_json(&legacy_json).expect("decode legacy json");
        assert_eq!(decoded, cfg);

        cfg.local_engines
            .model_overrides
            .push(ModelCapabilityOverride {
                model: "qwen3:8b".to_owned(),
                supports_tools: Some(true),
                supports_embeddings: Some(false),
                context_length: Some(32_768),
            });
        let raw = serde_json::to_string(&cfg).expect("serialize with overrides");
        assert_eq!(
            RouterConfigV1::from_bounded_json(&raw).expect("parse with overrides"),
            cfg
        );

        let mut dup = cfg.clone();
        dup.local_engines
            .model_overrides
            .push(ModelCapabilityOverride {
                model: "qwen3:8b".to_owned(),
                supports_tools: Some(false),
                supports_embeddings: None,
                context_length: None,
            });
        assert!(dup.validate().is_err());

        let mut zero_ctx = cfg;
        zero_ctx.local_engines.model_overrides[0].context_length = Some(0);
        assert!(zero_ctx.validate().is_err());
    }

    #[test]
    fn router_config_validates_desktop_config_dir_syntactically() {
        let mut cfg = RouterConfigV1::default();
        assert!(cfg.desktop_config_dir.is_none());

        // Legacy JSON omitting `desktop_config_dir` parses cleanly.
        let legacy_json = serde_json::to_string(&cfg).expect("serialize default config");
        assert!(!legacy_json.contains("desktop_config_dir"));
        let decoded = RouterConfigV1::from_bounded_json(&legacy_json).expect("decode legacy");
        assert_eq!(decoded.desktop_config_dir, None);

        for valid in [
            "/opt/speedia-portable/data/config",
            r"C:\SpeedIA\data\config",
            "D:/SpeedIA/data/config",
        ] {
            cfg.desktop_config_dir = Some(valid.to_owned());
            assert!(cfg.validate().is_ok(), "expected valid path: {valid}");
        }

        for invalid in [
            "",
            "relative/path/config",
            "./data/config",
            r"\\server\share\config",
            r"\\?\C:\SpeedIA\data\config",
            "//server/share/config",
            "/opt/speedia/../secret",
            r"C:\SpeedIA\..\secret",
            "C:\\SpeedIA\r\nconfig",
            "C:\\SpeedIA\0config",
            "/opt/speedia\u{202e}config",
        ] {
            cfg.desktop_config_dir = Some(invalid.to_owned());
            let err = cfg
                .validate()
                .expect_err(&format!("expected invalid path: {invalid:?}"));
            if !invalid.is_empty() {
                assert!(
                    !err.to_string().contains(invalid),
                    "error message must not echo raw desktop_config_dir"
                );
            }
        }
    }
}
