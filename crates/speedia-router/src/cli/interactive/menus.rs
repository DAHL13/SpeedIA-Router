//! Shared interactive submenus: paired peers management, visual Doctor diagnostics, node settings,
//! system info, and live monitor for an already-running daemon.

use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use crossterm::cursor::MoveTo;
use crossterm::event::{KeyCode, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use speedia_router_core::{
    DesktopReadOnlyPaths, InstanceLock, PeerStore, RouterPaths, load_router_config, now_unix_ms,
    read_runtime_state, save_router_config,
};
use speedia_router_net::{
    CheckStatus, DoctorOptions, LanPolicy, LocalRevokeAttempt, REQUIRED_TLS_VERSION,
    TLS_CRYPTO_PROVIDER_NAME, revoke_peer_via_local_api_or_fallback, run_doctor,
    select_system_lan_interfaces,
};
use speedia_router_protocol::{
    DEFAULT_LAN_PORT, DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, DEFAULT_OPENAI_API_PORT,
    DEFAULT_WEB_PANEL_PORT, EngineKind, NETWORK_VERSION, NodeMode, NodeRuntimeState, PeerRole,
    PeerStatus, RoutingPreset,
};

use super::coordinator_flow::run_interactive_bench_net;
use super::i18n::Lang;
use super::theme::{CYAN_PRIMARY, STATUS_OK, Theme, Tone};
use super::widgets::{
    ConfirmOutcome, RawModeGuard, SelectOption, SelectOutcome, TextOutcome, clear_and_spin,
    clear_view, confirm_inline, poll_key_press, prompt_text_inline, select_inline,
    show_error_and_wait, wait_for_continue,
};
use super::worker_flow::{FlowExit, edit_engine_ports_inline};
use crate::cli::info_status::run_pause_resume;
use crate::cli::{APP_VERSION, build_async_runtime};

/// Lists paired peers and lets the user pause/resume, benchmark, or revoke individual nodes.
pub(crate) fn run_peers_menu(
    paths: &RouterPaths,
    allow_bench: bool,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    loop {
        clear_view();
        let store = PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?;
        let peers = store.list_peers().map_err(|err| err.to_string())?;

        if peers.is_empty() {
            print!(
                "{}",
                theme.render_panel(
                    lang.t("Equipos emparejados", "Paired Devices"),
                    &[theme.badge(
                        Tone::Muted,
                        lang.t(
                            "Aún no hay equipos emparejados en este PC.",
                            "No paired devices on this PC yet.",
                        ),
                    )],
                )
            );
            wait_for_continue(theme, lang, None);
            return Ok(FlowExit::ReturnToMenu);
        }

        let summary_lines: Vec<String> = peers
            .iter()
            .map(|p| {
                let tone = match p.status {
                    PeerStatus::Active => Tone::Ok,
                    PeerStatus::Paused => Tone::Warn,
                    PeerStatus::Revoked => Tone::Err,
                };
                let addr = p.last_lan_addr.as_deref().unwrap_or("-");
                let fp = &p.cert_sha256[..16.min(p.cert_sha256.len())];
                format!(
                    "{}  {} ({}) · {} · {addr} · sha256:{fp}…",
                    theme.badge(tone, lang.peer_status_label(p.status)),
                    theme.bright(&p.display_name),
                    theme.muted(&p.node_id),
                    lang.role_label(p.role)
                )
            })
            .collect();

        print!(
            "{}",
            theme.render_panel(
                lang.t("Equipos emparejados (mTLS)", "Paired Devices (mTLS)"),
                &summary_lines,
            )
        );

        let mut opts: Vec<SelectOption> = peers
            .iter()
            .map(|p| {
                SelectOption::with_detail(
                    format!("{} ({})", p.display_name, lang.role_label(p.role)),
                    format!(
                        "{} · {}",
                        lang.peer_status_label(p.status),
                        p.last_lan_addr.as_deref().unwrap_or("-")
                    ),
                )
            })
            .collect();
        opts.push(SelectOption::new(lang.t("Volver", "Back")));

        match select_inline(
            theme,
            lang,
            lang.t(
                "Selecciona un equipo para administrarlo:",
                "Select a device to manage:",
            ),
            &opts,
            0,
            false,
            true,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::Selected(idx) if idx < peers.len() => {
                let peer = &peers[idx];
                if let FlowExit::ExitApp =
                    manage_single_peer(paths, peer, allow_bench, theme, lang)?
                {
                    return Ok(FlowExit::ExitApp);
                }
            }
            SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
                return Ok(FlowExit::ReturnToMenu);
            }
            SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
        }
    }
}

fn manage_single_peer(
    paths: &RouterPaths,
    peer: &speedia_router_protocol::PairedPeerV1,
    allow_bench: bool,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let can_bench =
        allow_bench && peer.role == PeerRole::Worker && peer.status == PeerStatus::Active;
    let mut actions = Vec::new();
    let mut action_ids = Vec::new();

    if can_bench {
        actions.push(SelectOption::new(
            lang.t("Probar velocidad LAN (mTLS)", "Run encrypted LAN benchmark"),
        ));
        action_ids.push("bench");
    }
    if peer.status != PeerStatus::Revoked {
        actions.push(SelectOption::with_detail(
            lang.t("Revocar acceso inmediatamente", "Revoke access immediately"),
            lang.t(
                "Cierra sesiones activas y rechaza reconexiones de este equipo",
                "Disconnects active sessions and rejects future connections",
            ),
        ));
        action_ids.push("revoke");
    }
    actions.push(SelectOption::new(lang.t("Volver", "Back")));
    action_ids.push("back");

    let sel = match select_inline(
        theme,
        lang,
        &format!(
            "{} '{}' ({}):",
            lang.t("Acciones para", "Actions for"),
            peer.display_name,
            peer.node_id
        ),
        &actions,
        0,
        false,
        true,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::Selected(idx) => action_ids.get(idx).copied().unwrap_or("back"),
        SelectOutcome::Cancelled | SelectOutcome::ToggleLang => "back",
        SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    };

    match sel {
        "bench" => run_interactive_bench_net(paths, Some(&peer.node_id), theme, lang),
        "revoke" => {
            match confirm_inline(
                theme,
                lang,
                &format!(
                    "{} '{}' ({})?",
                    lang.t(
                        "¿Confirmas revocar el acceso mTLS de",
                        "Confirm revoking mTLS access for",
                    ),
                    peer.display_name,
                    peer.node_id
                ),
                false,
            )
            .map_err(|err| err.to_string())?
            {
                ConfirmOutcome::Yes => {
                    revoke_peer_interactive(paths, &peer.node_id, theme, lang)?;
                }
                ConfirmOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                _ => {}
            }
            Ok(FlowExit::ReturnToMenu)
        }
        _ => Ok(FlowExit::ReturnToMenu),
    }
}

fn revoke_peer_interactive(
    paths: &RouterPaths,
    node_id: &str,
    theme: Theme,
    lang: Lang,
) -> Result<(), String> {
    let attempt = if paths.local_token_path().exists() {
        let rt = build_async_runtime()?;
        rt.block_on(revoke_peer_via_local_api_or_fallback(
            &paths.local_token_path(),
            node_id,
        ))
        .map_err(|err| err.to_string())?
    } else {
        LocalRevokeAttempt::DaemonOffline
    };

    let msg = match attempt {
        LocalRevokeAttempt::RevokedByDaemon(p) => format!(
            "{} '{}' ({}).",
            lang.t(
                "Acceso revocado en vivo y sesión desconectada para",
                "Access revoked live and session closed for",
            ),
            p.display_name,
            p.node_id
        ),
        LocalRevokeAttempt::FallbackToDisk { .. } | LocalRevokeAttempt::DaemonOffline => {
            let store =
                PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?;
            let p = store
                .revoke_peer(node_id, now_unix_ms())
                .map_err(|err| err.to_string())?;
            format!(
                "{} '{}' ({}).",
                lang.t("Acceso revocado para", "Access revoked for"),
                p.display_name,
                p.node_id
            )
        }
    };
    println!("\n  {}", theme.badge(Tone::Ok, &msg));
    wait_for_continue(theme, lang, None);
    Ok(())
}

/// Visual bilingual Doctor report with optional TCP peer reachability test.
pub(crate) fn run_doctor_view(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let (cfg, _) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;
    let mut peer_target: Option<SocketAddr> = None;

    loop {
        let report = clear_and_spin(
            theme,
            lang.t(
                "Analizando motores locales, interfaces LAN y firewall...",
                "Checking local engines, LAN interfaces, and firewall...",
            ),
            || -> Result<speedia_router_net::DoctorReport, String> {
                let rt = build_async_runtime()?;
                rt.block_on(run_doctor(DoctorOptions {
                    llama_server_port_override: (cfg.local_engines.llama_server_port
                        != DEFAULT_LLAMA_SERVER_PORT)
                        .then_some(cfg.local_engines.llama_server_port),
                    ollama_port_override: (cfg.local_engines.ollama_port != DEFAULT_OLLAMA_PORT)
                        .then_some(cfg.local_engines.ollama_port),
                    preferred_interface: cfg.preferred_lan_interface.clone(),
                    mdns_enabled: cfg.mdns_enabled,
                    read_desktop_metadata: cfg.local_engines.read_desktop_metadata,
                    desktop_config_dir_override: cfg
                        .desktop_config_dir
                        .as_deref()
                        .map(PathBuf::from),
                    peer: peer_target,
                    lan_policy: LanPolicy::strict_private_lan(),
                    probe_timeout: Duration::from_secs(2),
                }))
                .map_err(|err| err.to_string())
            },
        )?;

        clear_view();
        let mut lines = vec![
            format!(
                "{}: {} · mDNS: {}",
                theme.muted(lang.t("Protocolo", "Protocol")),
                report.network_version,
                if report.mdns_enabled {
                    lang.t("activo", "enabled")
                } else {
                    lang.t("desactivado", "disabled")
                }
            ),
            format!(
                "SpeedIA-Desktop: {}",
                if report.desktop_detected {
                    if report.desktop_engine_session_active {
                        lang.t(
                            "detectado (puente activo de solo lectura)",
                            "detected (active read-only bridge)",
                        )
                    } else {
                        lang.t("detectado (solo lectura)", "detected (read-only)")
                    }
                } else {
                    lang.t("no detectado", "not detected")
                }
            ),
            String::new(),
            theme.bright(lang.t(
                "Motores locales (estrictamente 127.0.0.1):",
                "Local loopback engines (strictly 127.0.0.1):",
            )),
        ];

        for eng in &report.engines {
            let name = match eng.engine {
                EngineKind::LlamaCpp => "llama-server",
                EngineKind::Ollama => "ollama serve",
            };
            let tone = match eng.status {
                CheckStatus::Ok => Tone::Ok,
                CheckStatus::Warning => Tone::Warn,
                CheckStatus::Error => Tone::Err,
                CheckStatus::Skipped => Tone::Muted,
            };
            let auth_tag = if eng.auth_required {
                lang.t(" [401 requiere token]", " [401 auth required]")
            } else {
                ""
            };
            lines.push(format!(
                "  {}",
                theme.badge(
                    tone,
                    &format!(
                        "{name:<12} 127.0.0.1:{:<5} ({}) — {} ({} {}){auth_tag}",
                        eng.port,
                        eng.port_source,
                        lang.runtime_state_label(eng.state),
                        eng.models_count,
                        lang.t("modelos", "models")
                    )
                )
            ));
        }

        lines.push(String::new());
        lines.push(theme.bright(lang.t("Interfaces LAN físicas:", "Physical LAN interfaces:")));
        if report.lan_interfaces.selected.is_empty() {
            lines.push(format!(
                "  {}",
                theme.badge(
                    Tone::Err,
                    lang.t("Ninguna interfaz elegible", "No eligible interface found")
                )
            ));
        } else {
            for iface in &report.lan_interfaces.selected {
                let mut tags = Vec::new();
                if iface.is_default_route {
                    tags.push(lang.t("ruta por defecto", "default route"));
                }
                if iface.is_preferred {
                    tags.push(lang.t("preferida", "preferred"));
                }
                let tag_str = if tags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", tags.join(", "))
                };
                lines.push(format!(
                    "  {}",
                    theme.badge(Tone::Ok, &format!("{} — {}{tag_str}", iface.name, iface.ip))
                ));
            }
        }
        let excluded_count = report.lan_interfaces.excluded.len();
        if excluded_count > 0 {
            lines.push(format!(
                "  {}",
                theme.muted(&format!(
                    "({excluded_count} {})",
                    lang.t(
                        "adaptadores virtuales/loopback filtrados automáticamente",
                        "virtual/loopback adapters filtered automatically"
                    )
                ))
            ));
        }

        if let Some(ref peer) = report.peer_check {
            lines.push(String::new());
            lines.push(
                theme.bright(lang.t("Alcance TCP a par LAN:", "TCP reachability to LAN peer:")),
            );
            lines.push(format!(
                "  {}",
                theme.badge(
                    if peer.reachable { Tone::Ok } else { Tone::Err },
                    &format!("{} — {}", peer.target, peer.detail)
                )
            ));
            if let Some(ref hint) = peer.firewall_hint {
                lines.push(format!("  {}", theme.muted(hint)));
            }
        }

        if !report.recommendations.is_empty() {
            lines.push(String::new());
            lines.push(theme.bright(lang.t("Recomendaciones:", "Recommendations:")));
            for rec in &report.recommendations {
                lines.push(format!("  - {rec}"));
            }
        }

        print!(
            "{}",
            theme.render_panel(
                lang.t(
                    "Diagnóstico SpeedIA Router (Doctor)",
                    "SpeedIA Router Diagnostics (Doctor)"
                ),
                &lines,
            )
        );

        let opts = vec![
            SelectOption::new(lang.t("Volver a comprobar", "Re-run checks")),
            SelectOption::with_detail(
                lang.t(
                    "Probar conexión TCP a otro PC (IP:puerto)",
                    "Test TCP reachability to a PC (IP:port)",
                ),
                lang.t(
                    "Verifica firewall y puerto LAN",
                    "Verifies firewall and LAN port",
                ),
            ),
            SelectOption::new(lang.t("Volver al menú", "Back to menu")),
        ];
        match select_inline(
            theme,
            lang,
            lang.t("Opciones de diagnóstico:", "Diagnostic options:"),
            &opts,
            2,
            false,
            true,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::Selected(0) => continue,
            SelectOutcome::Selected(1) => {
                match prompt_text_inline(
                    theme,
                    lang,
                    lang.t(
                        "Introduce IP:puerto privado a probar:",
                        "Enter private IP:port to probe:",
                    ),
                    None,
                    Some("192.168.1.42:4668"),
                )
                .map_err(|err| err.to_string())?
                {
                    TextOutcome::Submitted(raw) => match raw.parse::<SocketAddr>() {
                        Ok(addr) => {
                            let policy = LanPolicy::strict_private_lan();
                            if let Err(err) = policy.validate_connect_addr(addr) {
                                show_error_and_wait(theme, lang, &err.to_string());
                            } else {
                                peer_target = Some(addr);
                            }
                        }
                        Err(_) => {
                            show_error_and_wait(
                                theme,
                                lang,
                                lang.t("Dirección IP:puerto inválida.", "Invalid IP:port address."),
                            );
                        }
                    },
                    TextOutcome::Cancelled => {}
                    TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                }
            }
            SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
                return Ok(FlowExit::ReturnToMenu);
            }
            SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
        }
    }
}

/// Interactive node configuration editor backed by atomic D18-safe `router_config.json`.
pub(crate) fn run_settings_menu(
    paths: &RouterPaths,
    theme: Theme,
    lang: &mut Lang,
) -> Result<FlowExit, String> {
    loop {
        clear_view();
        let (mut cfg, cfg_warn) =
            load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;

        if let Some(ref w) = cfg_warn {
            println!("  {}\n", theme.badge(Tone::Warn, w));
        }

        let iface_display = cfg
            .preferred_lan_interface
            .clone()
            .unwrap_or_else(|| lang.t("Automática", "Automatic").to_owned());

        let opts = vec![
            SelectOption::with_detail(
                lang.t("Rol de este PC", "Node role"),
                lang.mode_label(cfg.mode),
            ),
            SelectOption::with_detail(
                lang.t("Puertos de motores locales", "Local engine ports"),
                format!(
                    "llama-server :{} · Ollama :{}",
                    cfg.local_engines.llama_server_port, cfg.local_engines.ollama_port
                ),
            ),
            SelectOption::with_detail(
                lang.t("Interfaz LAN preferida", "Preferred LAN interface"),
                iface_display,
            ),
            SelectOption::with_detail(
                lang.t("Puerto LAN mTLS", "LAN mTLS port"),
                format!(":{}", cfg.lan_port),
            ),
            SelectOption::with_detail(
                lang.t("Descubrimiento mDNS", "mDNS discovery"),
                if cfg.mdns_enabled {
                    lang.t("Activado", "Enabled")
                } else {
                    lang.t("Desactivado (solo IP manual)", "Disabled (manual IP only)")
                },
            ),
            SelectOption::with_detail(
                lang.t("Preset de enrutamiento", "Routing preset"),
                lang.preset_label(cfg.preset),
            ),
            SelectOption::with_detail(
                lang.t(
                    "Exigir clave de agente (spdr-*)",
                    "Require agent key (spdr-*)",
                ),
                if cfg.require_agent_key {
                    lang.t("Sí (Recomendado)", "Yes (Recommended)")
                } else {
                    lang.t("No (pruebas rápidas locales)", "No (local quick test)")
                },
            ),
            SelectOption::with_detail(
                lang.t("Idioma del CLI", "CLI language"),
                match *lang {
                    Lang::Es => "Español (ES)",
                    Lang::En => "English (EN)",
                },
            ),
            SelectOption::new(lang.t("Volver al menú", "Back to menu")),
        ];

        match select_inline(
            theme,
            *lang,
            lang.t("Configuración de este nodo:", "Node settings:"),
            &opts,
            0,
            true,
            true,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::ToggleLang => {
                *lang = lang.toggle();
                continue;
            }
            SelectOutcome::Selected(0) => {
                let role_opts = vec![
                    SelectOption::new(lang.mode_label(NodeMode::Worker)),
                    SelectOption::new(lang.mode_label(NodeMode::Both)),
                    SelectOption::new(lang.mode_label(NodeMode::Coordinator)),
                ];
                let init = match cfg.mode {
                    NodeMode::Worker => 0,
                    NodeMode::Both => 1,
                    NodeMode::Coordinator => 2,
                };
                match select_inline(
                    theme,
                    *lang,
                    lang.t("Selecciona el rol:", "Select node role:"),
                    &role_opts,
                    init,
                    false,
                    true,
                )
                .map_err(|err| err.to_string())?
                {
                    SelectOutcome::Selected(0) => cfg.mode = NodeMode::Worker,
                    SelectOutcome::Selected(1) => cfg.mode = NodeMode::Both,
                    SelectOutcome::Selected(2) => cfg.mode = NodeMode::Coordinator,
                    SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                    _ => continue,
                }
                if let Err(err) = save_router_config(&paths.router_config_path(), &cfg) {
                    show_error_and_wait(theme, *lang, &err.to_string());
                }
            }
            SelectOutcome::Selected(1) => {
                if let FlowExit::ExitApp = edit_engine_ports_inline(paths, &mut cfg, theme, *lang)?
                {
                    return Ok(FlowExit::ExitApp);
                }
            }
            SelectOutcome::Selected(2) => {
                let selection = select_system_lan_interfaces(None).map_err(|e| e.to_string())?;
                let mut if_opts = vec![SelectOption::new(lang.t(
                    "Automática (filtrar adaptadores virtuales)",
                    "Automatic (filter virtual adapters)",
                ))];
                for iface in &selection.selected {
                    if_opts.push(SelectOption::with_detail(
                        format!("{} ({})", iface.name, iface.ip),
                        if iface.is_default_route {
                            lang.t("Ruta por defecto", "Default route")
                        } else {
                            lang.t("LAN física", "Physical LAN")
                        },
                    ));
                }
                match select_inline(
                    theme,
                    *lang,
                    lang.t(
                        "Interfaz LAN física preferida:",
                        "Preferred physical LAN interface:",
                    ),
                    &if_opts,
                    0,
                    false,
                    true,
                )
                .map_err(|err| err.to_string())?
                {
                    SelectOutcome::Selected(0) => cfg.preferred_lan_interface = None,
                    SelectOutcome::Selected(idx) if idx <= selection.selected.len() => {
                        cfg.preferred_lan_interface =
                            Some(selection.selected[idx - 1].name.clone());
                    }
                    SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                    _ => continue,
                }
                if let Err(err) = save_router_config(&paths.router_config_path(), &cfg) {
                    show_error_and_wait(theme, *lang, &err.to_string());
                }
            }
            SelectOutcome::Selected(3) => {
                let def = cfg.lan_port.to_string();
                match prompt_text_inline(
                    theme,
                    *lang,
                    lang.t(
                        "Puerto LAN mTLS (por defecto 4668):",
                        "LAN mTLS port (default 4668):",
                    ),
                    Some(&def),
                    None,
                )
                .map_err(|err| err.to_string())?
                {
                    TextOutcome::Submitted(raw) => match raw.parse::<u16>() {
                        Ok(port) if port > 0 => {
                            cfg.lan_port = port;
                            if let Err(err) = save_router_config(&paths.router_config_path(), &cfg)
                            {
                                show_error_and_wait(theme, *lang, &err.to_string());
                            }
                        }
                        _ => show_error_and_wait(
                            theme,
                            *lang,
                            lang.t("Puerto inválido (1-65535).", "Invalid port (1-65535)."),
                        ),
                    },
                    TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                    TextOutcome::Cancelled => {}
                }
            }
            SelectOutcome::Selected(4) => {
                cfg.mdns_enabled = !cfg.mdns_enabled;
                if let Err(err) = save_router_config(&paths.router_config_path(), &cfg) {
                    show_error_and_wait(theme, *lang, &err.to_string());
                }
            }
            SelectOutcome::Selected(5) => {
                let p_opts = vec![
                    SelectOption::new(lang.preset_label(RoutingPreset::Balanced)),
                    SelectOption::new(lang.preset_label(RoutingPreset::Fastest)),
                    SelectOption::new(lang.preset_label(RoutingPreset::PreferredNode)),
                ];
                let init = match cfg.preset {
                    RoutingPreset::Balanced => 0,
                    RoutingPreset::Fastest => 1,
                    RoutingPreset::PreferredNode => 2,
                };
                match select_inline(
                    theme,
                    *lang,
                    lang.t("Preset de enrutamiento:", "Routing preset:"),
                    &p_opts,
                    init,
                    false,
                    true,
                )
                .map_err(|err| err.to_string())?
                {
                    SelectOutcome::Selected(0) => cfg.preset = RoutingPreset::Balanced,
                    SelectOutcome::Selected(1) => cfg.preset = RoutingPreset::Fastest,
                    SelectOutcome::Selected(2) => cfg.preset = RoutingPreset::PreferredNode,
                    SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                    _ => continue,
                }
                if let Err(err) = save_router_config(&paths.router_config_path(), &cfg) {
                    show_error_and_wait(theme, *lang, &err.to_string());
                }
            }
            SelectOutcome::Selected(6) => {
                cfg.require_agent_key = !cfg.require_agent_key;
                if let Err(err) = save_router_config(&paths.router_config_path(), &cfg) {
                    show_error_and_wait(theme, *lang, &err.to_string());
                }
            }
            SelectOutcome::Selected(7) => {
                *lang = lang.toggle();
            }
            SelectOutcome::Selected(_) | SelectOutcome::Cancelled => {
                return Ok(FlowExit::ReturnToMenu);
            }
            SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
        }
    }
}

/// Visual system info panel (`info`).
pub(crate) fn run_info_view(paths: &RouterPaths, theme: Theme, lang: Lang) {
    clear_view();
    let desktop = DesktopReadOnlyPaths::detect().is_some();
    let lines = vec![
        format!("SpeedIA Router {}", theme.bright(APP_VERSION)),
        format!(
            "{}: {}",
            theme.muted(lang.t("Protocolo de red", "Network protocol")),
            NETWORK_VERSION
        ),
        format!("LAN TLS: {REQUIRED_TLS_VERSION} ({TLS_CRYPTO_PROVIDER_NAME})"),
        format!(
            "{}: OpenAI 127.0.0.1:{DEFAULT_OPENAI_API_PORT} · LAN :{DEFAULT_LAN_PORT} · Panel 127.0.0.1:{DEFAULT_WEB_PANEL_PORT}",
            theme.muted(lang.t("Puertos por defecto", "Default ports"))
        ),
        format!(
            "{}: {}",
            theme.muted(lang.t("Modo almacenamiento", "Storage mode")),
            if paths.portable {
                lang.t("portable (portable.flag)", "portable (portable.flag)")
            } else {
                lang.t("estándar", "standard")
            }
        ),
        format!("Config: {}", paths.config_dir.display()),
        format!("Cache : {}", paths.cache_dir.display()),
        format!("Logs  : {}", paths.logs_dir.display()),
        format!(
            "SpeedIA-Desktop: {}",
            if desktop {
                theme.badge(
                    Tone::Ok,
                    lang.t("detectado (solo lectura)", "detected (read-only)"),
                )
            } else {
                theme.badge(Tone::Muted, lang.t("no detectado", "not detected"))
            }
        ),
    ];
    print!(
        "{}",
        theme.render_panel(
            lang.t("Información del sistema", "System Information"),
            &lines,
        )
    );
    wait_for_continue(theme, lang, None);
}

/// Live refreshing monitor for a daemon running in another terminal or background service (View C).
pub(crate) fn run_running_daemon_monitor(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let _raw_guard = RawModeGuard::enter(true, false).map_err(|err| err.to_string())?;
    let mut stdout = io::stdout();
    let mut last_tick = std::time::Instant::now()
        .checked_sub(Duration::from_secs(5))
        .unwrap_or_else(std::time::Instant::now);

    loop {
        if last_tick.elapsed() >= Duration::from_secs(1) {
            last_tick = std::time::Instant::now();
            let lock_held = InstanceLock::is_held(&paths.config_dir);
            let snap = if lock_held {
                read_runtime_state(&paths.runtime_state_path())
                    .ok()
                    .flatten()
            } else {
                None
            };

            let mut lines = Vec::new();
            if let Some(s) = snap {
                let state = s.local_worker_state.unwrap_or(NodeRuntimeState::Ready);
                let tone = if s.local_worker_paused {
                    Tone::Warn
                } else if state == NodeRuntimeState::Ready {
                    Tone::Ok
                } else {
                    Tone::Muted
                };
                lines.push(theme.badge(
                    tone,
                    &format!(
                        "PID {} · {} · {}",
                        s.pid,
                        lang.mode_label(s.mode),
                        lang.runtime_state_label(state)
                    ),
                ));
                lines.push(format!(
                    "{}: {} ({})",
                    theme.muted(lang.t("Nodo", "Node")),
                    theme.bright(&s.display_name),
                    theme.muted(&s.node_id)
                ));
                if let Some(ref lan) = s.lan_addr {
                    lines.push(format!("{}: {lan}", theme.muted("LAN mTLS")));
                }
                if let Some(ref api) = s.openai_api_addr {
                    lines.push(format!("{}: {api}", theme.muted("OpenAI API")));
                }
                lines.push(format!(
                    "{}: {} · {}: {}",
                    theme.muted(lang.t("Modelos listos", "Models ready")),
                    s.models_ready,
                    theme.muted(lang.t("En vuelo", "In-flight")),
                    s.in_flight
                ));
            } else {
                lines.push(theme.badge(
                    Tone::Warn,
                    lang.t(
                        "El demonio dejó de ejecutarse.",
                        "The background daemon is no longer running.",
                    ),
                ));
            }

            let rendered = theme.render_panel(
                lang.t(
                    "Monitor en vivo (demonio externo)",
                    "Live Monitor (External Daemon)",
                ),
                &lines,
            );
            let footer = format!(
                "  {} {}   {} {}",
                theme.paint("[P]", CYAN_PRIMARY, true),
                lang.t("Pausar / Reanudar local", "Pause / Resume local"),
                theme.paint("[Q]", STATUS_OK, true),
                lang.t("Volver al menú", "Back to menu")
            );
            let _ = queue!(stdout, MoveTo(0, 0), Clear(ClearType::All));
            for line in rendered.lines() {
                let _ = write!(stdout, "{line}\r\n");
            }
            let _ = write!(stdout, "\r\n{footer}\r\n");
            let _ = stdout.flush();
        }

        if let Ok(Some(key)) = poll_key_press(Duration::from_millis(100)) {
            if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                return Ok(FlowExit::ExitApp);
            }
            match key.code {
                KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                    return Ok(FlowExit::ReturnToMenu);
                }
                KeyCode::Char('p') | KeyCode::Char('P') => {
                    let currently_paused = read_runtime_state(&paths.runtime_state_path())
                        .ok()
                        .flatten()
                        .is_some_and(|s| s.local_worker_paused);
                    let _ = run_pause_resume(paths, None, !currently_paused, false);
                    last_tick = std::time::Instant::now()
                        .checked_sub(Duration::from_secs(5))
                        .unwrap_or_else(std::time::Instant::now);
                }
                _ => {}
            }
        }
    }
}
