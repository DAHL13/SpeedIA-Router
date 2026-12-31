//! Standard, portable, and read-only SpeedIA-Desktop directory resolution.
//!
//! Enforces Decision D6: never falls back to `%TEMP%` when OS project directories are
//! unavailable; fails with a clear actionable error instead.

use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use speedia_router_protocol::{HwProfileV1, MAX_HW_PROFILE_BYTES, parse_hw_profile_json};

use crate::error::CoreError;
use crate::storage::{
    ensure_private_dir_with_warning, is_symlink_or_junction, path_label, read_bounded_utf8_file,
};

/// Marker file placed next to the `speedia-router` executable to activate portable `./data/` storage.
pub const PORTABLE_FLAG_FILE: &str = "portable.flag";

/// Single-instance lock file placed inside `config_dir` (Unix `try_lock`).
pub const INSTANCE_LOCK_FILE: &str = "speedia-router.lock";

/// Single-instance lock file for the desktop Tauri shell (separate namespace from daemon).
pub const APP_INSTANCE_LOCK_FILE: &str = "speedia-router-app.lock";

/// Owner-only focus-handoff marker written by a second `speedia-router-app` launch.
pub const APP_FOCUS_SIGNAL_FILE: &str = "app_focus.signal";

/// Owner-only pause/resume control file for headless `--no-ui` local workers.
pub const PAUSE_CONTROL_FILE: &str = "pause_control.json";

/// Non-sensitive owner-only runtime state snapshot written while a daemon is alive.
pub const RUNTIME_STATE_FILE: &str = "runtime_state.json";

/// Reverse-DNS qualifier shared across SpeedIA applications.
pub const ROUTER_APP_QUALIFIER: &str = "io.github.dahl13";

/// Organization identifier shared across SpeedIA applications.
pub const ROUTER_APP_ORG: &str = "SpeedIA";

/// Isolated application name for SpeedIA Router (separate from `SpeedIA` Desktop).
pub const ROUTER_APP_NAME: &str = "SpeedIA-Router";

/// Application name of sibling `SpeedIA-Desktop` (accessed strictly read-only).
pub const DESKTOP_APP_NAME: &str = "SpeedIA";

/// Maximum size accepted when reading SpeedIA-Desktop's optional `engine.json` (64 KiB).
pub const MAX_DESKTOP_ENGINE_JSON_BYTES: u64 = 65_536;

/// Maximum size accepted when reading SpeedIA-Desktop's optional `engine_session.json` (4 KiB).
pub const MAX_DESKTOP_ENGINE_SESSION_BYTES: u64 = 4_096;

/// Resolved filesystem layout for SpeedIA Router configuration, cache, and logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterPaths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub portable: bool,
}

impl RouterPaths {
    /// Resolves paths using `portable.flag` beside the current executable or OS `ProjectDirs`.
    ///
    /// Fails closed without falling back to `%TEMP%` when no safe per-user directory exists (D6).
    pub fn resolve() -> Result<Self, CoreError> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let proj = ProjectDirs::from(ROUTER_APP_QUALIFIER, ROUTER_APP_ORG, ROUTER_APP_NAME);
        Self::resolve_with_sources(exe_dir.as_deref(), proj.as_ref())
    }

    /// Resolves paths from explicit executable directory and OS project directory sources.
    pub fn resolve_with_sources(
        exe_dir: Option<&Path>,
        proj: Option<&ProjectDirs>,
    ) -> Result<Self, CoreError> {
        if let Some(dir) = exe_dir
            && let Some(portable) = Self::resolve_for_exe_dir(dir)
        {
            return Ok(portable);
        }

        if let Some(proj) = proj {
            let data_dir = proj.data_local_dir();
            return Ok(Self {
                config_dir: proj.config_local_dir().to_path_buf(),
                cache_dir: proj.cache_dir().to_path_buf(),
                logs_dir: data_dir.join("logs"),
                portable: false,
            });
        }

        Err(CoreError::PathResolution(
            "could not resolve a safe per-user data directory (user profile environment unavailable); \
             create a portable.flag file beside the speedia-router executable or verify LOCALAPPDATA/HOME"
                .to_owned(),
        ))
    }

    /// Returns portable `./data/{config,cache,logs}` paths if `portable.flag` exists in `exe_dir`.
    pub fn resolve_for_exe_dir(exe_dir: &Path) -> Option<Self> {
        let flag = exe_dir.join(PORTABLE_FLAG_FILE);
        let meta = fs::symlink_metadata(&flag).ok()?;
        if meta.file_type().is_file() {
            Some(Self::portable_under(&exe_dir.join("data")))
        } else {
            None
        }
    }

    /// Builds an isolated non-portable layout under `base` (useful for deterministic tests).
    pub fn from_base_dir(base: &Path) -> Self {
        Self {
            config_dir: base.join("config"),
            cache_dir: base.join("cache"),
            logs_dir: base.join("logs"),
            portable: false,
        }
    }

    fn portable_under(data_dir: &Path) -> Self {
        Self {
            config_dir: data_dir.join("config"),
            cache_dir: data_dir.join("cache"),
            logs_dir: data_dir.join("logs"),
            portable: true,
        }
    }

    /// Creates `config_dir`, `cache_dir`, and `logs_dir` safely with owner-only permissions.
    pub fn ensure_dirs(&self) -> Result<(), CoreError> {
        self.ensure_dirs_with_warnings().map(|_| ())
    }

    /// Creates all directories safely and returns any non-fatal ACL warnings (Decision D9).
    pub fn ensure_dirs_with_warnings(&self) -> Result<Vec<String>, CoreError> {
        let mut warnings = Vec::new();
        if self.portable
            && let Some(data_dir) = self.config_dir.parent()
            && let Ok(meta) = fs::symlink_metadata(data_dir)
            && (is_symlink_or_junction(&meta) || !meta.is_dir())
        {
            return Err(CoreError::Validation(format!(
                "refusing non-directory, symlinked, or junction portable data directory '{}'",
                path_label(data_dir)
            )));
        }
        for dir in [&self.config_dir, &self.cache_dir, &self.logs_dir] {
            if let Some(warning) = ensure_private_dir_with_warning(dir)? {
                warnings.push(warning);
            }
        }
        Ok(warnings)
    }

    /// Path to `router_config.json` (`speedia.router_config.v1`).
    pub fn router_config_path(&self) -> PathBuf {
        self.config_dir.join("router_config.json")
    }

    /// Path to `node_identity.json` (`speedia.router_identity.v1`).
    pub fn node_identity_path(&self) -> PathBuf {
        self.config_dir.join("node_identity.json")
    }

    /// Path to the owner-only Ed25519 private key file.
    pub fn node_private_key_path(&self) -> PathBuf {
        self.config_dir.join("node_identity.key")
    }

    /// Path to `paired_peers.json` (`speedia.router_peers.v1`).
    pub fn paired_peers_path(&self) -> PathBuf {
        self.config_dir.join("paired_peers.json")
    }

    /// Path to `api_agents.json` (`speedia.router_agents.v1`).
    pub fn api_agents_path(&self) -> PathBuf {
        self.config_dir.join("api_agents.json")
    }

    /// Path to `net_bench_history.json` (`speedia.router_net_bench.v1`).
    pub fn net_bench_history_path(&self) -> PathBuf {
        self.cache_dir.join("net_bench_history.json")
    }

    /// Path to the local per-instance CLI/Tauri control token (owner-only).
    pub fn local_token_path(&self) -> PathBuf {
        self.config_dir.join("local.token")
    }

    /// Path to the per-directory single-instance lock file (Unix `try_lock`).
    pub fn instance_lock_path(&self) -> PathBuf {
        self.config_dir.join(INSTANCE_LOCK_FILE)
    }

    /// Path to the desktop Tauri app single-instance lock file (separate from daemon lock).
    pub fn app_instance_lock_path(&self) -> PathBuf {
        self.config_dir.join(APP_INSTANCE_LOCK_FILE)
    }

    /// Path to the owner-only focus-handoff marker consumed by the running desktop app.
    pub fn app_focus_signal_path(&self) -> PathBuf {
        self.cache_dir.join(APP_FOCUS_SIGNAL_FILE)
    }

    /// Path to the owner-only pause/resume control file used by headless `--no-ui` workers.
    pub fn pause_control_path(&self) -> PathBuf {
        self.config_dir.join(PAUSE_CONTROL_FILE)
    }

    /// Path to the non-sensitive live runtime state snapshot removed on clean shutdown.
    pub fn runtime_state_path(&self) -> PathBuf {
        self.cache_dir.join(RUNTIME_STATE_FILE)
    }

    /// Default active log file path.
    pub fn default_log_path(&self) -> PathBuf {
        self.logs_dir.join("speedia-router.log")
    }
}

/// Strictly read-only handle to an optional local `SpeedIA-Desktop` configuration directory.
///
/// Never creates directories, never modifies files, and tolerates missing or corrupt files cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopReadOnlyPaths {
    config_dir: PathBuf,
}

impl DesktopReadOnlyPaths {
    /// Detects the standard `SpeedIA-Desktop` config directory on this host if it exists as a real directory.
    pub fn detect() -> Option<Self> {
        let proj = ProjectDirs::from(ROUTER_APP_QUALIFIER, ROUTER_APP_ORG, DESKTOP_APP_NAME)?;
        let config_dir = proj.config_local_dir().to_path_buf();
        let meta = fs::symlink_metadata(&config_dir).ok()?;
        if !is_symlink_or_junction(&meta) && meta.is_dir() {
            Some(Self { config_dir })
        } else {
            None
        }
    }

    /// Constructs a read-only handle from an explicit `SpeedIA-Desktop` config directory path.
    pub fn from_config_dir(config_dir: PathBuf) -> Self {
        Self { config_dir }
    }

    /// Returns the `SpeedIA-Desktop` config directory path.
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// Path to `SpeedIA-Desktop`'s `engine.json` (read-only).
    pub fn engine_json_path(&self) -> PathBuf {
        self.config_dir.join("engine.json")
    }

    /// Path to `SpeedIA-Desktop`'s `engine_session.json` (read-only).
    pub fn engine_session_path(&self) -> PathBuf {
        self.config_dir.join("engine_session.json")
    }

    /// Path to an optional local `speedia-hw-profile` v1 JSON export (`hw_profile.json`, read-only).
    pub fn hw_profile_path(&self) -> PathBuf {
        self.config_dir.join("hw_profile.json")
    }

    fn ensure_regular_config_dir(&self) -> Result<bool, CoreError> {
        let dir_meta = match fs::symlink_metadata(&self.config_dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err.into()),
        };
        if is_symlink_or_junction(&dir_meta) || !dir_meta.is_dir() {
            return Err(CoreError::Validation(format!(
                "refusing non-directory, symlinked, or junction SpeedIA-Desktop directory '{}'",
                path_label(&self.config_dir)
            )));
        }
        Ok(true)
    }

    /// Reads `engine.json` from `SpeedIA-Desktop` if present, enforcing a 64 KiB cap and rejecting symlinks/junctions.
    pub fn read_engine_json_bounded(&self) -> Result<Option<String>, CoreError> {
        if !self.ensure_regular_config_dir()? {
            return Ok(None);
        }
        let path = self.engine_json_path();
        match fs::symlink_metadata(&path) {
            Ok(_) => read_bounded_utf8_file(&path, MAX_DESKTOP_ENGINE_JSON_BYTES).map(Some),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// Reads `engine_session.json` from `SpeedIA-Desktop` if present, enforcing a 4 KiB cap and
    /// rejecting symlinks/junctions and non-regular files.
    pub fn read_engine_session_bounded(&self) -> Result<Option<String>, CoreError> {
        if !self.ensure_regular_config_dir()? {
            return Ok(None);
        }

        let path = self.engine_session_path();
        match fs::symlink_metadata(&path) {
            Ok(_) => read_bounded_utf8_file(&path, MAX_DESKTOP_ENGINE_SESSION_BYTES).map(Some),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// Reads and strictly validates `hw_profile.json` (`speedia-hw-profile` v1, max 4096 B) if present.
    pub fn read_hw_profile(&self) -> Result<Option<HwProfileV1>, CoreError> {
        if !self.ensure_regular_config_dir()? {
            return Ok(None);
        }
        let path = self.hw_profile_path();
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        }
        let raw = read_bounded_utf8_file(&path, MAX_HW_PROFILE_BYTES as u64)?;
        match parse_hw_profile_json(&raw) {
            Ok(profile) => Ok(Some(profile)),
            Err(errors) => {
                let summary = errors
                    .into_iter()
                    .map(|e| e.message)
                    .collect::<Vec<_>>()
                    .join("; ");
                Err(CoreError::Validation(format!(
                    "invalid speedia-hw-profile in '{}': {summary}",
                    path_label(&path)
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "speedia_router_{tag}_{}_{}",
            std::process::id(),
            crate::storage::now_unix_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn resolves_standard_project_dirs_isolated_from_desktop() {
        let empty_exe_dir = unique_test_dir("std_paths");
        let proj = ProjectDirs::from(ROUTER_APP_QUALIFIER, ROUTER_APP_ORG, ROUTER_APP_NAME)
            .expect("OS ProjectDirs available in test environment");
        let desktop_proj =
            ProjectDirs::from(ROUTER_APP_QUALIFIER, ROUTER_APP_ORG, DESKTOP_APP_NAME)
                .expect("Desktop ProjectDirs available");

        let resolved = RouterPaths::resolve_with_sources(Some(&empty_exe_dir), Some(&proj))
            .expect("resolve standard paths");
        assert!(!resolved.portable);
        assert_eq!(resolved.config_dir, proj.config_local_dir());
        assert_eq!(resolved.cache_dir, proj.cache_dir());
        assert_eq!(resolved.logs_dir, proj.data_local_dir().join("logs"));
        assert_ne!(resolved.config_dir, desktop_proj.config_local_dir());

        let _ = fs::remove_dir_all(&empty_exe_dir);
    }

    #[test]
    fn resolves_portable_layout_when_flag_is_present() {
        let exe_dir = unique_test_dir("portable_paths");
        assert_eq!(RouterPaths::resolve_for_exe_dir(&exe_dir), None);

        fs::write(exe_dir.join(PORTABLE_FLAG_FILE), b"").expect("create portable.flag");
        let resolved = RouterPaths::resolve_with_sources(Some(&exe_dir), None)
            .expect("portable.flag must resolve without ProjectDirs");
        assert!(resolved.portable);
        assert_eq!(resolved.config_dir, exe_dir.join("data").join("config"));
        assert_eq!(resolved.cache_dir, exe_dir.join("data").join("cache"));
        assert_eq!(resolved.logs_dir, exe_dir.join("data").join("logs"));
        assert_eq!(
            resolved.router_config_path(),
            exe_dir
                .join("data")
                .join("config")
                .join("router_config.json")
        );
        assert_eq!(
            resolved.paired_peers_path(),
            exe_dir
                .join("data")
                .join("config")
                .join("paired_peers.json")
        );
        assert_eq!(
            resolved.net_bench_history_path(),
            exe_dir
                .join("data")
                .join("cache")
                .join("net_bench_history.json")
        );

        resolved.ensure_dirs().expect("ensure portable dirs");
        assert!(resolved.config_dir.is_dir());
        assert!(resolved.cache_dir.is_dir());
        assert!(resolved.logs_dir.is_dir());

        let _ = fs::remove_dir_all(&exe_dir);
    }

    #[test]
    fn fails_closed_without_temp_fallback_when_no_sources_exist() {
        let exe_dir = unique_test_dir("no_temp_fallback");
        let err = RouterPaths::resolve_with_sources(Some(&exe_dir), None)
            .expect_err("D6: must fail closed without %TEMP% fallback");
        assert!(matches!(err, CoreError::PathResolution(_)));
        let _ = fs::remove_dir_all(&exe_dir);
    }

    #[test]
    fn desktop_read_only_helper_reads_without_mutating_and_tolerates_missing_files() {
        let dir = unique_test_dir("desktop_ro");
        let desktop = DesktopReadOnlyPaths::from_config_dir(dir.clone());
        assert_eq!(
            desktop.read_engine_json_bounded().expect("missing ok"),
            None
        );
        assert_eq!(desktop.read_hw_profile().expect("missing hw ok"), None);

        let valid_hw = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 32,
            "gpuMemoryType": "dedicated",
            "vramGb": 12
        }"#;
        fs::write(desktop.hw_profile_path(), valid_hw).expect("write hw profile fixture");
        fs::write(desktop.engine_json_path(), r#"{"port":8080}"#).expect("write engine fixture");

        let hw = desktop
            .read_hw_profile()
            .expect("valid hw profile")
            .expect("hw profile present");
        assert_eq!(hw.ram_gb, 32.0);
        assert_eq!(hw.vram_gb, Some(12.0));
        assert!(
            desktop
                .read_engine_json_bounded()
                .expect("read engine json")
                .is_some()
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
