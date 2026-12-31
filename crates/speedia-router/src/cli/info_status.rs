//! Handlers for `info`, `doctor`, `discover`, and `status`.

use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use speedia_router_core::{
    ActivityRecord, AgentLiveMetrics, AgentStore, DesktopReadOnlyPaths, InstanceLock,
    NetBenchStore, PeerStore, RouterPaths, load_router_config, now_unix_ms, read_bounded_utf8_file,
    read_runtime_state, write_pause_control,
};
use speedia_router_net::{
    CheckStatus, DoctorOptions, LanPolicy, MdnsConfig, REQUIRED_TLS_VERSION,
    TLS_CRYPTO_PROVIDER_NAME, browse_lan_nodes, run_doctor, try_query_local_api_port_alive,
    try_set_node_paused_via_local_api,
};
use speedia_router_protocol::{
    AgentStatus, DEFAULT_LAN_PORT, DEFAULT_OPENAI_API_PORT, DEFAULT_WEB_PANEL_PORT, EngineKind,
    MAX_NODE_IDENTITY_BYTES, NETWORK_VERSION, NetBenchSampleV1, NodeIdentityV1, NodeMode,
    NodeRuntimeState, PeerStatus, RoutingPreset, is_valid_node_id,
};

use super::{APP_VERSION, build_async_runtime, serve::shutdown_signal};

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
struct NodeBenchStatusMetrics {
    node_id: String,
    display_name: String,
    peer_status: PeerStatus,
    samples_stored: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_bench: Option<NetBenchSampleV1>,
}

#[derive(Debug, Serialize)]
struct StatusMetricsReport {
    hourly_net_bench_enabled: bool,
    net_bench_history_read_only: bool,
    nodes: Vec<NodeBenchStatusMetrics>,
    agents: Vec<AgentLiveMetrics>,
    recent_activity: Vec<ActivityRecord>,
}

#[derive(Debug, Serialize)]
struct StatusReport {
    app_version: &'static str,
    network_version: &'static str,
    mode: NodeMode,
    preset: RoutingPreset,
    daemon_running: bool,
    openai_api_addr: String,
    openai_api_listening: bool,
    web_panel_listening: bool,
    local_worker_paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    local_worker_state: Option<NodeRuntimeState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lan_listening_addr: Option<String>,
    in_flight: usize,
    require_agent_key: bool,
    peers_fail_closed: bool,
    paired_peers_total: usize,
    paired_peers_active: usize,
    agents_fail_closed: bool,
    agents_total: usize,
    agents_active: usize,
    warnings: Vec<String>,
    engines: Vec<speedia_router_net::EngineCheckReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metrics: Option<StatusMetricsReport>,
}

#[derive(Debug, Serialize)]
struct PauseResumeReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    node_id: Option<String>,
    paused: bool,
    state: NodeRuntimeState,
    applied_live: bool,
}

fn read_local_node_id(paths: &RouterPaths) -> Option<String> {
    let raw =
        read_bounded_utf8_file(&paths.node_identity_path(), MAX_NODE_IDENTITY_BYTES as u64).ok()?;
    let id = NodeIdentityV1::from_bounded_json(&raw).ok()?;
    Some(id.node_id)
}

pub(crate) fn run_pause_resume(
    paths: &RouterPaths,
    node: Option<String>,
    paused: bool,
    as_json: bool,
) -> Result<(), String> {
    if let Some(ref id) = node
        && !is_valid_node_id(id)
    {
        return Err(format!("invalid node_id '{id}'"));
    }

    let rt = build_async_runtime()?;
    let via_api = if paths.local_token_path().exists() {
        rt.block_on(try_set_node_paused_via_local_api(
            &paths.local_token_path(),
            node.as_deref(),
            paused,
        ))
        .map_err(|err| err.to_string())?
    } else {
        None
    };

    let local_node_id = read_local_node_id(paths);
    let report = if let Some((node_id, state)) = via_api {
        // Keep headless pause_control.json aligned when toggling the local node via API.
        if node.is_none() || local_node_id.as_deref() == Some(node_id.as_str()) {
            let _ = write_pause_control(&paths.pause_control_path(), paused, now_unix_ms());
        }
        PauseResumeReport {
            node_id: Some(node_id),
            paused,
            state,
            applied_live: true,
        }
    } else {
        if let Some(ref target) = node
            && local_node_id.as_deref() != Some(target.as_str())
        {
            return Err(format!(
                "cannot pause/resume remote node '{target}' without a running Coordinator local API"
            ));
        }

        let target_ts = now_unix_ms();
        write_pause_control(&paths.pause_control_path(), paused, target_ts)
            .map_err(|err| err.to_string())?;
        let daemon_running = InstanceLock::is_held(&paths.config_dir);
        let mut live_state = if paused {
            NodeRuntimeState::Paused
        } else {
            NodeRuntimeState::Ready
        };

        if daemon_running {
            let runtime_path = paths.runtime_state_path();
            rt.block_on(async {
                for _ in 0..20 {
                    if let Ok(Some(snap)) = read_runtime_state(&runtime_path)
                        && snap.local_worker_paused == paused
                    {
                        if let Some(st) = snap.local_worker_state {
                            live_state = st;
                        }
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
        }

        PauseResumeReport {
            node_id: local_node_id,
            paused,
            state: live_state,
            applied_live: daemon_running,
        }
    };

    if as_json {
        let out = serde_json::to_string_pretty(&report)
            .map_err(|err| format!("failed to serialize pause/resume report: {err}"))?;
        println!("{out}");
    } else {
        let action = if paused { "Paused" } else { "Resumed" };
        let label = report.node_id.as_deref().unwrap_or("local node");
        if report.applied_live {
            println!(
                "{action} {label} (state: {:?}, applied live).",
                report.state
            );
        } else {
            println!(
                "{action} {label} (no running daemon detected; preference saved for next start)."
            );
        }
    }
    Ok(())
}

pub(crate) fn run_info(paths: &RouterPaths, as_json: bool) -> Result<(), String> {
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

pub(crate) struct DoctorCliArgs {
    pub(crate) peer: Option<String>,
    pub(crate) llama_port: Option<u16>,
    pub(crate) ollama_port: Option<u16>,
    pub(crate) interface: Option<String>,
    pub(crate) no_mdns: bool,
    pub(crate) desktop_dir: Option<PathBuf>,
    pub(crate) json: bool,
}

pub(crate) fn run_doctor_cmd(paths: &RouterPaths, args: DoctorCliArgs) -> Result<(), String> {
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

    let desktop_dir_override = args.desktop_dir.or_else(|| {
        load_router_config(&paths.router_config_path())
            .ok()
            .and_then(|(cfg, _)| cfg.desktop_config_dir.as_deref().map(PathBuf::from))
    });

    let options = DoctorOptions {
        llama_server_port_override: args.llama_port,
        ollama_port_override: args.ollama_port,
        preferred_interface: args.interface,
        mdns_enabled: !args.no_mdns,
        read_desktop_metadata: true,
        desktop_config_dir_override: desktop_dir_override,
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
    println!(
        "Desktop bridge   : {}",
        if report.desktop_engine_session_active {
            let engine_label = match report.desktop_engine_session_engine {
                Some(EngineKind::LlamaCpp) => "llama_cpp",
                Some(EngineKind::Ollama) => "ollama",
                None => "unknown",
            };
            let port = report.desktop_engine_session_port.unwrap_or(0);
            format!("active (engine_session.json: {engine_label} on 127.0.0.1:{port})")
        } else {
            "inactive".to_owned()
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
        let auth_tag = if eng.auth_required {
            " [401 auth required]"
        } else {
            ""
        };
        println!(
            "  [{status:<4}] {kind:<12} 127.0.0.1:{:<5} ({}) — {} ({} model(s)){auth_tag}",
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

pub(crate) fn run_discover(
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

fn collect_status_report(
    paths: &RouterPaths,
    show_metrics: bool,
    rt: &tokio::runtime::Runtime,
) -> Result<StatusReport, String> {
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

    let lock_held = InstanceLock::is_held(&paths.config_dir);
    // Only trust runtime_state.json while the single-instance lock is actively held.
    let runtime_snap = if lock_held {
        read_runtime_state(&paths.runtime_state_path())
            .ok()
            .flatten()
    } else {
        None
    };

    let openai_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, cfg.openai_api_port));
    let (openai_api_listening, web_panel_listening, doctor_report) = rt.block_on(async {
        let listening = tokio::time::timeout(
            Duration::from_millis(300),
            tokio::net::TcpStream::connect(openai_addr),
        )
        .await
        .is_ok_and(|res| res.is_ok());

        let panel_from_runtime = match runtime_snap.as_ref().and_then(|s| s.web_panel_port) {
            Some(port) => {
                let panel_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                tokio::time::timeout(
                    Duration::from_millis(300),
                    tokio::net::TcpStream::connect(panel_addr),
                )
                .await
                .is_ok_and(|res| res.is_ok())
            }
            None => false,
        };
        let panel_listening = if panel_from_runtime {
            true
        } else if paths.local_token_path().exists() {
            try_query_local_api_port_alive(&paths.local_token_path())
                .await
                .is_some()
        } else {
            false
        };

        let report = run_doctor(DoctorOptions {
            llama_server_port_override: None,
            ollama_port_override: None,
            preferred_interface: cfg.preferred_lan_interface.clone(),
            mdns_enabled: cfg.mdns_enabled,
            read_desktop_metadata: cfg.local_engines.read_desktop_metadata,
            desktop_config_dir_override: cfg.desktop_config_dir.as_deref().map(PathBuf::from),
            peer: None,
            lan_policy: LanPolicy::strict_private_lan(),
            probe_timeout: Duration::from_secs(2),
        })
        .await;
        (listening, panel_listening, report)
    });

    let daemon_running = lock_held || openai_api_listening;
    let effective_mode = runtime_snap.as_ref().map_or(cfg.mode, |s| s.mode);
    let effective_openai_addr = runtime_snap
        .as_ref()
        .and_then(|s| s.openai_api_addr.clone())
        .unwrap_or_else(|| format!("http://{openai_addr}/v1"));
    let local_worker_paused = runtime_snap.as_ref().is_some_and(|s| s.local_worker_paused);
    let local_worker_state = runtime_snap.as_ref().and_then(|s| s.local_worker_state);
    let lan_listening_addr = runtime_snap.as_ref().and_then(|s| s.lan_addr.clone());
    let in_flight = runtime_snap.as_ref().map_or(0, |s| s.in_flight);

    let engines = doctor_report.map(|r| r.engines).unwrap_or_default();
    let metrics = if show_metrics {
        let (bench_store, bench_warn) =
            NetBenchStore::open(paths.net_bench_history_path()).map_err(|err| err.to_string())?;
        if let Some(w) = bench_warn {
            warnings.push(w);
        }
        let mut nodes_metrics: Vec<NodeBenchStatusMetrics> = peers_list
            .iter()
            .map(|p| {
                let samples = bench_store.samples_for_node(&p.node_id);
                NodeBenchStatusMetrics {
                    node_id: p.node_id.clone(),
                    display_name: p.display_name.clone(),
                    peer_status: p.status,
                    samples_stored: samples.len(),
                    latest_bench: samples.last().cloned(),
                }
            })
            .collect();
        nodes_metrics.sort_by(|a, b| a.node_id.cmp(&b.node_id));

        let mut agent_metrics: Vec<AgentLiveMetrics> = agents_list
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

        Some(StatusMetricsReport {
            hourly_net_bench_enabled: cfg.hourly_net_bench,
            net_bench_history_read_only: bench_store.is_read_only(),
            nodes: nodes_metrics,
            agents: agent_metrics,
            recent_activity: Vec::new(),
        })
    } else {
        None
    };

    Ok(StatusReport {
        app_version: APP_VERSION,
        network_version: NETWORK_VERSION,
        mode: effective_mode,
        preset: cfg.preset,
        daemon_running,
        openai_api_addr: effective_openai_addr,
        openai_api_listening,
        web_panel_listening,
        local_worker_paused,
        local_worker_state,
        lan_listening_addr,
        in_flight,
        require_agent_key: cfg.require_agent_key,
        peers_fail_closed,
        paired_peers_total,
        paired_peers_active,
        agents_fail_closed,
        agents_total,
        agents_active,
        warnings,
        engines,
        metrics,
    })
}

fn print_status_report(report: &StatusReport, as_json: bool) -> Result<(), String> {
    if as_json {
        let out = serde_json::to_string_pretty(report)
            .map_err(|err| format!("failed to serialize status report: {err}"))?;
        println!("{out}");
    } else {
        println!(
            "SpeedIA Router {} (network protocol {})",
            report.app_version, report.network_version
        );
        println!(
            "Daemon           : {}",
            if report.daemon_running {
                "running"
            } else {
                "stopped"
            }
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
            "Web Panel        : {}",
            if report.web_panel_listening {
                "listening (127.0.0.1)"
            } else {
                "disabled / stopped"
            }
        );
        if let Some(ref lan) = report.lan_listening_addr {
            println!("LAN mTLS         : {lan}");
        }
        if let Some(state) = report.local_worker_state {
            println!(
                "Local worker     : {:?} (paused: {}, in-flight: {})",
                state, report.local_worker_paused, report.in_flight
            );
        }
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
        if let Some(ref m) = report.metrics {
            println!(
                "\nMetrics (hourly bench: {}{}):",
                if m.hourly_net_bench_enabled {
                    "enabled"
                } else {
                    "disabled"
                },
                if m.net_bench_history_read_only {
                    ", history read-only (D18)"
                } else {
                    ""
                }
            );
            if m.nodes.is_empty() {
                println!("  Nodes: (none paired)");
            } else {
                for n in &m.nodes {
                    if let Some(ref b) = n.latest_bench {
                        println!(
                            "  Node {} ({}) — {:?} | p50={:.2}ms p95={:.2}ms jitter={:.2}ms bw={:.1}Mbps ({} sample(s))",
                            n.display_name,
                            n.node_id,
                            b.verdict,
                            b.rtt_p50_ms,
                            b.rtt_p95_ms,
                            b.jitter_ms,
                            b.bandwidth_mbps,
                            n.samples_stored
                        );
                    } else {
                        println!(
                            "  Node {} ({}) — no benchmark yet ({} sample(s))",
                            n.display_name, n.node_id, n.samples_stored
                        );
                    }
                }
            }
            if !m.agents.is_empty() {
                for a in &m.agents {
                    println!(
                        "  Agent {} ({}) — total={} err={}",
                        a.label, a.agent_id, a.requests_total, a.requests_err
                    );
                }
            }
        }
        for w in &report.warnings {
            println!("  [warn] {w}");
        }
    }
    let _ = std::io::stdout().flush();
    Ok(())
}

pub(crate) fn run_status(
    paths: &RouterPaths,
    show_metrics: bool,
    as_json: bool,
    watch: bool,
    interval_secs: u64,
    max_count: Option<u32>,
) -> Result<(), String> {
    let rt = build_async_runtime()?;
    if !watch {
        let report = collect_status_report(paths, show_metrics, &rt)?;
        return print_status_report(&report, as_json);
    }

    let sleep_dur = Duration::from_secs(interval_secs.clamp(1, 60));
    let mut emitted = 0_u32;
    loop {
        if !as_json && emitted > 0 {
            println!("\n---");
        }
        let report = collect_status_report(paths, show_metrics, &rt)?;
        print_status_report(&report, as_json)?;
        emitted = emitted.saturating_add(1);
        if max_count.is_some_and(|limit| emitted >= limit) {
            break;
        }
        let interrupted = rt.block_on(async {
            tokio::select! {
                _ = shutdown_signal() => true,
                _ = tokio::time::sleep(sleep_dur) => false,
            }
        });
        if interrupted {
            break;
        }
    }
    Ok(())
}
