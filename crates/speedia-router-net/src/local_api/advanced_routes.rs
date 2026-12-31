//! Stage 6 Advanced Mode local API handlers (config, aliases, network, agent PATCH,
//! benchmark history, doctor diagnostics, and native-only bootstrap token issuance).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use http::{Response, StatusCode};
use hyper::body::Incoming;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use speedia_router_core::{
    AUTO_MODEL_ALIAS, FAST_MODEL_ALIAS, HEAVY_MODEL_ALIAS, validate_desktop_config_dir,
};
use speedia_router_protocol::{DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, ModelAliasRule};

use crate::doctor::{DoctorOptions, run_doctor};
use crate::lan_interfaces::select_system_lan_interfaces;
use crate::local_api::auth::{AuthContext, AuthKind, LocalApiScope};
use crate::local_api::routes::{
    HttpBody, LocalApiState, SanitizedAgentSummary, core_error_response, error_response,
    json_response, parse_json_body, parse_optional_json_body, require_scope,
    update_router_config_serialized,
};

#[derive(Serialize)]
struct BuiltinAliasView {
    alias: &'static str,
    kind: &'static str,
}

fn builtin_aliases() -> [BuiltinAliasView; 3] {
    [
        BuiltinAliasView {
            alias: AUTO_MODEL_ALIAS,
            kind: "preset",
        },
        BuiltinAliasView {
            alias: FAST_MODEL_ALIAS,
            kind: "fastest",
        },
        BuiltinAliasView {
            alias: HEAVY_MODEL_ALIAS,
            kind: "heavy",
        },
    ]
}

fn is_reserved_builtin_alias(alias: &str) -> bool {
    let lower = alias.trim().to_ascii_lowercase();
    lower == AUTO_MODEL_ALIAS || lower == FAST_MODEL_ALIAS || lower == HEAVY_MODEL_ALIAS
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AliasesUpdateBody {
    model_aliases: Vec<ModelAliasRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkConfigBody {
    max_in_flight_per_worker: u16,
    max_queue_depth: u16,
    #[serde(default)]
    preferred_lan_interface: Option<String>,
    mdns_enabled: bool,
    hourly_net_bench: bool,
    #[serde(default, deserialize_with = "deserialize_patch_opt")]
    desktop_config_dir: Option<Option<String>>,
}

/// Deserializes a JSON patch field distinguishing omitted (`None`), explicit `null` (`Some(None)`),
/// and a concrete value (`Some(Some(T))`).
fn deserialize_patch_opt<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateAgentBody {
    #[serde(default)]
    label: Option<String>,
    #[serde(default, deserialize_with = "deserialize_patch_opt")]
    pinned_model: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_patch_opt")]
    max_tokens_cap: Option<Option<u32>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DoctorRunBody {
    #[serde(default)]
    peer: Option<String>,
}

pub(crate) fn handle_get_config(scope: LocalApiScope, state: &LocalApiState) -> Response<HttpBody> {
    if let Err(r) = require_scope(scope, LocalApiScope::Observation) {
        return r;
    }
    let cfg = state.coordinator.router_config();
    let lan_interfaces =
        select_system_lan_interfaces(cfg.preferred_lan_interface.as_deref()).unwrap_or_default();
    json_response(
        StatusCode::OK,
        &json!({
            "config": cfg,
            "builtin_aliases": builtin_aliases(),
            "lan_interfaces": lan_interfaces,
        }),
    )
}

pub(crate) async fn handle_post_aliases(
    body: Incoming,
    scope: LocalApiScope,
    state: &LocalApiState,
) -> Response<HttpBody> {
    if let Err(r) = require_scope(scope, LocalApiScope::Administration) {
        return r;
    }
    let parsed = match parse_json_body::<AliasesUpdateBody>(
        body,
        state.max_body_bytes,
        state.body_read_timeout,
    )
    .await
    {
        Ok(b) => b,
        Err(r) => return r,
    };

    for rule in &parsed.model_aliases {
        if is_reserved_builtin_alias(&rule.alias) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "reserved_alias",
                "Cannot override built-in aliases (auto, speedia/fast, speedia/heavy).",
            );
        }
    }

    let (_, cfg) = match update_router_config_serialized(state, |cfg| {
        cfg.model_aliases = parsed.model_aliases;
    }) {
        Ok(pair) => pair,
        Err(r) => return r,
    };
    state.emit_event(
        "config_changed",
        json!({ "model_aliases_count": cfg.model_aliases.len() }),
    );
    json_response(
        StatusCode::OK,
        &json!({ "model_aliases": cfg.model_aliases }),
    )
}

pub(crate) async fn handle_post_network_config(
    body: Incoming,
    scope: LocalApiScope,
    state: &LocalApiState,
) -> Response<HttpBody> {
    if let Err(r) = require_scope(scope, LocalApiScope::Administration) {
        return r;
    }
    let parsed = match parse_json_body::<NetworkConfigBody>(
        body,
        state.max_body_bytes,
        state.body_read_timeout,
    )
    .await
    {
        Ok(b) => b,
        Err(r) => return r,
    };

    let preferred_iface = parsed
        .preferred_lan_interface
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let desktop_dir_patch: Option<Option<String>> = match parsed.desktop_config_dir {
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                if let Err(err) = validate_desktop_config_dir(trimmed) {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_config",
                        &err.public_message(),
                    );
                }
                Some(Some(trimmed.to_owned()))
            }
        }
        Some(None) => Some(None),
        None => None,
    };

    let (prev_cfg, cfg) = match update_router_config_serialized(state, |cfg| {
        cfg.max_in_flight_per_worker = parsed.max_in_flight_per_worker;
        cfg.max_queue_depth = parsed.max_queue_depth;
        cfg.preferred_lan_interface = preferred_iface;
        cfg.mdns_enabled = parsed.mdns_enabled;
        cfg.hourly_net_bench = parsed.hourly_net_bench;
        if let Some(patch) = desktop_dir_patch {
            cfg.desktop_config_dir = patch;
        }
    }) {
        Ok(pair) => pair,
        Err(r) => return r,
    };
    if prev_cfg.desktop_config_dir != cfg.desktop_config_dir {
        state
            .coordinator
            .set_local_desktop_config_dir(cfg.desktop_config_dir.as_deref().map(PathBuf::from));
        let _ = state.coordinator.refresh_inventory_now().await;
        state.emit_event("nodes_changed", json!({}));
    }
    let mdns_or_iface_changed = prev_cfg.mdns_enabled != cfg.mdns_enabled
        || prev_cfg.preferred_lan_interface != cfg.preferred_lan_interface;
    let restart_required = if state.force_disable_mdns && cfg.mdns_enabled {
        true
    } else if let Some(ref hook) = state.network_config_hook {
        if mdns_or_iface_changed {
            hook(&cfg)
        } else {
            false
        }
    } else {
        mdns_or_iface_changed
    };
    let lan_interfaces =
        select_system_lan_interfaces(cfg.preferred_lan_interface.as_deref()).unwrap_or_default();
    state.emit_event(
        "config_changed",
        json!({
            "max_in_flight_per_worker": cfg.max_in_flight_per_worker,
            "max_queue_depth": cfg.max_queue_depth,
            "mdns_enabled": state.is_mdns_effective(&cfg),
            "hourly_net_bench": cfg.hourly_net_bench,
            "restart_required": restart_required,
        }),
    );
    json_response(
        StatusCode::OK,
        &json!({
            "config": cfg,
            "lan_interfaces": lan_interfaces,
            "restart_required": restart_required,
        }),
    )
}

pub(crate) async fn handle_patch_agent(
    agent_id: &str,
    body: Incoming,
    state: &LocalApiState,
) -> Response<HttpBody> {
    let parsed = match parse_json_body::<UpdateAgentBody>(
        body,
        state.max_body_bytes,
        state.body_read_timeout,
    )
    .await
    {
        Ok(b) => b,
        Err(r) => return r,
    };

    let pinned_model = parsed.pinned_model.map(|inner| {
        inner.and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        })
    });

    match state.coordinator.agents().update_agent(
        agent_id,
        parsed.label.as_deref(),
        pinned_model,
        parsed.max_tokens_cap,
    ) {
        Ok(agent) => {
            state.emit_event("agents_changed", json!({ "agent_id": agent.id }));
            json_response(
                StatusCode::OK,
                &json!({ "agent": SanitizedAgentSummary::from(agent) }),
            )
        }
        Err(err) => {
            let msg = err.public_message();
            let default_status = if msg.contains("was not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            core_error_response(&err, default_status, "agent_update_failed")
        }
    }
}

pub(crate) fn handle_get_bench_history(
    scope: LocalApiScope,
    state: &LocalApiState,
) -> Response<HttpBody> {
    if let Err(r) = require_scope(scope, LocalApiScope::Observation) {
        return r;
    }
    let (read_only, read_only_notice, nodes) = match state.bench_store.as_ref() {
        Some(store) => (
            store.is_read_only(),
            store.read_only_notice().map(ToOwned::to_owned),
            store.history().nodes,
        ),
        None => (false, None, Vec::new()),
    };
    json_response(
        StatusCode::OK,
        &json!({
            "read_only": read_only,
            "read_only_notice": read_only_notice,
            "nodes": nodes,
        }),
    )
}

pub(crate) async fn handle_post_doctor(
    body: Incoming,
    scope: LocalApiScope,
    state: &LocalApiState,
) -> Response<HttpBody> {
    if let Err(r) = require_scope(scope, LocalApiScope::Administration) {
        return r;
    }
    let parsed = match parse_optional_json_body::<DoctorRunBody>(
        body,
        state.max_body_bytes,
        state.body_read_timeout,
    )
    .await
    {
        Ok(b) => b,
        Err(r) => return r,
    };

    let parsed_peer: Option<SocketAddr> = match parsed
        .peer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let addr: SocketAddr = match raw.parse() {
                Ok(a) => a,
                Err(_) => {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_address",
                        "Peer address must be a valid private-LAN IP:port.",
                    );
                }
            };
            if let Err(err) = state.pairing_config.lan_policy.validate_connect_addr(addr) {
                return error_response(StatusCode::BAD_REQUEST, "disallowed_ip", &err.to_string());
            }
            Some(addr)
        }
        None => None,
    };

    let cfg = state.coordinator.router_config();
    let options = DoctorOptions {
        llama_server_port_override: (cfg.local_engines.llama_server_port
            != DEFAULT_LLAMA_SERVER_PORT)
            .then_some(cfg.local_engines.llama_server_port),
        ollama_port_override: (cfg.local_engines.ollama_port != DEFAULT_OLLAMA_PORT)
            .then_some(cfg.local_engines.ollama_port),
        preferred_interface: cfg.preferred_lan_interface.clone(),
        mdns_enabled: state.is_mdns_effective(&cfg),
        read_desktop_metadata: cfg.local_engines.read_desktop_metadata,
        desktop_config_dir_override: cfg.desktop_config_dir.as_deref().map(PathBuf::from),
        peer: parsed_peer,
        lan_policy: state.pairing_config.lan_policy,
        probe_timeout: Duration::from_secs(2),
    };

    match run_doctor(options).await {
        Ok(report) => {
            let val = serde_json::to_value(&report).unwrap_or(Value::Null);
            json_response(StatusCode::OK, &val)
        }
        Err(err) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "doctor_failed",
            &err.to_string(),
        ),
    }
}

pub(crate) fn handle_post_session_bootstrap(
    auth_ctx: &AuthContext,
    state: &LocalApiState,
) -> Response<HttpBody> {
    if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
        return r;
    }
    if auth_ctx.kind != AuthKind::NativeToken {
        return error_response(
            StatusCode::FORBIDDEN,
            "native_token_required",
            "Issuing a browser bootstrap token requires native token authentication.",
        );
    }
    match state
        .auth
        .issue_bootstrap_token(LocalApiScope::Administration)
    {
        Ok(tok) => {
            let url = format!(
                "http://127.0.0.1:{}/?t={}",
                state.auth.bound_port(),
                tok.as_str()
            );
            json_response(
                StatusCode::OK,
                &json!({
                    "token": tok.as_str(),
                    "url": url,
                }),
            )
        }
        Err(msg) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "bootstrap_issue_failed",
            &msg,
        ),
    }
}

pub(crate) fn handle_post_daemon_shutdown(
    auth_ctx: &AuthContext,
    state: &LocalApiState,
) -> Response<HttpBody> {
    if let Err(r) = require_scope(auth_ctx.scope, LocalApiScope::Administration) {
        return r;
    }
    if auth_ctx.kind != AuthKind::NativeToken {
        return error_response(
            StatusCode::FORBIDDEN,
            "native_token_required",
            "Stopping the daemon requires native token authentication.",
        );
    }
    match state.shutdown_tx.as_ref() {
        Some(tx) => {
            let _ = tx.send(true);
            json_response(StatusCode::OK, &json!({ "shutting_down": true }))
        }
        None => error_response(
            StatusCode::NOT_IMPLEMENTED,
            "shutdown_unavailable",
            "This local API server is not wired to a daemon shutdown channel.",
        ),
    }
}
