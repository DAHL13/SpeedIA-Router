//! Diagnostic helper (`speedia-router doctor` and future UI diagnostics).
//!
//! Checks:
//! - Loopback reachability and models on `llama-server` (`127.0.0.1:<port>`) and `ollama serve`.
//! - Optional read-only `SpeedIA-Desktop` metadata detection.
//! - Physical private-LAN interface selection (excluding WSL, Hyper-V, Docker, tunnels).
//! - Optional TCP reachability test to a private-LAN peer with explicit Windows Firewall
//!   guidance (*Private Network vs. Public Network*).

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use speedia_router_core::DesktopSnapshot;
use speedia_router_protocol::{
    DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, EngineKind, NETWORK_VERSION, NodeRuntimeState,
};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::NetError;
use crate::engines::{EngineProbeReport, LlamaServerClient, OllamaClient};
use crate::lan_filter::LanPolicy;
use crate::lan_interfaces::{LanInterfaceSelection, select_system_lan_interfaces};

/// Machine-readable health status used in doctor reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warning,
    Error,
    Skipped,
}

/// Diagnostic result for one local loopback inference engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineCheckReport {
    pub engine: EngineKind,
    pub host: String,
    pub port: u16,
    pub port_source: String,
    pub status: CheckStatus,
    pub state: NodeRuntimeState,
    pub models_count: usize,
    pub model_ids: Vec<String>,
    #[serde(default)]
    pub auth_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Diagnostic result for an optional TCP reachability probe to a LAN peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerReachabilityReport {
    pub target: SocketAddr,
    pub status: CheckStatus,
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<u64>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firewall_hint: Option<String>,
}

/// Input options for [`run_doctor`].
#[derive(Debug, Clone)]
pub struct DoctorOptions {
    pub llama_server_port_override: Option<u16>,
    pub ollama_port_override: Option<u16>,
    pub preferred_interface: Option<String>,
    pub mdns_enabled: bool,
    pub read_desktop_metadata: bool,
    pub desktop_config_dir_override: Option<PathBuf>,
    pub peer: Option<SocketAddr>,
    pub lan_policy: LanPolicy,
    pub probe_timeout: Duration,
}

impl Default for DoctorOptions {
    fn default() -> Self {
        Self {
            llama_server_port_override: None,
            ollama_port_override: None,
            preferred_interface: None,
            mdns_enabled: true,
            read_desktop_metadata: true,
            desktop_config_dir_override: None,
            peer: None,
            lan_policy: LanPolicy::strict_private_lan(),
            probe_timeout: Duration::from_secs(2),
        }
    }
}

/// Structured output returned by [`run_doctor`] for CLI and UI consumers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub network_version: String,
    pub mdns_enabled: bool,
    pub desktop_detected: bool,
    pub desktop_hw_profile_loaded: bool,
    #[serde(default)]
    pub desktop_engine_session_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_engine_session_engine: Option<EngineKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_engine_session_port: Option<u16>,
    pub desktop_warnings: Vec<String>,
    pub engines: Vec<EngineCheckReport>,
    pub lan_interfaces: LanInterfaceSelection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_check: Option<PeerReachabilityReport>,
    pub recommendations: Vec<String>,
}

fn engine_probe_to_check(report: EngineProbeReport, port_source: String) -> EngineCheckReport {
    let status = match report.state {
        NodeRuntimeState::Ready => CheckStatus::Ok,
        NodeRuntimeState::Loading | NodeRuntimeState::Paused => CheckStatus::Warning,
        NodeRuntimeState::Degraded => CheckStatus::Error,
        NodeRuntimeState::Offline => CheckStatus::Warning,
    };
    let model_ids = report.models.iter().map(|m| m.id.clone()).collect();
    EngineCheckReport {
        engine: report.engine,
        host: "127.0.0.1".to_owned(),
        port: report.port,
        port_source,
        status,
        state: report.state,
        models_count: report.models.len(),
        model_ids,
        auth_required: report.auth_required,
        error: report.error,
    }
}

/// Performs a bounded TCP reachability check against a validated private-LAN peer socket address.
///
/// Rejects non-private-LAN targets under `lan_policy` before opening any socket.
pub async fn probe_peer_tcp(
    target: SocketAddr,
    lan_policy: LanPolicy,
    probe_timeout: Duration,
) -> Result<PeerReachabilityReport, NetError> {
    lan_policy.validate_connect_addr(target)?;

    let start = Instant::now();
    match timeout(probe_timeout, TcpStream::connect(target)).await {
        Ok(Ok(_stream)) => {
            let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
            Ok(PeerReachabilityReport {
                target,
                status: CheckStatus::Ok,
                reachable: true,
                connect_ms: Some(elapsed_ms),
                detail: format!("TCP connection to {target} succeeded in {elapsed_ms} ms."),
                firewall_hint: None,
            })
        }
        Ok(Err(err)) => {
            let (detail, firewall_hint) = match err.kind() {
                ErrorKind::ConnectionRefused => (
                    format!("Host at {target} replied, but nothing is listening on port {}.", target.port()),
                    Some(
                        "Confirm SpeedIA Router is running and listening on that port on the remote PC."
                            .to_owned(),
                    ),
                ),
                ErrorKind::PermissionDenied => (
                    format!("Connection to {target} was denied by local security policy or firewall."),
                    Some(windows_firewall_guidance(target.port())),
                ),
                _ => (
                    format!("Could not reach {target}: {err}"),
                    Some(format!(
                        "Verify both PCs are on the same private LAN subnet without Wi-Fi AP/client isolation. {}",
                        windows_firewall_guidance(target.port())
                    )),
                ),
            };
            Ok(PeerReachabilityReport {
                target,
                status: CheckStatus::Error,
                reachable: false,
                connect_ms: None,
                detail,
                firewall_hint,
            })
        }
        Err(_) => Ok(PeerReachabilityReport {
            target,
            status: CheckStatus::Error,
            reachable: false,
            connect_ms: None,
            detail: format!(
                "TCP connection to {target} timed out after {} ms.",
                probe_timeout.as_millis()
            ),
            firewall_hint: Some(windows_firewall_guidance(target.port())),
        }),
    }
}

fn windows_firewall_guidance(port: u16) -> String {
    format!(
        "On Windows Firewall, verify the active network profile is set to 'Private Network' \
         (not 'Public Network') and allow inbound TCP port {port} for speedia-router on Private networks only."
    )
}

/// Runs the complete local diagnostic suite (loopback engines, Desktop read-only snapshot,
/// physical LAN interface filter, and optional LAN peer TCP reachability probe).
pub async fn run_doctor(options: DoctorOptions) -> Result<DoctorReport, NetError> {
    let desktop = if options.read_desktop_metadata {
        DesktopSnapshot::load_from_optional_dir(options.desktop_config_dir_override)
    } else {
        DesktopSnapshot::default()
    };

    let active_session = desktop.active_session.as_ref();

    let (llama_port, llama_source) = match options.llama_server_port_override {
        Some(p) => (p, "cli".to_owned()),
        None => {
            if let Some(s) = active_session.filter(|s| s.engine_kind == EngineKind::LlamaCpp) {
                (s.port, "desktop_session".to_owned())
            } else if let Some(p) = desktop.engine_ports.llama_server_port {
                (p, "desktop".to_owned())
            } else {
                (DEFAULT_LLAMA_SERVER_PORT, "default".to_owned())
            }
        }
    };

    let (ollama_port, ollama_source) = match options.ollama_port_override {
        Some(p) => (p, "cli".to_owned()),
        None => {
            if let Some(s) = active_session.filter(|s| s.engine_kind == EngineKind::Ollama) {
                (s.port, "desktop_session".to_owned())
            } else if let Some(p) = desktop.engine_ports.ollama_port {
                (p, "desktop".to_owned())
            } else {
                (DEFAULT_OLLAMA_PORT, "default".to_owned())
            }
        }
    };

    let llama_api_key = active_session
        .filter(|s| s.engine_kind == EngineKind::LlamaCpp && s.port == llama_port)
        .and_then(|s| s.api_key.clone());

    let llama = LlamaServerClient::new(llama_port, options.probe_timeout, options.probe_timeout)?
        .with_bearer_token(llama_api_key);
    let ollama = OllamaClient::new(ollama_port, options.probe_timeout, options.probe_timeout)?;
    let empty_overrides = BTreeMap::new();
    let show_cache = std::sync::Mutex::new(std::collections::HashMap::new());

    let (llama_probe, ollama_probe) = tokio::join!(
        llama.probe(&empty_overrides),
        ollama.probe(&empty_overrides, &show_cache)
    );

    let llama_auth_required = llama_probe.auth_required;
    let engines = vec![
        engine_probe_to_check(llama_probe, llama_source),
        engine_probe_to_check(ollama_probe, ollama_source),
    ];

    let lan_interfaces = select_system_lan_interfaces(options.preferred_interface.as_deref())?;

    let peer_check = match options.peer {
        Some(addr) => Some(probe_peer_tcp(addr, options.lan_policy, options.probe_timeout).await?),
        None => None,
    };

    let mut recommendations = Vec::new();
    if llama_auth_required {
        recommendations.push(format!(
            "llama-server on 127.0.0.1:{llama_port} returned HTTP 401 (API key required). Enable \"Permitir enlace con SpeedIA Router\" / \"Allow SpeedIA Router bridge\" in SpeedIA Desktop."
        ));
    }
    let any_engine_online = engines
        .iter()
        .any(|e| matches!(e.state, NodeRuntimeState::Ready | NodeRuntimeState::Loading));
    if !any_engine_online && !llama_auth_required {
        recommendations.push(format!(
            "No local engine responded on 127.0.0.1:{llama_port} (llama-server) or 127.0.0.1:{ollama_port} (ollama serve). Start your local engine on loopback before serving requests."
        ));
    }

    if lan_interfaces.selected.is_empty() {
        recommendations.push(
            "No eligible physical private-LAN interface was detected. Connect to Ethernet/Wi-Fi on a private LAN (10.x, 172.16-31.x, or 192.168.x) or pass --interface explicitly."
                .to_owned(),
        );
    }

    if !options.mdns_enabled {
        recommendations.push(
            "mDNS discovery is disabled (--no-mdns). Use manual IP:PORT pairing and connection."
                .to_owned(),
        );
    }

    if let Some(peer) = &peer_check
        && !peer.reachable
        && let Some(hint) = &peer.firewall_hint
    {
        recommendations.push(hint.clone());
    }

    Ok(DoctorReport {
        network_version: NETWORK_VERSION.to_owned(),
        mdns_enabled: options.mdns_enabled,
        desktop_detected: desktop.detected,
        desktop_hw_profile_loaded: desktop.hw_profile.is_some(),
        desktop_engine_session_active: active_session.is_some(),
        desktop_engine_session_engine: active_session.map(|s| s.engine_kind),
        desktop_engine_session_port: active_session.map(|s| s.port),
        desktop_warnings: desktop.warnings,
        engines,
        lan_interfaces,
        peer_check,
        recommendations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn probe_peer_tcp_rejects_public_wan_and_loopback_under_strict_policy() {
        for disallowed in ["8.8.8.8:4668", "127.0.0.1:4668"] {
            let err = probe_peer_tcp(
                disallowed.parse().expect("addr"),
                LanPolicy::strict_private_lan(),
                Duration::from_millis(200),
            )
            .await
            .expect_err("strict policy must reject disallowed IP");
            assert!(matches!(err, NetError::DisallowedIp { .. }));
        }
    }
}
