//! Integration tests for OS-level daemon containment (Windows Job Object / Unix process group)
//! and graceful `DaemonSupervisor` lifecycle management.

use std::ffi::OsString;
use std::fs;
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use speedia_router_app_lib::local_client::LocalDaemonClient;
use speedia_router_app_lib::supervisor::{ContainedChild, DaemonSupervisor};
use speedia_router_core::{
    CoreError, InstanceLock, RouterPaths, save_router_config, take_app_focus_signal,
    write_app_focus_signal,
};
use speedia_router_protocol::{NodeMode, RouterConfigV1, RoutingPreset};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "speedia_tauri_test_{tag}_{}_{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn free_loopback_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .expect("bind ephemeral port")
        .local_addr()
        .expect("local addr")
        .port()
}

fn find_sibling_router_binary() -> PathBuf {
    let name = if cfg!(windows) {
        "speedia-router.exe"
    } else {
        "speedia-router"
    };
    let current = std::env::current_exe().expect("current_exe");
    // Support both classic `target/<profile>/deps/<test>` and Cargo 1.100+
    // `target/<profile>/build/<pkg>/<hash>/out/<test>` layouts.
    for ancestor in current.ancestors().skip(1) {
        let candidate = ancestor.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    let workspace_fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../target/debug")
        .join(name);
    if workspace_fallback.is_file() {
        return workspace_fallback;
    }
    panic!(
        "could not locate built '{name}' near '{}' or '{}' (run `cargo build -p speedia-router` first)",
        current.display(),
        workspace_fallback.display()
    );
}

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: Querying process existence with minimal `PROCESS_QUERY_LIMITED_INFORMATION` rights.
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return false;
        };
        let mut exit_code: u32 = 0;
        // SAFETY: `handle` is valid and `exit_code` is writable.
        let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) }.is_ok();
        // SAFETY: Closing owned handle returned by `OpenProcess`.
        let _ = unsafe { CloseHandle(handle) };
        ok && exit_code == STILL_ACTIVE.0 as u32
    }
    #[cfg(unix)]
    {
        let Ok(raw_pid) = i32::try_from(pid) else {
            return false;
        };
        // SAFETY: Signal 0 only probes process existence.
        let rc = unsafe { libc::kill(raw_pid, 0) };
        rc == 0
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let _ = pid;
        false
    }
}

/// Internal subprocess entrypoint used by `force_killing_supervisor_terminates_child_speedia_router_and_releases_lock`.
#[test]
fn helper_supervisor_for_containment_test() {
    if std::env::var_os("SPEEDIA_CONTAINMENT_HELPER").as_deref() != Some(std::ffi::OsStr::new("1"))
    {
        return;
    }
    let router_bin = PathBuf::from(std::env::var_os("SPEEDIA_ROUTER_BIN").expect("router bin"));
    let data_dir = PathBuf::from(std::env::var_os("SPEEDIA_CONTAINMENT_DATA_DIR").expect("data"));
    let pid_file = PathBuf::from(std::env::var_os("SPEEDIA_CONTAINMENT_PID_FILE").expect("pid"));

    let args = vec![
        OsString::from("--data-dir"),
        data_dir.into_os_string(),
        OsString::from("serve"),
        OsString::from("--mode"),
        OsString::from("worker"),
        OsString::from("--no-ui"),
        OsString::from("--bind"),
        OsString::from("0.0.0.0:0"),
        OsString::from("--no-mdns"),
        OsString::from("--parent-stdin-watchdog"),
    ];

    let child = ContainedChild::spawn(&router_bin, &args, true).expect("spawn contained child");
    fs::write(&pid_file, child.pid().to_string()).expect("write child pid");

    // Sleep until forcefully terminated by the parent test.
    std::thread::sleep(Duration::from_secs(60));
    drop(child);
}

#[test]
fn force_killing_supervisor_terminates_child_speedia_router_and_releases_lock() {
    let router_bin = find_sibling_router_binary();
    let data_dir = temp_dir("containment");
    let pid_file = data_dir.join("child.pid");
    let paths = RouterPaths::from_base_dir(&data_dir);

    let mut middle = Command::new(std::env::current_exe().expect("current_exe"))
        .args([
            "--exact",
            "helper_supervisor_for_containment_test",
            "--nocapture",
        ])
        .env("SPEEDIA_CONTAINMENT_HELPER", "1")
        .env("SPEEDIA_ROUTER_BIN", &router_bin)
        .env("SPEEDIA_CONTAINMENT_DATA_DIR", &data_dir)
        .env("SPEEDIA_CONTAINMENT_PID_FILE", &pid_file)
        .spawn()
        .expect("spawn helper supervisor");

    let start_deadline = Instant::now() + Duration::from_secs(15);
    let child_pid: u32 = loop {
        if let Ok(text) = fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
            && InstanceLock::is_held(&paths.config_dir)
        {
            break pid;
        }
        assert!(
            Instant::now() < start_deadline,
            "timed out waiting for contained child PID and lock"
        );
        std::thread::sleep(Duration::from_millis(50));
    };

    assert!(
        is_pid_alive(child_pid),
        "grandchild speedia-router must be alive"
    );
    assert!(InstanceLock::is_held(&paths.config_dir));

    // Hard kill bypasses Rust `Drop`, proving OS-level containment terminates the child daemon.
    middle.kill().expect("force-kill helper supervisor");
    let _ = middle.wait();

    let stop_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < stop_deadline {
        if !is_pid_alive(child_pid) && !InstanceLock::is_held(&paths.config_dir) {
            let _ = fs::remove_dir_all(&data_dir);
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    panic!(
        "grandchild speedia-router (pid={child_pid}) stayed alive or kept lock after force-killing supervisor (alive={}, lock_held={})",
        is_pid_alive(child_pid),
        InstanceLock::is_held(&paths.config_dir)
    );
}

#[test]
fn daemon_supervisor_graceful_shutdown_closes_ports_and_removes_local_token() {
    let router_bin = find_sibling_router_binary();
    let data_dir = temp_dir("supervisor_graceful");
    let paths = RouterPaths::from_base_dir(&data_dir);

    let cfg = RouterConfigV1 {
        openai_api_port: free_loopback_port(),
        lan_port: free_loopback_port(),
        web_panel_port: free_loopback_port(),
        mdns_enabled: false,
        ..RouterConfigV1::default()
    };
    save_router_config(&paths.router_config_path(), &cfg).expect("save config");

    let supervisor = DaemonSupervisor::start_with_binary(&paths, Some(&data_dir), &router_bin)
        .expect("start DaemonSupervisor");
    let ready = supervisor.ready_info();
    assert!(ready.local_token_path.exists());
    assert_eq!(ready.panel_port, cfg.web_panel_port);
    assert!(InstanceLock::is_held(&paths.config_dir));

    let client = LocalDaemonClient::from_token_file(&ready.local_token_path).expect("local client");
    let status = client.fetch_status().expect("fetch status");
    assert_eq!(status.web_panel_port, cfg.web_panel_port);
    assert_eq!(status.preset, RoutingPreset::Balanced);

    let nodes = client.fetch_nodes().expect("fetch nodes");
    assert!(!nodes.is_empty());

    client
        .update_preset(RoutingPreset::Fastest, None)
        .expect("update preset");
    assert_eq!(
        client.fetch_status().expect("status after preset").preset,
        RoutingPreset::Fastest
    );

    let boot_url = client.issue_bootstrap_url().expect("bootstrap url");
    assert!(boot_url.starts_with(&format!("http://127.0.0.1:{}/?t=", cfg.web_panel_port)));

    supervisor.shutdown();

    assert!(
        !ready.local_token_path.exists(),
        "local.token must be removed"
    );
    assert!(
        !InstanceLock::is_held(&paths.config_dir),
        "InstanceLock must be released on shutdown"
    );
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, cfg.web_panel_port)).is_ok(),
        "web_panel_port must be released"
    );
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, cfg.openai_api_port)).is_ok(),
        "openai_api_port must be released"
    );

    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
fn app_single_instance_lock_excludes_second_app_and_triggers_focus_signal() {
    let data_dir = temp_dir("app_single_instance");
    let paths = RouterPaths::from_base_dir(&data_dir);

    let app_lock = InstanceLock::acquire_app(&paths.config_dir).expect("acquire app lock");
    assert!(InstanceLock::is_app_held(&paths.config_dir));

    let dup_err = InstanceLock::acquire_app(&paths.config_dir)
        .expect_err("second app instance must be rejected");
    assert!(matches!(dup_err, CoreError::InstanceAlreadyRunning { .. }));

    // Child daemon lock uses a separate namespace so it succeeds alongside the app lock.
    let daemon_lock =
        InstanceLock::acquire(&paths.config_dir).expect("daemon lock must coexist with app lock");
    assert!(InstanceLock::is_held(&paths.config_dir));

    let signal = paths.app_focus_signal_path();
    assert!(!take_app_focus_signal(&signal));
    write_app_focus_signal(&signal, 1_766_800_000_000).expect("write focus signal");
    assert!(take_app_focus_signal(&signal));
    assert!(!take_app_focus_signal(&signal));

    drop(daemon_lock);
    drop(app_lock);
    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
fn r1_local_client_reloads_rotated_token_once_without_lockout() {
    let router_bin = find_sibling_router_binary();
    let data_dir = temp_dir("r1_token_reload");
    let paths = RouterPaths::from_base_dir(&data_dir);

    let cfg = RouterConfigV1 {
        openai_api_port: free_loopback_port(),
        lan_port: free_loopback_port(),
        web_panel_port: free_loopback_port(),
        mdns_enabled: false,
        ..RouterConfigV1::default()
    };
    save_router_config(&paths.router_config_path(), &cfg).expect("save config");

    let supervisor = DaemonSupervisor::start_with_binary(&paths, Some(&data_dir), &router_bin)
        .expect("start DaemonSupervisor");
    let ready = supervisor.ready_info();

    let client_a = LocalDaemonClient::from_token_file(&ready.local_token_path).expect("client a");
    let client_b = LocalDaemonClient::from_token_file(&ready.local_token_path).expect("client b");
    let gen_before = client_b.token_generation();

    // Rotate tokens via client_a, rewriting local.token on disk and invalidating client_b's cache.
    client_a.rotate_tokens().expect("rotate tokens");

    // client_b must detect 401, reload local.token once, bump token_generation, and succeed.
    let status = client_b
        .fetch_status()
        .expect("client_b must recover after token rotation");
    assert_eq!(status.web_panel_port, cfg.web_panel_port);
    assert!(
        client_b.token_generation() > gen_before,
        "token_generation must increment on reload"
    );
    let boot = client_b
        .issue_bootstrap_url()
        .expect("bootstrap url after reload");
    assert!(boot.starts_with(&format!("http://127.0.0.1:{}/?t=", cfg.web_panel_port)));

    supervisor.shutdown();
    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
fn r2_supervisor_reports_external_daemon_exit_via_alive_flag_and_hook() {
    let router_bin = find_sibling_router_binary();
    let data_dir = temp_dir("r2_external_exit");
    let paths = RouterPaths::from_base_dir(&data_dir);

    let cfg = RouterConfigV1 {
        openai_api_port: free_loopback_port(),
        lan_port: free_loopback_port(),
        web_panel_port: free_loopback_port(),
        mdns_enabled: false,
        ..RouterConfigV1::default()
    };
    save_router_config(&paths.router_config_path(), &cfg).expect("save config");

    let supervisor = DaemonSupervisor::start_with_binary(&paths, Some(&data_dir), &router_bin)
        .expect("start DaemonSupervisor");
    assert!(supervisor.is_daemon_alive());

    let exited_flag = Arc::new(AtomicBool::new(false));
    let flag_ref = Arc::clone(&exited_flag);
    supervisor.set_on_exit(Arc::new(move || {
        flag_ref.store(true, Ordering::Release);
    }));

    let client =
        LocalDaemonClient::from_token_file(&supervisor.ready_info().local_token_path).expect("c");
    client.request_shutdown().expect("external shutdown");

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !supervisor.is_daemon_alive() && exited_flag.load(Ordering::Acquire) {
            supervisor.shutdown();
            let _ = fs::remove_dir_all(&data_dir);
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    supervisor.shutdown();
    panic!(
        "supervisor did not report external daemon exit (alive={}, hook={})",
        supervisor.is_daemon_alive(),
        exited_flag.load(Ordering::Acquire)
    );
}

#[test]
fn r5_supervisor_fails_fast_when_config_mode_is_worker() {
    let router_bin = find_sibling_router_binary();
    let data_dir = temp_dir("r5_worker_mode");
    let paths = RouterPaths::from_base_dir(&data_dir);

    let cfg = RouterConfigV1 {
        mode: NodeMode::Worker,
        openai_api_port: free_loopback_port(),
        lan_port: free_loopback_port(),
        web_panel_port: free_loopback_port(),
        mdns_enabled: false,
        ..RouterConfigV1::default()
    };
    save_router_config(&paths.router_config_path(), &cfg).expect("save worker config");

    let started = Instant::now();
    let err = match DaemonSupervisor::start_with_binary(&paths, Some(&data_dir), &router_bin) {
        Ok(sup) => {
            sup.shutdown();
            panic!("supervisor must reject mode=worker");
        }
        Err(msg) => msg,
    };
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "must fail fast instead of timing out, took {elapsed:?}"
    );
    assert!(
        err.contains("worker") && err.contains("--no-ui"),
        "error message must explain worker / --no-ui clearly, got: {err}"
    );

    let _ = fs::remove_dir_all(&data_dir);
}
