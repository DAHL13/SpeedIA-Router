//! Lightweight Tauri 2 desktop shell (`speedia-router-app`) supervising the sibling
//! `speedia-router` daemon over `127.0.0.1` with zero LAN, mTLS, or routing logic inside Tauri.

#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod local_client;
pub mod supervisor;
pub mod tray;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use speedia_router_core::{
    CoreError, InstanceLock, RouterPaths, now_unix_ms, take_app_focus_signal,
    write_app_focus_signal,
};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use crate::local_client::LocalDaemonClient;
use crate::supervisor::DaemonSupervisor;
use crate::tray::{TrayController, TrayLang};

/// Performs deadlock-free shutdown (C1): joins the tray sync thread and stops the daemon on a
/// background thread while the Tauri main event loop is still alive, then calls `app.exit(0)`.
pub(crate) fn initiate_clean_exit(
    app: AppHandle,
    tray: Option<Arc<TrayController>>,
    supervisor: Arc<DaemonSupervisor>,
    exiting: Arc<AtomicBool>,
) {
    if exiting.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some(ref t) = tray {
        t.stop_async();
    }
    let _ = std::thread::Builder::new()
        .name("app-shutdown".to_owned())
        .spawn(move || {
            if let Some(t) = tray {
                t.stop_and_join();
            }
            supervisor.shutdown();
            app.exit(0);
        });
}

/// Allows navigation strictly to exact `http://127.0.0.1:<expected_port>` loopback URLs.
pub fn is_allowed_panel_url(url: &Url, expected_port: u16) -> bool {
    expected_port != 0
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port_or_known_default() == Some(expected_port)
        && url.username().is_empty()
        && url.password().is_none()
}

fn parse_data_dir_arg<I, S>(args: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    let _bin = iter.next();
    while let Some(arg) = iter.next() {
        let s = arg.to_string_lossy();
        if s == "--data-dir" {
            return iter.next().filter(|val| !val.is_empty()).map(PathBuf::from);
        }
        if let Some(rest) = s.strip_prefix("--data-dir=")
            && !rest.is_empty()
        {
            return Some(PathBuf::from(rest));
        }
    }
    None
}

fn report_fatal_startup_error(paths: Option<&RouterPaths>, message: &str) {
    eprintln!("error: {message}");
    if let Some(p) = paths {
        let _ = p.ensure_dirs();
        let log_path = p.logs_dir.join("speedia-router-app.log");
        if std::fs::symlink_metadata(&log_path)
            .map(|m| !m.file_type().is_symlink())
            .unwrap_or(true)
        {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
            {
                let _ = writeln!(file, "[{}] startup error: {message}", now_unix_ms());
            }
        }
    }

    #[cfg(all(target_os = "windows", not(debug_assertions)))]
    if std::env::var_os("SPEEDIA_NO_MESSAGEBOX").is_none() {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows::core::PCWSTR;

        let title = match TrayLang::detect() {
            TrayLang::Es => "SpeedIA Router — Error de inicio",
            TrayLang::En => "SpeedIA Router — Startup Error",
        };
        let title_wide: Vec<u16> = OsStr::new(title)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let body_wide: Vec<u16> = OsStr::new(message)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: Both pointers are NUL-terminated UTF-16 buffers valid for the duration of the call.
        unsafe {
            let _ = MessageBoxW(
                None,
                PCWSTR(body_wide.as_ptr()),
                PCWSTR(title_wide.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

/// Runs the Tauri 2 desktop application.
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let data_dir_override = parse_data_dir_arg(std::env::args_os());
    let paths = match data_dir_override {
        Some(ref dir) => RouterPaths::from_base_dir(dir),
        None => match RouterPaths::resolve() {
            Ok(p) => p,
            Err(err) => {
                report_fatal_startup_error(None, &err.to_string());
                return;
            }
        },
    };

    // Clean-room single-instance exclusion (replaces tauri-plugin-single-instance to avoid
    // zbus 5.19.1 / RUSTSEC-2026-0724). Distinct namespace from the daemon's InstanceLock.
    let _app_lock = match InstanceLock::acquire_app(&paths.config_dir) {
        Ok(lock) => lock,
        Err(CoreError::InstanceAlreadyRunning { .. }) => {
            let _ = write_app_focus_signal(&paths.app_focus_signal_path(), now_unix_ms());
            eprintln!("SpeedIA Router is already running; focusing the existing window.");
            return;
        }
        Err(err) => {
            report_fatal_startup_error(Some(&paths), &err.to_string());
            return;
        }
    };
    let focus_signal_path = paths.app_focus_signal_path();
    let _ = take_app_focus_signal(&focus_signal_path);

    let exiting = Arc::new(AtomicBool::new(false));
    let minimize_to_tray = Arc::new(AtomicBool::new(true));
    let window_hidden = Arc::new(AtomicBool::new(false));
    let supervisor_slot: Arc<std::sync::Mutex<Option<Arc<DaemonSupervisor>>>> =
        Arc::new(std::sync::Mutex::new(None));

    let exiting_setup = Arc::clone(&exiting);
    let minimize_setup = Arc::clone(&minimize_to_tray);
    let hidden_setup = Arc::clone(&window_hidden);
    let sup_setup = Arc::clone(&supervisor_slot);

    let paths_for_err = paths.clone();
    let builder = tauri::Builder::default().setup(move |app| {
        let supervisor = DaemonSupervisor::start(&paths, data_dir_override.as_deref())
            .map_err(std::io::Error::other)?;
        let ready = supervisor.ready_info().clone();
        let panel_port = ready.panel_port;

        if let Ok(mut guard) = sup_setup.lock() {
            *guard = Some(Arc::clone(&supervisor));
        }

        let client = LocalDaemonClient::from_token_file(&ready.local_token_path)
            .map_err(std::io::Error::other)?;
        let bootstrap_url = client
            .issue_bootstrap_url()
            .map_err(std::io::Error::other)?;
        let parsed_url: Url = bootstrap_url
            .as_str()
            .parse()
            .map_err(|err| std::io::Error::other(format!("invalid loopback URL: {err}")))?;

        let win = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(parsed_url))
            .title("SpeedIA Router")
            .inner_size(1080.0, 760.0)
            .min_inner_size(760.0, 560.0)
            .on_navigation(move |url| is_allowed_panel_url(url, panel_port))
            .on_new_window(|_url, _features| NewWindowResponse::Deny)
            .build()?;

        let app_handle = app.handle().clone();
        let tray_ctrl = TrayController::start(
            &app_handle,
            Arc::clone(&supervisor),
            client,
            TrayLang::detect(),
            focus_signal_path,
            Arc::clone(&exiting_setup),
            Arc::clone(&minimize_setup),
            Arc::clone(&hidden_setup),
        )
        .map_err(std::io::Error::other)?;

        app.manage(Arc::clone(&supervisor));
        app.manage(Arc::clone(&tray_ctrl));

        let tray_on_exit = Arc::clone(&tray_ctrl);
        supervisor.set_on_exit(Arc::new(move || {
            tray_on_exit.request_refresh();
        }));

        let app_evt = app_handle.clone();
        let win_evt = win.clone();
        let exiting_evt = Arc::clone(&exiting_setup);
        let tray_evt = Arc::clone(&tray_ctrl);
        let sup_evt = Arc::clone(&supervisor);
        win.on_window_event(move |event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if !exiting_evt.load(Ordering::Acquire) && tray_evt.should_minimize_to_tray() {
                    api.prevent_close();
                    let _ = win_evt.hide();
                    tray_evt.update_window_hidden_tooltip(&app_evt, true);
                } else {
                    api.prevent_close();
                    let _ = win_evt.hide();
                    initiate_clean_exit(
                        app_evt.clone(),
                        Some(Arc::clone(&tray_evt)),
                        Arc::clone(&sup_evt),
                        Arc::clone(&exiting_evt),
                    );
                }
            }
        });

        Ok(())
    });

    let app = match builder.build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(err) => {
            report_fatal_startup_error(
                Some(&paths_for_err),
                &format!("Failed to start SpeedIA Router: {err}"),
            );
            return;
        }
    };

    app.run(move |app_handle, event| match event {
        RunEvent::ExitRequested { code, api, .. } => {
            if !exiting.load(Ordering::Acquire) {
                if code.is_none() && minimize_to_tray.load(Ordering::Acquire) {
                    api.prevent_exit();
                } else {
                    api.prevent_exit();
                    let tray_state = app_handle
                        .try_state::<Arc<TrayController>>()
                        .map(|s| s.inner().clone());
                    let sup_state = app_handle
                        .try_state::<Arc<DaemonSupervisor>>()
                        .map(|s| s.inner().clone());
                    if let Some(sup) = sup_state {
                        initiate_clean_exit(
                            app_handle.clone(),
                            tray_state,
                            sup,
                            Arc::clone(&exiting),
                        );
                    } else {
                        exiting.store(true, Ordering::Release);
                        app_handle.exit(code.unwrap_or(0));
                    }
                }
            }
        }
        RunEvent::Exit => {
            exiting.store(true, Ordering::Release);
            // Non-blocking stop on the main UI thread (prevents AB-BA deadlock, C1).
            if let Some(tray) = app_handle.try_state::<Arc<TrayController>>() {
                tray.stop_async();
            }
            if let Ok(mut guard) = supervisor_slot.lock()
                && let Some(sup) = guard.take()
            {
                sup.shutdown();
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_filter_allows_only_exact_loopback_panel_port() {
        let ok: Url = "http://127.0.0.1:4669/?t=abcdef".parse().expect("url");
        assert!(is_allowed_panel_url(&ok, 4669));
        let ok_root: Url = "http://127.0.0.1:4669/".parse().expect("url");
        assert!(is_allowed_panel_url(&ok_root, 4669));
        let ok_port_80: Url = "http://127.0.0.1/".parse().expect("url");
        assert!(is_allowed_panel_url(&ok_port_80, 80));
        assert!(!is_allowed_panel_url(&ok_port_80, 0));

        for bad in [
            "http://127.0.0.1:4670/",
            "http://localhost:4669/",
            "https://127.0.0.1:4669/",
            "http://user@127.0.0.1:4669/",
            "https://example.com/",
        ] {
            let u: Url = bad.parse().expect("bad url");
            assert!(!is_allowed_panel_url(&u, 4669), "must block {bad}");
        }
    }

    #[test]
    fn parses_optional_data_dir_flag() {
        assert_eq!(parse_data_dir_arg(["app"]), None);
        assert_eq!(parse_data_dir_arg(["app", "--data-dir", ""]), None);
        assert_eq!(parse_data_dir_arg(["app", "--data-dir="]), None);
        assert_eq!(
            parse_data_dir_arg(["app", "--data-dir", "C:/tmp/router"]),
            Some(PathBuf::from("C:/tmp/router"))
        );
        assert_eq!(
            parse_data_dir_arg(["app", "--data-dir=/tmp/router"]),
            Some(PathBuf::from("/tmp/router"))
        );
    }
}
