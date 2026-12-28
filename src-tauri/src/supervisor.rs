//! Kernel process containment (`Job Object` on Windows / process group + `PR_SET_PDEATHSIG` on
//! Unix) and lifecycle supervisor for the sibling `speedia-router` daemon process.

use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use speedia_router_core::{InstanceLock, RouterPaths, load_router_config};
use speedia_router_protocol::{NodeMode, is_bidi_control, strip_control_chars};

use crate::local_client::LocalDaemonClient;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CAPTURED_STDERR_BYTES: usize = 2_048;

#[cfg(target_os = "windows")]
mod containment {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows::core::PCWSTR;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub(super) struct PlatformGuard(HANDLE);

    // SAFETY: Win32 Job Object handles can be closed or terminated from any thread.
    unsafe impl Send for PlatformGuard {}

    impl Drop for PlatformGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // Closing the job handle terminates all processes assigned to it when
                // `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` is set.
                // SAFETY: `self.0` is an owned Job Object handle created by `CreateJobObjectW`.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    pub(super) fn prepare_command(cmd: &mut Command) {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    pub(super) fn attach_child(child: &mut Child) -> Result<PlatformGuard, String> {
        // SAFETY: Creating an anonymous Job Object with default security attributes.
        let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
            .map_err(|err| format!("CreateJobObjectW failed: {err}"))?;
        let guard = PlatformGuard(job);

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        let info_len =
            u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .map_err(|_| "JOBOBJECT_EXTENDED_LIMIT_INFORMATION size overflow".to_owned())?;

        // SAFETY: `info` is a valid struct matching `JobObjectExtendedLimitInformation`.
        unsafe {
            SetInformationJobObject(
                guard.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                info_len,
            )
        }
        .map_err(|err| format!("SetInformationJobObject failed: {err}"))?;

        let proc_handle = HANDLE(child.as_raw_handle());
        // SAFETY: `guard.0` is a valid Job Object and `proc_handle` is a valid child process handle.
        if let Err(err) = unsafe { AssignProcessToJobObject(guard.0, proc_handle) } {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("AssignProcessToJobObject failed: {err}"));
        }

        Ok(guard)
    }

    pub(super) fn terminate_guard(guard: &PlatformGuard, child: &mut Child) {
        if !guard.0.is_invalid() {
            // SAFETY: `guard.0` is an owned Job Object handle containing `child`.
            let _ = unsafe { TerminateJobObject(guard.0, 1) };
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(unix)]
mod containment {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    pub(super) struct PlatformGuard {
        pgid: i32,
    }

    pub(super) fn prepare_command(cmd: &mut Command) {
        #[cfg(target_os = "linux")]
        let expected_ppid = unsafe { libc::getpid() };

        // SAFETY: Only async-signal-safe syscalls are invoked in `pre_exec`.
        unsafe {
            cmd.pre_exec(move || {
                let _ = libc::setpgid(0, 0);
                #[cfg(target_os = "linux")]
                {
                    let _ = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0);
                    // Guard against the race where the parent died before `prctl` ran.
                    if libc::getppid() != expected_ppid {
                        libc::_exit(1);
                    }
                }
                Ok(())
            });
        }
    }

    pub(super) fn attach_child(child: &mut Child) -> Result<PlatformGuard, String> {
        let pgid = i32::try_from(child.id())
            .map_err(|_| "child PID exceeded i32 range for process group".to_owned())?;
        Ok(PlatformGuard { pgid })
    }

    pub(super) fn terminate_guard(guard: &PlatformGuard, child: &mut Child) {
        if guard.pgid > 0 {
            // SAFETY: Sending SIGTERM to the child's isolated process group.
            let _ = unsafe { libc::kill(-guard.pgid, libc::SIGTERM) };
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if guard.pgid > 0 {
            // SAFETY: Escalating to SIGKILL on the isolated process group after grace window.
            let _ = unsafe { libc::kill(-guard.pgid, libc::SIGKILL) };
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(not(any(target_os = "windows", unix)))]
mod containment {
    use std::process::{Child, Command};

    pub(super) struct PlatformGuard;

    pub(super) fn prepare_command(_cmd: &mut Command) {}

    pub(super) fn attach_child(_child: &mut Child) -> Result<PlatformGuard, String> {
        Ok(PlatformGuard)
    }

    pub(super) fn terminate_guard(_guard: &PlatformGuard, child: &mut Child) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Child process wrapped in OS-level containment so force-killing the supervisor terminates it.
pub struct ContainedChild {
    child: Child,
    stdin: Option<ChildStdin>,
    captured_stderr: Arc<Mutex<Vec<u8>>>,
    guard: containment::PlatformGuard,
}

impl ContainedChild {
    /// Spawns `bin_path` with `args` inside a Windows Job Object or Unix process group,
    /// draining `stderr` asynchronously into a bounded 2 KiB buffer for startup diagnostics.
    pub fn spawn(bin_path: &Path, args: &[OsString], piped_stdin: bool) -> Result<Self, String> {
        let mut cmd = Command::new(bin_path);
        cmd.args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .stdin(if piped_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        containment::prepare_command(&mut cmd);

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("failed to spawn '{}': {err}", bin_path.display()))?;
        let guard = containment::attach_child(&mut child)?;
        let stdin = child.stdin.take();
        let captured_stderr = Arc::new(Mutex::new(Vec::new()));
        if let Some(mut stderr_pipe) = child.stderr.take() {
            let buf_ref = Arc::clone(&captured_stderr);
            let _ = thread::Builder::new()
                .name("daemon-stderr-drain".to_owned())
                .spawn(move || {
                    let mut chunk = [0_u8; 512];
                    loop {
                        match stderr_pipe.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if let Ok(mut guard) = buf_ref.lock()
                                    && guard.len() < MAX_CAPTURED_STDERR_BYTES
                                {
                                    let room = MAX_CAPTURED_STDERR_BYTES - guard.len();
                                    let take = n.min(room);
                                    guard.extend_from_slice(&chunk[..take]);
                                }
                            }
                        }
                    }
                });
        }

        Ok(Self {
            child,
            stdin,
            captured_stderr,
            guard,
        })
    }

    /// Returns a sanitized excerpt of the child's startup stderr output (max 256 chars, no CTLs).
    pub fn stderr_excerpt(&self) -> String {
        let raw = self
            .captured_stderr
            .lock()
            .map(|g| String::from_utf8_lossy(&g).into_owned())
            .unwrap_or_default();
        let cleaned: String = strip_control_chars(&raw)
            .chars()
            .filter(|&c| !is_bidi_control(c))
            .collect();
        cleaned.trim().chars().take(256).collect()
    }

    /// Returns the child process ID.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Non-blocking check for child exit.
    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Drops the piped stdin handle (triggering `--parent-stdin-watchdog` in the child).
    pub fn close_stdin(&mut self) {
        self.stdin.take();
    }

    /// Forcefully terminates the child process and its containment group (safe after exit).
    pub fn force_terminate(&mut self) {
        self.stdin.take();
        if matches!(self.child.try_wait(), Ok(None)) {
            containment::terminate_guard(&self.guard, &mut self.child);
        }
    }
}

impl Drop for ContainedChild {
    fn drop(&mut self) {
        self.stdin.take();
        if matches!(self.child.try_wait(), Ok(None)) {
            containment::terminate_guard(&self.guard, &mut self.child);
        }
    }
}

/// Information returned once the supervised `speedia-router` daemon is healthy and ready.
#[derive(Debug, Clone)]
pub struct DaemonReadyInfo {
    pub panel_port: u16,
    pub local_token_path: PathBuf,
}

enum SupervisorCmd {
    Shutdown(mpsc::Sender<()>),
}

type ExitHook = Arc<dyn Fn() + Send + Sync>;

/// Supervises a single sibling `speedia-router serve` child process on a dedicated long-lived
/// thread (preserving Linux `PR_SET_PDEATHSIG` semantics for the child's entire lifetime).
pub struct DaemonSupervisor {
    ready: DaemonReadyInfo,
    cmd_tx: mpsc::Sender<SupervisorCmd>,
    daemon_alive: Arc<AtomicBool>,
    on_exit: Arc<Mutex<Option<ExitHook>>>,
    stopped: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl DaemonSupervisor {
    /// Resolves the sibling `speedia-router` binary safely (no arbitrary `PATH` lookup).
    ///
    /// `SPEEDIA_ROUTER_BIN` is honored strictly in debug/test builds to prevent release-build
    /// environment variable hijacking (A8-H6).
    pub fn resolve_daemon_binary() -> Result<PathBuf, String> {
        #[cfg(any(debug_assertions, test))]
        if let Some(raw) = std::env::var_os("SPEEDIA_ROUTER_BIN")
            && !raw.is_empty()
        {
            let candidate = PathBuf::from(raw);
            let meta = fs::symlink_metadata(&candidate).map_err(|err| {
                format!(
                    "SPEEDIA_ROUTER_BIN '{}' is not accessible: {err}",
                    candidate.display()
                )
            })?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(format!(
                    "SPEEDIA_ROUTER_BIN '{}' must be a regular non-symlink file",
                    candidate.display()
                ));
            }
            return Ok(candidate);
        }

        let current_exe = std::env::current_exe()
            .map_err(|err| format!("failed to locate current executable: {err}"))?;
        let exe_dir = current_exe
            .parent()
            .ok_or_else(|| "executable has no parent directory".to_owned())?;
        let bin_name = if cfg!(windows) {
            "speedia-router.exe"
        } else {
            "speedia-router"
        };
        let sibling = exe_dir.join(bin_name);
        let meta = fs::symlink_metadata(&sibling).map_err(|_| {
            format!(
                "could not find sibling daemon binary '{}' next to '{}'",
                sibling.display(),
                current_exe.display()
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!(
                "sibling daemon binary '{}' must be a regular non-symlink file",
                sibling.display()
            ));
        }
        Ok(sibling)
    }

    /// Launches `speedia-router serve --parent-stdin-watchdog` using the resolved sibling binary
    /// and waits until its loopback local control API responds to `/api/v1/status`.
    pub fn start(
        paths: &RouterPaths,
        data_dir_override: Option<&Path>,
    ) -> Result<Arc<Self>, String> {
        let daemon_bin = Self::resolve_daemon_binary()?;
        Self::start_with_binary(paths, data_dir_override, &daemon_bin)
    }

    /// Launches the given `daemon_bin` path inside OS-level containment (parallel-safe for tests).
    pub fn start_with_binary(
        paths: &RouterPaths,
        data_dir_override: Option<&Path>,
        daemon_bin: &Path,
    ) -> Result<Arc<Self>, String> {
        Self::start_with_binary_and_hook(paths, data_dir_override, daemon_bin, None)
    }

    /// Launches `daemon_bin` with an optional callback invoked when the daemon exits unexpectedly.
    pub fn start_with_binary_and_hook(
        paths: &RouterPaths,
        data_dir_override: Option<&Path>,
        daemon_bin: &Path,
        on_exit_hook: Option<ExitHook>,
    ) -> Result<Arc<Self>, String> {
        // Fail fast (R5) when configured for headless `worker` mode, which intentionally has no
        // local Web Panel or `local.token`.
        if let Ok((cfg, _)) = load_router_config(&paths.router_config_path())
            && cfg.mode == NodeMode::Worker
        {
            return Err(
                "router_config.json is set to 'worker' mode (headless Equipo 2 without Web Panel). Run 'speedia-router serve --mode worker --no-ui' in a terminal, or change mode to 'both' or 'coordinator' to launch the desktop app."
                    .to_owned(),
            );
        }

        if InstanceLock::is_held(&paths.config_dir) {
            return Err(format!(
                "Another SpeedIA Router daemon is already running for configuration directory '{}'.",
                paths.config_dir.display()
            ));
        }

        // Remove stale token file only when the single-instance lock is confirmed free.
        let token_path = paths.local_token_path();
        if token_path.exists() {
            let _ = fs::remove_file(&token_path);
        }

        let daemon_bin = daemon_bin.to_path_buf();
        let mut args: Vec<OsString> = Vec::new();
        // Format `--data-dir=<dir>` as a single argument (prevents hyphen-prefix clap ambiguity)
        // and propagate the portable data root if the daemon binary sits in a different folder.
        let effective_data_dir: Option<PathBuf> = if let Some(dir) = data_dir_override {
            Some(dir.to_path_buf())
        } else if paths.portable {
            let current_parent = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
            let daemon_parent = daemon_bin.parent().map(Path::to_path_buf);
            if current_parent != daemon_parent {
                paths.config_dir.parent().map(Path::to_path_buf)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(dir) = effective_data_dir {
            let mut flag = OsString::from("--data-dir=");
            flag.push(dir.as_os_str());
            args.push(flag);
        }
        args.push(OsString::from("serve"));
        args.push(OsString::from("--parent-stdin-watchdog"));

        let (ready_tx, ready_rx) = mpsc::channel::<Result<DaemonReadyInfo, String>>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<SupervisorCmd>();
        let daemon_alive = Arc::new(AtomicBool::new(false));
        let on_exit: Arc<Mutex<Option<ExitHook>>> = Arc::new(Mutex::new(on_exit_hook));
        let token_path_bg = token_path.clone();
        let alive_bg = Arc::clone(&daemon_alive);
        let on_exit_bg = Arc::clone(&on_exit);

        let thread = thread::Builder::new()
            .name("daemon-supervisor".to_owned())
            .spawn(move || {
                let mut child = match ContainedChild::spawn(&daemon_bin, &args, true) {
                    Ok(c) => c,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                tracing::info!(pid = child.pid(), "spawned contained speedia-router daemon");

                let deadline = Instant::now() + STARTUP_TIMEOUT;
                let ready_port = loop {
                    if let Ok(Some(status)) = child.try_wait() {
                        // Give stderr drain thread a moment to flush final lines before exiting.
                        thread::sleep(Duration::from_millis(30));
                        let detail = child.stderr_excerpt();
                        let msg = if detail.is_empty() {
                            format!(
                                "speedia-router daemon exited unexpectedly during startup ({status})"
                            )
                        } else {
                            format!(
                                "speedia-router daemon exited during startup ({status}): {detail}"
                            )
                        };
                        let _ = ready_tx.send(Err(msg));
                        return;
                    }
                    if let Ok(client) = LocalDaemonClient::from_token_file(&token_path_bg)
                        && client.fetch_status().is_ok()
                    {
                        break client.port();
                    }
                    if Instant::now() >= deadline {
                        child.force_terminate();
                        let _ = ready_tx.send(Err(
                            "timed out waiting for speedia-router local API to become ready"
                                .to_owned(),
                        ));
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                };

                alive_bg.store(true, Ordering::Release);
                let _ = ready_tx.send(Ok(DaemonReadyInfo {
                    panel_port: ready_port,
                    local_token_path: token_path_bg.clone(),
                }));

                // Wait for either an explicit shutdown command or unexpected daemon exit.
                loop {
                    match cmd_rx.recv_timeout(Duration::from_millis(250)) {
                        Ok(SupervisorCmd::Shutdown(done_tx)) => {
                            if matches!(child.try_wait(), Ok(None)) {
                                if let Ok(client) =
                                    LocalDaemonClient::from_token_file(&token_path_bg)
                                {
                                    let _ = client.request_shutdown();
                                }
                                child.close_stdin();

                                let stop_deadline = Instant::now() + GRACEFUL_SHUTDOWN_TIMEOUT;
                                while Instant::now() < stop_deadline {
                                    if matches!(child.try_wait(), Ok(Some(_))) {
                                        break;
                                    }
                                    thread::sleep(Duration::from_millis(50));
                                }
                                if matches!(child.try_wait(), Ok(None)) {
                                    tracing::warn!(
                                        pid = child.pid(),
                                        "daemon did not exit within grace window; terminating"
                                    );
                                    child.force_terminate();
                                }
                            }
                            alive_bg.store(false, Ordering::Release);
                            let _ = done_tx.send(());
                            return;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            child.close_stdin();
                            child.force_terminate();
                            alive_bg.store(false, Ordering::Release);
                            return;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if let Ok(Some(status)) = child.try_wait() {
                                tracing::warn!(
                                    %status,
                                    "speedia-router daemon exited while app was active"
                                );
                                let hook = {
                                    let mut guard = on_exit_bg.lock().ok();
                                    alive_bg.store(false, Ordering::Release);
                                    guard.as_mut().and_then(|g| g.take())
                                };
                                if let Some(cb) = hook {
                                    cb();
                                }
                                return;
                            }
                        }
                    }
                }
            })
            .map_err(|err| format!("failed to spawn supervisor thread: {err}"))?;

        let ready = match ready_rx.recv() {
            Ok(Ok(info)) => info,
            Ok(Err(err)) => {
                let _ = thread.join();
                return Err(err);
            }
            Err(_) => {
                let _ = thread.join();
                return Err("daemon supervisor thread stopped unexpectedly".to_owned());
            }
        };

        Ok(Arc::new(Self {
            ready,
            cmd_tx,
            daemon_alive,
            on_exit,
            stopped: AtomicBool::new(false),
            thread: Mutex::new(Some(thread)),
        }))
    }

    /// Returns `true` while the supervised child daemon is alive and has not exited.
    pub fn is_daemon_alive(&self) -> bool {
        self.daemon_alive.load(Ordering::Acquire)
    }

    /// Registers a single-fire callback invoked when the daemon exits unexpectedly (R2).
    /// If the daemon already exited before registration, invokes `hook` immediately once.
    pub fn set_on_exit(&self, hook: ExitHook) {
        let fire_now = if let Ok(mut guard) = self.on_exit.lock() {
            if !self.is_daemon_alive() {
                *guard = None;
                true
            } else {
                *guard = Some(Arc::clone(&hook));
                false
            }
        } else {
            !self.is_daemon_alive()
        };
        if fire_now {
            hook();
        }
    }

    /// Returns the daemon readiness details (`panel_port` and `local_token_path`).
    pub fn ready_info(&self) -> &DaemonReadyInfo {
        &self.ready
    }

    /// Performs an idempotent graceful shutdown of the child daemon (with bounded kill fallback).
    pub fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        let (done_tx, done_rx) = mpsc::channel();
        if self.cmd_tx.send(SupervisorCmd::Shutdown(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(GRACEFUL_SHUTDOWN_TIMEOUT + Duration::from_secs(3));
        }
        if let Ok(mut guard) = self.thread.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for DaemonSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}
