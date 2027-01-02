//! State-aware interactive CLI entrypoint styled like `agy` (`speedia-router` without args).
//!
//! Routes seamlessly across four real-world states:
//! - **View A (First run):** no paired peers yet -> role onboarding focused on PC 2 Worker.
//! - **View B (Configured):** daily menu adapted to `Worker` vs `Coordinator`/`Both`.
//! - **View C (Daemon running):** local remote-control menu when another instance holds `InstanceLock`.
//! - **View D (Fail-closed recovery):** clear safety notice if `paired_peers.json` or `api_agents.json`
//!   was quarantined due to corruption or newer schema (D18).

pub(crate) mod coordinator_flow;
pub(crate) mod i18n;
pub(crate) mod logo;
pub(crate) mod menus;
pub(crate) mod theme;
pub(crate) mod widgets;
pub(crate) mod worker_flow;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;

use speedia_router_core::{
    AgentStore, InstanceLock, PeerStore, RouterPaths, RuntimeStateSnapshot, load_router_config,
    read_bounded_utf8_file, read_runtime_state,
};
use speedia_router_net::{
    CheckStatus, DoctorOptions, LanPolicy, run_doctor, select_system_lan_interfaces,
};
use speedia_router_protocol::{
    DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, EngineKind, MAX_NODE_IDENTITY_BYTES,
    NodeIdentityV1, NodeMode, PeerRole, PeerStatus, RouterConfigV1,
};

use self::coordinator_flow::{
    run_agents_menu, run_coordinator_onboarding, run_interactive_bench_net,
    run_interactive_pair_join, run_live_coordinator_console,
};
pub(crate) use self::i18n::{Lang, is_owned_windows_console};
use self::menus::{
    run_doctor_view, run_info_view, run_peers_menu, run_running_daemon_monitor, run_settings_menu,
};
use self::theme::{Theme, Tone};
use self::widgets::{
    SelectOption, SelectOutcome, clear_and_spin, clear_view, select_inline, show_error_and_wait,
    wait_for_continue,
};
use self::worker_flow::{
    FlowExit, run_interactive_pair_listen, run_live_worker_console, run_worker_onboarding,
};
use crate::cli::info_status::run_pause_resume;
use crate::cli::{APP_VERSION, build_async_runtime, default_node_display_name};

/// Returns `true` when both `stdin` and `stdout` are attached to an interactive terminal.
pub(crate) fn is_interactive_tty() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Keeps a double-clicked Windows console window open on fatal error so the user can read it.
pub(crate) fn pause_if_owned_windows_console(lang_override: Option<Lang>) {
    if is_owned_windows_console() && is_interactive_tty() {
        let lang = Lang::detect(lang_override);
        let theme = Theme::detect();
        wait_for_continue(
            theme,
            lang,
            Some(lang.t("Pulsa Enter para cerrar...", "Press Enter to close...")),
        );
    }
}

#[derive(Debug, Clone)]
enum QuickEngineState {
    Unchecked,
    Ready(Vec<(EngineKind, usize)>),
    AuthRequired,
    NoneDetected,
}

impl QuickEngineState {
    fn format_badge(&self, lang: Lang) -> (Tone, String) {
        match self {
            Self::Unchecked => (Tone::Muted, lang.t("sin comprobar", "unchecked").to_owned()),
            Self::Ready(engines) => {
                let parts: Vec<String> = engines
                    .iter()
                    .map(|(kind, count)| {
                        let label = match kind {
                            EngineKind::LlamaCpp => "llama-server",
                            EngineKind::Ollama => "Ollama",
                        };
                        format!("{label} ({count} {})", lang.t("modelos", "models"))
                    })
                    .collect();
                (Tone::Ok, parts.join(" + "))
            }
            Self::AuthRequired => (
                Tone::Warn,
                lang.t(
                    "SpeedIA Desktop (requiere token)",
                    "SpeedIA Desktop (auth required)",
                )
                .to_owned(),
            ),
            Self::NoneDetected => (
                Tone::Warn,
                lang.t("no detectado en 127.0.0.1", "none detected on 127.0.0.1")
                    .to_owned(),
            ),
        }
    }
}

#[derive(Debug, Clone)]
struct EnvSnapshot {
    cfg: RouterConfigV1,
    node_name: String,
    lan_ip: Option<String>,
    daemon_running: bool,
    runtime_snap: Option<RuntimeStateSnapshot>,
    peers_fail_closed: bool,
    peers_active: usize,
    first_peer_name: Option<String>,
    agents_fail_closed: bool,
    engines_state: QuickEngineState,
    warnings: Vec<String>,
}

fn inspect_environment(paths: &RouterPaths) -> EnvSnapshot {
    let mut warnings = Vec::new();
    let (cfg, cfg_warn) = load_router_config(&paths.router_config_path())
        .unwrap_or_else(|_| (RouterConfigV1::default(), None));
    if let Some(w) = cfg_warn {
        warnings.push(w);
    }

    let node_name =
        read_bounded_utf8_file(&paths.node_identity_path(), MAX_NODE_IDENTITY_BYTES as u64)
            .ok()
            .and_then(|raw| NodeIdentityV1::from_bounded_json(&raw).ok())
            .map(|id| id.display_name)
            .unwrap_or_else(|| default_node_display_name("SpeedIA Router"));

    let (peer_store, peer_err) = PeerStore::open_or_lock_fail_closed(paths.paired_peers_path());
    if let Some(err) = peer_err {
        warnings.push(err.to_string());
    }
    let peers_fail_closed = peer_store.is_fail_closed();
    let peers_list = peer_store.list_peers().unwrap_or_default();
    let active_peers: Vec<_> = peers_list
        .iter()
        .filter(|p| p.status == PeerStatus::Active)
        .collect();
    let peers_active = active_peers.len();
    let first_peer_name = active_peers.first().map(|p| p.display_name.clone());

    let (agent_store, agent_err) = AgentStore::open_or_lock_fail_closed(paths.api_agents_path());
    if let Some(err) = agent_err {
        warnings.push(err.to_string());
    }
    let agents_fail_closed = agent_store.is_fail_closed();

    let daemon_running = InstanceLock::is_held(&paths.config_dir);
    let runtime_snap = if daemon_running {
        read_runtime_state(&paths.runtime_state_path())
            .ok()
            .flatten()
    } else {
        None
    };

    let lan_ip = select_system_lan_interfaces(cfg.preferred_lan_interface.as_deref())
        .ok()
        .and_then(|sel| sel.primary_ip())
        .map(|ip| ip.to_string());

    // Fast loopback probe (600 ms cap) while the loading spinner is visible.
    let engines_state = build_quick_engine_state(&cfg);

    EnvSnapshot {
        cfg,
        node_name,
        lan_ip,
        daemon_running,
        runtime_snap,
        peers_fail_closed,
        peers_active,
        first_peer_name,
        agents_fail_closed,
        engines_state,
        warnings,
    }
}

fn build_quick_engine_state(cfg: &RouterConfigV1) -> QuickEngineState {
    let Ok(rt) = build_async_runtime() else {
        return QuickEngineState::Unchecked;
    };
    let report = rt.block_on(run_doctor(DoctorOptions {
        llama_server_port_override: (cfg.local_engines.llama_server_port
            != DEFAULT_LLAMA_SERVER_PORT)
            .then_some(cfg.local_engines.llama_server_port),
        ollama_port_override: (cfg.local_engines.ollama_port != DEFAULT_OLLAMA_PORT)
            .then_some(cfg.local_engines.ollama_port),
        preferred_interface: cfg.preferred_lan_interface.clone(),
        mdns_enabled: cfg.mdns_enabled,
        read_desktop_metadata: cfg.local_engines.read_desktop_metadata,
        desktop_config_dir_override: cfg.desktop_config_dir.as_deref().map(PathBuf::from),
        peer: None,
        lan_policy: LanPolicy::strict_private_lan(),
        probe_timeout: Duration::from_millis(600),
    }));

    let Ok(rep) = report else {
        return QuickEngineState::Unchecked;
    };

    let mut ready = Vec::new();
    let mut any_auth = false;
    for eng in &rep.engines {
        if eng.status == CheckStatus::Ok && eng.models_count > 0 {
            ready.push((eng.engine, eng.models_count));
        } else if eng.auth_required {
            any_auth = true;
        }
    }

    if !ready.is_empty() {
        QuickEngineState::Ready(ready)
    } else if any_auth {
        QuickEngineState::AuthRequired
    } else {
        QuickEngineState::NoneDetected
    }
}

fn build_banner_lines(theme: Theme, lang: Lang, snap: &EnvSnapshot) -> Vec<String> {
    let lan_text = snap
        .lan_ip
        .as_deref()
        .map(|ip| format!("{ip}:{}", snap.cfg.lan_port))
        .unwrap_or_else(|| lang.t("sin LAN física", "no physical LAN").to_owned());

    let state_line = if snap.peers_fail_closed || snap.agents_fail_closed {
        theme.badge(
            Tone::Err,
            lang.t(
                "Modo fail-closed (revisar almacén)",
                "Fail-closed mode (check store)",
            ),
        )
    } else if snap.daemon_running {
        let pid_txt = snap
            .runtime_snap
            .as_ref()
            .map(|s| format!("PID {} · ", s.pid))
            .unwrap_or_default();
        let paused_txt = snap
            .runtime_snap
            .as_ref()
            .filter(|s| s.local_worker_paused)
            .map(|_| lang.t(" (en pausa)", " (paused)"))
            .unwrap_or("");
        theme.badge(
            Tone::Ok,
            &format!(
                "{pid_txt}{}{paused_txt}",
                lang.t("Demonio activo", "Daemon running")
            ),
        )
    } else if snap.peers_active == 0 {
        theme.badge(
            Tone::Muted,
            lang.t("Sin equipos emparejados", "No paired devices yet"),
        )
    } else {
        theme.badge(
            Tone::Muted,
            &format!(
                "{} · {} {}",
                lang.t("Detenido", "Stopped"),
                snap.peers_active,
                lang.t("pares activos", "active peers")
            ),
        )
    };

    let (eng_tone, eng_label) = snap.engines_state.format_badge(lang);
    vec![
        format!(
            "{}  {}",
            theme.accent("SpeedIA Router CLI"),
            theme.muted(&format!("v{APP_VERSION}"))
        ),
        theme.muted(lang.t(
            "Enrutador privado de IA en LAN · mTLS TLS 1.3 · 0 nube",
            "Private LAN AI Router · mTLS TLS 1.3 · 0 cloud",
        )),
        String::new(),
        format!(
            "{}: {} ({}) · LAN: {}",
            theme.muted(lang.t("Nodo", "Node")),
            theme.bright(&snap.node_name),
            lang.mode_label(snap.cfg.mode),
            theme.bright(&lan_text)
        ),
        format!(
            "{}: {}",
            theme.muted(lang.t("Motor", "Engine")),
            theme.badge(eng_tone, &eng_label)
        ),
        format!("{}: {state_line}", theme.muted(lang.t("Estado", "Status"))),
    ]
}

/// Runs the top-level state-aware interactive CLI loop.
pub(crate) fn run_interactive(
    paths: &RouterPaths,
    lang_override: Option<Lang>,
) -> Result<(), String> {
    let theme = Theme::detect();
    let mut lang = Lang::detect(lang_override);
    let mut cached_snap: Option<EnvSnapshot> = None;

    loop {
        let snap = match cached_snap.take() {
            Some(existing) => existing,
            None => clear_and_spin(
                theme,
                lang.t(
                    "Cargando estado del nodo y motores locales...",
                    "Loading node state & local engines...",
                ),
                || inspect_environment(paths),
            ),
        };
        clear_view();
        print!(
            "{}",
            theme.render_banner(&build_banner_lines(theme, lang, &snap))
        );

        let prev_lang = lang;
        let exit = if snap.daemon_running {
            run_view_c_daemon_running(paths, &snap, theme, &mut lang)?
        } else if snap.peers_fail_closed || snap.agents_fail_closed {
            run_view_d_fail_closed(paths, &snap, theme, &mut lang)?
        } else if snap.peers_active == 0 {
            run_view_a_onboarding(paths, theme, &mut lang)?
        } else {
            run_view_b_configured(paths, &snap, theme, &mut lang)?
        };

        if exit == FlowExit::ExitApp {
            break;
        }
        // If only the language toggled (`L`), reuse the snapshot so redraw is instant (0 ms).
        if lang != prev_lang {
            cached_snap = Some(snap);
        }
    }

    Ok(())
}

/// View A — First run (no paired peers yet).
fn run_view_a_onboarding(
    paths: &RouterPaths,
    theme: Theme,
    lang: &mut Lang,
) -> Result<FlowExit, String> {
    let opts = vec![
        SelectOption::with_detail(
            lang.t("PC con GPU (Worker)", "GPU PC (Worker)"),
            lang.t("Recomendado para Equipo 2", "Recommended for PC 2"),
        ),
        SelectOption::with_detail(
            lang.t(
                "PC principal (Coordinador / Ambos)",
                "Main PC (Coordinator / Both)",
            ),
            lang.t(
                "Si no usas la app de escritorio",
                "If you don't use the desktop app",
            ),
        ),
        SelectOption::with_detail(
            lang.t("Diagnóstico rápido (Doctor)", "Quick diagnostics (Doctor)"),
            lang.t(
                "Revisar motores locales, LAN y firewall",
                "Check local engines, LAN, and firewall",
            ),
        ),
        SelectOption::new(lang.t("Configuración e información", "Settings & system info")),
        SelectOption::new(lang.t("Salir", "Exit")),
    ];

    match select_inline(
        theme,
        *lang,
        lang.t("¿Cómo va a trabajar este PC?", "How will this PC be used?"),
        &opts,
        0,
        true,
        false,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::ToggleLang => {
            *lang = lang.toggle();
            Ok(FlowExit::ReturnToMenu)
        }
        SelectOutcome::Selected(0) => run_worker_onboarding(paths, theme, *lang),
        SelectOutcome::Selected(1) => run_coordinator_onboarding(paths, theme, *lang),
        SelectOutcome::Selected(2) => run_doctor_view(paths, theme, *lang),
        SelectOutcome::Selected(3) => run_settings_and_info_submenu(paths, theme, lang),
        SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::Interrupt => {
            Ok(FlowExit::ExitApp)
        }
    }
}

/// View B — Daily menu for an already-configured node (adapts priority to Worker vs Coordinator).
fn run_view_b_configured(
    paths: &RouterPaths,
    snap: &EnvSnapshot,
    theme: Theme,
    lang: &mut Lang,
) -> Result<FlowExit, String> {
    if matches!(snap.cfg.mode, NodeMode::Worker) {
        let connect_hint = snap
            .first_peer_name
            .as_deref()
            .map(|name| format!("{} {name}", lang.t("Conectar con", "Connect with")))
            .unwrap_or_else(|| {
                lang.t(
                    "Modo headless activo con [P]/[R]/[Q]",
                    "Headless live mode with [P]/[R]/[Q]",
                )
                .to_owned()
            });

        let opts = vec![
            SelectOption::with_detail(
                lang.t("Iniciar Worker ahora", "Start Worker now"),
                connect_hint,
            ),
            SelectOption::with_detail(
                lang.t("Emparejar otro PC", "Pair another PC"),
                lang.t("Abrir código + token (120 s)", "Open code + token (120 s)"),
            ),
            SelectOption::with_detail(
                lang.t("Equipos emparejados", "Paired devices"),
                lang.t("Ver lista / revocar acceso", "View list / revoke access"),
            ),
            SelectOption::with_detail(
                lang.t("Diagnóstico (Doctor)", "Diagnostics (Doctor)"),
                lang.t("Motores, LAN y firewall", "Engines, LAN, and firewall"),
            ),
            SelectOption::with_detail(
                lang.t("Configuración de este nodo", "Node settings"),
                lang.t(
                    "Rol, puertos, interfaz, mDNS",
                    "Role, ports, interface, mDNS",
                ),
            ),
            SelectOption::with_detail(
                lang.t("Herramientas de Coordinador", "Coordinator tools"),
                lang.t(
                    "Probar red LAN, agentes API, info",
                    "LAN benchmark, API agents, system info",
                ),
            ),
            SelectOption::new(lang.t("Salir", "Exit")),
        ];

        match select_inline(
            theme,
            *lang,
            lang.t("¿Qué quieres hacer?", "What would you like to do?"),
            &opts,
            0,
            true,
            false,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::ToggleLang => {
                *lang = lang.toggle();
                Ok(FlowExit::ReturnToMenu)
            }
            SelectOutcome::Selected(0) => run_live_worker_console(paths, theme, *lang),
            SelectOutcome::Selected(1) => {
                let _ = run_interactive_pair_listen(paths, PeerRole::Worker, None, theme, *lang)?;
                Ok(FlowExit::ReturnToMenu)
            }
            SelectOutcome::Selected(2) => run_peers_menu(paths, false, theme, *lang),
            SelectOutcome::Selected(3) => run_doctor_view(paths, theme, *lang),
            SelectOutcome::Selected(4) => run_settings_menu(paths, theme, lang),
            SelectOutcome::Selected(5) => run_coordinator_tools_submenu(paths, theme, *lang),
            SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::Interrupt => {
                Ok(FlowExit::ExitApp)
            }
        }
    } else {
        // Coordinator / Both daily menu
        let opts = vec![
            SelectOption::with_detail(
                lang.t("Iniciar Coordinador ahora", "Start Coordinator now"),
                format!("http://127.0.0.1:{}/v1", snap.cfg.openai_api_port),
            ),
            SelectOption::with_detail(
                lang.t("Añadir / emparejar un Worker", "Add / pair a Worker"),
                lang.t(
                    "mDNS, token 1-línea o IP:puerto",
                    "mDNS, 1-line token, or IP:port",
                ),
            ),
            SelectOption::with_detail(
                lang.t(
                    "Probar velocidad LAN (bench-net)",
                    "Run LAN benchmark (bench-net)",
                ),
                lang.t(
                    "RTT, jitter y Mbps reales sobre mTLS",
                    "Real mTLS RTT, jitter, and Mbps",
                ),
            ),
            SelectOption::with_detail(
                lang.t("Claves de Apps / Agentes", "App / Agent keys"),
                lang.t(
                    "Crear o revocar claves spdr-*",
                    "Create or revoke spdr-* keys",
                ),
            ),
            SelectOption::with_detail(
                lang.t("Equipos emparejados", "Paired devices"),
                lang.t(
                    "Ver lista / probar red / revocar",
                    "View list / benchmark / revoke",
                ),
            ),
            SelectOption::with_detail(
                lang.t("Diagnóstico (Doctor)", "Diagnostics (Doctor)"),
                lang.t("Motores, LAN y firewall", "Engines, LAN, and firewall"),
            ),
            SelectOption::with_detail(
                lang.t("Configuración e información", "Settings & system info"),
                lang.t(
                    "Rol, presets, puertos, rutas",
                    "Role, presets, ports, paths",
                ),
            ),
            SelectOption::new(lang.t("Salir", "Exit")),
        ];

        match select_inline(
            theme,
            *lang,
            lang.t("¿Qué quieres hacer?", "What would you like to do?"),
            &opts,
            0,
            true,
            false,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::ToggleLang => {
                *lang = lang.toggle();
                Ok(FlowExit::ReturnToMenu)
            }
            SelectOutcome::Selected(0) => run_start_coordinator_picker(paths, theme, *lang),
            SelectOutcome::Selected(1) => run_interactive_pair_join(paths, theme, *lang),
            SelectOutcome::Selected(2) => run_interactive_bench_net(paths, None, theme, *lang),
            SelectOutcome::Selected(3) => run_agents_menu(paths, theme, *lang),
            SelectOutcome::Selected(4) => run_peers_menu(paths, true, theme, *lang),
            SelectOutcome::Selected(5) => run_doctor_view(paths, theme, *lang),
            SelectOutcome::Selected(6) => run_settings_and_info_submenu(paths, theme, lang),
            SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::Interrupt => {
                Ok(FlowExit::ExitApp)
            }
        }
    }
}

fn run_start_coordinator_picker(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let opts = vec![
        SelectOption::with_detail(
            lang.t("Iniciar y abrir Panel Web", "Start & open Web Panel"),
            lang.t(
                "Abre el panel en tu navegador",
                "Opens the panel in your browser",
            ),
        ),
        SelectOption::with_detail(
            lang.t(
                "Iniciar con Panel Web en espera",
                "Start with Web Panel ready",
            ),
            lang.t(
                "Pulsa [O] cuando quieras abrirlo",
                "Press [O] anytime to open it",
            ),
        ),
        SelectOption::with_detail(
            lang.t(
                "Iniciar solo headless (--no-ui)",
                "Start headless only (--no-ui)",
            ),
            lang.t(
                "Sin puerto de Panel Web ni local.token",
                "No Web Panel port or local.token",
            ),
        ),
        SelectOption::new(lang.t("Volver", "Back")),
    ];
    match select_inline(
        theme,
        lang,
        lang.t(
            "Modo de arranque del Coordinador:",
            "Coordinator launch mode:",
        ),
        &opts,
        1,
        false,
        true,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::Selected(0) => run_live_coordinator_console(paths, theme, lang, true, false),
        SelectOutcome::Selected(1) => {
            run_live_coordinator_console(paths, theme, lang, false, false)
        }
        SelectOutcome::Selected(2) => run_live_coordinator_console(paths, theme, lang, false, true),
        SelectOutcome::Interrupt => Ok(FlowExit::ExitApp),
        _ => Ok(FlowExit::ReturnToMenu),
    }
}

fn run_coordinator_tools_submenu(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    loop {
        clear_view();
        let opts = vec![
            SelectOption::new(lang.t(
                "Unirse a otro PC (pair join)",
                "Join another PC (pair join)",
            )),
            SelectOption::new(lang.t(
                "Probar velocidad LAN (bench-net)",
                "Run LAN benchmark (bench-net)",
            )),
            SelectOption::new(lang.t(
                "Claves de Apps / Agentes (spdr-*)",
                "App / Agent keys (spdr-*)",
            )),
            SelectOption::new(lang.t(
                "Iniciar modo Coordinador / Ambos",
                "Start Coordinator / Both mode",
            )),
            SelectOption::new(lang.t("Información del sistema (info)", "System info (info)")),
            SelectOption::new(lang.t("Volver", "Back")),
        ];
        match select_inline(
            theme,
            lang,
            lang.t(
                "Herramientas de Coordinador y sistema:",
                "Coordinator & system tools:",
            ),
            &opts,
            0,
            false,
            true,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::Selected(0) => {
                if let FlowExit::ExitApp = run_interactive_pair_join(paths, theme, lang)? {
                    return Ok(FlowExit::ExitApp);
                }
            }
            SelectOutcome::Selected(1) => {
                if let FlowExit::ExitApp = run_interactive_bench_net(paths, None, theme, lang)? {
                    return Ok(FlowExit::ExitApp);
                }
            }
            SelectOutcome::Selected(2) => {
                if let FlowExit::ExitApp = run_agents_menu(paths, theme, lang)? {
                    return Ok(FlowExit::ExitApp);
                }
            }
            SelectOutcome::Selected(3) => {
                if let FlowExit::ExitApp = run_start_coordinator_picker(paths, theme, lang)? {
                    return Ok(FlowExit::ExitApp);
                }
            }
            SelectOutcome::Selected(4) => run_info_view(paths, theme, lang),
            SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
            _ => return Ok(FlowExit::ReturnToMenu),
        }
    }
}

fn run_settings_and_info_submenu(
    paths: &RouterPaths,
    theme: Theme,
    lang: &mut Lang,
) -> Result<FlowExit, String> {
    let opts = vec![
        SelectOption::new(lang.t("Configuración del nodo", "Node settings")),
        SelectOption::new(lang.t("Información del sistema (info)", "System info (info)")),
        SelectOption::new(lang.t("Volver", "Back")),
    ];
    match select_inline(
        theme,
        *lang,
        lang.t("Configuración e información:", "Settings & system info:"),
        &opts,
        0,
        false,
        true,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::Selected(0) => run_settings_menu(paths, theme, lang),
        SelectOutcome::Selected(1) => {
            run_info_view(paths, theme, *lang);
            Ok(FlowExit::ReturnToMenu)
        }
        SelectOutcome::Interrupt => Ok(FlowExit::ExitApp),
        _ => Ok(FlowExit::ReturnToMenu),
    }
}

/// View C — Local control menu when another `speedia-router` daemon already holds `InstanceLock`.
fn run_view_c_daemon_running(
    paths: &RouterPaths,
    snap: &EnvSnapshot,
    theme: Theme,
    lang: &mut Lang,
) -> Result<FlowExit, String> {
    let is_paused = snap
        .runtime_snap
        .as_ref()
        .is_some_and(|s| s.local_worker_paused);
    let pause_label = if is_paused {
        lang.t("Reanudar este nodo", "Resume this node")
    } else {
        lang.t("Pausar este nodo", "Pause this node")
    };
    let is_coord = !matches!(
        snap.runtime_snap.as_ref().map_or(snap.cfg.mode, |s| s.mode),
        NodeMode::Worker
    );

    let mut opts = vec![
        SelectOption::with_detail(
            lang.t("Ver monitor en vivo", "Open live monitor"),
            lang.t(
                "Actualización continua del demonio activo",
                "Live refresh of running daemon",
            ),
        ),
        SelectOption::with_detail(
            pause_label,
            lang.t(
                "Aplica en vivo al demonio activo",
                "Applies live to running daemon",
            ),
        ),
        SelectOption::new(lang.t("Equipos emparejados", "Paired devices")),
        SelectOption::new(lang.t("Diagnóstico (Doctor)", "Diagnostics (Doctor)")),
    ];
    if is_coord {
        opts.push(SelectOption::new(lang.t(
            "Probar velocidad LAN (bench-net)",
            "Run LAN benchmark (bench-net)",
        )));
    }
    opts.push(SelectOption::new(lang.t("Salir", "Exit")));

    match select_inline(
        theme,
        *lang,
        lang.t(
            "Ya hay un demonio SpeedIA Router en ejecución:",
            "A SpeedIA Router daemon is already running:",
        ),
        &opts,
        0,
        true,
        false,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::ToggleLang => {
            *lang = lang.toggle();
            Ok(FlowExit::ReturnToMenu)
        }
        SelectOutcome::Selected(0) => run_running_daemon_monitor(paths, theme, *lang),
        SelectOutcome::Selected(1) => {
            if let Err(err) = run_pause_resume(paths, None, !is_paused, false) {
                show_error_and_wait(theme, *lang, &err);
            }
            Ok(FlowExit::ReturnToMenu)
        }
        SelectOutcome::Selected(2) => run_peers_menu(paths, is_coord, theme, *lang),
        SelectOutcome::Selected(3) => run_doctor_view(paths, theme, *lang),
        SelectOutcome::Selected(4) if is_coord => {
            run_interactive_bench_net(paths, None, theme, *lang)
        }
        SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::Interrupt => {
            Ok(FlowExit::ExitApp)
        }
    }
}

/// View D — Explicit fail-closed recovery guide when `paired_peers.json` or `api_agents.json` is locked.
fn run_view_d_fail_closed(
    paths: &RouterPaths,
    snap: &EnvSnapshot,
    theme: Theme,
    lang: &mut Lang,
) -> Result<FlowExit, String> {
    let mut lines = vec![theme.badge(
        Tone::Err,
        lang.t(
            "Por seguridad (fail-closed), no se permiten conexiones hasta revisar los almacenes.",
            "For safety (fail-closed), connections are blocked until trust stores are reviewed.",
        ),
    )];
    for w in &snap.warnings {
        lines.push(format!("  - {w}"));
    }
    lines.push(format!(
        "  {}: {}",
        theme.muted(lang.t("Carpeta de configuración", "Config directory")),
        paths.config_dir.display()
    ));
    print!(
        "{}",
        theme.render_panel(
            lang.t(
                "Aviso de seguridad (Almacén protegido)",
                "Security Notice (Protected Store)"
            ),
            &lines,
        )
    );

    let opts = vec![
        SelectOption::with_detail(
            lang.t(
                "Emparejar de nuevo (PC 2 Worker)",
                "Re-pair device (PC 2 Worker)",
            ),
            lang.t(
                "Disponible si el archivo corrupto ya fue puesto en cuarentena",
                "Available once a corrupt file has been quarantined",
            ),
        ),
        SelectOption::new(lang.t("Ejecutar diagnóstico (Doctor)", "Run diagnostics (Doctor)")),
        SelectOption::new(lang.t("Ver información y rutas (info)", "View system info & paths")),
        SelectOption::new(lang.t("Salir", "Exit")),
    ];
    match select_inline(
        theme,
        *lang,
        lang.t("¿Qué deseas hacer?", "What would you like to do?"),
        &opts,
        0,
        true,
        false,
    )
    .map_err(|err| err.to_string())?
    {
        SelectOutcome::ToggleLang => {
            *lang = lang.toggle();
            Ok(FlowExit::ReturnToMenu)
        }
        SelectOutcome::Selected(0) => {
            if let Err(err) =
                run_interactive_pair_listen(paths, PeerRole::Worker, None, theme, *lang)
            {
                show_error_and_wait(theme, *lang, &err);
            }
            Ok(FlowExit::ReturnToMenu)
        }
        SelectOutcome::Selected(1) => run_doctor_view(paths, theme, *lang),
        SelectOutcome::Selected(2) => {
            run_info_view(paths, theme, *lang);
            Ok(FlowExit::ReturnToMenu)
        }
        SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::Interrupt => {
            Ok(FlowExit::ExitApp)
        }
    }
}
