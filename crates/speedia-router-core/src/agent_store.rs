//! Fail-closed local API agent key store (`api_agents.json`).
//!
//! Security properties:
//! - Keys follow `spdr-<slug>-<32-hex-random>` using OS CSPRNG (`getrandom`).
//! - Only SHA-256 hashes are persisted to disk; plaintext keys are returned strictly once on creation
//!   inside [`AgentApiKey`] (`Zeroizing<String>` with redacted `Debug`).
//! - Key verification hashes the presented token and scans **every** stored record with
//!   `subtle::ConstantTimeEq` without short-circuiting.
//! - Atomic persistence with owner-only permissions (`0o600` / protected Windows NTFS DACL).
//! - Decision D18 newer-schema protection and automatic `.corrupt.*.bak` quarantine with
//!   fail-closed lockout rejecting every lookup and mutation.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use ring::digest::{SHA256, digest};
use serde_json::Value;
use speedia_router_protocol::{
    API_AGENTS_SCHEMA_KIND, API_AGENTS_SCHEMA_V1, API_AGENTS_SCHEMA_VERSION, AgentStatus,
    ApiAgentV1, ApiAgentsV1, MAX_API_AGENTS, MAX_API_AGENTS_BYTES, MAX_MODEL_ID_LEN, is_valid_slug,
    validate_display_name, validate_identifier_text,
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::error::CoreError;
use crate::peer_store::{decode_sha256_hex, encode_sha256_hex};
use crate::storage::{StateLoadOutcome, load_versioned_json, save_versioned_json};

const AGENT_KEY_RANDOM_BYTES: usize = 16;

/// Redacted, zeroize-on-drop wrapper holding a newly generated plaintext agent API key.
pub struct AgentApiKey(Zeroizing<String>);

impl AgentApiKey {
    /// Returns the plaintext key string (`spdr-<slug>-<random>`) for one-time display to the user.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AgentApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AgentApiKey([REDACTED])")
    }
}

/// Computes the raw SHA-256 digest of a plaintext agent API key.
pub fn hash_agent_key(secret: &str) -> [u8; 32] {
    let d = digest(&SHA256, secret.as_bytes());
    let mut out = [0_u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[derive(Debug, Clone)]
struct StoredAgent {
    record: ApiAgentV1,
    key_sha256_bytes: [u8; 32],
}

#[derive(Debug)]
enum StoreState {
    Healthy(Vec<StoredAgent>),
    FailClosed {
        file_name: String,
        quarantine_path: Option<PathBuf>,
        reason: String,
    },
}

/// Thread-safe, fail-closed registry for local OpenAI-compatible agent API keys (`api_agents.json`).
#[derive(Debug)]
pub struct AgentStore {
    path: PathBuf,
    state: RwLock<StoreState>,
}

impl AgentStore {
    /// Opens `api_agents.json` strictly fail-closed.
    ///
    /// - Missing file -> healthy empty registry.
    /// - Corrupt file -> quarantined to `.corrupt.*.bak` and returns [`CoreError::FailClosedCorrupt`].
    /// - Newer schema -> untouched on disk and returns [`CoreError::NewerSchema`].
    pub fn open(path: PathBuf) -> Result<Self, CoreError> {
        let state = Self::load_state_from_disk(&path)?;
        Ok(Self {
            path,
            state: RwLock::new(state),
        })
    }

    /// Opens `api_agents.json`, returning a locked fail-closed [`AgentStore`] handle when corrupt
    /// or using a newer schema so the HTTP server can reject all requests fail-closed.
    pub fn open_or_lock_fail_closed(path: PathBuf) -> (Self, Option<CoreError>) {
        match Self::load_state_from_disk(&path) {
            Ok(state) => (
                Self {
                    path,
                    state: RwLock::new(state),
                },
                None,
            ),
            Err(err) => {
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("api_agents.json")
                    .to_owned();
                let (quarantine_path, reason) = match &err {
                    CoreError::FailClosedCorrupt {
                        quarantine_path,
                        reason,
                        ..
                    } => (quarantine_path.clone(), reason.clone()),
                    other => (None, other.to_string()),
                };
                let store = Self {
                    path,
                    state: RwLock::new(StoreState::FailClosed {
                        file_name,
                        quarantine_path,
                        reason,
                    }),
                };
                (store, Some(err))
            }
        }
    }

    /// Returns the backing `api_agents.json` path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns `true` when this agent store is locked in fail-closed state.
    pub fn is_fail_closed(&self) -> bool {
        let guard = match self.state.read() {
            Ok(g) => g,
            Err(_) => return true,
        };
        matches!(*guard, StoreState::FailClosed { .. })
    }

    /// Lists all persisted agent records (fails closed if the store is locked).
    pub fn list_agents(&self) -> Result<Vec<ApiAgentV1>, CoreError> {
        let guard = self
            .state
            .read()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let agents = Self::healthy_slice(&guard)?;
        Ok(agents.iter().map(|entry| entry.record.clone()).collect())
    }

    /// Retrieves a single agent record by slug `id` (fails closed if the store is locked).
    pub fn get_agent(&self, id: &str) -> Result<Option<ApiAgentV1>, CoreError> {
        let guard = self
            .state
            .read()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let agents = Self::healthy_slice(&guard)?;
        Ok(agents
            .iter()
            .find(|entry| entry.record.id == id)
            .map(|entry| entry.record.clone()))
    }

    /// Creates a new active agent API key, persists only its SHA-256 digest atomically, and
    /// returns the plaintext key exactly once inside [`AgentApiKey`].
    pub fn create_agent(
        &self,
        id: &str,
        label: &str,
        pinned_model: Option<String>,
        max_tokens_cap: Option<u32>,
        created_at_unix_ms: u64,
    ) -> Result<(ApiAgentV1, AgentApiKey), CoreError> {
        if !is_valid_slug(id) {
            return Err(CoreError::Validation(
                "agent id must be a lowercase slug (1..=64 chars: [a-z0-9][a-z0-9_-]*)".to_owned(),
            ));
        }
        validate_display_name("agent.label", label)?;
        if let Some(model) = &pinned_model {
            validate_identifier_text("agent.pinned_model", model, MAX_MODEL_ID_LEN, false)?;
        }
        if let Some(cap) = max_tokens_cap
            && !(1..=1_048_576).contains(&cap)
        {
            return Err(CoreError::Validation(
                "agent max_tokens_cap must be in 1..=1048576".to_owned(),
            ));
        }

        let mut raw_random = [0_u8; AGENT_KEY_RANDOM_BYTES];
        getrandom::getrandom(&mut raw_random)
            .map_err(|err| CoreError::Io(format!("OS CSPRNG failed: {err}")))?;
        let rand_hex = encode_lower_hex(&raw_random);
        let full_key = Zeroizing::new(format!("spdr-{id}-{rand_hex}"));
        let prefix_slug = &id[..id.len().min(16)];
        let key_prefix = format!("spdr-{prefix_slug}-{}", &rand_hex[..4]);
        let key_sha256_bytes = hash_agent_key(&full_key);
        let key_sha256 = encode_sha256_hex(&key_sha256_bytes);

        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let current = Self::healthy_slice(&guard)?;

        if current.len() >= MAX_API_AGENTS {
            return Err(CoreError::Validation(format!(
                "api agents store has reached maximum capacity of {MAX_API_AGENTS}"
            )));
        }
        if current.iter().any(|entry| entry.record.id == id) {
            return Err(CoreError::Validation(format!(
                "agent '{id}' already exists"
            )));
        }

        let record = ApiAgentV1 {
            id: id.to_owned(),
            label: label.trim().to_owned(),
            key_prefix,
            key_sha256,
            status: AgentStatus::Active,
            pinned_model,
            max_tokens_cap,
            requests_total: 0,
            requests_err: 0,
            created_at_unix_ms,
            last_seen_unix_ms: None,
        };

        let mut next = current.to_vec();
        next.push(StoredAgent {
            record: record.clone(),
            key_sha256_bytes,
        });
        self.persist_entries(&next)?;
        *guard = StoreState::Healthy(next);

        Ok((record, AgentApiKey(full_key)))
    }

    /// Renames an existing agent's human-readable label and persists atomically.
    pub fn rename_agent(&self, id: &str, new_label: &str) -> Result<ApiAgentV1, CoreError> {
        validate_display_name("agent.label", new_label)?;

        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let current = Self::healthy_slice(&guard)?;

        let mut next = current.to_vec();
        let Some(pos) = next.iter().position(|entry| entry.record.id == id) else {
            return Err(CoreError::Validation(format!("agent '{id}' was not found")));
        };
        next[pos].record.label = new_label.trim().to_owned();
        let updated = next[pos].record.clone();

        self.persist_entries(&next)?;
        *guard = StoreState::Healthy(next);
        Ok(updated)
    }

    /// Updates an existing agent's label, `pinned_model`, and/or `max_tokens_cap` atomically.
    ///
    /// - `None` leaves a field unchanged.
    /// - For `pinned_model` and `max_tokens_cap`, `Some(None)` clears the field;
    ///   empty/whitespace `pinned_model` strings normalize to `None`.
    pub fn update_agent(
        &self,
        id: &str,
        label: Option<&str>,
        pinned_model: Option<Option<String>>,
        max_tokens_cap: Option<Option<u32>>,
    ) -> Result<ApiAgentV1, CoreError> {
        if let Some(new_label) = label {
            validate_display_name("agent.label", new_label)?;
        }

        let normalized_model = match pinned_model {
            None => None,
            Some(None) => Some(None),
            Some(Some(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    validate_identifier_text(
                        "agent.pinned_model",
                        trimmed,
                        MAX_MODEL_ID_LEN,
                        false,
                    )?;
                    Some(Some(trimmed.to_owned()))
                }
            }
        };

        if let Some(Some(cap)) = max_tokens_cap
            && !(1..=1_048_576).contains(&cap)
        {
            return Err(CoreError::Validation(
                "agent max_tokens_cap must be in 1..=1048576".to_owned(),
            ));
        }

        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let current = Self::healthy_slice(&guard)?;

        let mut next = current.to_vec();
        let Some(pos) = next.iter().position(|entry| entry.record.id == id) else {
            return Err(CoreError::Validation(format!("agent '{id}' was not found")));
        };
        if let Some(new_label) = label {
            next[pos].record.label = new_label.trim().to_owned();
        }
        if let Some(model_opt) = normalized_model {
            next[pos].record.pinned_model = model_opt;
        }
        if let Some(cap_opt) = max_tokens_cap {
            next[pos].record.max_tokens_cap = cap_opt;
        }
        let updated = next[pos].record.clone();

        self.persist_entries(&next)?;
        *guard = StoreState::Healthy(next);
        Ok(updated)
    }

    /// Marks an agent as [`AgentStatus::Revoked`] and persists atomically.
    pub fn revoke_agent(&self, id: &str) -> Result<ApiAgentV1, CoreError> {
        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let current = Self::healthy_slice(&guard)?;

        let mut next = current.to_vec();
        let Some(pos) = next.iter().position(|entry| entry.record.id == id) else {
            return Err(CoreError::Validation(format!("agent '{id}' was not found")));
        };
        next[pos].record.status = AgentStatus::Revoked;
        let updated = next[pos].record.clone();

        self.persist_entries(&next)?;
        *guard = StoreState::Healthy(next);
        Ok(updated)
    }

    /// Permanently deletes an agent record from `api_agents.json` and persists atomically.
    pub fn delete_agent(&self, id: &str) -> Result<ApiAgentV1, CoreError> {
        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let current = Self::healthy_slice(&guard)?;

        let mut next = current.to_vec();
        let Some(pos) = next.iter().position(|entry| entry.record.id == id) else {
            return Err(CoreError::Validation(format!("agent '{id}' was not found")));
        };
        let removed = next.remove(pos).record;

        self.persist_entries(&next)?;
        *guard = StoreState::Healthy(next);
        Ok(removed)
    }

    /// Verifies a presented plaintext API key in constant time against all stored SHA-256 hashes.
    ///
    /// Returns:
    /// - `Err(CoreError::FailClosedCorrupt)` when locked fail-closed.
    /// - `Ok(Some(agent))` only when the matching agent is [`AgentStatus::Active`].
    /// - `Ok(None)` when unknown or revoked.
    pub fn verify_active_key(&self, presented_key: &str) -> Result<Option<ApiAgentV1>, CoreError> {
        let guard = self
            .state
            .read()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let agents = Self::healthy_slice(&guard)?;

        let presented_hash = hash_agent_key(presented_key);
        let mut matched_idx: Option<usize> = None;
        for (idx, entry) in agents.iter().enumerate() {
            if bool::from(entry.key_sha256_bytes.ct_eq(&presented_hash)) {
                matched_idx = Some(idx);
            }
        }
        Ok(matched_idx.and_then(|idx| {
            let rec = &agents[idx].record;
            (rec.status == AgentStatus::Active).then(|| rec.clone())
        }))
    }

    /// Updates aggregate request counters (never prompt text) for an agent.
    pub fn record_request(
        &self,
        id: &str,
        is_error: bool,
        seen_at_unix_ms: u64,
        persist: bool,
    ) -> Result<(), CoreError> {
        let mut guard = self
            .state
            .write()
            .map_err(|_| CoreError::Io("agent store lock poisoned".to_owned()))?;
        let StoreState::Healthy(ref mut entries) = *guard else {
            return Ok(());
        };
        let Some(entry) = entries.iter_mut().find(|e| e.record.id == id) else {
            return Ok(());
        };
        entry.record.requests_total = entry.record.requests_total.saturating_add(1);
        if is_error {
            entry.record.requests_err = entry.record.requests_err.saturating_add(1);
        }
        entry.record.last_seen_unix_ms = Some(seen_at_unix_ms);

        if persist {
            let snapshot = entries.clone();
            self.persist_entries(&snapshot)?;
        }
        Ok(())
    }

    fn persist_entries(&self, entries: &[StoredAgent]) -> Result<(), CoreError> {
        let doc = ApiAgentsV1 {
            schema: API_AGENTS_SCHEMA_V1.to_owned(),
            agents: entries.iter().map(|entry| entry.record.clone()).collect(),
        };
        doc.validate()?;
        save_versioned_json(
            &self.path,
            MAX_API_AGENTS_BYTES as u64,
            API_AGENTS_SCHEMA_KIND,
            API_AGENTS_SCHEMA_VERSION,
            &doc,
            true,
        )
    }

    fn healthy_slice(state: &StoreState) -> Result<&[StoredAgent], CoreError> {
        match state {
            StoreState::Healthy(agents) => Ok(agents.as_slice()),
            StoreState::FailClosed {
                file_name,
                quarantine_path,
                reason,
            } => Err(CoreError::FailClosedCorrupt {
                file_name: file_name.clone(),
                quarantine_path: quarantine_path.clone(),
                reason: reason.clone(),
            }),
        }
    }

    fn load_state_from_disk(path: &Path) -> Result<StoreState, CoreError> {
        match load_versioned_json::<ApiAgentsV1, _>(
            path,
            MAX_API_AGENTS_BYTES as u64,
            API_AGENTS_SCHEMA_KIND,
            API_AGENTS_SCHEMA_VERSION,
            Some("agents"),
            true,
            ApiAgentsV1::validate,
        )? {
            StateLoadOutcome::Missing => Ok(StoreState::Healthy(Vec::new())),
            StateLoadOutcome::Loaded(doc) => {
                let mut entries = Vec::with_capacity(doc.agents.len());
                for record in doc.agents {
                    let key_sha256_bytes = decode_sha256_hex(&record.key_sha256)?;
                    entries.push(StoredAgent {
                        record,
                        key_sha256_bytes,
                    });
                }
                Ok(StoreState::Healthy(entries))
            }
            // `fail_closed = true` guarantees these branches are never returned.
            StateLoadOutcome::NewerSchemaReadOnly { found_schema, .. } => {
                Err(CoreError::NewerSchema {
                    file_name: path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("api_agents.json")
                        .to_owned(),
                    expected: API_AGENTS_SCHEMA_V1.to_owned(),
                    found: found_schema,
                })
            }
            StateLoadOutcome::QuarantinedCorrupt {
                backup_path,
                reason,
            } => Err(CoreError::FailClosedCorrupt {
                file_name: path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("api_agents.json")
                    .to_owned(),
                quarantine_path: backup_path,
                reason,
            }),
        }
    }
}

/// Applies per-agent `max_tokens_cap` and returns any configured `pinned_model` override.
///
/// - When `max_tokens_cap` is `Some(cap)`:
///   - Clamps existing `max_tokens`, `max_completion_tokens`, and `n_predict` (used by
///     `llama-server`) so values `> cap` or non-integer/negative values are replaced with `cap`.
///   - If neither `max_tokens` nor `max_completion_tokens` is present as a non-null value,
///     sets `"max_tokens": cap` (so `n_predict` alone cannot bypass OpenAI-compatible caps).
/// - Returns `agent.pinned_model.clone()` so callers can force routing to that model.
pub fn apply_agent_policy_to_chat_body(body: &mut Value, agent: &ApiAgentV1) -> Option<String> {
    fn clamp_token_field(value: &mut Value, cap: u32, cap_u64: u64) -> bool {
        if let Some(val) = value.as_u64() {
            if val > cap_u64 {
                *value = Value::from(cap);
            }
            true
        } else if !value.is_null() {
            *value = Value::from(cap);
            true
        } else {
            false
        }
    }

    if let Some(cap) = agent.max_tokens_cap
        && let Some(obj) = body.as_object_mut()
    {
        let cap_u64 = u64::from(cap);
        let mut saw_openai_limit = false;

        if let Some(mt) = obj.get_mut("max_tokens")
            && clamp_token_field(mt, cap, cap_u64)
        {
            saw_openai_limit = true;
        }
        if let Some(mct) = obj.get_mut("max_completion_tokens")
            && clamp_token_field(mct, cap, cap_u64)
        {
            saw_openai_limit = true;
        }
        if let Some(np) = obj.get_mut("n_predict") {
            let _ = clamp_token_field(np, cap, cap_u64);
            if np.is_null() {
                obj.remove("n_predict");
            }
        }
        if !saw_openai_limit {
            obj.insert("max_tokens".to_owned(), Value::from(cap));
        }
    }

    agent.pinned_model.clone()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::json;

    use super::*;

    static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "speedia_agent_store_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn lifecycle_constant_time_verify_and_redacted_debug() {
        let dir = temp_dir("lifecycle");
        let path = dir.join("api_agents.json");

        let store = AgentStore::open(path.clone()).expect("open missing store");
        assert!(store.list_agents().expect("list empty").is_empty());

        let (rec, key) = store
            .create_agent(
                "opencode",
                "OpenCode CLI",
                Some("qwen3-8b".to_owned()),
                Some(1024),
                1_766_800_000_000,
            )
            .expect("create agent");

        assert!(key.expose_secret().starts_with("spdr-opencode-"));
        assert!(!format!("{key:?}").contains(key.expose_secret()));
        assert_eq!(rec.status, AgentStatus::Active);
        assert_eq!(rec.max_tokens_cap, Some(1024));
        assert_eq!(rec.pinned_model.as_deref(), Some("qwen3-8b"));

        // Plaintext secret must never exist on disk.
        let disk_raw = fs::read_to_string(&path).expect("read api_agents.json");
        assert!(!disk_raw.contains(key.expose_secret()));

        // Verify valid key succeeds and wrong key fails.
        let matched = store
            .verify_active_key(key.expose_secret())
            .expect("verify valid")
            .expect("must match");
        assert_eq!(matched.id, "opencode");
        assert!(
            store
                .verify_active_key("spdr-opencode-00000000000000000000000000000000")
                .expect("verify wrong")
                .is_none()
        );

        // Rename persists.
        let renamed = store
            .rename_agent("opencode", "OpenCode Work")
            .expect("rename");
        assert_eq!(renamed.label, "OpenCode Work");

        // Long slug (> 32 chars) still produces a valid short key_prefix.
        let long_slug = "a".repeat(50);
        let (long_rec, long_key) = store
            .create_agent(&long_slug, "Long Slug Agent", None, None, 1_766_800_000_001)
            .expect("create long slug agent");
        assert!(long_rec.key_prefix.len() <= 32);
        assert!(
            long_key
                .expose_secret()
                .starts_with(&format!("spdr-{long_slug}-"))
        );

        // Request counter update.
        store
            .record_request("opencode", false, 1_766_800_000_500, true)
            .expect("record request");
        store
            .record_request("opencode", true, 1_766_800_000_600, true)
            .expect("record error request");
        let after = store.get_agent("opencode").expect("get").expect("exists");
        assert_eq!(after.requests_total, 2);
        assert_eq!(after.requests_err, 1);

        // Revoke rejects key immediately and persists across reload.
        let revoked = store.revoke_agent("opencode").expect("revoke");
        assert_eq!(revoked.status, AgentStatus::Revoked);
        assert!(
            store
                .verify_active_key(key.expose_secret())
                .expect("verify revoked")
                .is_none()
        );

        let reloaded = AgentStore::open(path).expect("reload");
        assert!(
            reloaded
                .verify_active_key(key.expose_secret())
                .expect("reloaded revoked")
                .is_none()
        );
        assert!(
            reloaded
                .verify_active_key(long_key.expose_secret())
                .expect("reloaded other active")
                .is_some()
        );

        // Delete removes entry cleanly.
        reloaded.delete_agent("opencode").expect("delete");
        assert!(
            reloaded
                .get_agent("opencode")
                .expect("get deleted")
                .is_none()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_store_quarantines_and_locks_fail_closed() {
        let dir = temp_dir("corrupt");
        let path = dir.join("api_agents.json");
        fs::write(&path, b"{ not valid json").expect("write corrupt");

        let (store, err) = AgentStore::open_or_lock_fail_closed(path.clone());
        assert!(store.is_fail_closed());
        match err.expect("must return fail-closed error") {
            CoreError::FailClosedCorrupt {
                quarantine_path, ..
            } => {
                assert!(quarantine_path.expect("quarantined").is_file());
                assert!(!path.exists());
            }
            other => panic!("expected FailClosedCorrupt, got {other:?}"),
        }

        assert!(matches!(
            store.verify_active_key("spdr-any-1234"),
            Err(CoreError::FailClosedCorrupt { .. })
        ));
        assert!(matches!(
            store.create_agent("x", "X", None, None, 1),
            Err(CoreError::FailClosedCorrupt { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_policy_clamps_max_tokens_and_returns_pinned_model() {
        let agent = ApiAgentV1 {
            id: "dev".to_owned(),
            label: "Dev".to_owned(),
            key_prefix: "spdr-dev-1234".to_owned(),
            key_sha256: "a".repeat(64),
            status: AgentStatus::Active,
            pinned_model: Some("qwen3-8b".to_owned()),
            max_tokens_cap: Some(1024),
            requests_total: 0,
            requests_err: 0,
            created_at_unix_ms: 1,
            last_seen_unix_ms: None,
        };

        let mut high = json!({ "model": "auto", "max_tokens": 32768, "messages": [] });
        let pinned = apply_agent_policy_to_chat_body(&mut high, &agent);
        assert_eq!(pinned.as_deref(), Some("qwen3-8b"));
        assert_eq!(high["max_tokens"], 1024);

        let mut low = json!({ "model": "auto", "max_tokens": 256, "messages": [] });
        let _ = apply_agent_policy_to_chat_body(&mut low, &agent);
        assert_eq!(low["max_tokens"], 256);

        let mut missing = json!({ "model": "auto", "messages": [] });
        let _ = apply_agent_policy_to_chat_body(&mut missing, &agent);
        assert_eq!(missing["max_tokens"], 1024);

        let mut completion_tokens = json!({ "model": "auto", "max_completion_tokens": 8192 });
        let _ = apply_agent_policy_to_chat_body(&mut completion_tokens, &agent);
        assert_eq!(completion_tokens["max_completion_tokens"], 1024);
        assert!(completion_tokens.get("max_tokens").is_none());
    }

    #[test]
    fn r8_agent_policy_clamps_n_predict_floats_and_negatives() {
        let agent = ApiAgentV1 {
            id: "dev".to_owned(),
            label: "Dev".to_owned(),
            key_prefix: "spdr-dev-1234".to_owned(),
            key_sha256: "a".repeat(64),
            status: AgentStatus::Active,
            pinned_model: None,
            max_tokens_cap: Some(1024),
            requests_total: 0,
            requests_err: 0,
            created_at_unix_ms: 1,
            last_seen_unix_ms: None,
        };

        let mut both_n_predict = json!({ "model": "auto", "max_tokens": 256, "n_predict": 32768 });
        let _ = apply_agent_policy_to_chat_body(&mut both_n_predict, &agent);
        assert_eq!(both_n_predict["max_tokens"], 256);
        assert_eq!(both_n_predict["n_predict"], 1024);

        let mut n_predict_only = json!({ "model": "auto", "n_predict": 16 });
        let _ = apply_agent_policy_to_chat_body(&mut n_predict_only, &agent);
        assert_eq!(n_predict_only["n_predict"], 16);
        assert_eq!(n_predict_only["max_tokens"], 1024);

        let mut float_completion = json!({ "model": "auto", "max_completion_tokens": 32768.0 });
        let _ = apply_agent_policy_to_chat_body(&mut float_completion, &agent);
        assert_eq!(float_completion["max_completion_tokens"], 1024);
        assert!(float_completion.get("max_tokens").is_none());

        let mut small_float = json!({ "model": "auto", "max_tokens": 128.5 });
        let _ = apply_agent_policy_to_chat_body(&mut small_float, &agent);
        assert_eq!(small_float["max_tokens"], 1024);

        let mut negatives = json!({
            "model": "auto",
            "max_tokens": -1,
            "max_completion_tokens": -10.5,
            "n_predict": -1
        });
        let _ = apply_agent_policy_to_chat_body(&mut negatives, &agent);
        assert_eq!(negatives["max_tokens"], 1024);
        assert_eq!(negatives["max_completion_tokens"], 1024);
        assert_eq!(negatives["n_predict"], 1024);
    }

    #[test]
    fn update_agent_modifies_clears_validates_and_persists() {
        let dir = temp_dir("update_agent");
        let path = dir.join("api_agents.json");

        let store = AgentStore::open(path.clone()).expect("open store");
        let (_rec, _key) = store
            .create_agent(
                "cline",
                "Cline",
                Some("qwen3-8b".to_owned()),
                Some(1024),
                1_766_800_000_000,
            )
            .expect("create agent");

        // Update label and max_tokens_cap, leave pinned_model untouched.
        let updated = store
            .update_agent("cline", Some("Cline Roo"), None, Some(Some(2048)))
            .expect("update label and cap");
        assert_eq!(updated.label, "Cline Roo");
        assert_eq!(updated.pinned_model.as_deref(), Some("qwen3-8b"));
        assert_eq!(updated.max_tokens_cap, Some(2048));

        // Clear pinned_model via whitespace and clear max_tokens_cap via Some(None).
        let cleared = store
            .update_agent("cline", None, Some(Some("   ".to_owned())), Some(None))
            .expect("clear fields");
        assert_eq!(cleared.label, "Cline Roo");
        assert!(cleared.pinned_model.is_none());
        assert!(cleared.max_tokens_cap.is_none());

        // Invalid bounds rejected without mutating stored record.
        assert!(
            store
                .update_agent("cline", None, None, Some(Some(0)))
                .is_err()
        );
        assert!(
            store
                .update_agent("cline", None, None, Some(Some(2_000_000)))
                .is_err()
        );
        assert!(store.update_agent("cline", Some(""), None, None).is_err());
        assert!(
            store
                .update_agent("missing", Some("X"), None, None)
                .is_err()
        );

        let reloaded = AgentStore::open(path).expect("reload");
        let persisted = reloaded.get_agent("cline").expect("get").expect("exists");
        assert_eq!(persisted.label, "Cline Roo");
        assert!(persisted.pinned_model.is_none());
        assert!(persisted.max_tokens_cap.is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
