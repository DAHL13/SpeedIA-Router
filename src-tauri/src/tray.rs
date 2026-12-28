//! System tray menu (`tray-icon`) synchronized on a dedicated background thread with
//! `exiting: AtomicBool` and `sync_lock` guards to prevent deadlocks during shutdown.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use speedia_router_core::{open_loopback_panel_in_browser, take_app_focus_signal};
use speedia_router_protocol::{NodeMode, NodeRuntimeState, RoutingPreset};
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Theme, Url};

use crate::local_client::{DaemonStatusSummary, LocalDaemonClient};
use crate::supervisor::DaemonSupervisor;

const WEBVIEW_REBOOTSTRAP_AGE: Duration = Duration::from_secs(11 * 3600);

pub const TRAY_ID: &str = "main-tray";

const MENU_STATUS: &str = "status_summary";
const MENU_PRESET_BALANCED: &str = "preset_balanced";
const MENU_PRESET_FASTEST: &str = "preset_fastest";
const MENU_PRESET_PREFERRED: &str = "preset_preferred";
const MENU_TOGGLE_LOCAL_PAUSE: &str = "toggle_local_pause";
const MENU_TOGGLE_MINIMIZE: &str = "toggle_minimize_to_tray";
const MENU_OPEN_WINDOW: &str = "open_window";
const MENU_OPEN_WEB_PANEL: &str = "open_web_panel";
const MENU_QUIT: &str = "quit";

const ICON_TRAY_DARK_PNG: &[u8] = include_bytes!("../icons/tray-mono-dark.png");
const ICON_TRAY_WHITE_PNG: &[u8] = include_bytes!("../icons/tray-mono-white.png");

/// Supported tray localization matching the rest of the SpeedIA ecosystem (`es` / `en`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayLang {
    Es,
    En,
}

impl TrayLang {
    /// Detects system locale (`es` if tag starts with `es`, otherwise `en`).
    pub fn detect() -> Self {
        #[cfg(target_os = "windows")]
        {
            if let Some(tag) = detect_windows_locale() {
                return Self::from_locale_tag(&tag);
            }
        }
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(key)
                && !val.trim().is_empty()
            {
                return Self::from_locale_tag(&val);
            }
        }
        Self::En
    }

    /// Maps a POSIX or BCP-47 locale tag to [`TrayLang`].
    pub fn from_locale_tag(tag: &str) -> Self {
        let lower = tag.trim().to_ascii_lowercase();
        if lower.starts_with("es") {
            Self::Es
        } else {
            Self::En
        }
    }
}

#[cfg(target_os = "windows")]
fn detect_windows_locale() -> Option<String> {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;

    let mut buf = [0_u16; 85];
    // SAFETY: `buf` is a writable slice of UTF-16 code units with capacity 85 (`LOCALE_NAME_MAX_LENGTH`).
    let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if len <= 1 || (len as usize) > buf.len() {
        return None;
    }
    let slice = &buf[..(len as usize - 1)];
    String::from_utf16(slice).ok()
}

/// Snapshot of state rendered in the tray menu & tooltip to skip redundant updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySnapshot {
    pub daemon_running: bool,
    pub active_workers: usize,
    pub total_workers: usize,
    pub in_flight: usize,
    pub mode: NodeMode,
    pub preset: RoutingPreset,
    pub preferred_node_id: Option<String>,
    pub first_selectable_node_id: Option<String>,
    pub local_node_id: String,
    pub local_paused: bool,
    pub minimize_to_tray: bool,
    pub window_hidden: bool,
}

impl TraySnapshot {
    /// Snapshot representing a stopped/disconnected daemon so the tray never displays stale counts (R2).
    pub fn stopped(minimize_to_tray: bool, window_hidden: bool) -> Self {
        Self {
            daemon_running: false,
            active_workers: 0,
            total_workers: 0,
            in_flight: 0,
            mode: NodeMode::Both,
            preset: RoutingPreset::Balanced,
            preferred_node_id: None,
            first_selectable_node_id: None,
            local_node_id: String::new(),
            local_paused: false,
            minimize_to_tray,
            window_hidden,
        }
    }

    fn from_daemon(
        status: &DaemonStatusSummary,
        nodes: &[crate::local_client::DaemonNodeSummary],
        minimize_to_tray: bool,
        window_hidden: bool,
    ) -> Self {
        let in_flight: usize = nodes.iter().map(|n| n.in_flight).sum();
        let local_paused = nodes
            .iter()
            .find(|n| n.is_local || n.node_id == status.node_id)
            .is_some_and(|n| n.state == NodeRuntimeState::Paused);
        let first_selectable_node_id = nodes.first().map(|n| n.node_id.clone());
        Self {
            daemon_running: true,
            active_workers: status.active_workers_count,
            total_workers: status.workers_count,
            in_flight,
            mode: status.mode,
            preset: status.preset,
            preferred_node_id: status.preferred_node_id.clone(),
            first_selectable_node_id,
            local_node_id: status.node_id.clone(),
            local_paused,
            minimize_to_tray,
            window_hidden,
        }
    }

    pub fn format_status_label(&self, lang: TrayLang) -> String {
        if !self.daemon_running {
            return match lang {
                TrayLang::Es => "Estado: Servicio detenido".to_owned(),
                TrayLang::En => "Status: Service stopped".to_owned(),
            };
        }
        match lang {
            TrayLang::Es => format!(
                "Estado: {}/{} nodos activos · {} en vuelo",
                self.active_workers, self.total_workers, self.in_flight
            ),
            TrayLang::En => format!(
                "Status: {}/{} active nodes · {} in flight",
                self.active_workers, self.total_workers, self.in_flight
            ),
        }
    }

    pub fn format_tooltip(&self, lang: TrayLang) -> String {
        if !self.daemon_running {
            return match lang {
                TrayLang::Es => "SpeedIA Router — Servicio detenido".to_owned(),
                TrayLang::En => "SpeedIA Router — Service stopped".to_owned(),
            };
        }
        match (lang, self.window_hidden) {
            (TrayLang::Es, true) => format!(
                "SpeedIA Router — Activo en segundo plano ({}/{} nodos · {} en vuelo)",
                self.active_workers, self.total_workers, self.in_flight
            ),
            (TrayLang::Es, false) => format!(
                "SpeedIA Router — {}/{} nodos activos · {} en vuelo",
                self.active_workers, self.total_workers, self.in_flight
            ),
            (TrayLang::En, true) => format!(
                "SpeedIA Router — Running in background ({}/{} nodes · {} in flight)",
                self.active_workers, self.total_workers, self.in_flight
            ),
            (TrayLang::En, false) => format!(
                "SpeedIA Router — {}/{} active nodes · {} in flight",
                self.active_workers, self.total_workers, self.in_flight
            ),
        }
    }
}

/// Computes the `preferred_node_id` sent when switching presets from the tray (R3).
/// Preserves the user's saved `preferred_node_id` on `Balanced`/`Fastest`, and picks the first
/// available node when switching to `PreferredNode` without a prior selection.
pub fn resolve_tray_preset_target(
    snap: Option<&TraySnapshot>,
    target: RoutingPreset,
) -> Option<String> {
    match target {
        RoutingPreset::Balanced | RoutingPreset::Fastest => {
            snap.and_then(|s| s.preferred_node_id.clone())
        }
        RoutingPreset::PreferredNode => snap.and_then(|s| {
            s.preferred_node_id
                .clone()
                .or_else(|| s.first_selectable_node_id.clone())
        }),
    }
}

struct WindowSessionState {
    bootstrapped_token_gen: u64,
    bootstrapped_at: Instant,
}

enum TraySyncCmd {
    Refresh,
    Stop,
}

/// Manages tray icon lifecycle, minimize-to-tray behavior, and background menu synchronization.
pub struct TrayController {
    lang: TrayLang,
    exiting: Arc<AtomicBool>,
    minimize_to_tray: Arc<AtomicBool>,
    window_hidden: Arc<AtomicBool>,
    sync_lock: Arc<Mutex<()>>,
    last_snapshot: Arc<Mutex<Option<TraySnapshot>>>,
    sync_tx: mpsc::Sender<TraySyncCmd>,
    sync_thread: Mutex<Option<JoinHandle<()>>>,
}

impl TrayController {
    /// Creates the tray icon, registers event handlers, and spawns the background sync thread.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        app: &AppHandle,
        supervisor: Arc<DaemonSupervisor>,
        client: LocalDaemonClient,
        lang: TrayLang,
        focus_signal_path: PathBuf,
        exiting: Arc<AtomicBool>,
        minimize_to_tray: Arc<AtomicBool>,
        window_hidden: Arc<AtomicBool>,
    ) -> Result<Arc<Self>, String> {
        let sync_lock = Arc::new(Mutex::new(()));
        let last_snapshot: Arc<Mutex<Option<TraySnapshot>>> = Arc::new(Mutex::new(None));
        let (sync_tx, sync_rx) = mpsc::channel::<TraySyncCmd>();

        let initial_snap = fetch_tray_snapshot(
            &client,
            minimize_to_tray.load(Ordering::Acquire),
            window_hidden.load(Ordering::Acquire),
        )
        .unwrap_or_else(|| {
            if supervisor.is_daemon_alive() {
                TraySnapshot {
                    daemon_running: true,
                    active_workers: 0,
                    total_workers: 0,
                    in_flight: 0,
                    mode: NodeMode::Both,
                    preset: RoutingPreset::Balanced,
                    preferred_node_id: None,
                    first_selectable_node_id: None,
                    local_node_id: String::new(),
                    local_paused: false,
                    minimize_to_tray: minimize_to_tray.load(Ordering::Acquire),
                    window_hidden: window_hidden.load(Ordering::Acquire),
                }
            } else {
                TraySnapshot::stopped(
                    minimize_to_tray.load(Ordering::Acquire),
                    window_hidden.load(Ordering::Acquire),
                )
            }
        });

        let window_session = Arc::new(Mutex::new(WindowSessionState {
            bootstrapped_token_gen: client.token_generation(),
            bootstrapped_at: Instant::now(),
        }));
        let rebootstrap_in_flight = Arc::new(AtomicBool::new(false));

        let menu = build_tray_menu(app, lang, &initial_snap)
            .map_err(|err| format!("failed to build tray menu: {err}"))?;
        let tooltip = initial_snap.format_tooltip(lang);
        let use_dark_icon = should_use_dark_tray_icon(app);
        let icon_bytes = if use_dark_icon {
            ICON_TRAY_DARK_PNG
        } else {
            ICON_TRAY_WHITE_PNG
        };
        let tray_icon = Image::from_bytes(icon_bytes)
            .map_err(|err| format!("failed to decode tray icon PNG: {err}"))?;

        if let Ok(mut guard) = last_snapshot.lock() {
            *guard = Some(initial_snap);
        }

        let exiting_tray_evt = Arc::clone(&exiting);
        let exiting_evt = Arc::clone(&exiting);
        let minimize_evt = Arc::clone(&minimize_to_tray);
        let hidden_tray_evt = Arc::clone(&window_hidden);
        let hidden_menu_evt = Arc::clone(&window_hidden);
        let last_evt = Arc::clone(&last_snapshot);
        let client_tray_evt = client.clone();
        let client_evt = client.clone();
        let sup_tray_evt = Arc::clone(&supervisor);
        let sup_evt = Arc::clone(&supervisor);
        let session_tray_evt = Arc::clone(&window_session);
        let session_menu_evt = Arc::clone(&window_session);
        let rebootstrap_tray_evt = Arc::clone(&rebootstrap_in_flight);
        let rebootstrap_menu_evt = Arc::clone(&rebootstrap_in_flight);
        let tx_evt = sync_tx.clone();

        let builder = TrayIconBuilder::with_id(TRAY_ID)
            .icon(tray_icon)
            .tooltip(tooltip)
            .menu(&menu)
            .show_menu_on_left_click(false)
            .on_tray_icon_event(move |tray, event| {
                if exiting_tray_evt.load(Ordering::Acquire) {
                    return;
                }
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    let app_h = tray.app_handle();
                    maybe_rebootstrap_and_show_window(
                        app_h,
                        &client_tray_evt,
                        &sup_tray_evt,
                        &session_tray_evt,
                        &hidden_tray_evt,
                        &exiting_tray_evt,
                        &rebootstrap_tray_evt,
                    );
                    let _ = tx_evt.send(TraySyncCmd::Refresh);
                }
            })
            .on_menu_event(move |app_h, event| {
                if exiting_evt.load(Ordering::Acquire) {
                    return;
                }
                match event.id().as_ref() {
                    MENU_OPEN_WINDOW => {
                        maybe_rebootstrap_and_show_window(
                            app_h,
                            &client_evt,
                            &sup_evt,
                            &session_menu_evt,
                            &hidden_menu_evt,
                            &exiting_evt,
                            &rebootstrap_menu_evt,
                        );
                        let _ = sync_tx_clone_send(app_h, TraySyncCmd::Refresh);
                    }
                    MENU_TOGGLE_MINIMIZE => {
                        let next = !minimize_evt.load(Ordering::Acquire);
                        minimize_evt.store(next, Ordering::Release);
                        let _ = sync_tx_clone_send(app_h, TraySyncCmd::Refresh);
                    }
                    MENU_PRESET_BALANCED | MENU_PRESET_FASTEST | MENU_PRESET_PREFERRED => {
                        let preset = match event.id().as_ref() {
                            MENU_PRESET_FASTEST => RoutingPreset::Fastest,
                            MENU_PRESET_PREFERRED => RoutingPreset::PreferredNode,
                            _ => RoutingPreset::Balanced,
                        };
                        let pref = last_evt
                            .lock()
                            .ok()
                            .and_then(|g| resolve_tray_preset_target(g.as_ref(), preset));
                        let c = client_evt.clone();
                        let app_bg = app_h.clone();
                        let _ = thread::spawn(move || {
                            if let Err(err) = c.update_preset(preset, pref) {
                                tracing::warn!(error = %err, "tray preset update failed");
                            }
                            let _ = sync_tx_clone_send(&app_bg, TraySyncCmd::Refresh);
                        });
                    }
                    MENU_TOGGLE_LOCAL_PAUSE => {
                        let snap = last_evt.lock().ok().and_then(|g| {
                            g.as_ref()
                                .map(|s| (s.local_node_id.clone(), s.local_paused))
                        });
                        if let Some((node_id, paused)) = snap
                            && !node_id.is_empty()
                        {
                            let c = client_evt.clone();
                            let app_bg = app_h.clone();
                            let _ = thread::spawn(move || {
                                if let Err(err) = c.set_node_paused(&node_id, !paused) {
                                    tracing::warn!(error = %err, "tray pause/resume failed");
                                }
                                let _ = sync_tx_clone_send(&app_bg, TraySyncCmd::Refresh);
                            });
                        }
                    }
                    MENU_OPEN_WEB_PANEL => {
                        let c = client_evt.clone();
                        let _ = thread::spawn(move || match c.issue_bootstrap_url() {
                            Ok(url) => {
                                let port = c.port();
                                if let Err(err) = open_loopback_panel_in_browser(url.as_str(), port)
                                {
                                    tracing::warn!(error = %err, "failed to open browser panel");
                                }
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "failed to issue panel bootstrap URL");
                            }
                        });
                    }
                    MENU_QUIT => {
                        let tray_state = app_h
                            .try_state::<Arc<TrayController>>()
                            .map(|s| s.inner().clone());
                        crate::initiate_clean_exit(
                            app_h.clone(),
                            tray_state,
                            Arc::clone(&sup_evt),
                            Arc::clone(&exiting_evt),
                        );
                    }
                    _ => {}
                }
            });

        #[cfg(target_os = "macos")]
        let builder = builder.icon_as_template(true);

        builder
            .build(app)
            .map_err(|err| format!("failed to build system tray icon: {err}"))?;

        let app_sync = app.clone();
        let exiting_sync = Arc::clone(&exiting);
        let minimize_sync = Arc::clone(&minimize_to_tray);
        let hidden_sync = Arc::clone(&window_hidden);
        let lock_sync = Arc::clone(&sync_lock);
        let last_sync = Arc::clone(&last_snapshot);
        let sup_sync = Arc::clone(&supervisor);
        let session_sync = Arc::clone(&window_session);
        let rebootstrap_sync = Arc::clone(&rebootstrap_in_flight);
        let sync_thread = thread::Builder::new()
            .name("tray-sync".to_owned())
            .spawn(move || {
                let mut last_http_poll = Instant::now();
                loop {
                    let force_refresh = match sync_rx.recv_timeout(Duration::from_millis(250)) {
                        Ok(TraySyncCmd::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Ok(TraySyncCmd::Refresh) => true,
                        Err(mpsc::RecvTimeoutError::Timeout) => false,
                    };
                    if exiting_sync.load(Ordering::Acquire) {
                        break;
                    }
                    let mut focus_requested = false;
                    if take_app_focus_signal(&focus_signal_path) {
                        if exiting_sync.load(Ordering::Acquire) {
                            break;
                        }
                        maybe_rebootstrap_and_show_window(
                            &app_sync,
                            &client,
                            &sup_sync,
                            &session_sync,
                            &hidden_sync,
                            &exiting_sync,
                            &rebootstrap_sync,
                        );
                        focus_requested = true;
                    }
                    if !force_refresh
                        && !focus_requested
                        && last_http_poll.elapsed() < Duration::from_secs(5)
                    {
                        continue;
                    }
                    last_http_poll = Instant::now();
                    let Ok(_guard) = lock_sync.lock() else {
                        break;
                    };
                    if exiting_sync.load(Ordering::Acquire) {
                        break;
                    }
                    let minimize = minimize_sync.load(Ordering::Acquire);
                    let hidden = hidden_sync.load(Ordering::Acquire);
                    let next_snap = if !sup_sync.is_daemon_alive() {
                        TraySnapshot::stopped(minimize, hidden)
                    } else if let Some(snap) = fetch_tray_snapshot(&client, minimize, hidden) {
                        snap
                    } else if !sup_sync.is_daemon_alive() {
                        TraySnapshot::stopped(minimize, hidden)
                    } else {
                        continue;
                    };
                    let changed = last_sync
                        .lock()
                        .ok()
                        .is_none_or(|g| g.as_ref() != Some(&next_snap));
                    if !changed {
                        continue;
                    }
                    if exiting_sync.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(tray) = app_sync.tray_by_id(TRAY_ID) {
                        if exiting_sync.load(Ordering::Acquire) {
                            break;
                        }
                        if let Ok(next_menu) = build_tray_menu(&app_sync, lang, &next_snap) {
                            if exiting_sync.load(Ordering::Acquire) {
                                break;
                            }
                            let _ = tray.set_menu(Some(next_menu));
                        }
                        if exiting_sync.load(Ordering::Acquire) {
                            break;
                        }
                        let _ = tray.set_tooltip(Some(next_snap.format_tooltip(lang)));
                    }
                    if let Ok(mut guard) = last_sync.lock() {
                        *guard = Some(next_snap);
                    }
                }
            })
            .map_err(|err| format!("failed to spawn tray-sync thread: {err}"))?;

        Ok(Arc::new(Self {
            lang,
            exiting,
            minimize_to_tray,
            window_hidden,
            sync_lock,
            last_snapshot,
            sync_tx,
            sync_thread: Mutex::new(Some(sync_thread)),
        }))
    }

    /// Requests an immediate asynchronous refresh of the tray menu & tooltip.
    pub fn request_refresh(&self) {
        if !self.exiting.load(Ordering::Acquire) {
            let _ = self.sync_tx.send(TraySyncCmd::Refresh);
        }
    }

    /// Immediately updates the tray tooltip to reflect background/visible state without waiting for HTTP.
    pub fn update_window_hidden_tooltip(&self, app: &AppHandle, hidden: bool) {
        self.window_hidden.store(hidden, Ordering::Release);
        if self.exiting.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut guard) = self.last_snapshot.lock()
            && let Some(snap) = guard.as_mut()
        {
            snap.window_hidden = hidden;
            if let Some(tray) = app.tray_by_id(TRAY_ID) {
                let _ = tray.set_tooltip(Some(snap.format_tooltip(self.lang)));
            }
        }
        self.request_refresh();
    }

    /// Returns whether closing the window should hide to tray instead of quitting.
    pub fn should_minimize_to_tray(&self) -> bool {
        self.minimize_to_tray.load(Ordering::Acquire)
    }

    /// Non-blocking stop signal safe to call from the main UI thread (`RunEvent::Exit`, C1).
    pub fn stop_async(&self) {
        self.exiting.store(true, Ordering::Release);
        let _ = self.sync_tx.send(TraySyncCmd::Stop);
    }

    /// Stops and joins the background tray sync thread. Must ONLY be called from a background
    /// shutdown thread while the Tauri event loop is still alive (prevents AB-BA deadlock, C1).
    pub fn stop_and_join(&self) {
        self.stop_async();
        if let Ok(mut guard) = self.sync_thread.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
        // Acquire and immediately release sync_lock to ensure no in-flight tray update remains.
        drop(self.sync_lock.lock());
    }
}

fn sync_tx_clone_send(app: &AppHandle, cmd: TraySyncCmd) -> Result<(), ()> {
    let Some(ctrl) = app.try_state::<Arc<TrayController>>() else {
        return Err(());
    };
    ctrl.sync_tx.send(cmd).map_err(|_| ())
}

fn should_use_dark_tray_icon(app: &AppHandle) -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    app.get_webview_window("main")
        .and_then(|w| w.theme().ok())
        .is_some_and(|theme| theme == Theme::Light)
}

fn fetch_tray_snapshot(
    client: &LocalDaemonClient,
    minimize_to_tray: bool,
    window_hidden: bool,
) -> Option<TraySnapshot> {
    let status = client.fetch_status().ok()?;
    let nodes = client.fetch_nodes().unwrap_or_default();
    Some(TraySnapshot::from_daemon(
        &status,
        &nodes,
        minimize_to_tray,
        window_hidden,
    ))
}

fn show_and_focus_main_window(app: &AppHandle, window_hidden: &AtomicBool) {
    if let Some(win) = app.get_webview_window("main") {
        window_hidden.store(false, Ordering::Release);
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn maybe_rebootstrap_and_show_window(
    app: &AppHandle,
    client: &LocalDaemonClient,
    supervisor: &DaemonSupervisor,
    window_session: &Arc<Mutex<WindowSessionState>>,
    window_hidden: &AtomicBool,
    exiting: &Arc<AtomicBool>,
    rebootstrap_in_flight: &Arc<AtomicBool>,
) {
    show_and_focus_main_window(app, window_hidden);
    if exiting.load(Ordering::Acquire) || !supervisor.is_daemon_alive() {
        return;
    }
    if rebootstrap_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let app_bg = app.clone();
    let client_bg = client.clone();
    let session_bg = Arc::clone(window_session);
    let exiting_bg = Arc::clone(exiting);
    let in_flight_bg = Arc::clone(rebootstrap_in_flight);
    if thread::Builder::new()
        .name("webview-rebootstrap".to_owned())
        .spawn(move || {
            struct InFlightReset(Arc<AtomicBool>);
            impl Drop for InFlightReset {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _reset = InFlightReset(in_flight_bg);

            // Check disk for immediate rotation visibility even inside the 5s tray poll window (A8-M13).
            let _ = client_bg.reload_token_from_disk();
            if exiting_bg.load(Ordering::Acquire) {
                return;
            }
            let needs_rebootstrap = session_bg.lock().ok().is_some_and(|st| {
                client_bg.token_generation() != st.bootstrapped_token_gen
                    || st.bootstrapped_at.elapsed() >= WEBVIEW_REBOOTSTRAP_AGE
            });
            if !needs_rebootstrap {
                return;
            }
            let Ok(url_str) = client_bg.issue_bootstrap_url() else {
                return;
            };
            let Ok(parsed) = url_str.as_str().parse::<Url>() else {
                return;
            };
            if exiting_bg.load(Ordering::Acquire)
                || !crate::is_allowed_panel_url(&parsed, client_bg.port())
            {
                return;
            }
            if let Some(win) = app_bg.get_webview_window("main")
                && win.navigate(parsed).is_ok()
                && let Ok(mut st) = session_bg.lock()
            {
                st.bootstrapped_token_gen = client_bg.token_generation();
                st.bootstrapped_at = Instant::now();
            }
        })
        .is_err()
    {
        rebootstrap_in_flight.store(false, Ordering::Release);
    }
}

fn build_tray_menu(
    app: &AppHandle,
    lang: TrayLang,
    snap: &TraySnapshot,
) -> tauri::Result<Menu<tauri::Wry>> {
    let (lbl_bal, lbl_fast, lbl_pref, lbl_pause, lbl_min, lbl_open, lbl_web, lbl_quit) = match lang
    {
        TrayLang::Es => (
            "Equilibrado",
            "Máxima velocidad",
            "Nodo preferido + respaldo",
            if snap.local_paused {
                "Reanudar este nodo"
            } else {
                "Pausar este nodo"
            },
            "Minimizar a la bandeja al cerrar",
            "Abrir ventana",
            "Abrir Panel Web en navegador",
            "Salir",
        ),
        TrayLang::En => (
            "Balanced",
            "Fastest",
            "Preferred node + fallback",
            if snap.local_paused {
                "Resume this node"
            } else {
                "Pause this node"
            },
            "Minimize to tray on close",
            "Open window",
            "Open Web Panel in browser",
            "Quit",
        ),
    };

    let controls_enabled = snap.daemon_running;
    let status_item = MenuItem::with_id(
        app,
        MENU_STATUS,
        snap.format_status_label(lang),
        false,
        None::<&str>,
    )?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let p_bal = CheckMenuItem::with_id(
        app,
        MENU_PRESET_BALANCED,
        lbl_bal,
        controls_enabled,
        controls_enabled && snap.preset == RoutingPreset::Balanced,
        None::<&str>,
    )?;
    let p_fast = CheckMenuItem::with_id(
        app,
        MENU_PRESET_FASTEST,
        lbl_fast,
        controls_enabled,
        controls_enabled && snap.preset == RoutingPreset::Fastest,
        None::<&str>,
    )?;
    let p_pref = CheckMenuItem::with_id(
        app,
        MENU_PRESET_PREFERRED,
        lbl_pref,
        controls_enabled,
        controls_enabled && snap.preset == RoutingPreset::PreferredNode,
        None::<&str>,
    )?;

    let menu = Menu::new(app)?;
    menu.append(&status_item)?;
    menu.append(&sep1)?;
    menu.append(&p_bal)?;
    menu.append(&p_fast)?;
    menu.append(&p_pref)?;

    if snap.mode == NodeMode::Both {
        let sep_pause = PredefinedMenuItem::separator(app)?;
        let pause_item = MenuItem::with_id(
            app,
            MENU_TOGGLE_LOCAL_PAUSE,
            lbl_pause,
            controls_enabled,
            None::<&str>,
        )?;
        menu.append(&sep_pause)?;
        menu.append(&pause_item)?;
    }

    let sep2 = PredefinedMenuItem::separator(app)?;
    let min_item = CheckMenuItem::with_id(
        app,
        MENU_TOGGLE_MINIMIZE,
        lbl_min,
        true,
        snap.minimize_to_tray,
        None::<&str>,
    )?;
    let sep3 = PredefinedMenuItem::separator(app)?;
    let open_win = MenuItem::with_id(app, MENU_OPEN_WINDOW, lbl_open, true, None::<&str>)?;
    let open_web = MenuItem::with_id(
        app,
        MENU_OPEN_WEB_PANEL,
        lbl_web,
        controls_enabled,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, MENU_QUIT, lbl_quit, true, None::<&str>)?;

    menu.append(&sep2)?;
    menu.append(&min_item)?;
    menu.append(&sep3)?;
    menu.append(&open_win)?;
    menu.append(&open_web)?;
    menu.append(&quit)?;
    Ok(menu)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_lang_detection_and_formatting_cover_es_and_en() {
        assert_eq!(TrayLang::from_locale_tag("es-MX"), TrayLang::Es);
        assert_eq!(TrayLang::from_locale_tag("es_ES.UTF-8"), TrayLang::Es);
        assert_eq!(TrayLang::from_locale_tag("en-US"), TrayLang::En);
        assert_eq!(TrayLang::from_locale_tag("fr_FR"), TrayLang::En);

        let snap = TraySnapshot {
            daemon_running: true,
            active_workers: 2,
            total_workers: 3,
            in_flight: 1,
            mode: NodeMode::Both,
            preset: RoutingPreset::Balanced,
            preferred_node_id: None,
            first_selectable_node_id: Some("abcd1234ef567890".to_owned()),
            local_node_id: "abcd1234ef567890".to_owned(),
            local_paused: false,
            minimize_to_tray: true,
            window_hidden: true,
        };
        assert_eq!(
            snap.format_status_label(TrayLang::Es),
            "Estado: 2/3 nodos activos · 1 en vuelo"
        );
        assert_eq!(
            snap.format_status_label(TrayLang::En),
            "Status: 2/3 active nodes · 1 in flight"
        );
        assert!(snap.format_tooltip(TrayLang::Es).contains("segundo plano"));
        assert!(snap.format_tooltip(TrayLang::En).contains("background"));

        let stopped = TraySnapshot::stopped(true, true);
        assert!(!stopped.daemon_running);
        assert_eq!(
            stopped.format_status_label(TrayLang::Es),
            "Estado: Servicio detenido"
        );
        assert_eq!(
            stopped.format_status_label(TrayLang::En),
            "Status: Service stopped"
        );
        assert!(stopped.format_tooltip(TrayLang::Es).contains("detenido"));
        assert!(stopped.format_tooltip(TrayLang::En).contains("stopped"));
    }

    #[test]
    fn resolve_tray_preset_target_preserves_preferred_node_id_and_picks_fallback() {
        let with_pref = TraySnapshot {
            daemon_running: true,
            active_workers: 2,
            total_workers: 2,
            in_flight: 0,
            mode: NodeMode::Both,
            preset: RoutingPreset::PreferredNode,
            preferred_node_id: Some("pref000000000001".to_owned()),
            first_selectable_node_id: Some("first00000000001".to_owned()),
            local_node_id: "local00000000001".to_owned(),
            local_paused: false,
            minimize_to_tray: true,
            window_hidden: false,
        };
        assert_eq!(
            resolve_tray_preset_target(Some(&with_pref), RoutingPreset::Balanced),
            Some("pref000000000001".to_owned())
        );
        assert_eq!(
            resolve_tray_preset_target(Some(&with_pref), RoutingPreset::Fastest),
            Some("pref000000000001".to_owned())
        );
        assert_eq!(
            resolve_tray_preset_target(Some(&with_pref), RoutingPreset::PreferredNode),
            Some("pref000000000001".to_owned())
        );

        let without_pref = TraySnapshot {
            preferred_node_id: None,
            ..with_pref
        };
        assert_eq!(
            resolve_tray_preset_target(Some(&without_pref), RoutingPreset::Balanced),
            None
        );
        assert_eq!(
            resolve_tray_preset_target(Some(&without_pref), RoutingPreset::PreferredNode),
            Some("first00000000001".to_owned())
        );
    }
}
