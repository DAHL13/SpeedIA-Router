//! Privacy-safe in-memory live inference metrics registry and token-rate helpers.
//!
//! Never stores prompt text, response bodies, or plaintext API key secrets.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use speedia_router_protocol::{ApiAgentV1, NetBenchSampleV1, NodeRuntimeState, WaitingStatus};

use crate::routing::NodeSnapshot;

/// Maximum number of recent metadata-only activity entries retained in memory.
pub const MAX_RECENT_ACTIVITY: usize = 64;

/// Terminal outcome recorded for a recent routing activity entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityOutcome {
    Ok,
    Error,
    Cancelled,
}

/// Metadata-only record of a completed inference request (zero prompt/reply text).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityRecord {
    pub timestamp_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub node_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_sec: Option<f64>,
    pub status: ActivityOutcome,
}

/// Live per-node metrics snapshot for CLI `status --metrics` and Stage 5+ `/api/*`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeLiveMetrics {
    pub node_id: String,
    pub display_name: String,
    pub is_local: bool,
    pub state: NodeRuntimeState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_passive_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_sec: Option<f64>,
    pub in_flight: usize,
    pub queued: usize,
    pub requests_ok: u64,
    pub requests_err: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_waiting: Option<WaitingStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_bench: Option<NetBenchSampleV1>,
}

/// Aggregate per-agent request counters (never contains key hashes or plaintext secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLiveMetrics {
    pub agent_id: String,
    pub label: String,
    pub requests_total: u64,
    pub requests_err: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_unix_ms: Option<u64>,
}

/// Point-in-time live metrics snapshot combining nodes, agents, and bounded recent activity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveMetricsSnapshot {
    pub captured_at_unix_ms: u64,
    pub queued_requests: usize,
    pub nodes: Vec<NodeLiveMetrics>,
    pub agents: Vec<AgentLiveMetrics>,
    pub recent_activity: Vec<ActivityRecord>,
}

#[derive(Debug, Default)]
struct NodeAccum {
    requests_ok: u64,
    requests_err: u64,
    queued: usize,
    rtt_passive_ms: Option<f64>,
    last_waiting: Option<WaitingStatus>,
    last_bench: Option<NetBenchSampleV1>,
}

#[derive(Debug, Default)]
struct RegistryState {
    nodes: HashMap<String, NodeAccum>,
    recent_activity: VecDeque<ActivityRecord>,
}

/// Thread-safe in-memory registry tracking live node/agent telemetry without prompt text.
#[derive(Debug, Default)]
pub struct MetricsRegistry {
    state: Mutex<RegistryState>,
}

impl MetricsRegistry {
    /// Creates an empty [`MetricsRegistry`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the passive heartbeat RTT exponential moving average for `node_id`.
    pub fn record_passive_rtt(&self, node_id: &str, rtt_ms: f64) {
        if !rtt_ms.is_finite() || rtt_ms < 0.0 {
            return;
        }
        if let Ok(mut guard) = self.state.lock() {
            let entry = guard.nodes.entry(node_id.to_owned()).or_default();
            entry.rtt_passive_ms = Some(match entry.rtt_passive_ms {
                Some(prev) => prev * 0.7 + rtt_ms * 0.3,
                None => rtt_ms,
            });
        }
    }

    /// Records the most recent structured [`WaitingStatus`] event for its target node.
    pub fn record_waiting(&self, status: &WaitingStatus) {
        let Some(node_id) = status.node_id.as_deref() else {
            return;
        };
        if let Ok(mut guard) = self.state.lock() {
            let entry = guard.nodes.entry(node_id.to_owned()).or_default();
            entry.last_waiting = Some(status.clone());
        }
    }

    /// Increments the queued-request counter attributed to `node_id`.
    pub fn increment_queued(&self, node_id: &str) {
        if let Ok(mut guard) = self.state.lock() {
            let entry = guard.nodes.entry(node_id.to_owned()).or_default();
            entry.queued = entry.queued.saturating_add(1);
        }
    }

    /// Decrements the queued-request counter attributed to `node_id`.
    pub fn decrement_queued(&self, node_id: &str) {
        if let Ok(mut guard) = self.state.lock()
            && let Some(entry) = guard.nodes.get_mut(node_id)
        {
            entry.queued = entry.queued.saturating_sub(1);
        }
    }

    /// Increments per-node `requests_ok` or `requests_err`.
    pub fn record_node_outcome(&self, node_id: &str, ok: bool) {
        if let Ok(mut guard) = self.state.lock() {
            let entry = guard.nodes.entry(node_id.to_owned()).or_default();
            if ok {
                entry.requests_ok = entry.requests_ok.saturating_add(1);
            } else {
                entry.requests_err = entry.requests_err.saturating_add(1);
            }
        }
    }

    /// Stores the latest LAN benchmark sample for `node_id`.
    pub fn record_bench_sample(&self, node_id: &str, sample: NetBenchSampleV1) {
        if let Ok(mut guard) = self.state.lock() {
            let entry = guard.nodes.entry(node_id.to_owned()).or_default();
            entry.last_bench = Some(sample);
        }
    }

    /// Appends a metadata-only [`ActivityRecord`] to the bounded ring buffer.
    pub fn record_activity(&self, record: ActivityRecord) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.recent_activity.len() >= MAX_RECENT_ACTIVITY {
                guard.recent_activity.pop_front();
            }
            guard.recent_activity.push_back(record);
        }
    }

    /// Produces a sorted, privacy-safe [`LiveMetricsSnapshot`].
    pub fn snapshot(
        &self,
        captured_at_unix_ms: u64,
        queued_requests: usize,
        nodes: &[NodeSnapshot],
        agents: &[ApiAgentV1],
    ) -> LiveMetricsSnapshot {
        let guard = self.state.lock().ok();
        let mut node_metrics: Vec<NodeLiveMetrics> = nodes
            .iter()
            .map(|n| {
                let accum = guard.as_ref().and_then(|g| g.nodes.get(&n.node_id));
                NodeLiveMetrics {
                    node_id: n.node_id.clone(),
                    display_name: n.display_name.clone(),
                    is_local: n.is_local,
                    state: n.state,
                    rtt_ms: n.metrics.rtt_ms,
                    rtt_passive_ms: accum.and_then(|a| a.rtt_passive_ms),
                    ttft_ms: n.metrics.ttft_ms,
                    tokens_per_sec: n.metrics.tokens_per_sec,
                    in_flight: usize::from(n.in_flight),
                    queued: accum.map_or(0, |a| a.queued),
                    requests_ok: accum.map_or(0, |a| a.requests_ok),
                    requests_err: accum.map_or(0, |a| a.requests_err),
                    last_waiting: accum.and_then(|a| a.last_waiting.clone()),
                    last_bench: accum.and_then(|a| a.last_bench.clone()),
                }
            })
            .collect();
        node_metrics.sort_by(|a, b| a.node_id.cmp(&b.node_id));

        let mut agent_metrics: Vec<AgentLiveMetrics> = agents
            .iter()
            .map(|a| AgentLiveMetrics {
                agent_id: a.id.clone(),
                label: a.label.clone(),
                requests_total: a.requests_total,
                requests_err: a.requests_err,
                last_seen_unix_ms: a.last_seen_unix_ms,
            })
            .collect();
        agent_metrics.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));

        let recent_activity = guard
            .as_ref()
            .map(|g| g.recent_activity.iter().cloned().collect())
            .unwrap_or_default();

        LiveMetricsSnapshot {
            captured_at_unix_ms,
            queued_requests,
            nodes: node_metrics,
            agents: agent_metrics,
            recent_activity,
        }
    }
}

/// Token counts extracted from a streamed SSE chunk without retaining any text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SseTokenStats {
    pub delta_events: u64,
    pub usage_completion_tokens: Option<u64>,
}

/// Counts generation delta events and optional `usage.completion_tokens` in an SSE payload chunk.
///
/// Discards all text immediately; only integer counters are returned.
pub fn count_sse_chunk_tokens(chunk_data: &str) -> SseTokenStats {
    let mut stats = SseTokenStats::default();
    for line in chunk_data.lines() {
        let Some(rest) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let payload = rest.trim();
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            continue;
        };
        if let Some(usage_tokens) = value
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64)
        {
            stats.usage_completion_tokens = Some(usage_tokens);
        }
        let has_delta = value
            .pointer("/choices/0/delta")
            .is_some_and(delta_has_generated_payload);
        if has_delta {
            stats.delta_events = stats.delta_events.saturating_add(1);
        }
    }
    stats
}

fn delta_has_generated_payload(delta: &Value) -> bool {
    let has_content = delta
        .get("content")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let has_reasoning = delta
        .get("reasoning_content")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let has_tools = delta
        .get("tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    has_content || has_reasoning || has_tools
}

/// Estimates generated completion tokens from a buffered OpenAI JSON response body.
///
/// Prefers `usage.completion_tokens` when present; otherwise falls back to a lightweight
/// character-count heuristic (`chars / 4`, min `1`) without retaining response text.
pub fn estimate_buffered_completion_tokens(body: &[u8]) -> Option<u64> {
    let value: Value = serde_json::from_slice(body).ok()?;
    if let Some(usage_tokens) = value
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        && usage_tokens > 0
    {
        return Some(usage_tokens);
    }
    if let Some(content) = value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        && !content.is_empty()
    {
        let est = (content.chars().count() as u64 / 4).max(1);
        return Some(est);
    }
    if value
        .pointer("/choices/0/message/tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return Some(1);
    }
    None
}

/// Computes `tokens / elapsed_secs` when inputs are finite and above a minimal time floor.
pub fn compute_tokens_per_sec(tokens: u64, elapsed_secs: f64) -> Option<f64> {
    if tokens == 0 || !elapsed_secs.is_finite() || elapsed_secs < 1e-4 {
        return None;
    }
    let tps = tokens as f64 / elapsed_secs;
    if tps.is_finite() && tps > 0.0 {
        Some(tps)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use speedia_router_protocol::{AgentStatus, WaitingReason};

    use crate::routing::NodeMetrics;

    use super::*;

    #[test]
    fn registry_tracks_counters_passive_rtt_waiting_and_caps_activity() {
        let reg = MetricsRegistry::new();
        reg.record_passive_rtt("worker01", 10.0);
        reg.record_passive_rtt("worker01", 20.0);
        reg.record_passive_rtt("worker01", f64::NAN);
        reg.increment_queued("worker01");
        reg.increment_queued("worker01");
        reg.decrement_queued("worker01");
        reg.record_node_outcome("worker01", true);
        reg.record_node_outcome("worker01", false);
        reg.record_waiting(&WaitingStatus {
            request_id: "req-1".to_owned(),
            reason: WaitingReason::Queued,
            node_id: Some("worker01".to_owned()),
            queue_position: Some(1),
            elapsed_ms: Some(12),
        });

        for i in 0..(MAX_RECENT_ACTIVITY + 10) {
            reg.record_activity(ActivityRecord {
                timestamp_unix_ms: i as u64,
                agent_id: Some("opencode".to_owned()),
                node_id: "worker01".to_owned(),
                model: "qwen3-8b".to_owned(),
                ttft_ms: Some(120.0),
                tokens_per_sec: Some(42.5),
                status: ActivityOutcome::Ok,
            });
        }

        let nodes = vec![NodeSnapshot {
            node_id: "worker01".to_owned(),
            display_name: "GPU Box".to_owned(),
            is_local: false,
            state: NodeRuntimeState::Ready,
            in_flight: 1,
            models: Vec::new(),
            hw_profile: None,
            metrics: NodeMetrics {
                rtt_ms: Some(13.0),
                ttft_ms: Some(100.0),
                tokens_per_sec: Some(45.0),
                ..NodeMetrics::default()
            },
        }];
        let agents = vec![ApiAgentV1 {
            id: "opencode".to_owned(),
            label: "OpenCode".to_owned(),
            key_prefix: "spdr-opencode".to_owned(),
            key_sha256: "a".repeat(64),
            status: AgentStatus::Active,
            pinned_model: None,
            max_tokens_cap: Some(1024),
            requests_total: 10,
            requests_err: 1,
            created_at_unix_ms: 1,
            last_seen_unix_ms: Some(99),
        }];

        let snap = reg.snapshot(1_000, 1, &nodes, &agents);
        assert_eq!(snap.recent_activity.len(), MAX_RECENT_ACTIVITY);
        assert_eq!(snap.recent_activity[0].timestamp_unix_ms, 10);
        assert_eq!(snap.nodes[0].queued, 1);
        assert_eq!(snap.nodes[0].requests_ok, 1);
        assert_eq!(snap.nodes[0].requests_err, 1);
        assert!((snap.nodes[0].rtt_passive_ms.expect("ema") - 13.0).abs() < 1e-9);
        assert_eq!(
            snap.nodes[0].last_waiting.as_ref().expect("wait").reason,
            WaitingReason::Queued
        );

        let json = serde_json::to_string(&snap).expect("serialize metrics snapshot");
        assert!(!json.contains(&"a".repeat(64)));
    }

    #[test]
    fn token_helpers_parse_sse_usage_and_buffered_responses() {
        let chunk = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"c1\"}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"completion_tokens\":17}}\n\n",
            "data: [DONE]\n\n"
        );
        let stats = count_sse_chunk_tokens(chunk);
        assert_eq!(stats.delta_events, 2);
        assert_eq!(stats.usage_completion_tokens, Some(17));

        let buffered_usage =
            br#"{"choices":[{"message":{"content":"hello world"}}],"usage":{"completion_tokens":9}}"#;
        assert_eq!(estimate_buffered_completion_tokens(buffered_usage), Some(9));

        let buffered_est = br#"{"choices":[{"message":{"content":"123456789012"}}]}"#;
        assert_eq!(estimate_buffered_completion_tokens(buffered_est), Some(3));

        assert!((compute_tokens_per_sec(50, 2.0).expect("tps") - 25.0).abs() < 1e-9);
        assert!(compute_tokens_per_sec(0, 2.0).is_none());
        assert!(compute_tokens_per_sec(50, 0.0).is_none());
    }
}
