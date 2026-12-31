//! Hardened atomic persistence, bounded reads, owner-only permissions, quarantine, and D18 protection.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;
use speedia_router_protocol::{parse_schema_version, schema_id};

use crate::error::CoreError;

static QUARANTINE_COUNTER: AtomicU64 = AtomicU64::new(1);
static ATOMIC_WRITE_COUNTER: AtomicU64 = AtomicU64::new(1);
static WRITE_PROBE_COUNTER: AtomicU64 = AtomicU64::new(1);

const SCHEMA_PREFIX_PEEK_BYTES: u64 = 4096;

/// Returns a sanitized single-component label (filename) for errors and warnings so full
/// local filesystem paths (including usernames) do not leak into logs or HTTP API responses.
pub(crate) fn path_label(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("state-path")
        .to_owned()
}

/// Returns current wall-clock time in Unix epoch milliseconds (saturating at 0 if clock precedes epoch).
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(windows)]
fn is_transient_windows_sharing_error(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32))
}

#[cfg(not(windows))]
fn is_transient_windows_sharing_error(_err: &std::io::Error) -> bool {
    false
}

struct AtomicTempGuard {
    path: PathBuf,
    armed: bool,
}

impl AtomicTempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AtomicTempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn rename_with_windows_retry(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..16_u64 {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(err) if is_transient_windows_sharing_error(&err) && attempt < 15 => {
                last_err = Some(err);
                let delay_ms = ((attempt + 1) * 2).min(20);
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::other(format!("failed to replace '{}'", path_label(dst)))
    }))
}

/// Returns `true` when a Unix `chmod` failure is non-fatal (e.g., FAT32/exFAT/NTFS-3G portable media).
pub fn is_nonfatal_unix_chmod_error(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::Unsupported
            | std::io::ErrorKind::ReadOnlyFilesystem
    )
}

/// Verifies that the current process can create and remove files inside `dir`.
fn verify_dir_writable(dir: &Path) -> Result<(), CoreError> {
    let pid = std::process::id();
    for _ in 0..8 {
        let seq = WRITE_PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let probe_path = dir.join(format!(".speedia-router-write-probe.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe_path)
        {
            Ok(file) => {
                drop(file);
                let _ = fs::remove_file(&probe_path);
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(CoreError::Io(format!(
                    "SpeedIA Router directory '{}' is not writable: {err}",
                    path_label(dir)
                )));
            }
        }
    }
    Err(CoreError::Io(format!(
        "SpeedIA Router directory '{}' could not be verified as writable (probe collision)",
        path_label(dir)
    )))
}

/// Returns `true` when `meta` (obtained via `fs::symlink_metadata`) represents a symlink
/// or a Windows NTFS reparse-point directory junction.
pub fn is_symlink_or_junction(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.is_dir() && (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Creates `dir` safely (rejecting symlinks, NTFS directory junctions, and non-directories), checks
/// writability, and applies owner-only permissions (`0o700` on Unix; protected owner-only NTFS DACL
/// on Windows).
///
/// Returns `Ok(Some(warning))` on non-fatal portable filesystem / unexpected-owner ACL skips (D9).
pub fn ensure_private_dir_with_warning(dir: &Path) -> Result<Option<String>, CoreError> {
    if dir.as_os_str().is_empty() {
        return Ok(None);
    }
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if is_symlink_or_junction(&meta) {
            return Err(CoreError::Validation(format!(
                "refusing symlinked or junction SpeedIA Router directory '{}'",
                path_label(dir)
            )));
        }
        if !meta.is_dir() {
            return Err(CoreError::Io(format!(
                "SpeedIA Router path '{}' exists and is not a directory",
                path_label(dir)
            )));
        }
    }
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if is_symlink_or_junction(&meta) || !meta.is_dir() {
        return Err(CoreError::Validation(format!(
            "refusing non-directory, symlinked, or junction SpeedIA Router directory '{}'",
            path_label(dir)
        )));
    }
    verify_dir_writable(dir)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(dir, fs::Permissions::from_mode(0o700)) {
            if is_nonfatal_unix_chmod_error(err.kind()) {
                return Ok(Some(format!(
                    "Could not restrict permissions (0700) on '{}': {err}. Continuing because the directory is writable.",
                    path_label(dir)
                )));
            }
            return Err(err.into());
        }
        Ok(None)
    }

    #[cfg(target_os = "windows")]
    {
        win_acl::apply_windows_owner_only_dacl(dir, true)
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        Ok(None)
    }
}

/// Creates `dir` safely with owner-only permissions, discarding non-fatal ACL warnings.
pub fn ensure_private_dir(dir: &Path) -> Result<(), CoreError> {
    let _ = ensure_private_dir_with_warning(dir)?;
    Ok(())
}

/// Applies owner-only permissions to an existing regular file (`0o600` on Unix; protected owner-only
/// NTFS DACL on Windows), rejecting symlinks.
pub fn restrict_file_permissions(path: &Path) -> Result<Option<String>, CoreError> {
    let meta = fs::symlink_metadata(path)?;
    if is_symlink_or_junction(&meta) || !meta.is_file() {
        return Err(CoreError::Validation(format!(
            "refusing to change permissions on non-regular or symlinked file '{}'",
            path_label(path)
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            if is_nonfatal_unix_chmod_error(err.kind()) {
                return Ok(Some(format!(
                    "Could not restrict file permissions (0600) on '{}': {err}.",
                    path_label(path)
                )));
            }
            return Err(err.into());
        }
        Ok(None)
    }

    #[cfg(target_os = "windows")]
    {
        win_acl::apply_windows_owner_only_dacl(path, false)
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        Ok(None)
    }
}

/// Atomically writes `bytes` to `path` using a unique temporary file, `sync_all()`, RAII cleanup,
/// symlink refusal, owner-only creation mode on Unix, and Windows sharing-violation retries.
pub fn write_atomic_unique(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && is_symlink_or_junction(&meta)
    {
        return Err(CoreError::Validation(format!(
            "refusing to write through symlink target '{}'",
            path_label(path)
        )));
    }

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_private_dir(parent)?;
    }

    let pid = std::process::id();
    let mut attempt_path = None;
    let mut opened_file = None;
    for _ in 0..8 {
        let seq = ATOMIC_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut os_name = path.as_os_str().to_os_string();
        os_name.push(format!(".{pid}.{seq}.tmp"));
        let candidate = PathBuf::from(os_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => {
                attempt_path = Some(candidate);
                opened_file = Some(file);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }

    let (tmp_path, mut file) = match (attempt_path, opened_file) {
        (Some(p), Some(f)) => (p, f),
        _ => {
            return Err(CoreError::Io(format!(
                "failed to allocate unique temp file for '{}'",
                path_label(path)
            )));
        }
    };
    let mut guard = AtomicTempGuard::new(tmp_path.clone());

    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    rename_with_windows_retry(&tmp_path, path)?;
    guard.disarm();
    Ok(())
}

/// Reads a regular UTF-8 file from disk while rejecting symlinks and enforcing `max_bytes`.
pub fn read_bounded_utf8_file(path: &Path, max_bytes: u64) -> Result<String, CoreError> {
    let meta = fs::symlink_metadata(path)?;
    if is_symlink_or_junction(&meta) {
        return Err(CoreError::Validation(format!(
            "refusing to read symlinked file '{}'",
            path_label(path)
        )));
    }
    if !meta.is_file() {
        return Err(CoreError::Validation(format!(
            "path '{}' is not a regular file",
            path_label(path)
        )));
    }

    let mut file = None;
    let mut last_err = None;
    for attempt in 0..8_u64 {
        match File::open(path) {
            Ok(f) => {
                file = Some(f);
                break;
            }
            Err(err) if is_transient_windows_sharing_error(&err) && attempt < 7 => {
                last_err = Some(err);
                let delay_ms = ((attempt + 1) * 2).min(10);
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err.into()),
        }
    }
    let file = match file {
        Some(f) => f,
        None => {
            return Err(CoreError::Io(match last_err {
                Some(err) => err.to_string(),
                None => format!("failed to open '{}'", path_label(path)),
            }));
        }
    };

    // Guard against symlink replacement between `symlink_metadata` and `File::open`.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened_meta = file.metadata()?;
        if !opened_meta.is_file()
            || opened_meta.dev() != meta.dev()
            || opened_meta.ino() != meta.ino()
        {
            return Err(CoreError::Validation(format!(
                "file '{}' changed or became a symlink while opening",
                path_label(path)
            )));
        }
    }

    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(CoreError::Validation(format!(
            "file '{}' exceeds maximum allowed size of {} bytes",
            path_label(path),
            max_bytes
        )));
    }
    String::from_utf8(buf).map_err(|err| {
        CoreError::Validation(format!(
            "file '{}' is not valid UTF-8: {err}",
            path_label(path)
        ))
    })
}

/// Moves a corrupt state file aside to `<path>.corrupt.<ts>.<pid>.<n>.bak` so evidence is preserved.
pub fn quarantine_corrupt_file(path: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_symlink_or_junction(&meta) || !meta.is_file() {
        return None;
    }
    let ts = now_unix_ms();
    let seq = QUARANTINE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut os_name = path.as_os_str().to_os_string();
    os_name.push(format!(".corrupt.{ts}.{}.{seq}.bak", std::process::id()));
    let backup = PathBuf::from(os_name);
    rename_with_windows_retry(path, &backup).ok()?;
    Some(backup)
}

/// Moves an older-schema state file aside to `<path>.v<version>.bak` (or unique timestamped name).
pub fn backup_legacy_schema_file(path: &Path, found_version: u32) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_symlink_or_junction(&meta) || !meta.is_file() {
        return None;
    }
    let mut primary_name = path.as_os_str().to_os_string();
    primary_name.push(format!(".v{found_version}.bak"));
    let primary_backup = PathBuf::from(primary_name);
    let backup = if !primary_backup.exists() {
        primary_backup
    } else {
        let ts = now_unix_ms();
        let seq = QUARANTINE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut unique_name = path.as_os_str().to_os_string();
        unique_name.push(format!(
            ".v{found_version}.{ts}.{}.{seq}.bak",
            std::process::id()
        ));
        PathBuf::from(unique_name)
    };
    rename_with_windows_retry(path, &backup).ok()?;
    Some(backup)
}

/// Classification of an on-disk state file's `"schema"` field relative to the version known
/// by this SpeedIA Router binary (Decision D18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateFileSchemaStatus {
    /// File does not exist yet.
    Missing,
    /// File's `"schema"` matches `speedia.<kind>.v<expected_version>`.
    Current,
    /// File uses an older schema version (`found_version < expected_version`).
    Older {
        found_schema: String,
        found_version: u32,
        item_count: Option<usize>,
    },
    /// File uses a newer schema version (`found_version > expected_version`, Decision D18).
    Newer {
        found_schema: String,
        found_version: u32,
    },
    /// File is unreadable, oversized without newer schema prefix, invalid JSON, or wrong kind.
    CorruptOrInvalid,
}

/// Inspects the top-level `"schema"` field of a persisted JSON file without requiring the rest
/// of the document to deserialize into the current struct (Decision D18).
pub fn inspect_state_file_schema(
    path: &Path,
    max_bytes: u64,
    expected_kind: &str,
    expected_version: u32,
    count_array_field: Option<&str>,
) -> StateFileSchemaStatus {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return StateFileSchemaStatus::Missing;
    };
    if is_symlink_or_junction(&meta) || !meta.is_file() {
        return StateFileSchemaStatus::CorruptOrInvalid;
    }

    let Ok(raw) = read_bounded_utf8_file(path, max_bytes) else {
        // Peek a bounded prefix for an oversized future-schema file before marking corrupt.
        if meta.len() > max_bytes
            && let Some(schema) = read_schema_prefix(path)
            && let Some(found_version) = parse_schema_version(&schema, expected_kind)
            && found_version > expected_version
        {
            return StateFileSchemaStatus::Newer {
                found_schema: schema,
                found_version,
            };
        }
        return StateFileSchemaStatus::CorruptOrInvalid;
    };

    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return StateFileSchemaStatus::CorruptOrInvalid;
    };
    let Some(schema) = parsed.get("schema").and_then(serde_json::Value::as_str) else {
        return StateFileSchemaStatus::CorruptOrInvalid;
    };
    let Some(found_version) = parse_schema_version(schema, expected_kind) else {
        return StateFileSchemaStatus::CorruptOrInvalid;
    };

    match found_version.cmp(&expected_version) {
        std::cmp::Ordering::Equal => StateFileSchemaStatus::Current,
        std::cmp::Ordering::Less => {
            let item_count = count_array_field
                .and_then(|field| parsed.get(field))
                .and_then(serde_json::Value::as_array)
                .map(Vec::len);
            StateFileSchemaStatus::Older {
                found_schema: schema.to_owned(),
                found_version,
                item_count,
            }
        }
        std::cmp::Ordering::Greater => StateFileSchemaStatus::Newer {
            found_schema: schema.to_owned(),
            found_version,
        },
    }
}

fn read_schema_prefix(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(SCHEMA_PREFIX_PEEK_BYTES as usize);
    file.take(SCHEMA_PREFIX_PEEK_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    let text = String::from_utf8_lossy(&buf);
    extract_schema_from_prefix(&text)
}

fn extract_schema_from_prefix(prefix: &str) -> Option<String> {
    let bytes = prefix.strip_prefix('\u{feff}').unwrap_or(prefix).as_bytes();
    let mut i = 0usize;
    let skip_ws = |idx: &mut usize| {
        while *idx < bytes.len() && bytes[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
    };
    let parse_simple_string = |idx: &mut usize| -> Option<(String, bool)> {
        if bytes.get(*idx) != Some(&b'"') {
            return None;
        }
        *idx += 1;
        let start = *idx;
        let mut had_escape = false;
        while *idx < bytes.len() {
            let b = bytes[*idx];
            if b == b'\\' {
                had_escape = true;
                *idx = (*idx).checked_add(2)?;
                continue;
            }
            if b == b'"' {
                let slice = bytes.get(start..*idx)?;
                *idx += 1;
                if had_escape {
                    return Some((String::new(), true));
                }
                let s = std::str::from_utf8(slice).ok()?;
                return Some((s.to_owned(), false));
            }
            *idx += 1;
        }
        None
    };

    skip_ws(&mut i);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut depth = 1usize;
    let mut expect_key = true;

    while i < bytes.len() {
        skip_ws(&mut i);
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'"' => {
                let (text, escaped) = parse_simple_string(&mut i)?;
                if depth == 1 && expect_key {
                    expect_key = false;
                    skip_ws(&mut i);
                    if bytes.get(i) == Some(&b':') {
                        i += 1;
                        skip_ws(&mut i);
                        if !escaped && text == "schema" {
                            if bytes.get(i) == Some(&b'"') {
                                let (val, val_escaped) = parse_simple_string(&mut i)?;
                                if !val_escaped && !val.is_empty() && val.len() <= 128 {
                                    return Some(val);
                                }
                            }
                            return None;
                        }
                    }
                }
            }
            b',' => {
                if depth == 1 {
                    expect_key = true;
                }
                i += 1;
            }
            b'{' | b'[' => {
                depth = depth.checked_add(1)?;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return None;
                }
            }
            _ => {
                i += 1;
            }
        }
    }
    None
}

/// Returns `true` if `path` currently contains a newer schema version than `expected_version` (D18).
pub fn is_newer_schema_file(
    path: &Path,
    max_bytes: u64,
    expected_kind: &str,
    expected_version: u32,
) -> bool {
    matches!(
        inspect_state_file_schema(path, max_bytes, expected_kind, expected_version, None),
        StateFileSchemaStatus::Newer { .. }
    )
}

/// Refuses to overwrite or mutate a file that was created by a newer schema version (D18).
pub fn ensure_writable_schema(
    path: &Path,
    max_bytes: u64,
    expected_kind: &str,
    expected_version: u32,
) -> Result<(), CoreError> {
    if let StateFileSchemaStatus::Newer { found_schema, .. } =
        inspect_state_file_schema(path, max_bytes, expected_kind, expected_version, None)
    {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state file")
            .to_owned();
        return Err(CoreError::NewerSchema {
            file_name,
            expected: schema_id(expected_kind, expected_version),
            found: found_schema,
        });
    }
    Ok(())
}

/// Formats a consistent non-destructive notice when a file has a newer schema (Decision D18).
pub fn format_newer_schema_notice(
    file_name: &str,
    found_schema: &str,
    expected_schema: &str,
) -> String {
    format!(
        "{file_name} was created by a newer version of SpeedIA Router (schema '{found_schema}', expected '{expected_schema}'); leaving the file untouched and operating read-only without writing to disk."
    )
}

/// Result of loading a persisted versioned JSON state file with D18 and corruption quarantine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateLoadOutcome<T> {
    /// Successfully loaded and validated document matching the expected schema version.
    Loaded(T),
    /// File does not exist yet.
    Missing,
    /// File belongs to a newer schema version (left untouched on disk, read-only fallback).
    NewerSchemaReadOnly {
        found_schema: String,
        found_version: u32,
    },
    /// File was corrupt or invalid and moved aside to `backup_path` (non-fail-closed stores only).
    QuarantinedCorrupt {
        backup_path: Option<PathBuf>,
        reason: String,
    },
}

/// Loads a persisted versioned JSON state file with D18 newer-schema protection, bounded reading,
/// semantic validation, and automatic `.corrupt.*.bak` quarantine.
///
/// When `fail_closed` is `true` (required for `paired_peers.json` and `api_agents.json`),
/// newer schemas return [`CoreError::NewerSchema`] and corrupt files are quarantined and return
/// [`CoreError::FailClosedCorrupt`].
pub fn load_versioned_json<T, F>(
    path: &Path,
    max_bytes: u64,
    expected_kind: &str,
    expected_version: u32,
    count_array_field: Option<&str>,
    fail_closed: bool,
    validate: F,
) -> Result<StateLoadOutcome<T>, CoreError>
where
    T: DeserializeOwned,
    F: FnOnce(&T) -> Result<(), speedia_router_protocol::ProtocolError>,
{
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state file")
        .to_owned();

    match inspect_state_file_schema(
        path,
        max_bytes,
        expected_kind,
        expected_version,
        count_array_field,
    ) {
        StateFileSchemaStatus::Missing => Ok(StateLoadOutcome::Missing),
        StateFileSchemaStatus::Newer {
            found_schema,
            found_version,
        } => {
            if fail_closed {
                Err(CoreError::NewerSchema {
                    file_name,
                    expected: schema_id(expected_kind, expected_version),
                    found: found_schema,
                })
            } else {
                Ok(StateLoadOutcome::NewerSchemaReadOnly {
                    found_schema,
                    found_version,
                })
            }
        }
        StateFileSchemaStatus::Older { found_version, .. } => {
            let backup = backup_legacy_schema_file(path, found_version);
            let reason = format!(
                "unsupported legacy schema version v{found_version} (expected v{expected_version})"
            );
            if fail_closed {
                Err(CoreError::FailClosedCorrupt {
                    file_name,
                    quarantine_path: backup,
                    reason,
                })
            } else {
                Ok(StateLoadOutcome::QuarantinedCorrupt {
                    backup_path: backup,
                    reason,
                })
            }
        }
        StateFileSchemaStatus::CorruptOrInvalid => {
            let backup = quarantine_corrupt_file(path);
            let reason =
                "file is corrupt, unreadable, oversized, or missing expected schema".to_owned();
            if fail_closed {
                Err(CoreError::FailClosedCorrupt {
                    file_name,
                    quarantine_path: backup,
                    reason,
                })
            } else {
                Ok(StateLoadOutcome::QuarantinedCorrupt {
                    backup_path: backup,
                    reason,
                })
            }
        }
        StateFileSchemaStatus::Current => {
            let raw = match read_bounded_utf8_file(path, max_bytes) {
                Ok(text) => text,
                Err(err) => {
                    let backup = quarantine_corrupt_file(path);
                    let reason = err.to_string();
                    if fail_closed {
                        return Err(CoreError::FailClosedCorrupt {
                            file_name,
                            quarantine_path: backup,
                            reason,
                        });
                    }
                    return Ok(StateLoadOutcome::QuarantinedCorrupt {
                        backup_path: backup,
                        reason,
                    });
                }
            };

            let parsed: T = match serde_json::from_str(&raw) {
                Ok(val) => val,
                Err(err) => {
                    let backup = quarantine_corrupt_file(path);
                    let reason = format!("JSON deserialization failed: {err}");
                    if fail_closed {
                        return Err(CoreError::FailClosedCorrupt {
                            file_name,
                            quarantine_path: backup,
                            reason,
                        });
                    }
                    return Ok(StateLoadOutcome::QuarantinedCorrupt {
                        backup_path: backup,
                        reason,
                    });
                }
            };

            if let Err(err) = validate(&parsed) {
                let backup = quarantine_corrupt_file(path);
                let reason = err.to_string();
                if fail_closed {
                    return Err(CoreError::FailClosedCorrupt {
                        file_name,
                        quarantine_path: backup,
                        reason,
                    });
                }
                return Ok(StateLoadOutcome::QuarantinedCorrupt {
                    backup_path: backup,
                    reason,
                });
            }

            Ok(StateLoadOutcome::Loaded(parsed))
        }
    }
}

/// Atomically persists a versioned JSON state file after enforcing D18 newer-schema protection
/// and the contract's byte limit.
pub fn save_versioned_json<T: Serialize>(
    path: &Path,
    max_bytes: u64,
    expected_kind: &str,
    expected_version: u32,
    value: &T,
    restrict_acl: bool,
) -> Result<(), CoreError> {
    ensure_writable_schema(path, max_bytes, expected_kind, expected_version)?;
    let mut encoded = serde_json::to_string_pretty(value)
        .map_err(|err| CoreError::Validation(format!("failed to serialize state JSON: {err}")))?;
    encoded.push('\n');
    if encoded.len() as u64 > max_bytes {
        return Err(CoreError::Validation(format!(
            "serialized state for '{}' exceeds maximum of {} bytes",
            path_label(path),
            max_bytes
        )));
    }
    write_atomic_unique(path, encoded.as_bytes())?;
    if restrict_acl && let Some(warning) = restrict_file_permissions(path)? {
        tracing::warn!("{warning}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows owner-only NTFS DACL hardening
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
mod win_acl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::OnceLock;

    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{BOOL, PCWSTR, PWSTR};

    use crate::error::CoreError;

    static CURRENT_USER_SID: OnceLock<Option<String>> = OnceLock::new();

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned Win32 handle opened via `OpenProcessToken`.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct LocalMemGuard(HLOCAL);
    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                // SAFETY: `self.0` is an owned Win32 LocalAlloc pointer returned by Security APIs.
                let _ = unsafe { LocalFree(Some(self.0)) };
            }
        }
    }

    pub(super) fn current_user_sid_string() -> Option<&'static str> {
        CURRENT_USER_SID
            .get_or_init(query_current_user_sid_string)
            .as_deref()
    }

    fn query_current_user_sid_string() -> Option<String> {
        let mut raw_token = HANDLE::default();
        // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle; `raw_token` is initialized on success.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.ok()?;
        let token = HandleGuard(raw_token);

        let mut needed: u32 = 0;
        // SAFETY: Querying required buffer length with `None` buffer is the documented Win32 pattern.
        let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut needed) };
        if needed == 0 {
            return None;
        }

        let word_count = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut aligned_buf = vec![0_usize; word_count];
        let byte_len = u32::try_from(aligned_buf.len() * std::mem::size_of::<usize>()).ok()?;

        // SAFETY: `aligned_buf` is properly aligned for `TOKEN_USER` and at least `needed` bytes long.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                Some(aligned_buf.as_mut_ptr().cast()),
                byte_len,
                &mut needed,
            )
        }
        .ok()?;

        // SAFETY: `GetTokenInformation(TokenUser)` initialized a valid `TOKEN_USER` at buffer start.
        let token_user = unsafe { &*(aligned_buf.as_ptr().cast::<TOKEN_USER>()) };
        let mut sid_pwstr = PWSTR::null();
        // SAFETY: `token_user.User.Sid` is valid for the lifetime of `aligned_buf`.
        unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_pwstr) }.ok()?;
        let _sid_guard = LocalMemGuard(HLOCAL(sid_pwstr.0.cast()));
        // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string on success.
        unsafe { sid_pwstr.to_string() }.ok()
    }

    pub(super) fn is_trusted_windows_owner_sid(owner_sid: &str, current_user_sid: &str) -> bool {
        owner_sid.eq_ignore_ascii_case(current_user_sid)
            || owner_sid.eq_ignore_ascii_case("S-1-5-18")
            || owner_sid.eq_ignore_ascii_case("S-1-5-32-544")
    }

    fn query_windows_owner_sid(path_wide: &[u16], target: &Path) -> Result<String, String> {
        let mut owner_psid = PSID::default();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `path_wide` is NUL-terminated UTF-16; `sd` is released via `LocalMemGuard`.
        let status = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(path_wide.as_ptr()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&mut owner_psid),
                None,
                None,
                None,
                &mut sd,
            )
        };
        let _sd_guard = LocalMemGuard(HLOCAL(sd.0));
        if status != ERROR_SUCCESS {
            return Err(format!(
                "Could not verify Windows owner for '{}' ({status:?}); skipping owner-only ACL update.",
                super::path_label(target)
            ));
        }
        if owner_psid.is_invalid() {
            return Err(format!(
                "Windows returned an invalid owner SID for '{}'; skipping owner-only ACL update.",
                super::path_label(target)
            ));
        }
        let mut sid_pwstr = PWSTR::null();
        // SAFETY: `owner_psid` points inside `sd`, which stays valid while `_sd_guard` lives.
        if let Err(err) = unsafe { ConvertSidToStringSidW(owner_psid, &mut sid_pwstr) } {
            return Err(format!(
                "Could not convert Windows owner SID for '{}': {err}",
                super::path_label(target)
            ));
        }
        let _sid_guard = LocalMemGuard(HLOCAL(sid_pwstr.0.cast()));
        // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string on success.
        unsafe { sid_pwstr.to_string() }.map_err(|err| {
            format!(
                "Could not decode Windows owner SID for '{}': {err}",
                super::path_label(target)
            )
        })
    }

    pub(super) fn apply_windows_owner_only_dacl(
        target: &Path,
        is_dir: bool,
    ) -> Result<Option<String>, CoreError> {
        let Some(sid) = current_user_sid_string() else {
            let msg = format!(
                "Could not resolve current Windows user SID for '{}'; restrictive ACL was not applied.",
                super::path_label(target)
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        };

        let path_wide: Vec<u16> = target
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let owner_sid = match query_windows_owner_sid(&path_wide, target) {
            Ok(owner) => owner,
            Err(msg) => {
                tracing::warn!("{msg}");
                return Ok(Some(msg));
            }
        };

        if !is_trusted_windows_owner_sid(&owner_sid, sid) {
            let msg = format!(
                "SpeedIA Router path '{}' is owned by unexpected Windows SID '{owner_sid}' (expected '{sid}'); skipping owner-only ACL update.",
                super::path_label(target)
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }

        let sddl = if is_dir {
            format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
        } else {
            format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)(A;;FA;;;BA)")
        };
        let sddl_wide: Vec<u16> = OsStr::new(&sddl)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `sddl_wide` is NUL-terminated UTF-16; `sd` is freed by `LocalMemGuard`.
        if let Err(err) = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl_wide.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        } {
            let msg = format!(
                "Could not build owner-only Windows security descriptor for '{}': {err}",
                super::path_label(target)
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }
        let _sd_guard = LocalMemGuard(HLOCAL(sd.0));

        let mut dacl_present = BOOL(0);
        let mut dacl_ptr: *mut ACL = std::ptr::null_mut();
        let mut dacl_defaulted = BOOL(0);
        // SAFETY: `sd` is a valid security descriptor owned by `_sd_guard`.
        if let Err(err) = unsafe {
            GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl_ptr, &mut dacl_defaulted)
        } {
            let msg = format!(
                "Could not extract Windows DACL for '{}': {err}",
                super::path_label(target)
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }
        if !dacl_present.as_bool() || dacl_ptr.is_null() {
            let msg = format!(
                "Built Windows security descriptor for '{}' did not contain a valid DACL.",
                super::path_label(target)
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }

        // SAFETY: `path_wide` is NUL-terminated UTF-16 and `dacl_ptr` stays valid while `_sd_guard` lives.
        let status = unsafe {
            SetNamedSecurityInfoW(
                PCWSTR(path_wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(dacl_ptr.cast_const()),
                None,
            )
        };
        if status != ERROR_SUCCESS {
            let msg = format!(
                "Could not apply restrictive Windows ACL to '{}' (error {:?})",
                super::path_label(target),
                status
            );
            tracing::warn!("{msg}");
            return Ok(Some(msg));
        }
        Ok(None)
    }

    /// Inspects whether `path` currently has `SE_DACL_PROTECTED` enabled on Windows NTFS.
    pub fn has_protected_windows_dacl(path: &Path) -> Result<bool, String> {
        let path_wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `path_wide` is NUL-terminated UTF-16; `sd` is released via `LocalMemGuard`.
        let status = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(path_wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                &mut sd,
            )
        };
        let _sd_guard = LocalMemGuard(HLOCAL(sd.0));
        if status != ERROR_SUCCESS {
            return Err(format!("GetNamedSecurityInfoW failed: {status:?}"));
        }
        let mut control = 0_u16;
        let mut revision = 0_u32;
        // SAFETY: `sd` is valid while `_sd_guard` lives.
        unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) }
            .map_err(|err| format!("GetSecurityDescriptorControl failed: {err}"))?;
        Ok((control & SE_DACL_PROTECTED.0) != 0)
    }
}

#[cfg(target_os = "windows")]
pub use win_acl::has_protected_windows_dacl;

#[cfg(test)]
mod tests {
    use super::*;
    use speedia_router_protocol::{
        MAX_PAIRED_PEERS_BYTES, MAX_ROUTER_CONFIG_BYTES, PAIRED_PEERS_SCHEMA_KIND,
        PAIRED_PEERS_SCHEMA_VERSION, PairedPeersV1, ROUTER_CONFIG_SCHEMA_KIND,
        ROUTER_CONFIG_SCHEMA_VERSION, RouterConfigV1,
    };

    fn unique_test_dir(tag: &str) -> PathBuf {
        let seq = WRITE_PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "speedia_router_storage_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn atomic_write_round_trip_and_owner_permissions() {
        let root = unique_test_dir("atomic");
        let config_dir = root.join("nested").join("config");
        let target = config_dir.join("router_config.json");

        let cfg = RouterConfigV1::default();
        save_versioned_json(
            &target,
            MAX_ROUTER_CONFIG_BYTES as u64,
            ROUTER_CONFIG_SCHEMA_KIND,
            ROUTER_CONFIG_SCHEMA_VERSION,
            &cfg,
            true,
        )
        .expect("save router config atomically");

        let loaded: StateLoadOutcome<RouterConfigV1> = load_versioned_json(
            &target,
            MAX_ROUTER_CONFIG_BYTES as u64,
            ROUTER_CONFIG_SCHEMA_KIND,
            ROUTER_CONFIG_SCHEMA_VERSION,
            None,
            false,
            RouterConfigV1::validate,
        )
        .expect("load router config");
        assert_eq!(loaded, StateLoadOutcome::Loaded(cfg));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&config_dir)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777;
            let file_mode = fs::metadata(&target)
                .expect("file meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        #[cfg(target_os = "windows")]
        {
            assert!(
                has_protected_windows_dacl(&config_dir).expect("inspect dir DACL"),
                "config_dir must have protected owner-only DACL"
            );
            assert!(
                has_protected_windows_dacl(&target).expect("inspect file DACL"),
                "config file must have protected owner-only DACL"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_files_are_quarantined_and_security_stores_fail_closed() {
        let root = unique_test_dir("quarantine");
        let peers_path = root.join("paired_peers.json");
        fs::write(&peers_path, b"{ broken json").expect("write corrupt peers");

        let err = load_versioned_json::<PairedPeersV1, _>(
            &peers_path,
            MAX_PAIRED_PEERS_BYTES as u64,
            PAIRED_PEERS_SCHEMA_KIND,
            PAIRED_PEERS_SCHEMA_VERSION,
            Some("peers"),
            true,
            PairedPeersV1::validate,
        )
        .expect_err("corrupt paired_peers.json must fail closed");

        match err {
            CoreError::FailClosedCorrupt {
                quarantine_path, ..
            } => {
                let backup = quarantine_path.expect("corrupt file must be quarantined");
                assert!(backup.is_file());
                assert!(
                    backup
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.contains(".corrupt.") && n.ends_with(".bak"))
                );
                assert!(!peers_path.exists());
            }
            other => panic!("expected FailClosedCorrupt, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn d18_protects_newer_schema_files_from_overwrite_including_oversized() {
        let root = unique_test_dir("d18");
        let cfg_path = root.join("router_config.json");
        let future_payload = r#"{"schema":"speedia.router_config.v2","future_field":true}"#;
        fs::write(&cfg_path, future_payload).expect("write v2 config");

        let outcome: StateLoadOutcome<RouterConfigV1> = load_versioned_json(
            &cfg_path,
            MAX_ROUTER_CONFIG_BYTES as u64,
            ROUTER_CONFIG_SCHEMA_KIND,
            ROUTER_CONFIG_SCHEMA_VERSION,
            None,
            false,
            RouterConfigV1::validate,
        )
        .expect("non-fail-closed newer schema returns read-only outcome");
        assert_eq!(
            outcome,
            StateLoadOutcome::NewerSchemaReadOnly {
                found_schema: "speedia.router_config.v2".to_owned(),
                found_version: 2,
            }
        );

        let save_err = save_versioned_json(
            &cfg_path,
            MAX_ROUTER_CONFIG_BYTES as u64,
            ROUTER_CONFIG_SCHEMA_KIND,
            ROUTER_CONFIG_SCHEMA_VERSION,
            &RouterConfigV1::default(),
            false,
        )
        .expect_err("D18: save must refuse overwriting v2 file");
        assert!(matches!(save_err, CoreError::NewerSchema { .. }));
        assert_eq!(
            fs::read_to_string(&cfg_path).expect("future file preserved verbatim"),
            future_payload
        );

        // Oversized future-schema file (> max_bytes) is still recognized via bounded prefix peek.
        let oversized_v3 = root.join("oversized_v3.json");
        let mut content = String::from(r#"{"schema":"speedia.router_config.v3","blob":""#);
        content.push_str(&"x".repeat(8192));
        content.push_str(r#""}"#);
        fs::write(&oversized_v3, content.as_bytes()).expect("write oversized v3");
        assert_eq!(
            inspect_state_file_schema(
                &oversized_v3,
                1024,
                ROUTER_CONFIG_SCHEMA_KIND,
                ROUTER_CONFIG_SCHEMA_VERSION,
                None
            ),
            StateFileSchemaStatus::Newer {
                found_schema: "speedia.router_config.v3".to_owned(),
                found_version: 3,
            }
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_bounded_rejects_oversized_files() {
        let root = unique_test_dir("bounded");
        let file = root.join("large.json");
        fs::write(&file, vec![b'a'; 2048]).expect("write 2048 bytes");
        assert!(read_bounded_utf8_file(&file, 1024).is_err());
        assert_eq!(
            read_bounded_utf8_file(&file, 2048)
                .expect("exact fit")
                .len(),
            2048
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn quarantine_retries_transient_windows_sharing_violation() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = unique_test_dir("win_retry");
        let target = root.join("api_agents.json");
        fs::write(&target, b"{ bad").expect("write bad file");

        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&target)
            .expect("open with share_mode(0)");
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(35));
            drop(held);
        });

        let backup = quarantine_corrupt_file(&target);
        releaser.join().expect("join releaser");
        let backup = backup.expect("must retry Windows sharing violation 32");
        assert!(backup.is_file());
        assert!(!target.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
