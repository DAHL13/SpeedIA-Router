//! Handlers for `worker` and `serve`.

use std::io::Read as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use speedia_router_core::{
    AgentStore, InstanceLock, NetBenchStore, PauseControlState, PeerStore, RouterPaths,
    RuntimeStateSnapshot, load_router_config, now_unix_ms, open_loopback_panel_in_browser,
    read_pause_control, remove_runtime_state, write_pause_control, write_runtime_state,
};
use speedia_router_net::{
    Coordinator, CoordinatorConfig, DEFAULT_HOURLY_BENCH_INTERVAL, LanPolicy, LocalApiConfig,
    LocalApiServer, MdnsAnnouncer, MdnsConfig, MtlsConfig, MtlsServer, NetBenchConfig,
    NetworkConfigHook, NodeIdentity, OpenAiApiServer, OpenAiServerConfig, WorkerAgent,
    WorkerConfig, is_private_lan_ip,
};
use speedia_router_protocol::{
    DEFAULT_LAN_PORT, DEFAULT_LLAMA_SERVER_PORT, DEFAULT_OLLAMA_PORT, NodeMode, PeerRole,
    RoutingPreset,
};

use super::{build_multi_thread_runtime, default_node_display_name};

pub(crate) struct WorkerCliArgs {
    pub(crate) bind: Option<SocketAddr>,
    pub(crate) name: Option<String>,
    pub(crate) llama_port: Option<u16>,
    pub(crate) ollama_port: Option<u16>,
    pub(crate) interface: Option<String>,
    pub(crate) no_mdns: bool,
    pub(crate) desktop_dir: Option<PathBuf>,
    pub(crate) parent_stdin_watchdog: bool,
}

pub(crate) struct RuntimeStateGuard(pub(crate) PathBuf);

impl Drop for RuntimeStateGuard {
    fn drop(&mut self) {
        remove_runtime_state(&self.0);
    }
}

pub(crate) fn remove_stale_local_token_if_regular(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && !meta.file_type().is_symlink()
        && meta.is_file()
    {
        let _ = std::fs::remove_file(path);
    }
}

pub(crate) async fn shutdown_signal() {
    #[cfg(unix)]
    {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = sigterm.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn spawn_parent_stdin_watchdog(shutdown_tx: tokio::sync::watch::Sender<bool>) {
    let _ = std::thread::Builder::new()
        .name("parent-stdin-watchdog".to_owned())
        .spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0_u8; 64];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        let _ = shutdown_tx.send(true);
                        break;
                    }
                    Ok(_) => continue,
                }
            }
        });
}

pub(crate) fn build_runtime_snapshot(
    mode: NodeMode,
    identity: &NodeIdentity,
    lan_addr: Option<String>,
    openai_api_addr: Option<String>,
    web_panel_port: Option<u16>,
    worker: Option<&WorkerAgent>,
) -> RuntimeStateSnapshot {
    let (local_worker_paused, local_worker_state, models_ready, in_flight) = match worker {
        Some(w) => {
            let inv = w.snapshot_inventory_cached();
            (
                w.is_paused(),
                Some(inv.state),
                inv.models.len(),
                usize::from(w.in_flight()),
            )
        }
        None => (false, None, 0, 0),
    };
    RuntimeStateSnapshot {
        pid: std::process::id(),
        mode,
        node_id: identity.node_id().to_owned(),
        display_name: identity.display_name().to_owned(),
        lan_addr,
        openai_api_addr,
        web_panel_port,
        local_worker_paused,
        local_worker_state,
        models_ready,
        in_flight,
        updated_at_unix_ms: now_unix_ms(),
    }
}

pub(crate) fn write_runtime_snapshot_logged(path: &Path, snap: &RuntimeStateSnapshot) {
    if let Err(err) = write_runtime_state(path, snap) {
        tracing::warn!(error = %err, "failed to update runtime_state.json");
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_runtime_control_sync_task(
    pause_path: PathBuf,
    runtime_path: PathBuf,
    mode: NodeMode,
    identity: Arc<NodeIdentity>,
    lan_addr: Option<String>,
    openai_api_addr: Option<String>,
    web_panel_port: Option<u16>,
    worker: Arc<WorkerAgent>,
    coord: Option<Arc<Coordinator>>,
    initial_pause_ctrl: Option<PauseControlState>,
    initial_worker_paused: bool,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut last_seen_ctrl = initial_pause_ctrl;
        let mut last_worker_paused = initial_worker_paused;
        let mut last_snap = build_runtime_snapshot(
            mode,
            &identity,
            lan_addr.clone(),
            openai_api_addr.clone(),
            web_panel_port,
            Some(&worker),
        );
        let mut interval = tokio::time::interval(Duration::from_millis(200));
        interval.tick().await;
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        let final_paused = worker.is_paused();
                        if final_paused != last_worker_paused {
                            let _ = write_pause_control(&pause_path, final_paused, now_unix_ms());
                        }
                        break;
                    }
                }
                _ = interval.tick() => {
                    let current_paused = worker.is_paused();
                    if current_paused != last_worker_paused {
                        // Local worker pause state changed in RAM (e.g. via Tray or Web Panel);
                        // persist immediately so restarts keep the user's latest choice (R4).
                        last_worker_paused = current_paused;
                        if let Ok(written) =
                            write_pause_control(&pause_path, current_paused, now_unix_ms())
                        {
                            last_seen_ctrl = Some(written);
                        }
                    } else if let Ok(Some(ctrl)) = read_pause_control(&pause_path)
                        && last_seen_ctrl != Some(ctrl)
                    {
                        last_seen_ctrl = Some(ctrl);
                        if worker.is_paused() != ctrl.paused {
                            if let Some(ref c) = coord {
                                let _ = c.set_node_paused(identity.node_id(), ctrl.paused).await;
                            } else {
                                worker.set_paused(ctrl.paused);
                            }
                            last_worker_paused = worker.is_paused();
                        }
                    }

                    let next_snap = build_runtime_snapshot(
                        mode,
                        &identity,
                        lan_addr.clone(),
                        openai_api_addr.clone(),
                        web_panel_port,
                        Some(&worker),
                    );
                    let changed_state = next_snap.local_worker_paused != last_snap.local_worker_paused
                        || next_snap.local_worker_state != last_snap.local_worker_state
                        || next_snap.models_ready != last_snap.models_ready
                        || next_snap.in_flight != last_snap.in_flight;
                    if changed_state {
                        write_runtime_snapshot_logged(&runtime_path, &next_snap);
                        last_snap = next_snap;
                    }
                }
            }
        }
    })
}

pub(crate) fn run_worker(paths: &RouterPaths, args: WorkerCliArgs) -> Result<(), String> {
    let bind_addr = args
        .bind
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], DEFAULT_LAN_PORT)));
    let policy = LanPolicy::strict_private_lan();
    policy
        .validate_bind_addr(bind_addr)
        .map_err(|err| err.to_string())?;

    let _instance_lock = InstanceLock::acquire(&paths.config_dir).map_err(|e| e.to_string())?;
    // Remove any stale local.token left behind by an earlier crashed UI daemon (A8-M14).
    remove_stale_local_token_if_regular(&paths.local_token_path());

    let display_name = args
        .name
        .unwrap_or_else(|| default_node_display_name("SpeedIA Worker"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);

    let desktop_dir_override = args.desktop_dir.or_else(|| {
        load_router_config(&paths.router_config_path())
            .ok()
            .and_then(|(cfg, _)| cfg.desktop_config_dir.as_deref().map(PathBuf::from))
    });

    let worker_cfg = WorkerConfig {
        llama_server_port: args.llama_port.unwrap_or(DEFAULT_LLAMA_SERVER_PORT),
        llama_port_explicit: args.llama_port.is_some(),
        ollama_port: args.ollama_port.unwrap_or(DEFAULT_OLLAMA_PORT),
        ollama_port_explicit: args.ollama_port.is_some(),
        read_desktop_metadata: true,
        desktop_config_dir_override: desktop_dir_override,
        ..WorkerConfig::default()
    };
    let worker =
        Arc::new(WorkerAgent::new(Arc::clone(&identity), worker_cfg).map_err(|e| e.to_string())?);

    let pause_path = paths.pause_control_path();
    let initial_pause_ctrl = match read_pause_control(&pause_path) {
        Ok(ctrl) => ctrl,
        Err(err) => {
            tracing::warn!(error = %err, "ignoring invalid pause_control.json");
            None
        }
    };
    if let Some(ctrl) = initial_pause_ctrl
        && ctrl.paused
    {
        worker.set_paused(true);
    }
    let initial_worker_paused = worker.is_paused();

    let runtime_path = paths.runtime_state_path();
    let _runtime_guard = RuntimeStateGuard(runtime_path.clone());

    let rt = build_multi_thread_runtime()?;
    rt.block_on(async move {
        let server = MtlsServer::bind(
            bind_addr,
            Arc::clone(&identity),
            peers,
            PeerRole::Worker,
            MtlsConfig {
                lan_policy: policy,
                ..MtlsConfig::default()
            },
        )
        .await
        .map_err(|err| err.to_string())?;

        let bound_port = server.local_addr().port();
        let mut mdns_opt = if !args.no_mdns {
            let mdns_cfg = MdnsConfig {
                enabled: true,
                preferred_interface: args.interface.clone(),
                lan_policy: policy,
            };
            let explicit_ip = if is_private_lan_ip(bind_addr.ip()) {
                Some(vec![bind_addr.ip()])
            } else {
                None
            };
            match MdnsAnnouncer::start(
                &mdns_cfg,
                identity.node_id(),
                identity.display_name(),
                PeerRole::Worker,
                bound_port,
                explicit_ip.as_deref(),
            ) {
                Ok(announcer) => Some(announcer),
                Err(err) => {
                    tracing::warn!(error = %err, "mDNS announcement unavailable; continuing without mDNS");
                    None
                }
            }
        } else {
            None
        };

        let inv = worker.probe_inventory().await;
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
        if args.parent_stdin_watchdog {
            spawn_parent_stdin_watchdog(shutdown_tx.clone());
        }
        let sync_task = spawn_runtime_control_sync_task(
            pause_path,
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

        println!("SpeedIA Router Worker running (headless mTLS, TLS 1.3 / ring)");
        println!("Node ID      : {}", identity.node_id());
        println!("Listening on : {}", server.local_addr());
        println!(
            "Engines      : llama-server 127.0.0.1:{} | ollama 127.0.0.1:{}",
            worker.effective_llama_port(),
            worker.effective_ollama_port()
        );
        println!("Models ready : {}", inv.models.len());
        println!(
            "mDNS         : {}",
            if args.no_mdns {
                "disabled (--no-mdns)"
            } else {
                "enabled (presence only)"
            }
        );
        println!("Press Ctrl+C to stop.");

        let mut revocation_ticker = tokio::time::interval(Duration::from_millis(500));
        revocation_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        revocation_ticker.tick().await;

        loop {
            tokio::select! {
                _ = shutdown_signal() => {
                    println!("\nShutting down worker...");
                    break;
                }
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        println!("\nShutting down worker...");
                        break;
                    }
                }
                _ = revocation_ticker.tick() => {
                    let _ = server.reconcile_revocations_from_disk();
                }
                res = server.accept_pending() => {
                    match res {
                        Ok(pending) => {
                            let worker_ref = Arc::clone(&worker);
                            tokio::spawn(async move {
                                match pending.complete_handshake().await {
                                    Ok(session) => {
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

        let _ = shutdown_tx.send(true);
        if let Some(mut ann) = mdns_opt.take() {
            ann.shutdown();
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), sync_task).await;
        Ok(())
    })
}

pub(crate) struct ServeCliArgs {
    pub(crate) mode: Option<NodeMode>,
    pub(crate) openai_port: Option<u16>,
    pub(crate) web_panel_port: Option<u16>,
    pub(crate) bind: Option<SocketAddr>,
    pub(crate) name: Option<String>,
    pub(crate) preset: Option<RoutingPreset>,
    pub(crate) preferred_node: Option<String>,
    pub(crate) allow_no_agent_key: bool,
    pub(crate) llama_port: Option<u16>,
    pub(crate) ollama_port: Option<u16>,
    pub(crate) interface: Option<String>,
    pub(crate) no_mdns: bool,
    pub(crate) desktop_dir: Option<PathBuf>,
    pub(crate) no_ui: bool,
    pub(crate) open_panel: bool,
    pub(crate) parent_stdin_watchdog: bool,
}

pub(crate) fn run_serve(paths: &RouterPaths, args: ServeCliArgs) -> Result<(), String> {
    let (mut cfg, cfg_warn) =
        load_router_config(&paths.router_config_path()).map_err(|err| err.to_string())?;
    if let Some(w) = cfg_warn {
        tracing::warn!(warning = %w, "router_config.json warning");
    }
    if let Some(m) = args.mode {
        cfg.mode = m;
    }
    if let Some(p) = args.openai_port {
        cfg.openai_api_port = p;
    }
    if let Some(wp) = args.web_panel_port {
        cfg.web_panel_port = wp;
    }
    if let Some(b) = args.bind
        && b.port() != 0
    {
        cfg.lan_port = b.port();
    }
    if let Some(lp) = args.llama_port {
        cfg.local_engines.llama_server_port = lp;
    }
    if let Some(op) = args.ollama_port {
        cfg.local_engines.ollama_port = op;
    }
    if let Some(preset) = args.preset {
        cfg.preset = preset;
    }
    if let Some(pref) = args.preferred_node {
        cfg.preferred_node_id = Some(pref);
    }
    if args.allow_no_agent_key {
        cfg.require_agent_key = false;
    }
    let force_disable_mdns = args.no_mdns;
    if let Some(iface) = args.interface.clone() {
        cfg.preferred_lan_interface = Some(iface);
    }
    cfg.validate().map_err(|err| err.to_string())?;

    let effective_desktop_dir = args
        .desktop_dir
        .or_else(|| cfg.desktop_config_dir.as_deref().map(PathBuf::from));

    if matches!(cfg.mode, NodeMode::Worker) {
        if args.open_panel {
            return Err(
                "--open-panel cannot be used with --mode worker (worker mode is headless without a Web Panel)"
                    .to_owned(),
            );
        }
        return run_worker(
            paths,
            WorkerCliArgs {
                bind: args
                    .bind
                    .or_else(|| Some(SocketAddr::from(([0, 0, 0, 0], cfg.lan_port)))),
                name: args.name,
                llama_port: args.llama_port.or_else(|| {
                    (cfg.local_engines.llama_server_port != DEFAULT_LLAMA_SERVER_PORT)
                        .then_some(cfg.local_engines.llama_server_port)
                }),
                ollama_port: args.ollama_port.or_else(|| {
                    (cfg.local_engines.ollama_port != DEFAULT_OLLAMA_PORT)
                        .then_some(cfg.local_engines.ollama_port)
                }),
                interface: cfg.preferred_lan_interface,
                no_mdns: force_disable_mdns || !cfg.mdns_enabled,
                desktop_dir: effective_desktop_dir,
                parent_stdin_watchdog: args.parent_stdin_watchdog,
            },
        );
    }

    let policy = LanPolicy::strict_private_lan();
    let bind_addr = args
        .bind
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], cfg.lan_port)));
    if matches!(cfg.mode, NodeMode::Both) {
        policy
            .validate_bind_addr(bind_addr)
            .map_err(|err| err.to_string())?;
    }

    let _instance_lock = InstanceLock::acquire(&paths.config_dir).map_err(|e| e.to_string())?;
    if args.no_ui {
        remove_stale_local_token_if_regular(&paths.local_token_path());
    }
    let pause_path = paths.pause_control_path();
    let runtime_path = paths.runtime_state_path();
    let _runtime_guard = RuntimeStateGuard(runtime_path.clone());

    let display_name = args
        .name
        .unwrap_or_else(|| default_node_display_name("SpeedIA Router"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);
    let agents =
        Arc::new(AgentStore::open(paths.api_agents_path()).map_err(|err| err.to_string())?);

    let (bench_store, bench_warn) =
        NetBenchStore::open(paths.net_bench_history_path()).map_err(|err| err.to_string())?;
    if let Some(w) = bench_warn {
        tracing::warn!(warning = %w, "net_bench_history.json warning");
    }
    let bench_store = Arc::new(bench_store);

    let effective_mode = cfg.mode;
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
        if args.parent_stdin_watchdog {
            spawn_parent_stdin_watchdog(shutdown_tx.clone());
        }
        let _connector = coord.spawn_peer_connector(shutdown_rx.clone());
        let hourly_bench_task = coord.spawn_hourly_net_bench(
            Arc::clone(&bench_store),
            NetBenchConfig::default(),
            DEFAULT_HOURLY_BENCH_INTERVAL,
            shutdown_rx.clone(),
        );

        let mdns_slot: Arc<std::sync::Mutex<Option<MdnsAnnouncer>>> =
            Arc::new(std::sync::Mutex::new(None));
        let mdns_state_key: Arc<std::sync::Mutex<(bool, Option<String>)>> =
            Arc::new(std::sync::Mutex::new((false, None)));
        let mut mtls_server_opt: Option<MtlsServer> = None;
        let mut local_worker_opt: Option<Arc<WorkerAgent>> = None;
        let mut local_poller_opt: Option<tokio::task::JoinHandle<()>> = None;
        let mut lan_bound_port: Option<u16> = None;
        let mut initial_pause_state: Option<(Option<PauseControlState>, bool)> = None;

        if matches!(effective_mode, NodeMode::Both) {
            let worker_cfg = WorkerConfig {
                llama_server_port: args.llama_port.unwrap_or(cfg.local_engines.llama_server_port),
                llama_port_explicit: args.llama_port.is_some(),
                ollama_port: args.ollama_port.unwrap_or(cfg.local_engines.ollama_port),
                ollama_port_explicit: args.ollama_port.is_some(),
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
            // Apply persisted pause_control.json BEFORE binding mTLS, OpenAI, or Local API
            // (which writes local.token) so early API pause/resume calls can never race with
            // startup initialization.
            let initial_pause_ctrl = match read_pause_control(&pause_path) {
                Ok(ctrl) => ctrl,
                Err(err) => {
                    tracing::warn!(error = %err, "ignoring invalid pause_control.json");
                    None
                }
            };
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
            lan_bound_port = Some(bound_port);

            let mdns_effective = !force_disable_mdns && cfg.mdns_enabled;
            if mdns_effective {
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
                match MdnsAnnouncer::start(
                    &mdns_cfg,
                    identity.node_id(),
                    identity.display_name(),
                    PeerRole::Worker,
                    bound_port,
                    explicit_ip.as_deref(),
                ) {
                    Ok(announcer) => {
                        if let Ok(mut slot) = mdns_slot.lock() {
                            *slot = Some(announcer);
                        }
                        if let Ok(mut key) = mdns_state_key.lock() {
                            *key = (true, cfg.preferred_lan_interface.clone());
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "mDNS announcement unavailable; continuing without mDNS");
                    }
                }
            }
            mtls_server_opt = Some(server);
        }

        let network_config_hook: NetworkConfigHook = if let Some(bound_port) = lan_bound_port {
            let slot_ref = Arc::clone(&mdns_slot);
            let key_ref = Arc::clone(&mdns_state_key);
            let id_ref = Arc::clone(&identity);
            let explicit_ip = if is_private_lan_ip(bind_addr.ip()) {
                Some(vec![bind_addr.ip()])
            } else {
                None
            };
            Arc::new(move |new_cfg| {
                if force_disable_mdns && new_cfg.mdns_enabled {
                    return true;
                }
                let desired_on = !force_disable_mdns && new_cfg.mdns_enabled;
                let desired_key = (desired_on, new_cfg.preferred_lan_interface.clone());
                let prev_key = key_ref.lock().ok().map(|g| g.clone());
                if prev_key.as_ref() == Some(&desired_key) {
                    return false;
                }
                // Tear down the existing announcer before starting a replacement.
                let previous = slot_ref.lock().ok().and_then(|mut g| g.take());
                if let Some(mut ann) = previous {
                    ann.shutdown();
                }
                if !desired_on {
                    if let Ok(mut g) = key_ref.lock() {
                        *g = desired_key;
                    }
                    return false;
                }
                let mdns_cfg = MdnsConfig {
                    enabled: true,
                    preferred_interface: new_cfg.preferred_lan_interface.clone(),
                    lan_policy: policy,
                };
                match MdnsAnnouncer::start(
                    &mdns_cfg,
                    id_ref.node_id(),
                    id_ref.display_name(),
                    PeerRole::Worker,
                    bound_port,
                    explicit_ip.as_deref(),
                ) {
                    Ok(announcer) => {
                        if let Ok(mut g) = slot_ref.lock() {
                            *g = Some(announcer);
                        }
                        if let Ok(mut g) = key_ref.lock() {
                            *g = desired_key;
                        }
                        false
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "live mDNS reconfiguration failed; restart recommended");
                        if let Ok(mut g) = key_ref.lock() {
                            *g = (false, new_cfg.preferred_lan_interface.clone());
                        }
                        true
                    }
                }
            })
        } else {
            Arc::new(move |new_cfg| force_disable_mdns && new_cfg.mdns_enabled)
        };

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

        let (panel_addr_opt, panel_task_opt, panel_bootstrap_url_opt) = if !args.no_ui {
            let (panel_server, panel_handle) = LocalApiServer::bind(
                Arc::clone(&coord),
                LocalApiConfig {
                    port: cfg.web_panel_port,
                    app_version: super::APP_VERSION.to_owned(),
                    router_config_path: Some(paths.router_config_path()),
                    local_token_path: Some(paths.local_token_path()),
                    bench_store: Some(Arc::clone(&bench_store)),
                    embedded_ui_assets: Some(crate::embedded_ui::EMBEDDED_UI_ASSETS),
                    enable_mdns_discovery: true,
                    force_disable_mdns,
                    network_config_hook: Some(network_config_hook),
                    shutdown_tx: Some(shutdown_tx.clone()),
                    ..LocalApiConfig::default()
                },
                shutdown_rx.clone(),
            )
            .await
            .map_err(|err| err.to_string())?;
            let panel_addr = panel_server.local_addr();
            let panel_task = panel_server.spawn(shutdown_rx.clone());
            let launch_url = args.open_panel.then(|| panel_handle.bootstrap_url());
            (Some(panel_addr), Some(panel_task), launch_url)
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
                pause_path,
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

        if let (Some(panel_addr), Some(launch_url)) = (panel_addr_opt, panel_bootstrap_url_opt) {
            match open_loopback_panel_in_browser(launch_url.as_str(), panel_addr.port()) {
                Ok(()) => {
                    tracing::info!(port = panel_addr.port(), "opened local Web Panel in browser");
                    println!("Web Panel    : opened in default browser (http://{panel_addr})");
                }
                Err(err) => {
                    tracing::warn!(port = panel_addr.port(), error = %err, "could not open browser");
                    eprintln!("warning: {err}");
                }
            }
        }

        println!(
            "SpeedIA Router running (mode: {:?}, ui: {})",
            effective_mode,
            if args.no_ui {
                "headless (--no-ui)"
            } else {
                "local API active (127.0.0.1)"
            }
        );
        println!("Node ID      : {}", identity.node_id());
        println!("OpenAI API   : http://{api_addr}/v1 (strictly 127.0.0.1)");
        if let Some(panel_addr) = panel_addr_opt {
            println!("Local API    : http://{panel_addr}/api/v1 (strictly 127.0.0.1)");
        }
        println!(
            "Agent auth   : {}",
            if cfg.require_agent_key {
                "required (spdr-*)"
            } else {
                "disabled (--allow-no-agent-key)"
            }
        );
        println!("Preset       : {:?}", cfg.preset);
        if let Some(ref srv) = mtls_server_opt {
            println!("LAN mTLS     : {}", srv.local_addr());
        }
        println!("Models       : {}", coord.list_models().join(", "));
        println!("Press Ctrl+C to stop.");

        if let (Some(server), Some(worker)) = (mtls_server_opt, local_worker_opt) {
            let mut revocation_ticker = tokio::time::interval(Duration::from_millis(500));
            revocation_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            revocation_ticker.tick().await;
            loop {
                tokio::select! {
                    _ = shutdown_signal() => {
                        println!("\nShutting down...");
                        break;
                    }
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            println!("\nShutting down...");
                            break;
                        }
                    }
                    _ = revocation_ticker.tick() => {
                        let _ = server.reconcile_revocations_from_disk();
                    }
                    res = server.accept_pending() => {
                        match res {
                            Ok(pending) => {
                                let w_ref = Arc::clone(&worker);
                                tokio::spawn(async move {
                                    match pending.complete_handshake().await {
                                        Ok(session) => {
                                            if let Err(err) = w_ref.serve_session(session).await {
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
        } else {
            loop {
                tokio::select! {
                    _ = shutdown_signal() => {
                        println!("\nShutting down...");
                        break;
                    }
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            println!("\nShutting down...");
                            break;
                        }
                    }
                }
            }
        }

        let _ = shutdown_tx.send(true);
        let active_mdns = mdns_slot.lock().ok().and_then(|mut g| g.take());
        if let Some(mut ann) = active_mdns {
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
        Ok(())
    })
}
