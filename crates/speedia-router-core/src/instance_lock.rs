//! Cross-platform per-directory single-instance lock (`InstanceLock`), desktop focus-handoff
//! signal (`app_focus.signal`), and headless runtime control files (`pause_control.json` and
//! `runtime_state.json`).
//!
//! - On Windows, acquires a named Win32 mutex keyed by the SHA-256 of the canonicalized,
//!   lowercased `config_dir` path (`Local\SpeedIA-Router-Instance-<32hex>` for the daemon and
//!   `Local\SpeedIA-Router-App-<32hex>` for the desktop shell).
//! - On Unix, acquires a non-blocking exclusive advisory lock (`File::try_lock`) on
//!   `<config_dir>/speedia-router.lock` (daemon) or `<config_dir>/speedia-router-app.lock` (app)
//!   without unlinking the file in `Drop` (preventing POSIX flock unlink races).
//! - All control files are non-sensitive operational metadata (zero prompts, zero secrets)
//!   persisted atomically with owner-only permissions.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use speedia_router_protocol::{NodeMode, NodeRuntimeState};

use crate::error::CoreError;
use crate::paths::{APP_INSTANCE_LOCK_FILE, INSTANCE_LOCK_FILE};
use crate::storage::{
    ensure_private_dir, path_label, read_bounded_utf8_file, restrict_file_permissions,
    write_atomic_unique,
};

/// Maximum accepted size for `pause_control.json` (4 KiB).
pub const MAX_PAUSE_CONTROL_BYTES: u64 = 4_096;

/// Maximum accepted size for `runtime_state.json` (8 KiB).
pub const MAX_RUNTIME_STATE_BYTES: u64 = 8_192;

#[cfg(target_os = "windows")]
mod platform {
    use std::ffi::OsStr;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use ring::digest::{SHA256, digest};
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE,
    };
    use windows::Win32::System::Threading::{
        CreateMutexW, OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS,
    };
    use windows::core::PCWSTR;

    const SYNCHRONIZE: u32 = 0x0010_0000;

    use crate::error::CoreError;

    struct SendHandle(HANDLE);

    // SAFETY: The mutex is created with `bInitialOwner = false`, so the handle is only waited on
    // for existence and released via `CloseHandle`, which is thread-safe on Windows.
    unsafe impl Send for SendHandle {}

    impl Drop for SendHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned handle returned by `CreateMutexW`.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    pub(super) struct LockGuard(#[allow(dead_code)] SendHandle);

    fn mutex_name_for_config_dir(prefix: &str, config_dir: &Path) -> String {
        let canonical = fs::canonicalize(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
        let normalized = canonical.to_string_lossy().to_lowercase();
        let hash = digest(&SHA256, normalized.as_bytes());
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut hex = String::with_capacity(32);
        for b in &hash.as_ref()[..16] {
            hex.push(HEX[(b >> 4) as usize] as char);
            hex.push(HEX[(b & 0x0f) as usize] as char);
        }
        format!("Local\\{prefix}-{hex}")
    }

    pub(super) fn acquire(
        config_dir: &Path,
        win_prefix: &str,
        _unix_file_name: &str,
    ) -> Result<LockGuard, CoreError> {
        let name = mutex_name_for_config_dir(win_prefix, config_dir);
        let wide: Vec<u16> = OsStr::new(&name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `wide` is NUL-terminated UTF-16 and `bInitialOwner` is `false`.
        let created = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) };
        match created {
            Ok(handle) => {
                // SAFETY: Reading the calling thread's last error immediately after `CreateMutexW`.
                let last_err = unsafe { GetLastError() };
                if last_err == ERROR_ALREADY_EXISTS {
                    // Close our duplicate reference immediately so we do not extend the holder's lifetime.
                    // SAFETY: `handle` is a valid owned handle returned by `CreateMutexW`.
                    let _ = unsafe { CloseHandle(handle) };
                    return Err(CoreError::InstanceAlreadyRunning {
                        config_dir: config_dir.to_path_buf(),
                    });
                }
                Ok(LockGuard(SendHandle(handle)))
            }
            Err(err) => {
                if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                    return Err(CoreError::InstanceAlreadyRunning {
                        config_dir: config_dir.to_path_buf(),
                    });
                }
                Err(CoreError::Io(format!(
                    "failed to acquire Windows single-instance mutex for '{}': {err}",
                    crate::storage::path_label(config_dir)
                )))
            }
        }
    }

    pub(super) fn is_held(config_dir: &Path, win_prefix: &str, _unix_file_name: &str) -> bool {
        let name = mutex_name_for_config_dir(win_prefix, config_dir);
        let wide: Vec<u16> = OsStr::new(&name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `wide` is NUL-terminated UTF-16 and `SYNCHRONIZE` only probes mutex existence.
        match unsafe {
            OpenMutexW(
                SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE),
                false,
                PCWSTR(wide.as_ptr()),
            )
        } {
            Ok(handle) => {
                // SAFETY: Close the handle immediately without retaining ownership.
                let _ = unsafe { CloseHandle(handle) };
                true
            }
            Err(err) => err.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::fs::{self, File, OpenOptions, TryLockError};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;
    use std::time::Duration;

    use crate::error::CoreError;
    use crate::storage::{path_label, restrict_file_permissions};

    // Never unlink the lock file in `Drop` to avoid POSIX flock unlink races.
    pub(super) struct LockGuard(#[allow(dead_code)] File);

    pub(super) fn acquire(
        config_dir: &Path,
        _win_prefix: &str,
        unix_file_name: &str,
    ) -> Result<LockGuard, CoreError> {
        let lock_path = config_dir.join(unix_file_name);
        let pre_meta = match fs::symlink_metadata(&lock_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(CoreError::Validation(format!(
                        "refusing symlink or non-regular lock file '{}'",
                        path_label(&lock_path)
                    )));
                }
                Some(meta)
            }
            Err(_) => None,
        };

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)?;

        // Guard against symlink replacement between `symlink_metadata` and `open`.
        let post_meta = fs::symlink_metadata(&lock_path)?;
        let fd_meta = file.metadata()?;
        if post_meta.file_type().is_symlink()
            || !fd_meta.is_file()
            || fd_meta.dev() != post_meta.dev()
            || fd_meta.ino() != post_meta.ino()
            || pre_meta
                .as_ref()
                .is_some_and(|m| m.dev() != fd_meta.dev() || m.ino() != fd_meta.ino())
        {
            return Err(CoreError::Validation(format!(
                "refusing symlink or replaced lock file '{}'",
                path_label(&lock_path)
            )));
        }
        let _ = restrict_file_permissions(&lock_path)?;

        // Retry once briefly to avoid spurious contention with a concurrent shared read-only probe.
        for attempt in 0..2_u8 {
            match file.try_lock() {
                Ok(()) => return Ok(LockGuard(file)),
                Err(TryLockError::WouldBlock) if attempt == 0 => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(CoreError::InstanceAlreadyRunning {
                        config_dir: config_dir.to_path_buf(),
                    });
                }
                Err(TryLockError::Error(err)) => {
                    return Err(CoreError::Io(format!(
                        "failed to lock '{}': {err}",
                        path_label(&lock_path)
                    )));
                }
            }
        }
        Err(CoreError::InstanceAlreadyRunning {
            config_dir: config_dir.to_path_buf(),
        })
    }

    pub(super) fn is_held(config_dir: &Path, _win_prefix: &str, unix_file_name: &str) -> bool {
        let lock_path = config_dir.join(unix_file_name);
        let Ok(meta) = fs::symlink_metadata(&lock_path) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return false;
        }
        let Ok(file) = OpenOptions::new().read(true).open(&lock_path) else {
            return false;
        };
        let Ok(fd_meta) = file.metadata() else {
            return false;
        };
        if !fd_meta.is_file() || fd_meta.dev() != meta.dev() || fd_meta.ino() != meta.ino() {
            return false;
        }
        matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
    }
}

#[cfg(not(any(target_os = "windows", unix)))]
mod platform {
    use std::path::Path;

    use crate::error::CoreError;

    pub(super) struct LockGuard;

    pub(super) fn acquire(
        _config_dir: &Path,
        _win_prefix: &str,
        _unix_file_name: &str,
    ) -> Result<LockGuard, CoreError> {
        Ok(LockGuard)
    }

    pub(super) fn is_held(_config_dir: &Path, _win_prefix: &str, _unix_file_name: &str) -> bool {
        false
    }
}

const DAEMON_MUTEX_PREFIX: &str = "SpeedIA-Router-Instance";
const APP_MUTEX_PREFIX: &str = "SpeedIA-Router-App";

/// Exclusive per-configuration-directory lock preventing duplicate daemon or desktop app
/// instances from corrupting shared state files.
pub struct InstanceLock {
    config_dir: PathBuf,
    _guard: platform::LockGuard,
}

impl fmt::Debug for InstanceLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceLock")
            .field("config_dir", &self.config_dir)
            .finish()
    }
}

impl InstanceLock {
    /// Acquires the daemon single-instance lock for `config_dir`.
    pub fn acquire(config_dir: &Path) -> Result<Self, CoreError> {
        Self::acquire_named(config_dir, DAEMON_MUTEX_PREFIX, INSTANCE_LOCK_FILE)
    }

    /// Acquires the desktop Tauri app single-instance lock for `config_dir` (separate namespace
    /// so `speedia-router-app` does not block its own child `speedia-router` daemon).
    pub fn acquire_app(config_dir: &Path) -> Result<Self, CoreError> {
        Self::acquire_named(config_dir, APP_MUTEX_PREFIX, APP_INSTANCE_LOCK_FILE)
    }

    fn acquire_named(
        config_dir: &Path,
        win_prefix: &str,
        unix_file_name: &str,
    ) -> Result<Self, CoreError> {
        ensure_private_dir(config_dir)?;
        let guard = platform::acquire(config_dir, win_prefix, unix_file_name)?;
        Ok(Self {
            config_dir: config_dir.to_path_buf(),
            _guard: guard,
        })
    }

    /// Returns `true` if another daemon currently holds the lock for `config_dir`.
    ///
    /// Never creates directories while probing.
    pub fn is_held(config_dir: &Path) -> bool {
        Self::is_named_held(config_dir, DAEMON_MUTEX_PREFIX, INSTANCE_LOCK_FILE)
    }

    /// Returns `true` if another desktop app instance currently holds the app lock for `config_dir`.
    ///
    /// Never creates directories while probing.
    pub fn is_app_held(config_dir: &Path) -> bool {
        Self::is_named_held(config_dir, APP_MUTEX_PREFIX, APP_INSTANCE_LOCK_FILE)
    }

    fn is_named_held(config_dir: &Path, win_prefix: &str, unix_file_name: &str) -> bool {
        if !config_dir.is_dir() {
            return false;
        }
        platform::is_held(config_dir, win_prefix, unix_file_name)
    }

    /// Returns the configuration directory protected by this lock.
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }
}

/// Atomically writes a non-sensitive focus-handoff marker requested by a second desktop launch.
pub fn write_app_focus_signal(path: &Path, now_ms: u64) -> Result<(), CoreError> {
    let payload = now_ms.to_string();
    write_atomic_unique(path, payload.as_bytes())?;
    let _ = restrict_file_permissions(path)?;
    Ok(())
}

/// Consumes an existing regular non-symlink focus-handoff marker, returning `true` when present.
pub fn take_app_focus_signal(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    fs::remove_file(path).is_ok()
}

/// Owner-only pause/resume request persisted for headless `--no-ui` workers (`pause_control.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauseControlState {
    pub paused: bool,
    pub updated_at_unix_ms: u64,
}

/// Reads `pause_control.json` if present (bounded 4 KiB, rejects symlinks).
pub fn read_pause_control(path: &Path) -> Result<Option<PauseControlState>, CoreError> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = read_bounded_utf8_file(path, MAX_PAUSE_CONTROL_BYTES)?;
    let parsed: PauseControlState = serde_json::from_str(&raw).map_err(|err| {
        CoreError::Validation(format!(
            "invalid pause_control.json '{}': {err}",
            path_label(path)
        ))
    })?;
    Ok(Some(parsed))
}

/// Atomically persists `pause_control.json` with owner-only permissions.
pub fn write_pause_control(
    path: &Path,
    paused: bool,
    updated_at_unix_ms: u64,
) -> Result<PauseControlState, CoreError> {
    let state = PauseControlState {
        paused,
        updated_at_unix_ms,
    };
    let bytes = serde_json::to_vec_pretty(&state).map_err(|err| {
        CoreError::Validation(format!("failed to serialize pause control: {err}"))
    })?;
    write_atomic_unique(path, &bytes)?;
    let _ = restrict_file_permissions(path)?;
    Ok(state)
}

/// Non-sensitive live daemon snapshot persisted in `cache_dir/runtime_state.json` so CLI commands
/// (`status`, `pause`, `resume`) can inspect headless `--no-ui` workers with zero Web Panel ports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeStateSnapshot {
    pub pid: u32,
    pub mode: NodeMode,
    pub node_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_api_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_panel_port: Option<u16>,
    pub local_worker_paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_worker_state: Option<NodeRuntimeState>,
    pub models_ready: usize,
    pub in_flight: usize,
    pub updated_at_unix_ms: u64,
}

/// Reads `runtime_state.json` if present (bounded 8 KiB, rejects symlinks).
pub fn read_runtime_state(path: &Path) -> Result<Option<RuntimeStateSnapshot>, CoreError> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = read_bounded_utf8_file(path, MAX_RUNTIME_STATE_BYTES)?;
    let parsed: RuntimeStateSnapshot = serde_json::from_str(&raw).map_err(|err| {
        CoreError::Validation(format!(
            "invalid runtime_state.json '{}': {err}",
            path_label(path)
        ))
    })?;
    Ok(Some(parsed))
}

/// Atomically persists `runtime_state.json` with owner-only permissions.
pub fn write_runtime_state(path: &Path, snap: &RuntimeStateSnapshot) -> Result<(), CoreError> {
    let bytes = serde_json::to_vec_pretty(snap).map_err(|err| {
        CoreError::Validation(format!("failed to serialize runtime state: {err}"))
    })?;
    write_atomic_unique(path, &bytes)?;
    let _ = restrict_file_permissions(path)?;
    Ok(())
}

/// Best-effort removal of `runtime_state.json` on clean daemon shutdown.
pub fn remove_runtime_state(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static LOCK_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn unique_dir(tag: &str) -> PathBuf {
        let seq = LOCK_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "speedia_router_lock_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn instance_lock_excludes_same_dir_allows_other_dir_and_releases_on_drop() {
        let dir_a = unique_dir("a");
        let dir_b = unique_dir("b");
        let nonexistent = dir_a.join("missing-sub");

        assert!(!InstanceLock::is_held(&nonexistent));
        assert!(!nonexistent.exists(), "is_held must not create directories");
        assert!(!InstanceLock::is_held(&dir_a));
        assert!(
            !dir_a.join(INSTANCE_LOCK_FILE).exists(),
            "is_held must not create lock file on disk"
        );
        assert!(!InstanceLock::is_app_held(&dir_a));
        assert!(
            !dir_a.join(APP_INSTANCE_LOCK_FILE).exists(),
            "is_app_held must not create app lock file on disk"
        );

        let lock_a = InstanceLock::acquire(&dir_a).expect("acquire lock_a");
        assert_eq!(lock_a.config_dir(), dir_a.as_path());
        assert!(InstanceLock::is_held(&dir_a));

        let dup_err = InstanceLock::acquire(&dir_a).expect_err("second lock on dir_a must fail");
        assert!(matches!(dup_err, CoreError::InstanceAlreadyRunning { .. }));

        let lock_b = InstanceLock::acquire(&dir_b).expect("different dir must succeed");
        assert!(InstanceLock::is_held(&dir_b));

        drop(lock_a);
        assert!(!InstanceLock::is_held(&dir_a));
        let reacquired = InstanceLock::acquire(&dir_a).expect("re-acquire after drop");
        drop(reacquired);
        drop(lock_b);

        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn app_and_daemon_locks_coexist_and_focus_signal_is_consumed_once() {
        let dir = unique_dir("app_daemon");
        assert!(!InstanceLock::is_app_held(&dir));
        assert!(!InstanceLock::is_held(&dir));

        let app_lock = InstanceLock::acquire_app(&dir).expect("acquire app lock");
        assert!(InstanceLock::is_app_held(&dir));
        assert!(!InstanceLock::is_held(&dir));

        let dup_app = InstanceLock::acquire_app(&dir).expect_err("second app lock must fail");
        assert!(matches!(dup_app, CoreError::InstanceAlreadyRunning { .. }));

        let daemon_lock = InstanceLock::acquire(&dir).expect("daemon lock must coexist with app");
        assert!(InstanceLock::is_held(&dir));
        assert!(InstanceLock::is_app_held(&dir));

        let signal_path = dir.join("app_focus.signal");
        assert!(!take_app_focus_signal(&signal_path));
        write_app_focus_signal(&signal_path, 1_766_800_000_001).expect("write signal");
        assert!(take_app_focus_signal(&signal_path));
        assert!(!take_app_focus_signal(&signal_path));

        drop(daemon_lock);
        assert!(!InstanceLock::is_held(&dir));
        assert!(InstanceLock::is_app_held(&dir));
        drop(app_lock);
        assert!(!InstanceLock::is_app_held(&dir));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_control_and_runtime_state_round_trip_with_owner_permissions() {
        let root = unique_dir("ctrl");
        let pause_path = root.join("pause_control.json");
        let state_path = root.join("runtime_state.json");

        assert_eq!(read_pause_control(&pause_path).expect("missing"), None);
        assert_eq!(read_runtime_state(&state_path).expect("missing"), None);

        let written =
            write_pause_control(&pause_path, true, 1_766_800_000_123).expect("write pause control");
        assert_eq!(
            read_pause_control(&pause_path).expect("read pause control"),
            Some(written)
        );

        let snap = RuntimeStateSnapshot {
            pid: std::process::id(),
            mode: NodeMode::Worker,
            node_id: "abcd1234ef567890".to_owned(),
            display_name: "Test Worker".to_owned(),
            lan_addr: Some("0.0.0.0:4668".to_owned()),
            openai_api_addr: None,
            web_panel_port: None,
            local_worker_paused: true,
            local_worker_state: Some(NodeRuntimeState::Paused),
            models_ready: 2,
            in_flight: 0,
            updated_at_unix_ms: 1_766_800_000_456,
        };
        write_runtime_state(&state_path, &snap).expect("write runtime state");
        assert_eq!(
            read_runtime_state(&state_path).expect("read runtime state"),
            Some(snap)
        );

        #[cfg(target_os = "windows")]
        {
            assert!(crate::storage::has_protected_windows_dacl(&pause_path).expect("pause dacl"));
            assert!(crate::storage::has_protected_windows_dacl(&state_path).expect("state dacl"));
        }

        remove_runtime_state(&state_path);
        assert!(!state_path.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
