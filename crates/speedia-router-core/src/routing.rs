//! Pure, deterministic routing policy engine for SpeedIA Router.
//!
//! Zero I/O, zero async, and zero stored prompt text:
//! - Monotonic request weight classifier (`Light` vs `Heavy`) with per-conversation high-water mark.
//! - Ephemeral in-memory conversation affinity keyed by salted SHA-256 of the opening turn.
//! - Three Simple Mode presets (`Balanced`, `Fastest`, `PreferredNode`).
//! - Built-in aliases (`auto`, `speedia/fast`, `speedia/heavy`) and custom `fallback_chain` rules.
//! - Tool-calling capability enforcement and embedding model routing.
//! - Saturation detection (`max_in_flight_per_worker` and TTFT threshold) with `WaitingReason` hints.

use std::collections::{BTreeSet, HashMap};

use ring::digest::{Context as DigestContext, SHA256};
use serde_json::Value;
use speedia_router_protocol::{
    EngineKind, GpuMemoryType, HwProfileV1, ModelDescriptor, NodeRuntimeState, RouterConfigV1,
    RoutingPreset, WaitingReason,
};
use thiserror::Error;

/// Built-in alias delegating model selection to the active routing preset.
pub const AUTO_MODEL_ALIAS: &str = "auto";

/// Built-in alias forcing speed-first selection (`Fastest` scoring).
pub const FAST_MODEL_ALIAS: &str = "speedia/fast";

/// Built-in alias forcing capability-first selection (`Heavy` scoring).
pub const HEAVY_MODEL_ALIAS: &str = "speedia/heavy";

/// Total character count threshold promoting a request to [`RequestWeight::Heavy`].
pub const DEFAULT_HEAVY_CHARS_THRESHOLD: usize = 1_200;

/// Message count threshold promoting a request to [`RequestWeight::Heavy`].
pub const DEFAULT_HEAVY_MESSAGES_THRESHOLD: usize = 6;

/// Short `max_tokens` hint threshold typical of quick autocompletions (stays `Light` unless heavy).
pub const DEFAULT_SHORT_MAX_TOKENS_THRESHOLD: u32 = 128;

/// Default TTFT threshold (ms) at which a worker is considered saturated.
pub const DEFAULT_TTFT_SATURATION_MS: f64 = 5_000.0;

/// Default conversation affinity entry TTL (30 minutes).
pub const DEFAULT_AFFINITY_TTL_MS: u64 = 30 * 60 * 1_000;

/// Default maximum number of cached conversation affinity entries.
pub const DEFAULT_AFFINITY_MAX_ENTRIES: usize = 1_024;

/// Classified request complexity weight.
///
/// Ordered so `Light < Heavy` to support monotonic high-water promotion across a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RequestWeight {
    Light,
    Heavy,
}

/// Structural metadata extracted from a chat completion request without retaining any text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestShape {
    pub message_count: usize,
    pub total_chars: usize,
    pub has_code_block: bool,
    pub requires_tools: bool,
    pub max_tokens: Option<u32>,
    pub conversation_key: Option<[u8; 32]>,
}

impl RequestShape {
    /// Extracts structural metadata and an ephemeral salted conversation key from a chat JSON body.
    ///
    /// Never stores prompt strings or message contents inside the returned struct.
    pub fn from_chat_json(value: &Value, salt: &[u8; 32]) -> Self {
        let mut message_count = 0usize;
        let mut total_chars = 0usize;
        let mut has_code_block = false;
        let mut conversation_key = None;

        if let Some(messages) = value.get("messages").and_then(Value::as_array) {
            message_count = messages.len();
            let mut key_hasher = DigestContext::new(&SHA256);
            key_hasher.update(salt);
            let mut hashed_any = false;
            let mut saw_user_message = false;

            for msg in messages {
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
                if !saw_user_message {
                    key_hasher.update(role.as_bytes());
                    key_hasher.update(&[0]);
                }

                if let Some(content) = msg.get("content") {
                    accumulate_content_stats(
                        content,
                        &mut total_chars,
                        &mut has_code_block,
                        if !saw_user_message {
                            Some(&mut key_hasher)
                        } else {
                            None
                        },
                    );
                    hashed_any = true;
                } else if !saw_user_message {
                    hashed_any = true;
                }

                if !saw_user_message {
                    key_hasher.update(&[0xff]);
                    if role.eq_ignore_ascii_case("user") {
                        saw_user_message = true;
                    }
                }
            }

            if hashed_any {
                let digest = key_hasher.finish();
                let mut key = [0_u8; 32];
                key.copy_from_slice(digest.as_ref());
                conversation_key = Some(key);
            }
        }

        let requires_tools = json_requires_tools(value);
        let max_tokens = extract_max_tokens(value);

        Self {
            message_count,
            total_chars,
            has_code_block,
            requires_tools,
            max_tokens,
            conversation_key,
        }
    }
}

fn accumulate_content_stats(
    content: &Value,
    total_chars: &mut usize,
    has_code_block: &mut bool,
    mut hasher: Option<&mut DigestContext>,
) {
    match content {
        Value::String(s) => {
            *total_chars = total_chars.saturating_add(s.chars().count());
            if !*has_code_block && s.contains("```") {
                *has_code_block = true;
            }
            if let Some(h) = hasher.as_deref_mut() {
                h.update(s.as_bytes());
            }
        }
        Value::Array(parts) => {
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    *total_chars = total_chars.saturating_add(text.chars().count());
                    if !*has_code_block && text.contains("```") {
                        *has_code_block = true;
                    }
                    if let Some(h) = hasher.as_deref_mut() {
                        h.update(text.as_bytes());
                    }
                }
            }
        }
        _ => {}
    }
}

/// Returns `true` when a chat JSON payload requires tool-calling support.
pub fn json_requires_tools(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };

    let choice = obj.get("tool_choice");
    if choice
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("none"))
    {
        return false;
    }

    if obj
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
    {
        return true;
    }

    match choice {
        Some(Value::Object(_)) => true,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("required") => true,
        _ => false,
    }
}

fn extract_max_tokens(value: &Value) -> Option<u32> {
    value
        .get("max_completion_tokens")
        .or_else(|| value.get("max_tokens"))
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
}

/// Pure, strictly monotonic request weight classifier.
///
/// Every condition that promotes a request to [`RequestWeight::Heavy`] (`requires_tools`,
/// `has_code_block`, `total_chars`, `message_count`) is non-decreasing as messages are appended.
/// Short `max_tokens` (`<= 128`) stays `Light` unless a heavy trigger is present.
pub fn classify_request_weight(shape: &RequestShape) -> RequestWeight {
    if shape.requires_tools
        || shape.has_code_block
        || shape.total_chars >= DEFAULT_HEAVY_CHARS_THRESHOLD
        || shape.message_count >= DEFAULT_HEAVY_MESSAGES_THRESHOLD
    {
        RequestWeight::Heavy
    } else {
        // Includes short `max_tokens <= DEFAULT_SHORT_MAX_TOKENS_THRESHOLD` without heavy triggers.
        RequestWeight::Light
    }
}

#[derive(Debug, Clone)]
struct AffinityEntry {
    node_id: String,
    model_id: String,
    high_water_weight: RequestWeight,
    last_used_unix_ms: u64,
}

/// Bounded in-memory table mapping salted conversation prefix hashes to node/model affinity
/// and a monotonic [`RequestWeight`] high-water mark.
#[derive(Debug)]
pub struct AffinityTable {
    salt: [u8; 32],
    ttl_ms: u64,
    max_entries: usize,
    entries: HashMap<[u8; 32], AffinityEntry>,
}

impl AffinityTable {
    /// Creates an [`AffinityTable`] using a fresh OS CSPRNG salt.
    pub fn new(ttl_ms: u64, max_entries: usize) -> Self {
        let mut salt = [0_u8; 32];
        let _ = getrandom::getrandom(&mut salt);
        Self::with_salt(salt, ttl_ms, max_entries)
    }

    /// Creates an [`AffinityTable`] with an explicit deterministic salt (for pure unit tests).
    pub fn with_salt(salt: [u8; 32], ttl_ms: u64, max_entries: usize) -> Self {
        Self {
            salt,
            ttl_ms: ttl_ms.max(1_000),
            max_entries: max_entries.max(1),
            entries: HashMap::new(),
        }
    }

    /// Returns the ephemeral per-instance hashing salt.
    pub fn salt(&self) -> &[u8; 32] {
        &self.salt
    }

    /// Drops entries older than `ttl_ms`.
    pub fn prune_expired(&mut self, now_unix_ms: u64) {
        let ttl = self.ttl_ms;
        self.entries
            .retain(|_, entry| now_unix_ms.saturating_sub(entry.last_used_unix_ms) <= ttl);
    }

    /// Returns the stored monotonic high-water weight for an unexpired conversation key.
    pub fn high_water_weight(
        &mut self,
        conversation_key: [u8; 32],
        now_unix_ms: u64,
    ) -> Option<RequestWeight> {
        self.prune_expired(now_unix_ms);
        self.entries
            .get(&conversation_key)
            .map(|e| e.high_water_weight)
    }

    /// Returns the monotonic effective weight (`max(previous high-water mark, current weight)`).
    pub fn effective_weight(
        &mut self,
        conversation_key: Option<[u8; 32]>,
        current_weight: RequestWeight,
        now_unix_ms: u64,
    ) -> RequestWeight {
        self.prune_expired(now_unix_ms);
        let Some(key) = conversation_key else {
            return current_weight;
        };
        match self.entries.get(&key) {
            Some(entry) => entry.high_water_weight.max(current_weight),
            None => current_weight,
        }
    }

    /// Looks up the preferred `(node_id, model_id)` for a conversation key if unexpired.
    pub fn get(&mut self, conversation_key: [u8; 32], now_unix_ms: u64) -> Option<(&str, &str)> {
        self.prune_expired(now_unix_ms);
        self.entries
            .get(&conversation_key)
            .map(|e| (e.node_id.as_str(), e.model_id.as_str()))
    }

    /// Records node/model affinity and monotonically updates the conversation's high-water weight.
    pub fn record(
        &mut self,
        conversation_key: [u8; 32],
        node_id: &str,
        model_id: &str,
        weight: RequestWeight,
        now_unix_ms: u64,
    ) {
        self.prune_expired(now_unix_ms);
        if let Some(existing) = self.entries.get_mut(&conversation_key) {
            existing.node_id = node_id.to_owned();
            existing.model_id = model_id.to_owned();
            existing.high_water_weight = existing.high_water_weight.max(weight);
            existing.last_used_unix_ms = now_unix_ms;
            return;
        }

        if self.entries.len() >= self.max_entries
            && let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used_unix_ms)
                .map(|(k, _)| *k)
        {
            self.entries.remove(&oldest_key);
        }

        self.entries.insert(
            conversation_key,
            AffinityEntry {
                node_id: node_id.to_owned(),
                model_id: model_id.to_owned(),
                high_water_weight: weight,
                last_used_unix_ms: now_unix_ms,
            },
        );
    }
}

/// Live latency/throughput/health telemetry tracked per Worker node.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeMetrics {
    pub rtt_ms: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub tokens_per_sec: Option<f64>,
    pub consecutive_failures: u32,
    pub cooldown_until_unix_ms: Option<u64>,
}

impl NodeMetrics {
    /// Returns `true` when the node is currently inside a temporary failure cooldown window.
    pub fn is_in_cooldown(&self, now_unix_ms: u64) -> bool {
        self.cooldown_until_unix_ms
            .is_some_and(|until| now_unix_ms < until)
    }

    /// Records a measured TTFT sample using an exponential moving average.
    pub fn record_ttft_ms(&mut self, sample_ms: f64) {
        if !sample_ms.is_finite() || sample_ms < 0.0 {
            return;
        }
        self.ttft_ms = Some(match self.ttft_ms {
            Some(prev) => prev * 0.7 + sample_ms * 0.3,
            None => sample_ms,
        });
    }

    /// Records a measured RTT sample using an exponential moving average.
    pub fn record_rtt_ms(&mut self, sample_ms: f64) {
        if !sample_ms.is_finite() || sample_ms < 0.0 {
            return;
        }
        self.rtt_ms = Some(match self.rtt_ms {
            Some(prev) => prev * 0.7 + sample_ms * 0.3,
            None => sample_ms,
        });
    }

    /// Records a measured generation throughput sample (`tok/s`) using an exponential moving average.
    pub fn record_tokens_per_sec(&mut self, sample_tps: f64) {
        if !sample_tps.is_finite() || sample_tps <= 0.0 {
            return;
        }
        self.tokens_per_sec = Some(match self.tokens_per_sec {
            Some(prev) => prev * 0.7 + sample_tps * 0.3,
            None => sample_tps,
        });
    }

    /// Records a successful request, clearing failure count and cooldown.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.cooldown_until_unix_ms = None;
    }

    /// Records a pre-first-token failure and sets a bounded exponential cooldown.
    pub fn record_failure(&mut self, now_unix_ms: u64) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let shift = self.consecutive_failures.saturating_sub(1).min(5);
        let cooldown_ms = (2_000_u64.saturating_mul(1_u64 << shift)).min(30_000);
        self.cooldown_until_unix_ms = Some(now_unix_ms.saturating_add(cooldown_ms));
    }
}

/// Snapshot of a Worker node consumed by the pure [`RoutingEngine`].
#[derive(Debug, Clone)]
pub struct NodeSnapshot {
    pub node_id: String,
    pub display_name: String,
    pub is_local: bool,
    pub state: NodeRuntimeState,
    pub in_flight: u16,
    pub models: Vec<ModelDescriptor>,
    pub hw_profile: Option<HwProfileV1>,
    pub metrics: NodeMetrics,
}

/// Single ordered routing candidate (first entry is primary; remaining entries are failover).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteCandidate {
    pub node_id: String,
    pub model_id: String,
    pub engine: EngineKind,
    pub loaded: bool,
    pub saturated: bool,
    pub wait_hint: Option<WaitingReason>,
}

/// Result of running the routing planner for a single request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingPlan {
    pub candidates: Vec<RouteCandidate>,
    pub weight: RequestWeight,
    pub resolved_alias: Option<String>,
    pub affinity_hit: bool,
}

/// Pure routing failure categories mapped directly to HTTP status codes by the OpenAI API server.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RoutingError {
    #[error("no available node/model supports tool calling for this request")]
    ToolsUnsupported,

    #[error("no available node/model supports embeddings")]
    EmbeddingsUnsupported,

    #[error("model '{0}' is not available on any active node")]
    ModelNotFound(String),

    #[error("no healthy active worker nodes are currently available")]
    NoHealthyWorkers,
}

/// Stateful pure routing engine encapsulating preset policy, affinity, and monotonic weight tracking.
#[derive(Debug)]
pub struct RoutingEngine {
    affinity: AffinityTable,
    ttft_saturation_ms: f64,
}

impl Default for RoutingEngine {
    fn default() -> Self {
        Self::new(DEFAULT_TTFT_SATURATION_MS)
    }
}

impl RoutingEngine {
    /// Creates a new [`RoutingEngine`] with a fresh CSPRNG conversation hashing salt.
    pub fn new(ttft_saturation_ms: f64) -> Self {
        Self {
            affinity: AffinityTable::new(DEFAULT_AFFINITY_TTL_MS, DEFAULT_AFFINITY_MAX_ENTRIES),
            ttft_saturation_ms: ttft_saturation_ms.max(100.0),
        }
    }

    /// Creates a [`RoutingEngine`] with an explicit affinity table (for deterministic tests).
    pub fn with_affinity_table(affinity: AffinityTable, ttft_saturation_ms: f64) -> Self {
        Self {
            affinity,
            ttft_saturation_ms: ttft_saturation_ms.max(100.0),
        }
    }

    /// Returns the ephemeral salt used to derive conversation prefix hashes.
    pub fn conversation_salt(&self) -> &[u8; 32] {
        self.affinity.salt()
    }

    /// Records conversation affinity and updates its monotonic weight high-water mark.
    pub fn record_affinity(
        &mut self,
        conversation_key: [u8; 32],
        node_id: &str,
        model_id: &str,
        weight: RequestWeight,
        now_unix_ms: u64,
    ) {
        self.affinity
            .record(conversation_key, node_id, model_id, weight, now_unix_ms);
    }

    /// Lists all advertised model identifiers for `GET /v1/models`:
    /// built-in aliases (`auto`, `speedia/fast`, `speedia/heavy`), custom aliases, and sorted
    /// deduplicated real model IDs from active (non-paused, non-offline) nodes.
    pub fn advertised_models(config: &RouterConfigV1, nodes: &[NodeSnapshot]) -> Vec<String> {
        let mut out = vec![
            AUTO_MODEL_ALIAS.to_owned(),
            FAST_MODEL_ALIAS.to_owned(),
            HEAVY_MODEL_ALIAS.to_owned(),
        ];
        let mut seen: BTreeSet<String> = out.iter().cloned().collect();

        for rule in &config.model_aliases {
            if seen.insert(rule.alias.clone()) {
                out.push(rule.alias.clone());
            }
        }

        let mut real_models = BTreeSet::new();
        for node in nodes {
            if !is_node_eligible(node) {
                continue;
            }
            for model in &node.models {
                real_models.insert(model.id.clone());
            }
        }
        for model_id in real_models {
            if seen.insert(model_id.clone()) {
                out.push(model_id);
            }
        }
        out
    }

    /// Plans an ordered list of primary + failover candidates for a chat completion request.
    pub fn plan_chat(
        &mut self,
        config: &RouterConfigV1,
        nodes: &[NodeSnapshot],
        requested_model: &str,
        shape: &RequestShape,
        now_unix_ms: u64,
    ) -> Result<RoutingPlan, RoutingError> {
        let eligible_nodes: Vec<&NodeSnapshot> =
            nodes.iter().filter(|n| is_node_eligible(n)).collect();
        if eligible_nodes.is_empty() {
            return Err(RoutingError::NoHealthyWorkers);
        }

        let prev_weight = shape
            .conversation_key
            .and_then(|k| self.affinity.high_water_weight(k, now_unix_ms));
        let raw_weight = if requested_model == HEAVY_MODEL_ALIAS {
            RequestWeight::Heavy
        } else {
            classify_request_weight(shape)
        };
        let weight =
            self.affinity
                .effective_weight(shape.conversation_key, raw_weight, now_unix_ms);

        // 1. Resolve matching raw (node, model) pairs according to alias/preset rules.
        let (mut scored, resolved_alias, strict_chain, strict_preferred_primary) =
            if let Some(rule) = config
                .model_aliases
                .iter()
                .find(|r| r.alias == requested_model)
            {
                let pairs = resolve_custom_alias(rule, &eligible_nodes);
                if pairs.is_empty() {
                    return Err(RoutingError::ModelNotFound(requested_model.to_owned()));
                }
                (pairs, Some(rule.alias.clone()), true, false)
            } else if requested_model == FAST_MODEL_ALIAS {
                let pairs = collect_chat_models(&eligible_nodes);
                if pairs.is_empty() {
                    return Err(RoutingError::NoHealthyWorkers);
                }
                (pairs, Some(FAST_MODEL_ALIAS.to_owned()), false, false)
            } else if requested_model == HEAVY_MODEL_ALIAS {
                let pairs = collect_chat_models(&eligible_nodes);
                if pairs.is_empty() {
                    return Err(RoutingError::NoHealthyWorkers);
                }
                (pairs, Some(HEAVY_MODEL_ALIAS.to_owned()), false, false)
            } else if requested_model == AUTO_MODEL_ALIAS || requested_model.trim().is_empty() {
                let pairs = collect_chat_models(&eligible_nodes);
                if pairs.is_empty() {
                    return Err(RoutingError::NoHealthyWorkers);
                }
                let strict_pref = config.preset == RoutingPreset::PreferredNode;
                (pairs, Some(AUTO_MODEL_ALIAS.to_owned()), false, strict_pref)
            } else {
                let pairs = collect_exact_model(&eligible_nodes, requested_model);
                if pairs.is_empty() {
                    return Err(RoutingError::ModelNotFound(requested_model.to_owned()));
                }
                let strict_pref = config.preset == RoutingPreset::PreferredNode;
                (pairs, None, false, strict_pref)
            };

        // 2. Enforce strict tool-calling capability filter.
        if shape.requires_tools {
            scored.retain(|(_, m)| m.supports_tools);
            if scored.is_empty() {
                return Err(RoutingError::ToolsUnsupported);
            }
        }

        // 3. Rank candidates (unless custom alias fallback chain specifies exact order).
        if !strict_chain {
            let effective_preset = if requested_model == FAST_MODEL_ALIAS {
                RoutingPreset::Fastest
            } else {
                config.preset
            };
            let effective_weight = if requested_model == HEAVY_MODEL_ALIAS {
                RequestWeight::Heavy
            } else {
                weight
            };
            let ttft_cap = self.ttft_saturation_ms;
            scored.sort_by(|a, b| {
                compare_candidates(
                    a,
                    b,
                    effective_preset,
                    effective_weight,
                    config,
                    ttft_cap,
                    now_unix_ms,
                )
            });
        }

        // 4. Convert to RouteCandidate records with saturation and WaitingReason hints.
        let mut candidates: Vec<RouteCandidate> = scored
            .into_iter()
            .map(|(node, model)| {
                let saturated = is_node_saturated(
                    node,
                    config.max_in_flight_per_worker,
                    self.ttft_saturation_ms,
                );
                let wait_hint = if saturated {
                    Some(WaitingReason::Queued)
                } else if model.engine == EngineKind::Ollama && !model.loaded {
                    Some(WaitingReason::LoadingModel)
                } else {
                    None
                };
                RouteCandidate {
                    node_id: node.node_id.clone(),
                    model_id: model.id.clone(),
                    engine: model.engine,
                    loaded: model.loaded,
                    saturated,
                    wait_hint,
                }
            })
            .collect();

        // 5. Apply conversation affinity only when weight did not promote (allowing Light -> Heavy
        //    promotion in Balanced mode), without violating custom fallback chains or healthy preferred nodes.
        let mut affinity_hit = false;
        if !strict_chain
            && prev_weight == Some(weight)
            && let Some(key) = shape.conversation_key
            && let Some((pref_node, pref_model)) = self.affinity.get(key, now_unix_ms)
        {
            let preferred_primary_blocks = strict_preferred_primary
                && config.preferred_node_id.as_deref().is_some_and(|pid| {
                    pid != pref_node
                        && candidates.iter().any(|c| {
                            c.node_id == pid
                                && !c.saturated
                                && !is_node_in_cooldown(&eligible_nodes, &c.node_id, now_unix_ms)
                        })
                });
            if !preferred_primary_blocks
                && let Some(pos) = candidates.iter().position(|c| {
                    c.node_id == pref_node
                        && c.model_id == pref_model
                        && !c.saturated
                        && !is_node_in_cooldown(&eligible_nodes, &c.node_id, now_unix_ms)
                })
            {
                let item = candidates.remove(pos);
                candidates.insert(0, item);
                affinity_hit = true;
            }
        }

        Ok(RoutingPlan {
            candidates,
            weight,
            resolved_alias,
            affinity_hit,
        })
    }

    /// Plans an ordered list of candidates for `POST /v1/embeddings`.
    pub fn plan_embeddings(
        &self,
        config: &RouterConfigV1,
        nodes: &[NodeSnapshot],
        requested_model: &str,
        now_unix_ms: u64,
    ) -> Result<RoutingPlan, RoutingError> {
        let eligible_nodes: Vec<&NodeSnapshot> =
            nodes.iter().filter(|n| is_node_eligible(n)).collect();
        if eligible_nodes.is_empty() {
            return Err(RoutingError::NoHealthyWorkers);
        }

        let want_any = requested_model.trim().is_empty()
            || requested_model == AUTO_MODEL_ALIAS
            || requested_model == FAST_MODEL_ALIAS
            || requested_model == HEAVY_MODEL_ALIAS;

        let mut pairs: Vec<(&NodeSnapshot, &ModelDescriptor)> = Vec::new();
        for node in &eligible_nodes {
            for model in &node.models {
                if model.supports_embeddings && (want_any || model.id == requested_model) {
                    pairs.push((node, model));
                }
            }
        }

        if pairs.is_empty() {
            return Err(RoutingError::EmbeddingsUnsupported);
        }

        let ttft_cap = self.ttft_saturation_ms;
        pairs.sort_by(|a, b| {
            compare_candidates(
                a,
                b,
                RoutingPreset::Fastest,
                RequestWeight::Light,
                config,
                ttft_cap,
                now_unix_ms,
            )
        });

        let candidates = pairs
            .into_iter()
            .map(|(node, model)| {
                let saturated = is_node_saturated(
                    node,
                    config.max_in_flight_per_worker,
                    self.ttft_saturation_ms,
                );
                let wait_hint = if saturated {
                    Some(WaitingReason::Queued)
                } else if model.engine == EngineKind::Ollama && !model.loaded {
                    Some(WaitingReason::LoadingModel)
                } else {
                    None
                };
                RouteCandidate {
                    node_id: node.node_id.clone(),
                    model_id: model.id.clone(),
                    engine: model.engine,
                    loaded: model.loaded,
                    saturated,
                    wait_hint,
                }
            })
            .collect();

        Ok(RoutingPlan {
            candidates,
            weight: RequestWeight::Light,
            resolved_alias: None,
            affinity_hit: false,
        })
    }
}

fn is_node_eligible(node: &NodeSnapshot) -> bool {
    !matches!(
        node.state,
        NodeRuntimeState::Paused | NodeRuntimeState::Offline
    )
}

fn is_node_saturated(node: &NodeSnapshot, max_in_flight: u16, ttft_saturation_ms: f64) -> bool {
    node.in_flight >= max_in_flight.max(1)
        || node
            .metrics
            .ttft_ms
            .is_some_and(|ttft| ttft >= ttft_saturation_ms)
}

fn is_node_in_cooldown(nodes: &[&NodeSnapshot], node_id: &str, now_unix_ms: u64) -> bool {
    nodes
        .iter()
        .find(|n| n.node_id == node_id)
        .is_some_and(|n| n.metrics.is_in_cooldown(now_unix_ms))
}

fn is_embedding_only_model(model: &ModelDescriptor) -> bool {
    if !model.supports_embeddings {
        return false;
    }
    let lower = model.id.to_ascii_lowercase();
    lower.contains("embed") || lower.contains("bge-") || lower.contains("e5-")
}

fn collect_chat_models<'a>(
    nodes: &[&'a NodeSnapshot],
) -> Vec<(&'a NodeSnapshot, &'a ModelDescriptor)> {
    let mut out = Vec::new();
    for node in nodes {
        for model in &node.models {
            if !is_embedding_only_model(model) {
                out.push((*node, model));
            }
        }
    }
    out
}

fn collect_exact_model<'a>(
    nodes: &[&'a NodeSnapshot],
    model_id: &str,
) -> Vec<(&'a NodeSnapshot, &'a ModelDescriptor)> {
    let mut out = Vec::new();
    for node in nodes {
        for model in &node.models {
            if model.id == model_id {
                out.push((*node, model));
            }
        }
    }
    out
}

fn resolve_custom_alias<'a>(
    rule: &speedia_router_protocol::ModelAliasRule,
    nodes: &[&'a NodeSnapshot],
) -> Vec<(&'a NodeSnapshot, &'a ModelDescriptor)> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();

    for target in &rule.fallback_chain {
        for node in nodes {
            if let Some(wanted_node) = &target.node_id
                && &node.node_id != wanted_node
            {
                continue;
            }
            for model in &node.models {
                if model.id == target.model && seen.insert((node.node_id.clone(), model.id.clone()))
                {
                    out.push((*node, model));
                }
            }
        }
    }
    out
}

/// Estimates model size in billions of parameters from common model naming patterns (e.g. `14b`, `3.2:3b`).
fn estimate_model_params_billions(model_id: &str) -> f64 {
    let lower = model_id.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut best = 0.0_f64;

    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut saw_dot = false;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || (bytes[i] == b'.' && !saw_dot)) {
                if bytes[i] == b'.' {
                    saw_dot = true;
                }
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'b' {
                let prev_ok = start == 0 || !bytes[start - 1].is_ascii_alphabetic();
                let next_ok = i + 1 == bytes.len() || !bytes[i + 1].is_ascii_alphanumeric();
                if prev_ok
                    && next_ok
                    && let Ok(parsed) = lower[start..i].parse::<f64>()
                    && parsed.is_finite()
                    && parsed > best
                    && parsed <= 1_000.0
                {
                    best = parsed;
                }
            }
        } else {
            i += 1;
        }
    }
    best
}

fn hw_capability_score(profile: Option<&HwProfileV1>) -> f64 {
    let Some(p) = profile else {
        return 0.0;
    };
    let mut score = p.ram_gb.clamp(0.0, 256.0) * 0.2;
    if p.gpu_memory_type == GpuMemoryType::Dedicated {
        score += 50.0 + p.vram_gb.unwrap_or(0.0).clamp(0.0, 256.0) * 4.0;
    } else if p.gpu_memory_type == GpuMemoryType::Uma {
        score += 10.0 + p.vram_gb.unwrap_or(0.0).clamp(0.0, 256.0) * 1.0;
    }
    score
}

fn capability_rank(node: &NodeSnapshot, model: &ModelDescriptor) -> f64 {
    let params = estimate_model_params_billions(&model.id);
    let mut score = params * 100.0 + hw_capability_score(node.hw_profile.as_ref());
    if model.supports_tools {
        score += 20.0;
    }
    if let Some(ctx) = model.context_length {
        score += (f64::from(ctx.min(131_072)) / 1024.0) * 1.5;
    }
    if model.loaded {
        score += 5.0;
    }
    score
}

fn speed_latency_score(node: &NodeSnapshot, model: &ModelDescriptor) -> f64 {
    let rtt = node
        .metrics
        .rtt_ms
        .unwrap_or(if node.is_local { 0.5 } else { 15.0 });
    let ttft = node
        .metrics
        .ttft_ms
        .unwrap_or(if model.loaded { 120.0 } else { 1_500.0 });
    let tps = node.metrics.tokens_per_sec.unwrap_or(20.0).max(1.0);
    // Lower score is better.
    rtt + ttft - (tps.min(200.0) * 0.5)
}

fn compare_candidates(
    a: &(&NodeSnapshot, &ModelDescriptor),
    b: &(&NodeSnapshot, &ModelDescriptor),
    preset: RoutingPreset,
    weight: RequestWeight,
    config: &RouterConfigV1,
    ttft_saturation_ms: f64,
    now_unix_ms: u64,
) -> std::cmp::Ordering {
    let (node_a, model_a) = *a;
    let (node_b, model_b) = *b;

    // 1. Always push nodes in failure cooldown behind healthy nodes.
    let cool_a = node_a.metrics.is_in_cooldown(now_unix_ms);
    let cool_b = node_b.metrics.is_in_cooldown(now_unix_ms);
    if cool_a != cool_b {
        return cool_a.cmp(&cool_b);
    }

    // 2. Always prefer unsaturated nodes before saturated ones.
    let sat_a = is_node_saturated(node_a, config.max_in_flight_per_worker, ttft_saturation_ms);
    let sat_b = is_node_saturated(node_b, config.max_in_flight_per_worker, ttft_saturation_ms);
    if sat_a != sat_b {
        return sat_a.cmp(&sat_b);
    }

    // 3. Apply preset-specific ranking.
    match preset {
        RoutingPreset::PreferredNode => {
            if let Some(pref_id) = config.preferred_node_id.as_deref() {
                let pref_a = node_a.node_id == pref_id;
                let pref_b = node_b.node_id == pref_id;
                if pref_a != pref_b {
                    return pref_b.cmp(&pref_a);
                }
            }
            // Fall back to weight-aware ranking among backups / models on the same node.
            compare_balanced(node_a, model_a, node_b, model_b, weight)
        }
        RoutingPreset::Fastest => {
            // Prefer already loaded models, then lowest RTT + TTFT / highest tok/s.
            if model_a.loaded != model_b.loaded {
                return model_b.loaded.cmp(&model_a.loaded);
            }
            speed_latency_score(node_a, model_a)
                .total_cmp(&speed_latency_score(node_b, model_b))
                .then_with(|| node_a.node_id.cmp(&node_b.node_id))
                .then_with(|| model_a.id.cmp(&model_b.id))
        }
        RoutingPreset::Balanced => compare_balanced(node_a, model_a, node_b, model_b, weight),
    }
}

fn compare_balanced(
    node_a: &NodeSnapshot,
    model_a: &ModelDescriptor,
    node_b: &NodeSnapshot,
    model_b: &ModelDescriptor,
    weight: RequestWeight,
) -> std::cmp::Ordering {
    match weight {
        RequestWeight::Heavy => capability_rank(node_b, model_b)
            .total_cmp(&capability_rank(node_a, model_a))
            .then_with(|| {
                speed_latency_score(node_a, model_a)
                    .total_cmp(&speed_latency_score(node_b, model_b))
            })
            .then_with(|| node_a.node_id.cmp(&node_b.node_id))
            .then_with(|| model_a.id.cmp(&model_b.id)),
        RequestWeight::Light => {
            // Light requests prefer ready/loaded models and fast/smaller nodes.
            if model_a.loaded != model_b.loaded {
                return model_b.loaded.cmp(&model_a.loaded);
            }
            speed_latency_score(node_a, model_a)
                .total_cmp(&speed_latency_score(node_b, model_b))
                .then_with(|| {
                    estimate_model_params_billions(&model_a.id)
                        .total_cmp(&estimate_model_params_billions(&model_b.id))
                })
                .then_with(|| node_a.node_id.cmp(&node_b.node_id))
                .then_with(|| model_a.id.cmp(&model_b.id))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use speedia_router_protocol::{AliasTarget, ModelAliasRule};

    use super::*;

    fn test_hw(dedicated: bool, vram_gb: f64, ram_gb: f64) -> HwProfileV1 {
        HwProfileV1 {
            schema: speedia_router_protocol::HW_PROFILE_SCHEMA_ID.to_owned(),
            schema_version: 1,
            ram_gb,
            ram_type: None,
            gpu_memory_type: if dedicated {
                GpuMemoryType::Dedicated
            } else {
                GpuMemoryType::Uma
            },
            vram_gb: dedicated.then_some(vram_gb),
            cpu_vendor: None,
            cpu_cores: None,
            cpu_model: None,
        }
    }

    struct NodeFixture<'a> {
        node_id: &'a str,
        model_id: &'a str,
        engine: EngineKind,
        loaded: bool,
        supports_tools: bool,
        supports_embeddings: bool,
        in_flight: u16,
        rtt_ms: f64,
        ttft_ms: f64,
        tps: f64,
        hw: Option<HwProfileV1>,
    }

    fn make_node(f: NodeFixture<'_>) -> NodeSnapshot {
        NodeSnapshot {
            node_id: f.node_id.to_owned(),
            display_name: f.node_id.to_owned(),
            is_local: false,
            state: NodeRuntimeState::Ready,
            in_flight: f.in_flight,
            models: vec![ModelDescriptor {
                id: f.model_id.to_owned(),
                engine: f.engine,
                supports_tools: f.supports_tools,
                supports_embeddings: f.supports_embeddings,
                loaded: f.loaded,
                context_length: Some(8192),
            }],
            hw_profile: f.hw,
            metrics: NodeMetrics {
                rtt_ms: Some(f.rtt_ms),
                ttft_ms: Some(f.ttft_ms),
                tokens_per_sec: Some(f.tps),
                consecutive_failures: 0,
                cooldown_until_unix_ms: None,
            },
        }
    }

    #[test]
    fn classifier_is_strictly_monotonic_as_conversation_grows() {
        let salt = [7_u8; 32];
        let mut messages = vec![json!({"role": "user", "content": "hi"})];
        let mut prev_weight = RequestWeight::Light;

        for turn in 0..8 {
            if turn == 2 {
                messages.push(json!({
                    "role": "user",
                    "content": "Here is code:\n```rust\nfn main() {}\n```"
                }));
            } else {
                messages.push(json!({
                    "role": "assistant",
                    "content": "ok ".repeat(60)
                }));
            }
            let body = json!({ "model": "auto", "messages": messages, "max_tokens": 64 });
            let shape = RequestShape::from_chat_json(&body, &salt);
            let weight = classify_request_weight(&shape);
            assert!(
                weight >= prev_weight,
                "monotonicity violated at turn {turn}: {prev_weight:?} -> {weight:?}"
            );
            prev_weight = weight;
        }
        assert_eq!(prev_weight, RequestWeight::Heavy);

        // Stateful high-water mark prevents regression even if a follow-up drops `tools`.
        let mut engine =
            RoutingEngine::with_affinity_table(AffinityTable::with_salt(salt, 60_000, 16), 5_000.0);
        let cfg = RouterConfigV1::default();
        let nodes = vec![
            make_node(NodeFixture {
                node_id: "node_fast",
                model_id: "qwen3-4b",
                engine: EngineKind::LlamaCpp,
                loaded: true,
                supports_tools: true,
                supports_embeddings: false,
                in_flight: 0,
                rtt_ms: 1.0,
                ttft_ms: 80.0,
                tps: 90.0,
                hw: Some(test_hw(false, 0.0, 16.0)),
            }),
            make_node(NodeFixture {
                node_id: "node_gpu",
                model_id: "qwen3-14b",
                engine: EngineKind::LlamaCpp,
                loaded: true,
                supports_tools: true,
                supports_embeddings: false,
                in_flight: 0,
                rtt_ms: 2.0,
                ttft_ms: 180.0,
                tps: 40.0,
                hw: Some(test_hw(true, 16.0, 32.0)),
            }),
        ];

        let turn1 = json!({
            "model": "auto",
            "messages": [{"role": "user", "content": "check weather"}],
            "tools": [{"type": "function", "function": {"name": "weather"}}]
        });
        let s1 = RequestShape::from_chat_json(&turn1, engine.conversation_salt());
        let p1 = engine
            .plan_chat(&cfg, &nodes, "auto", &s1, 1_000)
            .expect("plan turn 1");
        assert_eq!(p1.weight, RequestWeight::Heavy);
        assert_eq!(p1.candidates[0].node_id, "node_gpu");
        engine.record_affinity(
            s1.conversation_key.expect("conv key"),
            &p1.candidates[0].node_id,
            &p1.candidates[0].model_id,
            p1.weight,
            1_000,
        );

        let turn2 = json!({
            "model": "auto",
            "messages": [
                {"role": "user", "content": "check weather"},
                {"role": "assistant", "content": "sunny"},
                {"role": "user", "content": "thanks!"}
            ],
            "max_tokens": 32
        });
        let s2 = RequestShape::from_chat_json(&turn2, engine.conversation_salt());
        let p2 = engine
            .plan_chat(&cfg, &nodes, "auto", &s2, 2_000)
            .expect("plan turn 2");
        assert_eq!(p2.weight, RequestWeight::Heavy);
        assert_eq!(p2.candidates[0].node_id, "node_gpu");
        assert!(p2.affinity_hit);
    }

    #[test]
    fn presets_balanced_fastest_and_preferred_node_behave_accurately() {
        let fast = make_node(NodeFixture {
            node_id: "node_fast",
            model_id: "qwen3-4b",
            engine: EngineKind::LlamaCpp,
            loaded: true,
            supports_tools: true,
            supports_embeddings: false,
            in_flight: 0,
            rtt_ms: 1.0,
            ttft_ms: 60.0,
            tps: 110.0,
            hw: Some(test_hw(false, 0.0, 16.0)),
        });
        let gpu = make_node(NodeFixture {
            node_id: "node_gpu",
            model_id: "qwen3-14b",
            engine: EngineKind::LlamaCpp,
            loaded: true,
            supports_tools: true,
            supports_embeddings: false,
            in_flight: 0,
            rtt_ms: 4.0,
            ttft_ms: 250.0,
            tps: 35.0,
            hw: Some(test_hw(true, 16.0, 32.0)),
        });
        let nodes = vec![fast.clone(), gpu.clone()];
        let mut engine = RoutingEngine::default();
        let light_body =
            json!({"model":"auto","messages":[{"role":"user","content":"hi"}],"max_tokens":32});
        let heavy_body =
            json!({"model":"auto","messages":[{"role":"user","content":"```rs\nfn a(){}\n```"}]});
        let light = RequestShape::from_chat_json(&light_body, engine.conversation_salt());
        let heavy = RequestShape::from_chat_json(&heavy_body, engine.conversation_salt());

        // Balanced: Light -> fast; Heavy -> gpu.
        let balanced = RouterConfigV1::default();
        assert_eq!(
            engine
                .plan_chat(&balanced, &nodes, "auto", &light, 100)
                .expect("balanced light")
                .candidates[0]
                .node_id,
            "node_fast"
        );
        assert_eq!(
            engine
                .plan_chat(&balanced, &nodes, "auto", &heavy, 100)
                .expect("balanced heavy")
                .candidates[0]
                .node_id,
            "node_gpu"
        );

        // Fastest: even Heavy chooses lowest RTT/TTFT + highest tok/s.
        let fastest = RouterConfigV1 {
            preset: RoutingPreset::Fastest,
            ..RouterConfigV1::default()
        };
        assert_eq!(
            engine
                .plan_chat(&fastest, &nodes, "auto", &heavy, 100)
                .expect("fastest heavy")
                .candidates[0]
                .node_id,
            "node_fast"
        );

        // PreferredNode: chooses preferred when healthy, spills to backup when saturated or paused.
        let preferred = RouterConfigV1 {
            preset: RoutingPreset::PreferredNode,
            preferred_node_id: Some("node_gpu".to_owned()),
            max_in_flight_per_worker: 1,
            ..RouterConfigV1::default()
        };
        assert_eq!(
            engine
                .plan_chat(&preferred, &nodes, "auto", &light, 100)
                .expect("preferred healthy")
                .candidates[0]
                .node_id,
            "node_gpu"
        );

        let mut gpu_busy = gpu.clone();
        gpu_busy.in_flight = 1;
        let p_sat = engine
            .plan_chat(&preferred, &[fast.clone(), gpu_busy], "auto", &light, 100)
            .expect("preferred saturated failover");
        assert_eq!(p_sat.candidates[0].node_id, "node_fast");
        assert!(p_sat.candidates[1].saturated);
        assert_eq!(p_sat.candidates[1].wait_hint, Some(WaitingReason::Queued));

        let mut gpu_paused = gpu;
        gpu_paused.state = NodeRuntimeState::Paused;
        let p_paused = engine
            .plan_chat(&preferred, &[fast, gpu_paused], "auto", &light, 100)
            .expect("preferred paused failover");
        assert_eq!(p_paused.candidates.len(), 1);
        assert_eq!(p_paused.candidates[0].node_id, "node_fast");
    }

    #[test]
    fn custom_alias_fallback_chain_tools_filter_and_embeddings_work() {
        let gpu = make_node(NodeFixture {
            node_id: "node_gpu",
            model_id: "qwen3-14b",
            engine: EngineKind::LlamaCpp,
            loaded: true,
            supports_tools: false,
            supports_embeddings: false,
            in_flight: 0,
            rtt_ms: 2.0,
            ttft_ms: 100.0,
            tps: 40.0,
            hw: Some(test_hw(true, 16.0, 32.0)),
        });
        let laptop = make_node(NodeFixture {
            node_id: "node_laptop",
            model_id: "qwen3-4b",
            engine: EngineKind::Ollama,
            loaded: false,
            supports_tools: false,
            supports_embeddings: true,
            in_flight: 0,
            rtt_ms: 3.0,
            ttft_ms: 120.0,
            tps: 60.0,
            hw: Some(test_hw(false, 0.0, 16.0)),
        });
        let nodes = vec![gpu, laptop];

        let mut cfg = RouterConfigV1::default();
        cfg.model_aliases.push(ModelAliasRule {
            alias: "coding".to_owned(),
            fallback_chain: vec![
                AliasTarget {
                    node_id: Some("node_gpu".to_owned()),
                    model: "qwen3-14b".to_owned(),
                },
                AliasTarget {
                    node_id: Some("node_laptop".to_owned()),
                    model: "qwen3-4b".to_owned(),
                },
            ],
        });

        let mut engine = RoutingEngine::default();
        let simple = RequestShape::from_chat_json(
            &json!({"model":"coding","messages":[{"role":"user","content":"fn"}]}),
            engine.conversation_salt(),
        );
        let plan = engine
            .plan_chat(&cfg, &nodes, "coding", &simple, 1_000)
            .expect("custom alias plan");
        assert_eq!(plan.candidates.len(), 2);
        assert_eq!(plan.candidates[0].node_id, "node_gpu");
        assert_eq!(plan.candidates[1].node_id, "node_laptop");
        assert_eq!(
            plan.candidates[1].wait_hint,
            Some(WaitingReason::LoadingModel)
        );

        // Tools request must fail with ToolsUnsupported when no node supports tools.
        let with_tools = RequestShape::from_chat_json(
            &json!({
                "model": "auto",
                "messages": [{"role": "user", "content": "hi"}],
                "tools": [{"type": "function", "function": {"name": "ping"}}]
            }),
            engine.conversation_salt(),
        );
        assert!(matches!(
            engine.plan_chat(&cfg, &nodes, "auto", &with_tools, 1_000),
            Err(RoutingError::ToolsUnsupported)
        ));

        // tool_choice: "none" must NOT trigger tool rejection.
        let choice_none = RequestShape::from_chat_json(
            &json!({
                "model": "auto",
                "messages": [{"role": "user", "content": "hi"}],
                "tools": [{"type": "function", "function": {"name": "ping"}}],
                "tool_choice": "none"
            }),
            engine.conversation_salt(),
        );
        assert!(
            engine
                .plan_chat(&cfg, &nodes, "auto", &choice_none, 1_000)
                .is_ok()
        );

        // Embeddings routes strictly to node advertising supports_embeddings.
        let emb_plan = engine
            .plan_embeddings(&cfg, &nodes, "auto", 1_000)
            .expect("embeddings plan");
        assert_eq!(emb_plan.candidates.len(), 1);
        assert_eq!(emb_plan.candidates[0].node_id, "node_laptop");

        // Advertised models includes built-in aliases, custom alias, and real models.
        let advertised = RoutingEngine::advertised_models(&cfg, &nodes);
        for expected in [
            AUTO_MODEL_ALIAS,
            FAST_MODEL_ALIAS,
            HEAVY_MODEL_ALIAS,
            "coding",
            "qwen3-14b",
            "qwen3-4b",
        ] {
            assert!(
                advertised.iter().any(|m| m == expected),
                "missing '{expected}' in {advertised:?}"
            );
        }
    }

    #[test]
    fn ttft_saturation_deprioritizes_slow_worker() {
        let slow_ttft = make_node(NodeFixture {
            node_id: "node_slow",
            model_id: "qwen3-8b",
            engine: EngineKind::LlamaCpp,
            loaded: true,
            supports_tools: true,
            supports_embeddings: false,
            in_flight: 0,
            rtt_ms: 1.0,
            ttft_ms: 8_500.0, // above default 5_000 ms saturation threshold
            tps: 20.0,
            hw: None,
        });
        let healthy = make_node(NodeFixture {
            node_id: "node_ok",
            model_id: "qwen3-8b",
            engine: EngineKind::LlamaCpp,
            loaded: true,
            supports_tools: true,
            supports_embeddings: false,
            in_flight: 0,
            rtt_ms: 5.0,
            ttft_ms: 150.0,
            tps: 25.0,
            hw: None,
        });
        let mut engine = RoutingEngine::new(DEFAULT_TTFT_SATURATION_MS);
        let shape = RequestShape::from_chat_json(
            &json!({"model":"qwen3-8b","messages":[{"role":"user","content":"hi"}]}),
            engine.conversation_salt(),
        );
        let plan = engine
            .plan_chat(
                &RouterConfigV1::default(),
                &[slow_ttft, healthy],
                "qwen3-8b",
                &shape,
                100,
            )
            .expect("plan");
        assert_eq!(plan.candidates[0].node_id, "node_ok");
        assert!(!plan.candidates[0].saturated);
        assert_eq!(plan.candidates[1].node_id, "node_slow");
        assert!(plan.candidates[1].saturated);
    }

    #[test]
    fn r5_balanced_affinity_promotes_light_to_heavy_and_retains_heavy_on_turn_3() {
        let salt = [11_u8; 32];
        let mut engine =
            RoutingEngine::with_affinity_table(AffinityTable::with_salt(salt, 60_000, 16), 5_000.0);
        let cfg = RouterConfigV1::default();
        let nodes = vec![
            make_node(NodeFixture {
                node_id: "node_fast",
                model_id: "qwen3-4b",
                engine: EngineKind::LlamaCpp,
                loaded: true,
                supports_tools: true,
                supports_embeddings: false,
                in_flight: 0,
                rtt_ms: 1.0,
                ttft_ms: 60.0,
                tps: 100.0,
                hw: Some(test_hw(false, 0.0, 16.0)),
            }),
            make_node(NodeFixture {
                node_id: "node_gpu",
                model_id: "qwen3-14b",
                engine: EngineKind::LlamaCpp,
                loaded: true,
                supports_tools: true,
                supports_embeddings: false,
                in_flight: 0,
                rtt_ms: 2.0,
                ttft_ms: 180.0,
                tps: 40.0,
                hw: Some(test_hw(true, 16.0, 32.0)),
            }),
        ];

        // Turn 1 (Light): selects fast model and records Light affinity.
        let turn1 = json!({
            "model": "auto",
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 32
        });
        let s1 = RequestShape::from_chat_json(&turn1, engine.conversation_salt());
        let p1 = engine
            .plan_chat(&cfg, &nodes, "auto", &s1, 1_000)
            .expect("plan turn 1");
        assert_eq!(p1.weight, RequestWeight::Light);
        assert_eq!(p1.candidates[0].node_id, "node_fast");
        assert!(!p1.affinity_hit);
        engine.record_affinity(
            s1.conversation_key.expect("conv key"),
            &p1.candidates[0].node_id,
            &p1.candidates[0].model_id,
            p1.weight,
            1_000,
        );

        // Turn 2 (Heavy): promotes from fast -> gpu despite prior Light affinity on fast.
        let turn2 = json!({
            "model": "auto",
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "user", "content": "Review this:\n```rust\nfn main() {}\n```"}
            ]
        });
        let s2 = RequestShape::from_chat_json(&turn2, engine.conversation_salt());
        let p2 = engine
            .plan_chat(&cfg, &nodes, "auto", &s2, 2_000)
            .expect("plan turn 2");
        assert_eq!(p2.weight, RequestWeight::Heavy);
        assert_eq!(p2.candidates[0].node_id, "node_gpu");
        assert!(!p2.affinity_hit);
        engine.record_affinity(
            s2.conversation_key.expect("conv key"),
            &p2.candidates[0].node_id,
            &p2.candidates[0].model_id,
            p2.weight,
            2_000,
        );

        // Turn 3 (short raw turn): high-water weight stays Heavy, affinity sticks to gpu.
        let turn3 = json!({
            "model": "auto",
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "user", "content": "thanks!"}
            ],
            "max_tokens": 32
        });
        let s3 = RequestShape::from_chat_json(&turn3, engine.conversation_salt());
        let p3 = engine
            .plan_chat(&cfg, &nodes, "auto", &s3, 3_000)
            .expect("plan turn 3");
        assert_eq!(p3.weight, RequestWeight::Heavy);
        assert_eq!(p3.candidates[0].node_id, "node_gpu");
        assert!(p3.affinity_hit);
    }

    #[test]
    fn fastest_preset_uses_live_measured_rtt_ttft_and_tokens_per_sec() {
        let mut metrics = NodeMetrics::default();
        metrics.record_rtt_ms(1.0);
        metrics.record_ttft_ms(40.0);
        metrics.record_tokens_per_sec(100.0);
        metrics.record_tokens_per_sec(80.0);
        metrics.record_tokens_per_sec(f64::NAN);
        metrics.record_tokens_per_sec(-5.0);
        assert!((metrics.tokens_per_sec.expect("tps") - 94.0).abs() < 1e-9);

        let mut slow_metrics = NodeMetrics::default();
        slow_metrics.record_rtt_ms(15.0);
        slow_metrics.record_ttft_ms(220.0);
        slow_metrics.record_tokens_per_sec(12.0);

        let cfg = RouterConfigV1 {
            preset: RoutingPreset::Fastest,
            ..RouterConfigV1::default()
        };
        let model = ModelDescriptor {
            id: "qwen3-8b".to_owned(),
            engine: EngineKind::LlamaCpp,
            supports_tools: true,
            supports_embeddings: false,
            loaded: true,
            context_length: Some(8192),
        };
        let nodes = vec![
            NodeSnapshot {
                node_id: "node_slow".to_owned(),
                display_name: "Slow".to_owned(),
                is_local: false,
                state: NodeRuntimeState::Ready,
                in_flight: 0,
                models: vec![model.clone()],
                hw_profile: None,
                metrics: slow_metrics,
            },
            NodeSnapshot {
                node_id: "node_fast".to_owned(),
                display_name: "Fast".to_owned(),
                is_local: false,
                state: NodeRuntimeState::Ready,
                in_flight: 0,
                models: vec![model],
                hw_profile: None,
                metrics,
            },
        ];

        let mut engine = RoutingEngine::default();
        let shape = RequestShape::from_chat_json(
            &json!({"model": "auto", "messages": [{"role": "user", "content": "hi"}]}),
            engine.conversation_salt(),
        );
        let plan = engine
            .plan_chat(&cfg, &nodes, "auto", &shape, 1_000)
            .expect("plan fastest");
        assert_eq!(plan.candidates[0].node_id, "node_fast");
    }
}
