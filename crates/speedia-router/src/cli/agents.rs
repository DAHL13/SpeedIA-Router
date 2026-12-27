//! Handlers for `agents create`, `list`, `rename`, `revoke`, and `delete`.

use serde::Serialize;
use speedia_router_core::{AgentStore, RouterPaths, now_unix_ms};
use speedia_router_protocol::{AgentStatus, ApiAgentV1};

#[derive(Debug, Serialize)]
struct CreatedAgentOutput {
    agent: ApiAgentV1,
    api_key: String,
    warning: &'static str,
}

pub(crate) fn run_agents_create(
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

pub(crate) fn run_agents_list(paths: &RouterPaths, as_json: bool) -> Result<(), String> {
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

pub(crate) fn run_agents_rename(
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

pub(crate) fn run_agents_revoke(
    paths: &RouterPaths,
    id: &str,
    as_json: bool,
) -> Result<(), String> {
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

pub(crate) fn run_agents_delete(
    paths: &RouterPaths,
    id: &str,
    as_json: bool,
) -> Result<(), String> {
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
