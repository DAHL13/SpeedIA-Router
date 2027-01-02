//! Interactive Coordinator / Both workflows: onboarding, pairing join (mDNS / 1-line token /
//! manual IP:PORT), encrypted LAN benchmark (`bench-net`), API agent key management, and live
//! Coordinator console.

use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossterm::cursor::MoveTo;
use crossterm::event::{KeyCode, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use speedia_router_core::{
    AgentStore, InstanceLock, NetBenchStore, PeerStore, RouterPaths, load_router_config,
    now_unix_ms, open_loopback_panel_in_browser, read_pause_control, save_router_config,
    write_pause_control,
};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, DEFAULT_HOURLY_BENCH_INTERVAL, LanPolicy, LocalApiConfig,
    LocalApiServer, MdnsAnnouncer, MdnsConfig, MtlsConfig, MtlsServer, NetBenchConfig,
    NodeIdentity, OpenAiApiServer, OpenAiServerConfig, PairingConfig, SystemClock, WorkerAgent,
    WorkerConfig, browse_lan_nodes, is_private_lan_ip, pair_join_cli_token, pair_join_manual,
    run_net_bench_to_addr,
};
use speedia_router_protocol::{
    AgentStatus, DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, NetVerdict, NodeMode,
    NodeRuntimeState, PeerRole, PeerStatus, RoutingPreset, is_valid_slug, validate_display_name,
};

use super::i18n::Lang;
use super::theme::{CYAN_PRIMARY, STATUS_OK, STATUS_WARN, Theme, Tone};
use super::widgets::{
    ConfirmOutcome, RawModeGuard, SelectOption, SelectOutcome, SpinnerGuard, TextOutcome,
    clear_view, confirm_inline, poll_key_press, prompt_secret_inline, prompt_text_inline,
    select_inline, show_error_and_wait, truncate_chars, wait_for_continue, with_spinner,
};
use super::worker_flow::{FlowExit, confirm_sas_interactive_tui};
use crate::cli::serve::{
    RuntimeStateGuard, build_runtime_snapshot, remove_stale_local_token_if_regular,
    shutdown_signal, spawn_runtime_control_sync_task, write_runtime_snapshot_logged,
};
use crate::cli::{
    APP_VERSION, build_async_runtime, build_multi_thread_runtime, default_node_display_name,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoordHotkey {
    OpenPanel,
    ToggleLocalPause,
    Quit,
}

/// Guided onboarding for headless Coordinator or Both mode.
pub(crate) fn run_coordinator_onboarding(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let (mut cfg, _) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;

    clear_view();
    let mode_opts = vec![
        SelectOption::with_detail(
            lang.t(
                "Ambos (Coordinador + Worker local)",
                "Both (Coordinator + local Worker)",
            ),
            lang.t(
                "Usa modelos locales de este PC y también PCs de la LAN",
                "Uses this PC's local models plus paired LAN PCs",
            ),
        ),
        SelectOption::with_detail(
            lang.t("Solo Coordinador", "Coordinator only"),
            lang.t(
                "Solo enruta hacia Workers remotos (portátil sin GPU)",
                "Routes strictly to remote Workers (thin laptop)",
            ),
        ),
        SelectOption::new(lang.t("Volver", "Back")),
    ];

    cfg.mode = match select_inline(
        theme,
        lang,
        lang.t(
            "Paso 1/4 · Modo de operación de este PC:",
            "Step 1/4 · Operating mode for this PC:",
        ),
        &mode_opts,
        0,
        false,
        true,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::Selected(0) => NodeMode::Both,
        SelectOutcome::Selected(1) => NodeMode::Coordinator,
        SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
            return Ok(FlowExit::ReturnToMenu);
        }
        SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    };

    // Step 2: Routing preset
    clear_view();
    let preset_opts = vec![
        SelectOption::with_detail(
            lang.preset_label(RoutingPreset::Balanced),
            lang.t(
                "Ligero -> nodo ágil, complejo/tools -> nodo capaz (Recomendado)",
                "Light -> agile node, heavy/tools -> capable node (Recommended)",
            ),
        ),
        SelectOption::with_detail(
            lang.preset_label(RoutingPreset::Fastest),
            lang.t(
                "Prioriza menor RTT y mayor velocidad tok/s",
                "Prioritizes lowest RTT and fastest tok/s",
            ),
        ),
        SelectOption::with_detail(
            lang.preset_label(RoutingPreset::PreferredNode),
            lang.t(
                "Envía primero al PC preferido con respaldo automático",
                "Prefers one pinned PC with automatic failover",
            ),
        ),
    ];
    cfg.preset = match select_inline(
        theme,
        lang,
        lang.t(
            "Paso 2/4 · Preset de enrutamiento:",
            "Step 2/4 · Routing preset:",
        ),
        &preset_opts,
        0,
        false,
        true,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::Selected(0) => RoutingPreset::Balanced,
        SelectOutcome::Selected(1) => RoutingPreset::Fastest,
        SelectOutcome::Selected(2) => RoutingPreset::PreferredNode,
        SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
            return Ok(FlowExit::ReturnToMenu);
        }
        SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    };

    // Optional node name on first boot
    if !paths.node_identity_path().exists() {
        clear_view();
        let suggested = default_node_display_name("SpeedIA-Main");
        loop {
            match prompt_text_inline(
                theme,
                lang,
                lang.t("Nombre visible de este PC:", "Display name for this PC:"),
                Some(&suggested),
                None,
            )
            .map_err(|err| err.to_string())?
            {
                TextOutcome::Submitted(val) => {
                    if let Err(err) = validate_display_name("display_name", &val) {
                        println!("\n  {}\n", theme.badge(Tone::Err, &err.to_string()));
                        continue;
                    }
                    let _ =
                        NodeIdentity::load_or_create(paths, &val).map_err(|err| err.to_string())?;
                    break;
                }
                TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
                TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
            }
        }
    }

    if let Err(err) = save_router_config(&paths.router_config_path(), &cfg) {
        println!(
            "\n  {}",
            theme.badge(Tone::Warn, &format!("router_config.json: {err}"))
        );
    }

    // Step 3: Optionally pair a Worker PC now
    clear_view();
    match confirm_inline(
        theme,
        lang,
        lang.t(
            "Paso 3/4 · ¿Quieres emparejar un PC Worker ahora?",
            "Step 3/4 · Would you like to pair a Worker PC now?",
        ),
        true,
    )
    .map_err(|err| err.to_string())?
    {
        ConfirmOutcome::Yes => {
            if let FlowExit::ExitApp = run_interactive_pair_join(paths, theme, lang)? {
                return Ok(FlowExit::ExitApp);
            }
        }
        ConfirmOutcome::No | ConfirmOutcome::Cancelled => {}
        ConfirmOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    }

    // Step 4: Offer to start now (with or without Web Panel)
    clear_view();
    let start_opts = vec![
        SelectOption::with_detail(
            lang.t(
                "Iniciar ahora y abrir Panel Web en navegador",
                "Start now and open Web Panel in browser",
            ),
            format!("http://127.0.0.1:{}/v1", cfg.openai_api_port),
        ),
        SelectOption::with_detail(
            lang.t(
                "Iniciar ahora en consola (sin navegador)",
                "Start now in console (headless)",
            ),
            lang.t(
                "API local 127.0.0.1 + consola interactiva",
                "Local 127.0.0.1 API + interactive console",
            ),
        ),
        SelectOption::new(lang.t("Volver al menú principal", "Back to main menu")),
    ];
    match select_inline(
        theme,
        lang,
        lang.t(
            "Paso 4/4 · ¿Cómo deseas arrancar el Coordinador?",
            "Step 4/4 · How would you like to start the Coordinator?",
        ),
        &start_opts,
        0,
        false,
        true,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::Selected(0) => run_live_coordinator_console(paths, theme, lang, true, false),
        SelectOutcome::Selected(1) => run_live_coordinator_console(paths, theme, lang, false, true),
        SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
            Ok(FlowExit::ReturnToMenu)
        }
        SelectOutcome::Interrupt => Ok(FlowExit::ExitApp),
    }
}

/// Interactive `pair join` wizard supporting mDNS discovery, 1-line CLI token, or manual `IP:PORT`.
pub(crate) fn run_interactive_pair_join(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    clear_view();
    let (cfg, _) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;

    let opts = vec![
        SelectOption::with_detail(
            lang.t("Buscar PCs en la LAN (mDNS)", "Scan private LAN (mDNS)"),
            lang.t(
                "Detecta Workers esperando emparejamiento y pide código + SAS",
                "Finds Workers open for pairing and verifies code + SAS",
            ),
        ),
        SelectOption::with_detail(
            lang.t(
                "Pegar token de 1 línea (spdr-pair-v1:...)",
                "Paste 1-line CLI token (spdr-pair-v1:...)",
            ),
            lang.t(
                "Emparejamiento en 1 paso con huella fijada (ideal para SSH)",
                "Single-step pinned pairing (ideal for SSH)",
            ),
        ),
        SelectOption::with_detail(
            lang.t("Escribir IP:puerto manualmente", "Enter IP:port manually"),
            lang.t(
                "Usa código XXXX-XXXX + confirmación SAS",
                "Uses XXXX-XXXX code + SAS check",
            ),
        ),
        SelectOption::new(lang.t("Volver", "Back")),
    ];

    let method = match select_inline(
        theme,
        lang,
        lang.t(
            "¿Cómo quieres conectarte al otro PC?",
            "How would you like to connect to the other PC?",
        ),
        &opts,
        0,
        false,
        true,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::Selected(idx) if idx <= 2 => idx,
        SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
            return Ok(FlowExit::ReturnToMenu);
        }
        SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    };

    let display_name = default_node_display_name("SpeedIA Coordinator");
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);
    let policy = LanPolicy::strict_private_lan();
    let pairing_cfg = PairingConfig {
        lan_policy: policy,
        ..PairingConfig::default()
    };
    let clock = Arc::new(SystemClock);
    let rt = build_async_runtime()?;

    if method == 1 {
        // Flow B: 1-line CLI token
        let token = match prompt_secret_inline(
            theme,
            lang,
            lang.t(
                "Pega el token CLI de 1 línea del Worker:",
                "Paste the Worker's 1-line CLI token:",
            ),
            Some("spdr-pair-v1:..."),
        )
        .map_err(|err| err.to_string())?
        {
            Ok(tok) => tok,
            Err(TextOutcome::Interrupt) => return Ok(FlowExit::ExitApp),
            Err(_) => return Ok(FlowExit::ReturnToMenu),
        };
        if token.trim().is_empty() {
            return Ok(FlowExit::ReturnToMenu);
        }
        println!();
        let join_res = with_spinner(
            theme,
            lang.t(
                "Verificando huella y emparejando por TLS 1.3...",
                "Verifying fingerprint and pairing over TLS 1.3...",
            ),
            || {
                rt.block_on(pair_join_cli_token(
                    &token,
                    identity,
                    peers,
                    PeerRole::Coordinator,
                    clock,
                    pairing_cfg,
                ))
            },
        );
        match join_res {
            Ok(outcome) => {
                println!(
                    "\n  {}",
                    theme.badge(
                        Tone::Ok,
                        &format!(
                            "{} '{}' (node_id: {})",
                            lang.t("Emparejado por token con", "Paired via token with"),
                            outcome.peer.display_name,
                            outcome.peer.node_id
                        )
                    )
                );
                wait_for_continue(theme, lang, None);
            }
            Err(err) => show_error_and_wait(theme, lang, &err.to_string()),
        }
        return Ok(FlowExit::ReturnToMenu);
    }

    let target_addr: SocketAddr = if method == 0 {
        // Scan LAN with mDNS
        println!();
        let mdns_cfg = MdnsConfig {
            enabled: true,
            preferred_interface: cfg.preferred_lan_interface.clone(),
            lan_policy: policy,
        };
        let nodes = with_spinner(
            theme,
            lang.t(
                "Buscando nodos en la LAN privada (2 s)...",
                "Scanning private LAN (2 s)...",
            ),
            || rt.block_on(browse_lan_nodes(&mdns_cfg, Duration::from_secs(2))),
        )
        .map_err(|err| err.to_string())?;

        let candidates: Vec<(String, SocketAddr)> = nodes
            .into_iter()
            .filter_map(|n| {
                let first = *n.addrs.first()?;
                Some((format!("{} ({first})", n.display_name), first))
            })
            .collect();

        if candidates.is_empty() {
            show_error_and_wait(
                theme,
                lang,
                lang.t(
                    "No se detectaron nodos por mDNS. Asegúrate de abrir la ventana de emparejamiento en el PC 2 o usa IP:puerto / token.",
                    "No nodes found via mDNS. Make sure the pairing window is open on PC 2, or use IP:port / token.",
                ),
            );
            return Ok(FlowExit::ReturnToMenu);
        }

        let mut opts: Vec<SelectOption> = candidates
            .iter()
            .map(|(lbl, _)| {
                SelectOption::with_detail(
                    lbl.clone(),
                    lang.t(
                        "Presencia mDNS (requiere código + SAS)",
                        "mDNS presence (needs code + SAS)",
                    ),
                )
            })
            .collect();
        opts.push(SelectOption::new(lang.t("Cancelar", "Cancel")));

        match select_inline(
            theme,
            lang,
            lang.t("Selecciona el PC a emparejar:", "Select the PC to pair:"),
            &opts,
            0,
            false,
            true,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::Selected(idx) if idx < candidates.len() => candidates[idx].1,
            SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
                return Ok(FlowExit::ReturnToMenu);
            }
            SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
        }
    } else {
        // Manual IP:PORT
        match prompt_text_inline(
            theme,
            lang,
            lang.t(
                "Dirección LAN privada del Worker (IP:puerto):",
                "Worker private LAN address (IP:port):",
            ),
            None,
            Some("192.168.1.42:4668"),
        )
        .map_err(|err| err.to_string())?
        {
            TextOutcome::Submitted(raw) => match raw.parse::<SocketAddr>() {
                Ok(addr) => {
                    if let Err(err) = policy.validate_connect_addr(addr) {
                        show_error_and_wait(theme, lang, &err.to_string());
                        return Ok(FlowExit::ReturnToMenu);
                    }
                    addr
                }
                Err(_) => {
                    show_error_and_wait(
                        theme,
                        lang,
                        lang.t(
                            "Formato inválido. Usa IP:puerto (ej. 192.168.1.42:4668).",
                            "Invalid format. Use IP:port (e.g. 192.168.1.42:4668).",
                        ),
                    );
                    return Ok(FlowExit::ReturnToMenu);
                }
            },
            TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
            TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
        }
    };

    let manual_code = match prompt_secret_inline(
        theme,
        lang,
        lang.t(
            "Introduce el código de 8 caracteres del Worker:",
            "Enter the Worker's 8-character pairing code:",
        ),
        Some("XXXX-XXXX"),
    )
    .map_err(|err| err.to_string())?
    {
        Ok(code) => code,
        Err(TextOutcome::Interrupt) => return Ok(FlowExit::ExitApp),
        Err(_) => return Ok(FlowExit::ReturnToMenu),
    };
    if manual_code.trim().is_empty() {
        return Ok(FlowExit::ReturnToMenu);
    }

    println!(
        "\n  {}",
        theme.badge(
            Tone::Accent,
            lang.t(
                "Iniciando handshake TLS 1.3 con verificación SAS...",
                "Starting TLS 1.3 handshake with SAS verification...",
            )
        )
    );

    let res = rt.block_on(pair_join_manual(
        target_addr,
        &manual_code,
        identity,
        peers,
        PeerRole::Coordinator,
        clock,
        pairing_cfg,
        move |ctx| confirm_sas_interactive_tui(ctx, theme, lang),
    ));

    match res {
        Ok(outcome) => {
            println!(
                "\n  {}",
                theme.badge(
                    Tone::Ok,
                    &format!(
                        "{} '{}' (node_id: {})",
                        lang.t("Emparejado de forma segura con", "Securely paired with"),
                        outcome.peer.display_name,
                        outcome.peer.node_id
                    )
                )
            );
            wait_for_continue(theme, lang, None);
        }
        Err(err) => show_error_and_wait(theme, lang, &err.to_string()),
    }
    Ok(FlowExit::ReturnToMenu)
}

/// Runs encrypted mTLS LAN benchmarks (`bench-net`) with bilingual traffic-light verdicts.
pub(crate) fn run_interactive_bench_net(
    paths: &RouterPaths,
    node_filter: Option<&str>,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    clear_view();
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);
    let all_peers = peers.list_peers().map_err(|err| err.to_string())?;
    let targets: Vec<_> = all_peers
        .into_iter()
        .filter(|p| {
            p.role == PeerRole::Worker
                && p.status == PeerStatus::Active
                && node_filter.is_none_or(|id| p.node_id == id)
        })
        .collect();

    if targets.is_empty() {
        show_error_and_wait(
            theme,
            lang,
            lang.t(
                "No hay nodos Worker activos emparejados para medir.",
                "No active paired Worker nodes found to benchmark.",
            ),
        );
        return Ok(FlowExit::ReturnToMenu);
    }

    let (store, store_warn) =
        NetBenchStore::open(paths.net_bench_history_path()).map_err(|err| err.to_string())?;
    let display_name = default_node_display_name("SpeedIA Router");
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let policy = LanPolicy::strict_private_lan();
    let mtls_cfg = MtlsConfig {
        lan_policy: policy,
        ..MtlsConfig::default()
    };
    let bench_cfg = NetBenchConfig::default();
    let rt = build_async_runtime()?;

    println!();

    let mut lines = Vec::new();
    if let Some(w) = store_warn {
        lines.push(theme.badge(Tone::Warn, &w));
    }

    for peer in targets {
        let Some(addr_str) = peer.last_lan_addr.as_deref() else {
            lines.push(theme.badge(
                Tone::Warn,
                &format!(
                    "{} ({}): {}",
                    peer.display_name,
                    peer.node_id,
                    lang.t("sin última IP LAN registrada", "no recorded last LAN IP")
                ),
            ));
            continue;
        };
        let Ok(addr) = addr_str.parse::<SocketAddr>() else {
            lines.push(theme.badge(
                Tone::Err,
                &format!(
                    "{} ({}): invalid addr {addr_str}",
                    peer.display_name, peer.node_id
                ),
            ));
            continue;
        };
        if let Err(err) = policy.validate_connect_addr(addr) {
            lines.push(theme.badge(Tone::Err, &format!("{}: {err}", peer.display_name)));
            continue;
        }

        let bench_msg = format!(
            "{} '{}' (~3-5 s)...",
            lang.t(
                "Midiendo red LAN cifrada (mTLS) hacia",
                "Benchmarking encrypted LAN (mTLS) to"
            ),
            peer.display_name
        );
        let bench_res = with_spinner(theme, &bench_msg, || {
            rt.block_on(run_net_bench_to_addr(
                addr,
                Arc::clone(&identity),
                Arc::clone(&peers),
                mtls_cfg.clone(),
                &bench_cfg,
            ))
        });
        match bench_res {
            Ok(report) => {
                let _ = store.record_sample(&peer.node_id, report.sample.clone());
                let tone = match report.sample.verdict {
                    NetVerdict::Green => Tone::Ok,
                    NetVerdict::Yellow => Tone::Warn,
                    NetVerdict::Red => Tone::Err,
                };
                let (summary, action) = match lang {
                    Lang::Es => (report.explanation.summary_es, report.explanation.action_es),
                    Lang::En => (report.explanation.summary_en, report.explanation.action_en),
                };
                lines.push(format!(
                    "{}  {} ({})",
                    theme.badge(tone, lang.verdict_label(report.sample.verdict)),
                    theme.bright(&report.display_name),
                    theme.muted(&report.node_id)
                ));
                lines.push(format!(
                    "    RTT p50/p95: {:.2} ms / {:.2} ms · Jitter: {:.2} ms · {}: {:.1} Mbps",
                    report.sample.rtt_p50_ms,
                    report.sample.rtt_p95_ms,
                    report.sample.jitter_ms,
                    lang.t("Caudal", "Throughput"),
                    report.sample.bandwidth_mbps
                ));
                lines.push(format!(
                    "    {}: {}/{} · {}: {}",
                    lang.t("Sondas perdidas", "Probes lost"),
                    report.probes_lost,
                    report.probes_sent,
                    lang.t("Apto Fase 2", "Phase 2 eligible"),
                    if report.sample.phase2_eligible {
                        lang.t("Sí", "Yes")
                    } else {
                        "No"
                    }
                ));
                lines.push(format!("    {}", theme.muted(summary)));
                lines.push(format!("    {}", theme.accent(action)));
                lines.push(String::new());
            }
            Err(err) => {
                lines.push(theme.badge(
                    Tone::Err,
                    &format!("{} ({}): {err}", peer.display_name, peer.node_id),
                ));
                lines.push(String::new());
            }
        }
    }

    print!(
        "{}",
        theme.render_panel(
            lang.t(
                "Prueba de velocidad LAN (mTLS)",
                "LAN Network Benchmark (mTLS)"
            ),
            &lines,
        )
    );
    wait_for_continue(theme, lang, None);
    Ok(FlowExit::ReturnToMenu)
}

/// Interactive management of local OpenAI-compatible API agent keys (`spdr-*`).
pub(crate) fn run_agents_menu(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let (cfg, _) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;
    let base_url = format!("http://127.0.0.1:{}/v1", cfg.openai_api_port);

    loop {
        clear_view();
        let store = AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?;
        let agents = store.list_agents().map_err(|err| err.to_string())?;

        let mut header_lines = vec![format!(
            "{}: {} · {}: {}",
            theme.muted("Base URL"),
            theme.bright(&base_url),
            theme.muted(lang.t("Clave obligatoria", "Key required")),
            if cfg.require_agent_key {
                lang.t("Sí (spdr-*)", "Yes (spdr-*)")
            } else {
                lang.t("No (modo abierto local)", "No (local open mode)")
            }
        )];
        if agents.is_empty() {
            header_lines.push(theme.badge(
                Tone::Muted,
                lang.t(
                    "No hay claves de agentes creadas todavía.",
                    "No API agent keys created yet.",
                ),
            ));
        }
        print!(
            "{}",
            theme.render_panel(
                lang.t(
                    "Claves de Apps / Agentes (API OpenAI local)",
                    "App / Agent Keys (Local OpenAI API)"
                ),
                &header_lines,
            )
        );

        let mut opts = Vec::new();
        opts.push(SelectOption::with_detail(
            lang.t("+ Crear nueva clave de agente", "+ Create new agent key"),
            lang.t(
                "Para OpenCode, Continue, Cline, Open WebUI, etc.",
                "For OpenCode, Continue, Cline, Open WebUI, etc.",
            ),
        ));
        for ag in &agents {
            let status_txt = match ag.status {
                AgentStatus::Active => lang.t("Activo", "Active"),
                AgentStatus::Revoked => lang.t("Revocado", "Revoked"),
            };
            let cap = ag
                .max_tokens_cap
                .map(|c| format!("max_tokens={c}"))
                .unwrap_or_else(|| lang.t("sin tope", "no cap").to_owned());
            let model = ag
                .pinned_model
                .as_deref()
                .map(|m| format!(" · model={m}"))
                .unwrap_or_default();
            opts.push(SelectOption::with_detail(
                format!("{} ({})", ag.label, ag.id),
                format!("{status_txt} · {} · {cap}{model}", ag.key_prefix),
            ));
        }
        opts.push(SelectOption::new(lang.t("Volver", "Back")));

        match select_inline(
            theme,
            lang,
            lang.t("Selecciona una acción o clave:", "Select an action or key:"),
            &opts,
            0,
            false,
            true,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::Selected(0) => {
                if let FlowExit::ExitApp = create_agent_inline(&store, &base_url, theme, lang)? {
                    return Ok(FlowExit::ExitApp);
                }
            }
            SelectOutcome::Selected(idx) if idx <= agents.len() => {
                let target = &agents[idx - 1];
                if let FlowExit::ExitApp = manage_single_agent(&store, target, theme, lang)? {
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

fn create_agent_inline(
    store: &AgentStore,
    base_url: &str,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    clear_view();
    let id = loop {
        match prompt_text_inline(
            theme,
            lang,
            lang.t(
                "Identificador corto (slug en minúsculas, ej. opencode, continue, cline):",
                "Short slug ID (lowercase, e.g. opencode, continue, cline):",
            ),
            None,
            Some("opencode"),
        )
        .map_err(|err| err.to_string())?
        {
            TextOutcome::Submitted(val) => {
                let clean = val.trim().to_ascii_lowercase();
                if !is_valid_slug(&clean) {
                    println!(
                        "\n  {}\n",
                        theme.badge(
                            Tone::Err,
                            lang.t(
                                "Slug inválido: usa solo letras minúsculas, números y guiones.",
                                "Invalid slug: use lowercase letters, digits, and hyphens only.",
                            )
                        )
                    );
                    continue;
                }
                break clean;
            }
            TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
            TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
        }
    };

    let label = match prompt_text_inline(
        theme,
        lang,
        lang.t("Etiqueta visible:", "Display label:"),
        Some(&id),
        None,
    )
    .map_err(|err| err.to_string())?
    {
        TextOutcome::Submitted(val) => val,
        TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
        TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    };

    let max_tokens = match prompt_text_inline(
        theme,
        lang,
        lang.t(
            "Tope opcional de max_tokens (ej. 1024 o 2048 para GPUs de 8 GB; Enter = sin tope):",
            "Optional max_tokens cap (e.g. 1024 or 2048 for 8 GB GPUs; Enter = no cap):",
        ),
        None,
        Some("1024"),
    )
    .map_err(|err| err.to_string())?
    {
        TextOutcome::Submitted(val) if !val.trim().is_empty() => match val.trim().parse::<u32>() {
            Ok(n) if n > 0 => Some(n),
            _ => {
                show_error_and_wait(
                    theme,
                    lang,
                    lang.t(
                        "Número inválido para max_tokens.",
                        "Invalid number for max_tokens.",
                    ),
                );
                return Ok(FlowExit::ReturnToMenu);
            }
        },
        TextOutcome::Submitted(_) => None,
        TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
        TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    };

    let pinned_model = match prompt_text_inline(
        theme,
        lang,
        lang.t(
            "Modelo fijado opcional (Enter = auto / elegido por el cliente):",
            "Optional pinned model ID (Enter = auto / chosen by client):",
        ),
        None,
        Some("auto"),
    )
    .map_err(|err| err.to_string())?
    {
        TextOutcome::Submitted(val) if !val.trim().is_empty() => Some(val.trim().to_owned()),
        TextOutcome::Submitted(_) => None,
        TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
        TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    };

    match store.create_agent(&id, &label, pinned_model, max_tokens, now_unix_ms()) {
        Ok((record, key)) => {
            let mut lines = vec![
                theme.badge(
                    Tone::Warn,
                    lang.t(
                        "Guarda esta clave ahora: solo se muestra una vez (en disco solo queda su hash SHA-256).",
                        "Save this key now: it is shown only once (only its SHA-256 hash is stored on disk).",
                    ),
                ),
                String::new(),
                format!("  {}: {}", theme.muted("Base URL"), theme.bright(base_url)),
                format!(
                    "  {}:  {}",
                    theme.muted("API Key"),
                    theme.paint(key.expose_secret(), CYAN_PRIMARY, true)
                ),
                format!(
                    "  {}:   auto · speedia/fast · speedia/heavy",
                    theme.muted(lang.t("Modelos", "Models"))
                ),
            ];
            if let Some(cap) = record.max_tokens_cap {
                lines.push(format!("  max_tokens cap: {cap}"));
            }
            print!(
                "{}",
                theme.render_panel(
                    &format!(
                        "{} '{}'",
                        lang.t("Clave creada para", "Key created for"),
                        record.label
                    ),
                    &lines,
                )
            );
            wait_for_continue(theme, lang, None);
        }
        Err(err) => show_error_and_wait(theme, lang, &err.to_string()),
    }
    Ok(FlowExit::ReturnToMenu)
}

fn manage_single_agent(
    store: &AgentStore,
    agent: &speedia_router_protocol::ApiAgentV1,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let opts = vec![
        SelectOption::new(lang.t("Renombrar etiqueta", "Rename label")),
        SelectOption::new(lang.t(
            "Revocar clave (bloquea acceso)",
            "Revoke key (blocks access)",
        )),
        SelectOption::new(lang.t("Eliminar registro", "Delete record")),
        SelectOption::new(lang.t("Volver", "Back")),
    ];
    match select_inline(
        theme,
        lang,
        &format!(
            "{} '{}' ({}):",
            lang.t("Agente", "Agent"),
            agent.label,
            agent.id
        ),
        &opts,
        0,
        false,
        true,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::Selected(0) => {
            match prompt_text_inline(
                theme,
                lang,
                lang.t("Nueva etiqueta:", "New display label:"),
                Some(&agent.label),
                None,
            )
            .map_err(|err| err.to_string())?
            {
                TextOutcome::Submitted(new_lbl) if !new_lbl.trim().is_empty() => {
                    if let Err(err) = store.rename_agent(&agent.id, &new_lbl) {
                        show_error_and_wait(theme, lang, &err.to_string());
                    }
                }
                TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                _ => {}
            }
        }
        SelectOutcome::Selected(1) => {
            match confirm_inline(
                theme,
                lang,
                lang.t(
                    "¿Revocar esta clave de agente ahora?",
                    "Revoke this agent key now?",
                ),
                false,
            )
            .map_err(|err| err.to_string())?
            {
                ConfirmOutcome::Yes => {
                    if let Err(err) = store.revoke_agent(&agent.id) {
                        show_error_and_wait(theme, lang, &err.to_string());
                    }
                }
                ConfirmOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                _ => {}
            }
        }
        SelectOutcome::Selected(2) => {
            match confirm_inline(
                theme,
                lang,
                lang.t(
                    "¿Eliminar permanentemente este registro de agente?",
                    "Permanently delete this agent record?",
                ),
                false,
            )
            .map_err(|err| err.to_string())?
            {
                ConfirmOutcome::Yes => {
                    if let Err(err) = store.delete_agent(&agent.id) {
                        show_error_and_wait(theme, lang, &err.to_string());
                    }
                }
                ConfirmOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                _ => {}
            }
        }
        SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
        _ => {}
    }
    Ok(FlowExit::ReturnToMenu)
}

/// Interactive live Coordinator / Both console with hotkeys `[O]`, `[P]` (Both), `[Q]`.
pub(crate) fn run_live_coordinator_console(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
    open_panel_on_start: bool,
    no_ui: bool,
) -> Result<FlowExit, String> {
    let startup_spinner = SpinnerGuard::clear_and_start(
        theme,
        lang.t(
            "Iniciando Coordinador y servidores locales (127.0.0.1)...",
            "Starting Coordinator & local servers (127.0.0.1)...",
        ),
    );

    let (mut cfg, _) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;
    if matches!(cfg.mode, NodeMode::Worker) {
        cfg.mode = NodeMode::Both;
    }
    cfg.validate().map_err(|err| err.to_string())?;

    let policy = LanPolicy::strict_private_lan();
    let bind_addr = SocketAddr::from(([0, 0, 0, 0], cfg.lan_port));
    if matches!(cfg.mode, NodeMode::Both) {
        policy
            .validate_bind_addr(bind_addr)
            .map_err(|err| err.to_string())?;
    }

    let _instance_lock = InstanceLock::acquire(&paths.config_dir).map_err(|e| e.to_string())?;
    if no_ui {
        remove_stale_local_token_if_regular(&paths.local_token_path());
    }
    let pause_path = paths.pause_control_path();
    let runtime_path = paths.runtime_state_path();
    let _runtime_guard = RuntimeStateGuard(runtime_path.clone());

    let display_name = default_node_display_name("SpeedIA Router");
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);
    let agents =
        Arc::new(AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?);
    let (bench_store, _) =
        NetBenchStore::open(paths.net_bench_history_path()).map_err(|err| err.to_string())?;
    let bench_store = Arc::new(bench_store);

    let effective_mode = cfg.mode;
    let effective_desktop_dir = cfg.desktop_config_dir.as_deref().map(PathBuf::from);
    let rt = build_multi_thread_runtime()?;

    rt.block_on(async move {
        let coord = Coordinator::new(
            Arc::clone(&identity),
            Arc::clone(&peers),
            Arc::clone(&agents),
            cfg.clone(),
            CoordinatorConfig {
                mtls_config: MtlsConfig {
                    lan_policy: policy,
                    ..MtlsConfig::default()
                },
                ..CoordinatorConfig::default()
            },
        );

        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        let _connector = coord.spawn_peer_connector(shutdown_rx.clone());
        let hourly_bench_task = coord.spawn_hourly_net_bench(
            Arc::clone(&bench_store),
            NetBenchConfig::default(),
            DEFAULT_HOURLY_BENCH_INTERVAL,
            shutdown_rx.clone(),
        );

        let mut mtls_server_opt: Option<MtlsServer> = None;
        let mut local_worker_opt: Option<Arc<WorkerAgent>> = None;
        let mut local_poller_opt: Option<tokio::task::JoinHandle<()>> = None;
        let mut mdns_opt: Option<MdnsAnnouncer> = None;
        let mut initial_pause_state = None;

        if matches!(effective_mode, NodeMode::Both) {
            let worker_cfg = WorkerConfig {
                llama_server_port: cfg.local_engines.llama_server_port,
                llama_port_explicit: cfg.local_engines.llama_server_port
                    != DEFAULT_LLAMA_SERVER_PORT,
                ollama_port: cfg.local_engines.ollama_port,
                ollama_port_explicit: cfg.local_engines.ollama_port != DEFAULT_OLLAMA_PORT,
                read_desktop_metadata: cfg.local_engines.read_desktop_metadata,
                desktop_config_dir_override: effective_desktop_dir,
                ..WorkerConfig::default()
            };
            let worker = Arc::new(
                WorkerAgent::new(Arc::clone(&identity), worker_cfg)
                    .map_err(|err| err.to_string())?,
            );
            local_poller_opt = Some(
                coord
                    .register_local_worker(Arc::clone(&worker), shutdown_rx.clone())
                    .await,
            );
            let initial_pause_ctrl = read_pause_control(&pause_path).ok().flatten();
            if let Some(ctrl) = initial_pause_ctrl
                && ctrl.paused
            {
                let _ = coord.set_node_paused(identity.node_id(), true).await;
            }
            initial_pause_state = Some((initial_pause_ctrl, worker.is_paused()));
            local_worker_opt = Some(worker);

            let server = MtlsServer::bind(
                bind_addr,
                Arc::clone(&identity),
                Arc::clone(&peers),
                PeerRole::Worker,
                MtlsConfig {
                    lan_policy: policy,
                    ..MtlsConfig::default()
                },
            )
            .await
            .map_err(|err| err.to_string())?;
            coord.attach_inbound_terminator(server.session_terminator());
            let bound_port = server.local_addr().port();

            if cfg.mdns_enabled {
                let mdns_cfg = MdnsConfig {
                    enabled: true,
                    preferred_interface: cfg.preferred_lan_interface.clone(),
                    lan_policy: policy,
                };
                let explicit_ip = if is_private_lan_ip(bind_addr.ip()) {
                    Some(vec![bind_addr.ip()])
                } else {
                    None
                };
                mdns_opt = MdnsAnnouncer::start(
                    &mdns_cfg,
                    identity.node_id(),
                    identity.display_name(),
                    PeerRole::Worker,
                    bound_port,
                    explicit_ip.as_deref(),
                )
                .ok();
            }
            mtls_server_opt = Some(server);
        }

        let api_server = OpenAiApiServer::bind(
            Arc::clone(&coord),
            OpenAiServerConfig {
                port: cfg.openai_api_port,
                require_agent_key: cfg.require_agent_key,
                ..OpenAiServerConfig::default()
            },
        )
        .await
        .map_err(|err| err.to_string())?;
        let api_addr = api_server.local_addr();
        let api_task = api_server.spawn(shutdown_rx.clone());

        let (panel_addr_opt, panel_task_opt, panel_handle_opt) = if !no_ui {
            let (panel_server, panel_handle) = LocalApiServer::bind(
                Arc::clone(&coord),
                LocalApiConfig {
                    port: cfg.web_panel_port,
                    app_version: APP_VERSION.to_owned(),
                    router_config_path: Some(paths.router_config_path()),
                    local_token_path: Some(paths.local_token_path()),
                    bench_store: Some(Arc::clone(&bench_store)),
                    embedded_ui_assets: Some(crate::embedded_ui::EMBEDDED_UI_ASSETS),
                    enable_mdns_discovery: true,
                    force_disable_mdns: !cfg.mdns_enabled,
                    network_config_hook: None,
                    shutdown_tx: Some(shutdown_tx.clone()),
                    ..LocalApiConfig::default()
                },
                shutdown_rx.clone(),
            )
            .await
            .map_err(|err| err.to_string())?;
            let panel_addr = panel_server.local_addr();
            let panel_task = panel_server.spawn(shutdown_rx.clone());
            (Some(panel_addr), Some(panel_task), Some(panel_handle))
        } else {
            (None, None, None)
        };

        let lan_addr_str = mtls_server_opt.as_ref().map(|s| s.local_addr().to_string());
        let openai_url_str = Some(format!("http://{api_addr}/v1"));
        let panel_port_opt = panel_addr_opt.map(|a| a.port());

        let sync_task_opt = if let Some(ref worker) = local_worker_opt {
            let (initial_pause_ctrl, initial_worker_paused) =
                initial_pause_state.unwrap_or((None, worker.is_paused()));
            let snap = build_runtime_snapshot(
                effective_mode,
                &identity,
                lan_addr_str.clone(),
                openai_url_str.clone(),
                panel_port_opt,
                Some(worker),
            );
            write_runtime_snapshot_logged(&runtime_path, &snap);
            Some(spawn_runtime_control_sync_task(
                pause_path.clone(),
                runtime_path,
                effective_mode,
                Arc::clone(&identity),
                lan_addr_str,
                openai_url_str,
                panel_port_opt,
                Arc::clone(worker),
                Some(Arc::clone(&coord)),
                initial_pause_ctrl,
                initial_worker_paused,
                shutdown_rx.clone(),
            ))
        } else {
            let snap = build_runtime_snapshot(
                effective_mode,
                &identity,
                lan_addr_str,
                openai_url_str,
                panel_port_opt,
                None,
            );
            write_runtime_snapshot_logged(&runtime_path, &snap);
            None
        };

        let mut notice: Option<(Tone, String)> = None;
        if open_panel_on_start
            && let (Some(addr), Some(handle)) = (panel_addr_opt, &panel_handle_opt)
        {
            let url = handle.bootstrap_url();
            match open_loopback_panel_in_browser(url.as_str(), addr.port()) {
                Ok(()) => {
                    notice = Some((
                        Tone::Ok,
                        lang.t(
                            "Panel Web abierto en tu navegador.",
                            "Web Panel opened in your default browser.",
                        )
                        .to_owned(),
                    ));
                }
                Err(err) => {
                    notice = Some((Tone::Warn, err.to_string()));
                }
            }
        }

        let key_stop = Arc::new(AtomicBool::new(false));
        let (key_tx, mut key_rx) = tokio::sync::mpsc::unbounded_channel::<CoordHotkey>();
        drop(startup_spinner);
        let raw_guard = RawModeGuard::enter(true, false).map_err(|err| err.to_string())?;
        let key_thread = spawn_coord_key_thread(Arc::clone(&key_stop), key_tx);

        let mut render_ticker = tokio::time::interval(Duration::from_millis(750));
        render_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut revocation_ticker = tokio::time::interval(Duration::from_millis(500));
        revocation_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        render_live_coord_screen(
            theme,
            lang,
            &coord,
            &format!("http://{api_addr}/v1"),
            panel_addr_opt,
            local_worker_opt.as_deref(),
            notice.as_ref(),
        );

        loop {
            tokio::select! {
                _ = shutdown_signal() => break,
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                Some(action) = key_rx.recv() => {
                    match action {
                        CoordHotkey::OpenPanel => {
                            if let (Some(addr), Some(handle)) = (panel_addr_opt, &panel_handle_opt) {
                                let url = handle.bootstrap_url();
                                notice = match open_loopback_panel_in_browser(url.as_str(), addr.port()) {
                                    Ok(()) => Some((
                                        Tone::Ok,
                                        lang.t("Panel Web abierto en navegador.", "Web Panel opened in browser.").to_owned(),
                                    )),
                                    Err(err) => Some((Tone::Warn, err.to_string())),
                                };
                            }
                        }
                        CoordHotkey::ToggleLocalPause => {
                            if let Some(ref w) = local_worker_opt {
                                let next = !w.is_paused();
                                let _ = coord.set_node_paused(identity.node_id(), next).await;
                                let _ = write_pause_control(&pause_path, next, now_unix_ms());
                                notice = Some((
                                    if next { Tone::Warn } else { Tone::Ok },
                                    if next {
                                        lang.t("Nodo local pausado.", "Local node paused.").to_owned()
                                    } else {
                                        lang.t("Nodo local reanudado.", "Local node resumed.").to_owned()
                                    },
                                ));
                            }
                        }
                        CoordHotkey::Quit => break,
                    }
                    render_live_coord_screen(
                        theme,
                        lang,
                        &coord,
                        &format!("http://{api_addr}/v1"),
                        panel_addr_opt,
                        local_worker_opt.as_deref(),
                        notice.as_ref(),
                    );
                }
                _ = render_ticker.tick() => {
                    render_live_coord_screen(
                        theme,
                        lang,
                        &coord,
                        &format!("http://{api_addr}/v1"),
                        panel_addr_opt,
                        local_worker_opt.as_deref(),
                        notice.as_ref(),
                    );
                }
                _ = revocation_ticker.tick() => {
                    if let Some(ref srv) = mtls_server_opt {
                        let _ = srv.reconcile_revocations_from_disk();
                    }
                }
                res = async {
                    match mtls_server_opt.as_ref() {
                        Some(srv) => srv.accept_pending().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let (Ok(pending), Some(worker)) = (res, &local_worker_opt) {
                        let w_ref = Arc::clone(worker);
                        tokio::spawn(async move {
                            if let Ok(session) = pending.complete_handshake().await {
                                let _ = w_ref.serve_session(session).await;
                            }
                        });
                    }
                }
            }
        }

        key_stop.store(true, Ordering::Release);
        let _ = key_thread.join();
        drop(raw_guard);

        let _ = shutdown_tx.send(true);
        if let Some(mut ann) = mdns_opt.take() {
            ann.shutdown();
        }
        if let Some(sync_task) = sync_task_opt {
            let _ = tokio::time::timeout(Duration::from_secs(1), sync_task).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), api_task).await;
        if let Some(panel_task) = panel_task_opt {
            let _ = tokio::time::timeout(Duration::from_secs(2), panel_task).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), hourly_bench_task).await;
        if let Some(poller) = local_poller_opt {
            let _ = tokio::time::timeout(Duration::from_secs(2), poller).await;
        }
        Ok(FlowExit::ReturnToMenu)
    })
}

fn spawn_coord_key_thread(
    stop: Arc<AtomicBool>,
    tx: tokio::sync::mpsc::UnboundedSender<CoordHotkey>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            match poll_key_press(Duration::from_millis(80)) {
                Ok(Some(key)) => {
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        let _ = tx.send(CoordHotkey::Quit);
                        break;
                    }
                    match key.code {
                        KeyCode::Char('o') | KeyCode::Char('O') => {
                            let _ = tx.send(CoordHotkey::OpenPanel);
                        }
                        KeyCode::Char('p') | KeyCode::Char('P') => {
                            let _ = tx.send(CoordHotkey::ToggleLocalPause);
                        }
                        KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                            let _ = tx.send(CoordHotkey::Quit);
                            break;
                        }
                        _ => {}
                    }
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
    })
}

fn render_live_coord_screen(
    theme: Theme,
    lang: Lang,
    coord: &Coordinator,
    openai_url: &str,
    panel_addr: Option<SocketAddr>,
    local_worker: Option<&WorkerAgent>,
    notice: Option<&(Tone, String)>,
) {
    let snap = coord.status_snapshot();
    let cfg = coord.router_config();
    let models = coord.list_models();

    let mut lines = vec![
        theme.badge(
            Tone::Ok,
            &format!(
                "{} · {}: {}",
                lang.mode_label(cfg.mode),
                lang.t("Preset", "Preset"),
                lang.preset_label(snap.preset)
            ),
        ),
        format!(
            "{}: {} (127.0.0.1)",
            theme.muted("OpenAI API"),
            theme.bright(openai_url)
        ),
        format!(
            "{}: {}",
            theme.muted("Panel Web"),
            match panel_addr {
                Some(addr) => theme.bright(&format!("http://{addr}")),
                None => theme.muted(lang.t("desactivado (--no-ui)", "disabled (--no-ui)")),
            }
        ),
        format!(
            "{}: {} · {}: {}",
            theme.muted(lang.t("En cola", "Queued")),
            snap.queued_requests,
            theme.muted(lang.t("Modelos", "Models")),
            truncate_chars(&models.join(", "), 48)
        ),
        String::new(),
        format!("{}:", theme.muted(lang.t("Nodos activos", "Active nodes"))),
    ];

    if snap.workers.is_empty() {
        lines.push(format!(
            "  {}",
            theme.badge(
                Tone::Muted,
                lang.t(
                    "Esperando Workers conectados...",
                    "Waiting for connected Workers...",
                )
            )
        ));
    } else {
        for w in &snap.workers {
            let tone = match w.state {
                NodeRuntimeState::Ready => Tone::Ok,
                NodeRuntimeState::Loading | NodeRuntimeState::Paused => Tone::Warn,
                NodeRuntimeState::Degraded | NodeRuntimeState::Offline => Tone::Err,
            };
            let loc = if w.is_local {
                lang.t("Esta PC", "This PC")
            } else {
                "LAN"
            };
            let rtt = w
                .rtt_ms
                .map(|r| format!(" · RTT {r:.1} ms"))
                .unwrap_or_default();
            lines.push(format!(
                "  {}  {} [{}] · {} {} · {}: {}{rtt}",
                theme.badge(tone, lang.runtime_state_label(w.state)),
                theme.bright(&w.display_name),
                loc,
                w.models_count,
                lang.t("modelos", "models"),
                lang.t("vuelo", "in-flight"),
                w.in_flight
            ));
        }
    }

    if let Some((tone, msg)) = notice {
        lines.push(String::new());
        lines.push(theme.badge(*tone, msg));
    }

    let mut hotkeys = Vec::new();
    if panel_addr.is_some() {
        hotkeys.push(format!(
            "{} {}",
            theme.paint("[O]", CYAN_PRIMARY, true),
            lang.t("Abrir Panel Web", "Open Web Panel")
        ));
    }
    if let Some(w) = local_worker {
        let lbl = if w.is_paused() {
            lang.t("Reanudar local", "Resume local")
        } else {
            lang.t("Pausar local", "Pause local")
        };
        hotkeys.push(format!("{} {lbl}", theme.paint("[P]", STATUS_WARN, true)));
    }
    hotkeys.push(format!(
        "{} {}",
        theme.paint("[Q]", STATUS_OK, true),
        lang.t("Detener y volver al menú", "Stop & return to menu")
    ));

    let rendered = theme.render_panel(
        lang.t(
            "SpeedIA Router — Consola Coordinador",
            "SpeedIA Router — Coordinator Console",
        ),
        &lines,
    );

    let mut stdout = io::stdout();
    let _ = queue!(stdout, MoveTo(0, 0), Clear(ClearType::All));
    for line in rendered.lines() {
        let _ = write!(stdout, "{line}\r\n");
    }
    let _ = write!(stdout, "\r\n  {}\r\n", hotkeys.join("   "));
    let _ = stdout.flush();
}
