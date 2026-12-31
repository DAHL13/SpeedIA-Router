//! Sanitized JSON view models and payload builders for `/api/v1/status`, `/api/v1/nodes`, and
//! agent endpoints (zero prompt bodies, model outputs, or API key secrets).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Value, json};
use speedia_router_protocol::{
    AgentStatus, ApiAgentV1, EngineKind, NETWORK_VERSION, NetBenchSampleV1, NodeRuntimeState,
    PeerRole, PeerStatus, WaitingStatus,
};

use crate::local_api::routes::LocalApiState;
use crate::worker::LocalEngineHint;

#[derive(Serialize)]
pub(crate) struct SanitizedAgentSummary {
    pub(super) id: String,
    label: String,
    key_prefix: String,
    status: AgentStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pinned_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens_cap: Option<u32>,
    requests_total: u64,
    requests_err: u64,
    created_at_unix_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_seen_unix_ms: Option<u64>,
}

impl From<ApiAgentV1> for SanitizedAgentSummary {
    fn from(a: ApiAgentV1) -> Self {
        Self {
            id: a.id,
            label: a.label,
            key_prefix: a.key_prefix,
            status: a.status,
            pinned_model: a.pinned_model,
            max_tokens_cap: a.max_tokens_cap,
            requests_total: a.requests_total,
            requests_err: a.requests_err,
            created_at_unix_ms: a.created_at_unix_ms,
            last_seen_unix_ms: a.last_seen_unix_ms,
        }
    }
}

#[derive(Serialize)]
struct NodeModelView {
    id: String,
    engine: EngineKind,
    supports_tools: bool,
    supports_embeddings: bool,
    loaded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_length: Option<u32>,
}

#[derive(Serialize)]
struct NodeCardView {
    node_id: String,
    display_name: String,
    is_local: bool,
    connected: bool,
    state: NodeRuntimeState,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer_status: Option<PeerStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<PeerRole>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_lan_addr: Option<String>,
    in_flight: usize,
    queued: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    rtt_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rtt_passive_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens_per_sec: Option<f64>,
    requests_ok: u64,
    requests_err: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_waiting: Option<WaitingStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_bench: Option<NetBenchSampleV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_engine_hint: Option<LocalEngineHint>,
    models: Vec<NodeModelView>,
}

pub(super) fn build_nodes_payload(state: &LocalApiState) -> Value {
    let snapshots = state.coordinator.nodes_snapshot();
    let metrics = state.coordinator.metrics_snapshot();
    let peers = state.coordinator.peers().list_peers().unwrap_or_default();

    let mut metric_by_id: HashMap<&str, _> = HashMap::new();
    for m in &metrics.nodes {
        metric_by_id.insert(m.node_id.as_str(), m);
    }

    let mut peer_by_id: HashMap<&str, _> = HashMap::new();
    for p in &peers {
        peer_by_id.insert(p.node_id.as_str(), p);
    }

    let mut seen_ids = std::collections::BTreeSet::new();
    let mut nodes: Vec<NodeCardView> = Vec::new();

    for snap in snapshots {
        seen_ids.insert(snap.node_id.clone());
        let peer = peer_by_id.get(snap.node_id.as_str()).copied();
        let m = metric_by_id.get(snap.node_id.as_str()).copied();
        let last_bench = m.and_then(|x| x.last_bench.clone()).or_else(|| {
            state
                .bench_store
                .as_ref()
                .and_then(|s| s.latest_for_node(&snap.node_id))
        });
        let connected = snap.is_local || snap.state != NodeRuntimeState::Offline;
        let models = snap
            .models
            .into_iter()
            .map(|md| NodeModelView {
                id: md.id,
                engine: md.engine,
                supports_tools: md.supports_tools,
                supports_embeddings: md.supports_embeddings,
                loaded: md.loaded,
                context_length: md.context_length,
            })
            .collect();

        let local_engine_hint = if snap.is_local {
            state.coordinator.local_engine_hint()
        } else {
            None
        };

        nodes.push(NodeCardView {
            node_id: snap.node_id,
            display_name: snap.display_name,
            is_local: snap.is_local,
            connected,
            state: snap.state,
            peer_status: peer.map(|p| p.status),
            role: peer.map(|p| p.role),
            last_lan_addr: peer.and_then(|p| p.last_lan_addr.clone()),
            in_flight: usize::from(snap.in_flight),
            queued: m.map_or(0, |x| x.queued),
            rtt_ms: snap.metrics.rtt_ms,
            rtt_passive_ms: m.and_then(|x| x.rtt_passive_ms),
            ttft_ms: snap.metrics.ttft_ms,
            tokens_per_sec: snap.metrics.tokens_per_sec,
            requests_ok: m.map_or(0, |x| x.requests_ok),
            requests_err: m.map_or(0, |x| x.requests_err),
            last_waiting: m.and_then(|x| x.last_waiting.clone()),
            last_bench,
            local_engine_hint,
            models,
        });
    }

    // Include paired peers not currently registered in the Coordinator's live map.
    for peer in peers {
        if seen_ids.contains(&peer.node_id) {
            continue;
        }
        let last_bench = state
            .bench_store
            .as_ref()
            .and_then(|s| s.latest_for_node(&peer.node_id));
        let state_val = match peer.status {
            PeerStatus::Paused => NodeRuntimeState::Paused,
            PeerStatus::Active | PeerStatus::Revoked => NodeRuntimeState::Offline,
        };
        nodes.push(NodeCardView {
            node_id: peer.node_id,
            display_name: peer.display_name,
            is_local: false,
            connected: false,
            state: state_val,
            peer_status: Some(peer.status),
            role: Some(peer.role),
            last_lan_addr: peer.last_lan_addr,
            in_flight: 0,
            queued: 0,
            rtt_ms: None,
            rtt_passive_ms: None,
            ttft_ms: None,
            tokens_per_sec: None,
            requests_ok: 0,
            requests_err: 0,
            last_waiting: None,
            last_bench,
            local_engine_hint: None,
            models: Vec::new(),
        });
    }

    nodes.sort_by(|a, b| {
        b.is_local
            .cmp(&a.is_local)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    json!({ "nodes": nodes })
}

pub(super) fn build_status_payload(state: &LocalApiState) -> Value {
    let cfg = state.coordinator.router_config();
    let snap = state.coordinator.status_snapshot();
    let active_workers_count = snap
        .workers
        .iter()
        .filter(|w| w.state != NodeRuntimeState::Offline && w.state != NodeRuntimeState::Paused)
        .count();

    json!({
        "app_version": state.app_version,
        "network_version": NETWORK_VERSION,
        "node_id": state.coordinator.identity().node_id(),
        "display_name": state.coordinator.identity().display_name(),
        "mode": cfg.mode,
        "preset": cfg.preset,
        "preferred_node_id": cfg.preferred_node_id,
        "advanced_mode": cfg.advanced_mode,
        "openai_api_port": cfg.openai_api_port,
        "openai_api_addr": format!("http://127.0.0.1:{}/v1", cfg.openai_api_port),
        "web_panel_port": state.auth.bound_port(),
        "lan_port": cfg.lan_port,
        "require_agent_key": cfg.require_agent_key,
        "mdns_enabled": state.is_mdns_effective(&cfg),
        "hourly_net_bench": cfg.hourly_net_bench,
        "max_in_flight_per_worker": cfg.max_in_flight_per_worker,
        "max_queue_depth": cfg.max_queue_depth,
        "preferred_lan_interface": cfg.preferred_lan_interface,
        "model_aliases_count": cfg.model_aliases.len(),
        "queued_requests": snap.queued_requests,
        "peers_fail_closed": snap.peers_fail_closed,
        "agents_fail_closed": snap.agents_fail_closed,
        "workers_count": snap.workers.len(),
        "active_workers_count": active_workers_count,
    })
}
