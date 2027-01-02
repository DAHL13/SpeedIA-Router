//! PC 2 (headless Worker) onboarding wizard, interactive pairing listener (code + SAS + 1-line
//! token), and live Worker console with single-key controls (`[P]`, `[R]`, `[Q]`).

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::cursor::MoveTo;
use crossterm::event::{KeyCode, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use speedia_router_core::{
    InstanceLock, PeerStore, RouterPaths, load_router_config, now_unix_ms, read_pause_control,
    save_router_config, write_pause_control,
};
use speedia_router_net::{
    CheckStatus, DoctorOptions, LanPolicy, MdnsAnnouncer, MdnsConfig, MtlsConfig, MtlsServer,
    NetError, NodeIdentity, PAIRING_WINDOW_TTL_SECS, PairingConfig, PairingFlow, PairingServer,
    SasPromptContext, SystemClock, WorkerAgent, WorkerConfig, is_private_lan_ip, run_doctor,
    select_system_lan_interfaces,
};
use speedia_router_protocol::{
    DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, EngineKind, NodeMode, NodeRuntimeState,
    PeerRole, validate_display_name,
};
use zeroize::Zeroizing;

use super::i18n::Lang;
use super::theme::{CYAN_PRIMARY, STATUS_OK, STATUS_WARN, Theme, Tone};
use super::widgets::{
    ConfirmOutcome, RawModeGuard, SelectOption, SelectOutcome, SpinnerGuard, TextOutcome,
    clear_and_spin, clear_view, confirm_inline, poll_key_press, prompt_text_inline, select_inline,
    show_error_and_wait, truncate_chars,
};
use crate::cli::serve::{
    RuntimeStateGuard, build_runtime_snapshot, remove_stale_local_token_if_regular,
    shutdown_signal, spawn_runtime_control_sync_task, write_runtime_snapshot_logged,
};
use crate::cli::{build_async_runtime, build_multi_thread_runtime, default_node_display_name};

/// Outcome of an interactive sub-flow so the top-level menu knows whether to stay or exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowExit {
    ReturnToMenu,
    ExitApp,
}

#[derive(Debug, Clone)]
struct ConnectedPeerEntry {
    display_name: String,
    peer_addr: SocketAddr,
}

struct PeerSessionTrackerGuard {
    map: Arc<Mutex<BTreeMap<String, ConnectedPeerEntry>>>,
    node_id: String,
}

impl Drop for PeerSessionTrackerGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.map.lock() {
            guard.remove(&self.node_id);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerHotkey {
    TogglePause,
    RefreshModels,
    Quit,
}

/// Guided setup wizard tailored for PC 2 (GPU desktop / Linux mini-PC without desktop GUI).
pub(crate) fn run_worker_onboarding(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let (mut cfg, cfg_warn) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;

    // Step 1: Verify local inference engines and physical private-LAN interface.
    loop {
        let title = lang.t(
            "Paso 1/3 · Motores locales y red LAN",
            "Step 1/3 · Local engines & LAN",
        );
        let doctor = clear_and_spin(
            theme,
            lang.t(
                "Comprobando motores locales y red LAN...",
                "Checking local engines & LAN...",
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
                    peer: None,
                    lan_policy: LanPolicy::strict_private_lan(),
                    probe_timeout: Duration::from_secs(2),
                }))
                .map_err(|err| err.to_string())
            },
        )?;
        clear_view();

        let mut lines = Vec::new();
        if let Some(ref w) = cfg_warn {
            lines.push(theme.badge(Tone::Warn, w));
        }

        let mut any_engine_ready = false;
        for eng in &doctor.engines {
            let name = match eng.engine {
                EngineKind::LlamaCpp => "llama-server",
                EngineKind::Ollama => "Ollama",
            };
            let (tone, summary) = if eng.status == CheckStatus::Ok && eng.models_count > 0 {
                any_engine_ready = true;
                (
                    Tone::Ok,
                    format!(
                        "{name:<12} 127.0.0.1:{:<5} · {} ({} {})",
                        eng.port,
                        lang.runtime_state_label(eng.state),
                        eng.models_count,
                        lang.t("modelos", "models")
                    ),
                )
            } else if eng.auth_required {
                (
                    Tone::Warn,
                    format!(
                        "{name:<12} 127.0.0.1:{:<5} · {}",
                        eng.port,
                        lang.t(
                            "requiere autorización (SpeedIA Desktop)",
                            "auth required (SpeedIA Desktop)"
                        )
                    ),
                )
            } else {
                (
                    Tone::Muted,
                    format!(
                        "{name:<12} 127.0.0.1:{:<5} · {}",
                        eng.port,
                        lang.t("no detectado", "not detected")
                    ),
                )
            };
            lines.push(theme.badge(tone, &summary));
        }

        if let Some(primary) = doctor.lan_interfaces.selected.first() {
            lines.push(theme.badge(
                Tone::Ok,
                &format!(
                    "{}: {} ({})",
                    lang.t("Red LAN privada", "Private LAN"),
                    primary.ip,
                    primary.name
                ),
            ));
        } else {
            lines.push(theme.badge(
                Tone::Warn,
                lang.t(
                    "No se detectó una interfaz LAN física elegible (revisa Wi-Fi / Ethernet)",
                    "No eligible physical LAN interface detected (check Wi-Fi / Ethernet)",
                ),
            ));
        }

        print!("{}", theme.render_panel(title, &lines));

        if !any_engine_ready {
            println!(
                "  {}\n",
                theme.badge(
                    Tone::Warn,
                    lang.t(
                        "Inicia Ollama (`ollama serve`) o `llama-server` en 127.0.0.1, o continúa para emparejar primero.",
                        "Start Ollama (`ollama serve`) or `llama-server` on 127.0.0.1, or continue to pair first."
                    )
                )
            );
            let opts = vec![
                SelectOption::new(lang.t("Reintentar detección", "Retry detection")),
                SelectOption::new(lang.t(
                    "Configurar puerto personalizado (llama-server / Ollama)",
                    "Configure custom engine port (llama-server / Ollama)",
                )),
                SelectOption::new(lang.t(
                    "Continuar de todas formas (emparejar primero)",
                    "Continue anyway (pair first)",
                )),
                SelectOption::new(lang.t("Volver", "Back")),
            ];
            match select_inline(
                theme,
                lang,
                lang.t("¿Cómo deseas continuar?", "How would you like to proceed?"),
                &opts,
                0,
                false,
                true,
            )
            .map_err(|err| err.to_string())?
            {
                SelectOutcome::Selected(0) => continue,
                SelectOutcome::Selected(1) => {
                    if let FlowExit::ExitApp =
                        edit_engine_ports_inline(paths, &mut cfg, theme, lang)?
                    {
                        return Ok(FlowExit::ExitApp);
                    }
                    continue;
                }
                SelectOutcome::Selected(2) => break,
                SelectOutcome::Selected(_)
                | SelectOutcome::Cancelled
                | SelectOutcome::ToggleLang => {
                    return Ok(FlowExit::ReturnToMenu);
                }
                SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
            }
        } else {
            // If multiple physical interfaces exist and none is explicitly preferred yet, offer quick picker.
            if doctor.lan_interfaces.selected.len() > 1 && cfg.preferred_lan_interface.is_none() {
                let mut opts: Vec<SelectOption> = doctor
                    .lan_interfaces
                    .selected
                    .iter()
                    .map(|iface| {
                        let tag = if iface.is_default_route {
                            lang.t(
                                "Ruta por defecto · Recomendada",
                                "Default route · Recommended",
                            )
                        } else {
                            lang.t("Interfaz física LAN", "Physical LAN interface")
                        };
                        SelectOption::with_detail(format!("{} ({})", iface.name, iface.ip), tag)
                    })
                    .collect();
                opts.push(SelectOption::new(lang.t(
                    "Automática (sin fijar interfaz)",
                    "Automatic (do not pin interface)",
                )));

                match select_inline(
                    theme,
                    lang,
                    lang.t(
                        "Se detectaron varias interfaces LAN físicas. ¿Cuál prefieres usar?",
                        "Multiple physical LAN interfaces detected. Which one do you prefer?",
                    ),
                    &opts,
                    0,
                    false,
                    true,
                )
                .map_err(|err| err.to_string())?
                {
                    SelectOutcome::Selected(idx) if idx < doctor.lan_interfaces.selected.len() => {
                        cfg.preferred_lan_interface =
                            Some(doctor.lan_interfaces.selected[idx].name.clone());
                    }
                    SelectOutcome::Selected(_) => {}
                    SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
                        return Ok(FlowExit::ReturnToMenu);
                    }
                    SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
                }
            }
            break;
        }
    }

    // Step 2: Display name (on first boot) and persist Worker role.
    clear_view();
    let name_opt = if !paths.node_identity_path().exists() {
        let suggested = default_node_display_name("PC-GPU");
        println!(
            "{}",
            theme.render_panel(
                lang.t("Paso 2/3 · Nombre de este PC", "Step 2/3 · Name this PC"),
                &[theme.muted(lang.t(
                    "Este nombre aparecerá en tu PC principal al elegir dónde ejecutar modelos.",
                    "This name will appear on your main PC when choosing where to run models.",
                ))],
            )
        );
        loop {
            match prompt_text_inline(
                theme,
                lang,
                lang.t("Nombre visible del nodo:", "Node display name:"),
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
                    break Some(val);
                }
                TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
                TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
            }
        }
    } else {
        None
    };

    cfg.mode = NodeMode::Worker;
    if let Err(err) = save_router_config(&paths.router_config_path(), &cfg) {
        println!(
            "\n  {}",
            theme.badge(
                Tone::Warn,
                &format!(
                    "{}: {err}",
                    lang.t(
                        "No se pudo guardar router_config.json (continuando)",
                        "Could not save router_config.json (continuing)"
                    )
                )
            )
        );
    }

    // Step 3: Pair with PC 1 via code + SAS or 1-line CLI token.
    match run_interactive_pair_listen(paths, PeerRole::Worker, name_opt, theme, lang)? {
        PairListenResult::Paired => {}
        PairListenResult::Cancelled => return Ok(FlowExit::ReturnToMenu),
    }

    // Offer immediate start of live Worker console (1 Enter to go live!).
    loop {
        let opts = vec![
            SelectOption::with_detail(
                lang.t("Iniciar Worker ahora", "Start Worker now"),
                lang.t(
                    "Modo headless activo con controles [P]/[R]/[Q]",
                    "Headless live mode with [P]/[R]/[Q] controls",
                ),
            ),
            SelectOption::new(lang.t("Emparejar otro PC", "Pair another PC")),
            SelectOption::new(lang.t("Volver al menú principal", "Back to main menu")),
        ];
        match select_inline(
            theme,
            lang,
            lang.t("¡Listo! ¿Qué quieres hacer ahora?", "All set! What next?"),
            &opts,
            0,
            false,
            true,
        )
        .map_err(|err| err.to_string())?
        {
            SelectOutcome::Selected(0) => return run_live_worker_console(paths, theme, lang),
            SelectOutcome::Selected(1) => {
                let _ = run_interactive_pair_listen(paths, PeerRole::Worker, None, theme, lang)?;
            }
            SelectOutcome::Selected(_) | SelectOutcome::Cancelled | SelectOutcome::ToggleLang => {
                return Ok(FlowExit::ReturnToMenu);
            }
            SelectOutcome::Interrupt => return Ok(FlowExit::ExitApp),
        }
    }
}

pub(crate) enum PairListenResult {
    Paired,
    Cancelled,
}

/// Opens an ephemeral 120-second pairing window with clean copyable code + 1-line token
/// (cooked mode during wait so mouse selection works smoothly) and interactive SAS confirmation.
pub(crate) fn run_interactive_pair_listen(
    paths: &RouterPaths,
    role: PeerRole,
    display_name_override: Option<String>,
    theme: Theme,
    lang: Lang,
) -> Result<PairListenResult, String> {
    let spinner = SpinnerGuard::clear_and_start(
        theme,
        lang.t(
            "Abriendo ventana segura de emparejamiento mTLS...",
            "Opening secure mTLS pairing window...",
        ),
    );

    let (cfg, _) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;
    let display_name =
        display_name_override.unwrap_or_else(|| default_node_display_name("SpeedIA Worker"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);

    let bind_addr = SocketAddr::from(([0, 0, 0, 0], cfg.lan_port));
    let policy = LanPolicy::strict_private_lan();
    policy
        .validate_bind_addr(bind_addr)
        .map_err(|err| err.to_string())?;

    let rt = build_async_runtime()?;
    rt.block_on(async move {
        let clock = Arc::new(SystemClock);
        let server = PairingServer::bind(
            bind_addr,
            Arc::clone(&identity),
            peers,
            role,
            clock,
            PairingConfig {
                lan_policy: policy,
                ..PairingConfig::default()
            },
        )
        .await
        .map_err(|err| err.to_string())?;

        let bound_port = server.local_addr().port();
        let selection = select_system_lan_interfaces(cfg.preferred_lan_interface.as_deref())
            .map_err(|err| err.to_string())?;
        let Some(lan_ip) = selection.primary_ip() else {
            return Err(lang
                .t(
                    "No se pudo detectar una IP LAN privada física. Configura una interfaz en Configuración del nodo.",
                    "Could not auto-detect a physical private-LAN IP. Select an interface in Node Settings.",
                )
                .to_owned());
        };
        let advertise_addr = SocketAddr::new(lan_ip, bound_port);

        let _mdns = if cfg.mdns_enabled {
            let mdns_cfg = MdnsConfig {
                enabled: true,
                preferred_interface: cfg.preferred_lan_interface.clone(),
                lan_policy: policy,
            };
            let explicit_ip = [advertise_addr.ip()];
            MdnsAnnouncer::start(
                &mdns_cfg,
                identity.node_id(),
                identity.display_name(),
                role,
                bound_port,
                Some(&explicit_ip),
            )
            .ok()
        } else {
            None
        };

        let opened = server
            .open_window(advertise_addr)
            .map_err(|err| err.to_string())?;
        drop(spinner);
        clear_view();

        let manual_code_display = Zeroizing::new(opened.manual_code.expose_formatted());
        let formatted_spaced = format_spaced_code(manual_code_display.as_str());
        let role_tag = lang.role_label(role);
        let title = format!(
            "{} ({role_tag})",
            lang.t("Emparejar este PC", "Pair this PC")
        );

        let panel_lines = vec![
            format!(
                "{}: {}   {}: {}",
                theme.muted(lang.t("Nombre", "Name")),
                theme.bright(identity.display_name()),
                theme.muted("LAN"),
                theme.bright(&opened.advertise_addr.to_string())
            ),
            format!(
                "{}: {} s ({} 5 {})   {}: {}",
                theme.muted(lang.t("Ventana", "Window")),
                PAIRING_WINDOW_TTL_SECS,
                lang.t("máx.", "max"),
                lang.t("intentos", "attempts"),
                theme.muted("mDNS"),
                if cfg.mdns_enabled {
                    lang.t("activo (solo presencia)", "enabled (presence only)")
                } else {
                    lang.t("desactivado", "disabled")
                }
            ),
            String::new(),
            theme.bright(lang.t(
                "Opción A — En la app de tu PC principal (+ Añadir PC):",
                "Option A — In your main PC app (+ Add PC):",
            )),
            format!(
                "  {}:  {}",
                theme.muted(lang.t("Código", "Code")),
                theme.paint(&formatted_spaced, CYAN_PRIMARY, true)
            ),
            String::new(),
            theme.bright(lang.t(
                "Opción B — Token de 1 línea para pegar (CLI / SSH):",
                "Option B — 1-line token to paste (CLI / SSH):",
            )),
            format!("  {}", opened.cli_token.expose_token_str()),
        ];
        drop(manual_code_display);

        print!("{}", theme.render_panel(&title, &panel_lines));
        println!(
            "  {}\n",
            theme.badge(
                Tone::Accent,
                lang.t(
                    "Esperando conexión segura en LAN privada... (Ctrl+C para cancelar)",
                    "Waiting for secure peer on private LAN... (Ctrl+C to cancel)",
                )
            )
        );
        let _ = io::stdout().flush();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(PAIRING_WINDOW_TTL_SECS);
        loop {
            if !server.is_window_open() {
                show_error_and_wait(
                    theme,
                    lang,
                    lang.t(
                        "Ventana de emparejamiento cerrada (expirada o bloqueada).",
                        "Pairing window closed (expired or locked out).",
                    ),
                );
                return Ok(PairListenResult::Cancelled);
            }

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                show_error_and_wait(
                    theme,
                    lang,
                    lang.t(
                        "La ventana de emparejamiento expiró tras 120 segundos.",
                        "Pairing window expired after 120 seconds.",
                    ),
                );
                return Ok(PairListenResult::Cancelled);
            }

            let sas_theme = theme;
            let sas_lang = lang;
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    println!(
                        "\n  {}\n",
                        theme.badge(
                            Tone::Muted,
                            lang.t("Emparejamiento cancelado.", "Pairing cancelled.")
                        )
                    );
                    return Ok(PairListenResult::Cancelled);
                }
                _ = tokio::time::sleep(remaining) => {
                    show_error_and_wait(
                        theme,
                        lang,
                        lang.t(
                            "La ventana de emparejamiento expiró tras 120 segundos.",
                            "Pairing window expired after 120 seconds.",
                        ),
                    );
                    return Ok(PairListenResult::Cancelled);
                }
                res = server.accept_one_attempt(move |ctx| confirm_sas_interactive_tui(ctx, sas_theme, sas_lang)) => {
                    match res {
                        Ok(outcome) => {
                            let flow_name = match outcome.flow {
                                PairingFlow::ManualSas => lang.t("Código + SAS", "Code + SAS"),
                                PairingFlow::CliToken => lang.t("Token CLI", "CLI token"),
                            };
                            println!(
                                "\n  {}\n",
                                theme.badge(
                                    Tone::Ok,
                                    &format!(
                                        "{} '{}' (node_id: {}, {flow_name})",
                                        lang.t("Emparejado con", "Paired with"),
                                        outcome.peer.display_name,
                                        outcome.peer.node_id
                                    )
                                )
                            );
                            return Ok(PairListenResult::Paired);
                        }
                        Err(NetError::PairingLockedOut { remaining_secs }) => {
                            show_error_and_wait(
                                theme,
                                lang,
                                &format!(
                                    "{} ({remaining_secs}s).",
                                    lang.t(
                                        "Bloqueo temporal tras 5 intentos fallidos",
                                        "Locked out after 5 failed attempts"
                                    )
                                ),
                            );
                            return Ok(PairListenResult::Cancelled);
                        }
                        Err(NetError::PairingWindowExpired) => {
                            show_error_and_wait(
                                theme,
                                lang,
                                lang.t(
                                    "La ventana de emparejamiento expiró tras 120 segundos.",
                                    "Pairing window expired after 120 seconds.",
                                ),
                            );
                            return Ok(PairListenResult::Cancelled);
                        }
                        Err(NetError::PairingSasRejected) => {
                            show_error_and_wait(
                                theme,
                                lang,
                                lang.t(
                                    "Verificación SAS rechazada; ventana cerrada por seguridad.",
                                    "SAS verification rejected; window closed for safety.",
                                ),
                            );
                            return Ok(PairListenResult::Cancelled);
                        }
                        Err(NetError::PairingWindowClosed) => {
                            return Ok(PairListenResult::Cancelled);
                        }
                        Err(err) => {
                            println!(
                                "  {}",
                                theme.badge(
                                    Tone::Warn,
                                    &format!(
                                        "{}: {err}",
                                        lang.t("Intento rechazado", "Attempt rejected")
                                    )
                                )
                            );
                        }
                    }
                }
            }
        }
    })
}

pub(crate) async fn confirm_sas_interactive_tui(
    ctx: SasPromptContext,
    theme: Theme,
    lang: Lang,
) -> bool {
    tokio::task::spawn_blocking(move || {
        let lines = vec![
            format!(
                "{}: {} ({})",
                theme.muted(lang.t("Equipo", "Device")),
                theme.bright(&ctx.peer_display_name),
                ctx.peer_addr
            ),
            format!("{}: {}", theme.muted("Node ID"), ctx.peer_node_id),
            format!(
                "{}: {}",
                theme.muted(lang.t("Código SAS", "SAS code")),
                theme.paint(&ctx.sas_code, CYAN_PRIMARY, true)
            ),
        ];
        print!(
            "{}",
            theme.render_panel(
                lang.t(
                    "Confirmación anti-MITM (SAS)",
                    "Anti-MITM Verification (SAS)",
                ),
                &lines,
            )
        );
        matches!(
            confirm_inline(
                theme,
                lang,
                lang.t(
                    "¿Coincide este código SAS con la pantalla del otro PC?",
                    "Does this SAS code match the other PC's screen?",
                ),
                true,
            ),
            Ok(ConfirmOutcome::Yes)
        )
    })
    .await
    .unwrap_or(false)
}

/// Interactive headless Worker live console (`[P]` Pause/Resume, `[R]` Refresh models, `[Q]` Stop).
pub(crate) fn run_live_worker_console(
    paths: &RouterPaths,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let startup_spinner = SpinnerGuard::clear_and_start(
        theme,
        lang.t(
            "Iniciando Worker mTLS y sondeando motores locales...",
            "Starting mTLS Worker & probing local engines...",
        ),
    );

    let (cfg, _) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;
    let bind_addr = SocketAddr::from(([0, 0, 0, 0], cfg.lan_port));
    let policy = LanPolicy::strict_private_lan();
    policy
        .validate_bind_addr(bind_addr)
        .map_err(|err| err.to_string())?;

    let _instance_lock = InstanceLock::acquire(&paths.config_dir).map_err(|e| e.to_string())?;
    remove_stale_local_token_if_regular(&paths.local_token_path());

    let display_name = default_node_display_name("SpeedIA Worker");
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);

    let worker_cfg = WorkerConfig {
        llama_server_port: cfg.local_engines.llama_server_port,
        llama_port_explicit: cfg.local_engines.llama_server_port != DEFAULT_LLAMA_SERVER_PORT,
        ollama_port: cfg.local_engines.ollama_port,
        ollama_port_explicit: cfg.local_engines.ollama_port != DEFAULT_OLLAMA_PORT,
        read_desktop_metadata: cfg.local_engines.read_desktop_metadata,
        desktop_config_dir_override: cfg.desktop_config_dir.as_deref().map(PathBuf::from),
        ..WorkerConfig::default()
    };
    let worker =
        Arc::new(WorkerAgent::new(Arc::clone(&identity), worker_cfg).map_err(|e| e.to_string())?);

    let pause_path = paths.pause_control_path();
    let initial_pause_ctrl = read_pause_control(&pause_path).ok().flatten();
    if let Some(ctrl) = initial_pause_ctrl
        && ctrl.paused
    {
        worker.set_paused(true);
    }
    let initial_worker_paused = worker.is_paused();

    let runtime_path = paths.runtime_state_path();
    let _runtime_guard = RuntimeStateGuard(runtime_path.clone());

    let preferred_iface = cfg.preferred_lan_interface.clone();
    let mdns_enabled = cfg.mdns_enabled;
    let max_in_flight = cfg.max_in_flight_per_worker.max(1);

    let rt = build_multi_thread_runtime()?;
    rt.block_on(async move {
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

        let bound_port = server.local_addr().port();
        let lan_display_ip = select_system_lan_interfaces(preferred_iface.as_deref())
            .ok()
            .and_then(|s| s.primary_ip())
            .map(|ip| format!("{ip}:{bound_port}"))
            .unwrap_or_else(|| server.local_addr().to_string());

        let mut mdns_opt = if mdns_enabled {
            let mdns_cfg = MdnsConfig {
                enabled: true,
                preferred_interface: preferred_iface.clone(),
                lan_policy: policy,
            };
            let explicit_ip = if is_private_lan_ip(bind_addr.ip()) {
                Some(vec![bind_addr.ip()])
            } else {
                None
            };
            MdnsAnnouncer::start(
                &mdns_cfg,
                identity.node_id(),
                identity.display_name(),
                PeerRole::Worker,
                bound_port,
                explicit_ip.as_deref(),
            )
            .ok()
        } else {
            None
        };

        let _ = worker.probe_inventory().await;
        let initial_snap = build_runtime_snapshot(
            NodeMode::Worker,
            &identity,
            Some(server.local_addr().to_string()),
            None,
            None,
            Some(&worker),
        );
        write_runtime_snapshot_logged(&runtime_path, &initial_snap);

        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        let sync_task = spawn_runtime_control_sync_task(
            pause_path.clone(),
            runtime_path,
            NodeMode::Worker,
            Arc::clone(&identity),
            Some(server.local_addr().to_string()),
            None,
            None,
            Arc::clone(&worker),
            None,
            initial_pause_ctrl,
            initial_worker_paused,
            shutdown_rx.clone(),
        );

        let connected_peers: Arc<Mutex<BTreeMap<String, ConnectedPeerEntry>>> =
            Arc::new(Mutex::new(BTreeMap::new()));

        let key_stop = Arc::new(AtomicBool::new(false));
        let (key_tx, mut key_rx) = tokio::sync::mpsc::unbounded_channel::<WorkerHotkey>();
        drop(startup_spinner);
        let raw_guard = RawModeGuard::enter(true, false).map_err(|err| err.to_string())?;
        let key_thread = spawn_worker_key_thread(Arc::clone(&key_stop), key_tx);

        let mut notice: Option<(Tone, String)> = None;
        let mut render_ticker = tokio::time::interval(Duration::from_millis(750));
        render_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut revocation_ticker = tokio::time::interval(Duration::from_millis(500));
        revocation_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        render_live_worker_screen(
            theme,
            lang,
            &identity,
            &lan_display_ip,
            mdns_enabled,
            &worker,
            max_in_flight,
            &connected_peers,
            &peers,
            notice.as_ref(),
        );

        loop {
            tokio::select! {
                _ = shutdown_signal() => {
                    break;
                }
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                Some(action) = key_rx.recv() => {
                    match action {
                        WorkerHotkey::TogglePause => {
                            let next = !worker.is_paused();
                            worker.set_paused(next);
                            let _ = write_pause_control(&pause_path, next, now_unix_ms());
                            notice = Some(if next {
                                (
                                    Tone::Warn,
                                    lang.t(
                                        "Nodo pausado (las peticiones en curso terminarán limpiamente).",
                                        "Node paused (in-flight requests will drain cleanly).",
                                    )
                                    .to_owned(),
                                )
                            } else {
                                (
                                    Tone::Ok,
                                    lang.t(
                                        "Nodo reanudado y listo para recibir peticiones.",
                                        "Node resumed and ready to accept requests.",
                                    )
                                    .to_owned(),
                                )
                            });
                            render_live_worker_screen(
                                theme,
                                lang,
                                &identity,
                                &lan_display_ip,
                                mdns_enabled,
                                &worker,
                                max_in_flight,
                                &connected_peers,
                                &peers,
                                notice.as_ref(),
                            );
                        }
                        WorkerHotkey::RefreshModels => {
                            notice = Some((
                                Tone::Accent,
                                lang.t("Actualizando modelos locales...", "Refreshing local models...")
                                    .to_owned(),
                            ));
                            render_live_worker_screen(
                                theme,
                                lang,
                                &identity,
                                &lan_display_ip,
                                mdns_enabled,
                                &worker,
                                max_in_flight,
                                &connected_peers,
                                &peers,
                                notice.as_ref(),
                            );
                            let inv = worker.probe_inventory().await;
                            notice = Some((
                                Tone::Ok,
                                format!(
                                    "{}: {}",
                                    lang.t("Modelos actualizados", "Models refreshed"),
                                    inv.models.len()
                                ),
                            ));
                            render_live_worker_screen(
                                theme,
                                lang,
                                &identity,
                                &lan_display_ip,
                                mdns_enabled,
                                &worker,
                                max_in_flight,
                                &connected_peers,
                                &peers,
                                notice.as_ref(),
                            );
                        }
                        WorkerHotkey::Quit => {
                            break;
                        }
                    }
                }
                _ = render_ticker.tick() => {
                    render_live_worker_screen(
                        theme,
                        lang,
                        &identity,
                        &lan_display_ip,
                        mdns_enabled,
                        &worker,
                        max_in_flight,
                        &connected_peers,
                        &peers,
                        notice.as_ref(),
                    );
                }
                _ = revocation_ticker.tick() => {
                    let _ = server.reconcile_revocations_from_disk();
                }
                res = server.accept_pending() => {
                    match res {
                        Ok(pending) => {
                            let worker_ref = Arc::clone(&worker);
                            let tracker_ref = Arc::clone(&connected_peers);
                            tokio::spawn(async move {
                                match pending.complete_handshake().await {
                                    Ok(session) => {
                                        let peer_id = session.peer().node_id.clone();
                                        let entry = ConnectedPeerEntry {
                                            display_name: session.peer().display_name.clone(),
                                            peer_addr: session.peer_addr(),
                                        };
                                        if let Ok(mut guard) = tracker_ref.lock() {
                                            guard.insert(peer_id.clone(), entry);
                                        }
                                        let _session_guard = PeerSessionTrackerGuard {
                                            map: tracker_ref,
                                            node_id: peer_id,
                                        };
                                        if let Err(err) = worker_ref.serve_session(session).await {
                                            tracing::info!(error = %err, "worker mTLS session ended");
                                        }
                                    }
                                    Err(err) => {
                                        tracing::warn!(error = %err, "rejected incoming LAN mTLS handshake");
                                    }
                                }
                            });
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "rejected incoming LAN mTLS connection");
                        }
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
        let _ = tokio::time::timeout(Duration::from_secs(1), sync_task).await;
        Ok(FlowExit::ReturnToMenu)
    })
}

fn spawn_worker_key_thread(
    stop: Arc<AtomicBool>,
    tx: tokio::sync::mpsc::UnboundedSender<WorkerHotkey>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            match poll_key_press(Duration::from_millis(80)) {
                Ok(Some(key)) => {
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        let _ = tx.send(WorkerHotkey::Quit);
                        break;
                    }
                    match key.code {
                        KeyCode::Char('p') | KeyCode::Char('P') => {
                            let _ = tx.send(WorkerHotkey::TogglePause);
                        }
                        KeyCode::Char('r') | KeyCode::Char('R') => {
                            let _ = tx.send(WorkerHotkey::RefreshModels);
                        }
                        KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                            let _ = tx.send(WorkerHotkey::Quit);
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

#[allow(clippy::too_many_arguments)]
fn render_live_worker_screen(
    theme: Theme,
    lang: Lang,
    identity: &NodeIdentity,
    lan_display: &str,
    mdns_enabled: bool,
    worker: &WorkerAgent,
    max_in_flight: u16,
    connected_peers: &Arc<Mutex<BTreeMap<String, ConnectedPeerEntry>>>,
    peer_store: &PeerStore,
    notice: Option<&(Tone, String)>,
) {
    let inv = worker.snapshot_inventory_cached();
    let paused = worker.is_paused();
    let in_flight = worker.in_flight();

    let ollama_models: Vec<&str> = inv
        .models
        .iter()
        .filter(|m| m.engine == EngineKind::Ollama)
        .map(|m| m.id.as_str())
        .collect();
    let llama_models: Vec<&str> = inv
        .models
        .iter()
        .filter(|m| m.engine == EngineKind::LlamaCpp)
        .map(|m| m.id.as_str())
        .collect();

    let (header_tone, header_state) = if paused {
        (Tone::Warn, lang.t("Worker en pausa", "Worker paused"))
    } else if inv.models.is_empty() {
        (
            Tone::Warn,
            lang.t(
                "Worker activo (sin modelos detectados)",
                "Worker active (no models detected)",
            ),
        )
    } else {
        (Tone::Ok, lang.t("Worker activo", "Worker active"))
    };

    let mut lines = Vec::new();
    lines.push(theme.badge(header_tone, header_state));
    lines.push(format!(
        "{}: {} ({})",
        theme.muted(lang.t("Nodo", "Node")),
        theme.bright(identity.display_name()),
        theme.muted(identity.node_id())
    ));
    lines.push(format!(
        "{}: {} · TLS 1.3 mTLS · mDNS {}",
        theme.muted(lang.t("Escucha", "Listen")),
        theme.bright(lan_display),
        if mdns_enabled {
            lang.t("activo", "on")
        } else {
            lang.t("desactivado", "off")
        }
    ));
    lines.push(format!(
        "{}: {} · {}: {in_flight} / {max_in_flight}",
        theme.muted(lang.t("Estado", "State")),
        theme.badge(
            if paused {
                Tone::Warn
            } else if inv.state == NodeRuntimeState::Ready {
                Tone::Ok
            } else {
                Tone::Muted
            },
            lang.runtime_state_label(inv.state)
        ),
        theme.muted(lang.t("En vuelo", "In-flight"))
    ));
    lines.push(String::new());

    // Local engines breakdown
    let ollama_line = if ollama_models.is_empty() {
        theme.badge(
            Tone::Muted,
            &format!(
                "Ollama (127.0.0.1:{}) — {}",
                worker.effective_ollama_port(),
                lang.t("sin modelos / apagado", "no models / offline")
            ),
        )
    } else {
        let preview = truncate_chars(&ollama_models.join(", "), 48);
        theme.badge(
            Tone::Ok,
            &format!(
                "Ollama (127.0.0.1:{}) — {} {}: {preview}",
                worker.effective_ollama_port(),
                ollama_models.len(),
                lang.t("modelos", "models")
            ),
        )
    };
    let llama_line = if llama_models.is_empty() {
        theme.badge(
            Tone::Muted,
            &format!(
                "llama-server (127.0.0.1:{}) — {}",
                worker.effective_llama_port(),
                lang.t("sin modelos / apagado", "no models / offline")
            ),
        )
    } else {
        let preview = truncate_chars(&llama_models.join(", "), 48);
        theme.badge(
            Tone::Ok,
            &format!(
                "llama-server (127.0.0.1:{}) — {} {}: {preview}",
                worker.effective_llama_port(),
                llama_models.len(),
                lang.t("modelos", "models")
            ),
        )
    };
    lines.push(format!(
        "{}:",
        theme.muted(lang.t("Motores locales", "Local engines"))
    ));
    lines.push(format!("  {ollama_line}"));
    lines.push(format!("  {llama_line}"));
    lines.push(String::new());

    // Connected coordinators
    let active_sessions: Vec<ConnectedPeerEntry> = connected_peers
        .lock()
        .map(|g| g.values().cloned().collect())
        .unwrap_or_default();
    let paired_count = peer_store
        .list_peers()
        .map(|list| {
            list.iter()
                .filter(|p| p.status == speedia_router_protocol::PeerStatus::Active)
                .count()
        })
        .unwrap_or(0);

    lines.push(format!(
        "{} ({} {}):",
        theme.muted(lang.t("Conexiones entrantes", "Incoming connections")),
        paired_count,
        lang.t("pares autorizados", "authorized peers")
    ));
    if active_sessions.is_empty() {
        lines.push(format!(
            "  {}",
            theme.badge(
                Tone::Muted,
                lang.t(
                    "Esperando conexión del Coordinador...",
                    "Waiting for Coordinator connection...",
                )
            )
        ));
    } else {
        for peer in &active_sessions {
            lines.push(format!(
                "  {}",
                theme.badge(
                    Tone::Ok,
                    &format!(
                        "{} ({}) · {}",
                        peer.display_name,
                        peer.peer_addr.ip(),
                        lang.t("conectado", "connected")
                    )
                )
            ));
        }
    }

    if let Some((tone, msg)) = notice {
        lines.push(String::new());
        lines.push(theme.badge(*tone, msg));
    }

    let pause_hotkey = if paused {
        lang.t("Reanudar nodo", "Resume node")
    } else {
        lang.t("Pausar nodo", "Pause node")
    };
    let footer = format!(
        "  {} {pause_hotkey}   {} {}   {} {}",
        theme.paint("[P]", STATUS_WARN, true),
        theme.paint("[R]", CYAN_PRIMARY, true),
        lang.t("Refrescar modelos", "Refresh models"),
        theme.paint("[Q]", STATUS_OK, true),
        lang.t("Detener y volver al menú", "Stop & return to menu")
    );

    let panel_title = lang.t(
        "SpeedIA Router — Consola Worker",
        "SpeedIA Router — Worker Console",
    );
    let rendered = theme.render_panel(panel_title, &lines);

    let mut stdout = io::stdout();
    let _ = queue!(stdout, MoveTo(0, 0), Clear(ClearType::All));
    for line in rendered.lines() {
        let _ = write!(stdout, "{line}\r\n");
    }
    let _ = write!(stdout, "\r\n{footer}\r\n");
    let _ = stdout.flush();
}

/// Helper to edit local engine loopback ports inline and persist them to `router_config.json`.
pub(crate) fn edit_engine_ports_inline(
    paths: &RouterPaths,
    cfg: &mut speedia_router_protocol::RouterConfigV1,
    theme: Theme,
    lang: Lang,
) -> Result<FlowExit, String> {
    let llama_default = cfg.local_engines.llama_server_port.to_string();
    match prompt_text_inline(
        theme,
        lang,
        lang.t(
            "Puerto loopback de llama-server (127.0.0.1):",
            "llama-server loopback port (127.0.0.1):",
        ),
        Some(&llama_default),
        None,
    )
    .map_err(|err| err.to_string())?
    {
        TextOutcome::Submitted(val) => {
            let port: u16 = val.parse().ok().filter(|p| *p > 0).ok_or_else(|| {
                lang.t("Puerto inválido (1-65535).", "Invalid port (1-65535).")
                    .to_owned()
            })?;
            cfg.local_engines.llama_server_port = port;
        }
        TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
        TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    }

    let ollama_default = cfg.local_engines.ollama_port.to_string();
    match prompt_text_inline(
        theme,
        lang,
        lang.t(
            "Puerto loopback de Ollama (127.0.0.1):",
            "Ollama loopback port (127.0.0.1):",
        ),
        Some(&ollama_default),
        None,
    )
    .map_err(|err| err.to_string())?
    {
        TextOutcome::Submitted(val) => {
            let port: u16 = val.parse().ok().filter(|p| *p > 0).ok_or_else(|| {
                lang.t("Puerto inválido (1-65535).", "Invalid port (1-65535).")
                    .to_owned()
            })?;
            cfg.local_engines.ollama_port = port;
        }
        TextOutcome::Cancelled => return Ok(FlowExit::ReturnToMenu),
        TextOutcome::Interrupt => return Ok(FlowExit::ExitApp),
    }

    save_router_config(&paths.router_config_path(), cfg).map_err(|err| err.to_string())?;
    Ok(FlowExit::ReturnToMenu)
}

fn format_spaced_code(code: &str) -> String {
    if let Some((left, right)) = code.split_once('-') {
        format!("{left} - {right}")
    } else {
        code.to_owned()
    }
}
