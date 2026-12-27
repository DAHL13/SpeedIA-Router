//! Versioned `router_config.json` (`speedia.router_config.v1`) loader and atomic saver with D18 protection.

use std::path::Path;

use speedia_router_protocol::{
    MAX_ROUTER_CONFIG_BYTES, ROUTER_CONFIG_SCHEMA_KIND, ROUTER_CONFIG_SCHEMA_V1,
    ROUTER_CONFIG_SCHEMA_VERSION, RouterConfigV1,
};

use crate::error::CoreError;
use crate::storage::{
    StateLoadOutcome, format_newer_schema_notice, load_versioned_json, save_versioned_json,
};

/// Loads `router_config.json` non-destructively with D18 newer-schema protection.
///
/// - Missing file -> returns `(RouterConfigV1::default(), None)`.
/// - Current valid file -> returns `(config, None)`.
/// - Newer schema -> leaves file untouched on disk, returns defaults plus a clear read-only notice.
/// - Corrupt file -> quarantines aside to `.corrupt.*.bak`, returns defaults plus a warning notice.
pub fn load_router_config(path: &Path) -> Result<(RouterConfigV1, Option<String>), CoreError> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("router_config.json");

    match load_versioned_json::<RouterConfigV1, _>(
        path,
        MAX_ROUTER_CONFIG_BYTES as u64,
        ROUTER_CONFIG_SCHEMA_KIND,
        ROUTER_CONFIG_SCHEMA_VERSION,
        None,
        false,
        RouterConfigV1::validate,
    )? {
        StateLoadOutcome::Missing => Ok((RouterConfigV1::default(), None)),
        StateLoadOutcome::Loaded(cfg) => Ok((cfg, None)),
        StateLoadOutcome::NewerSchemaReadOnly { found_schema, .. } => {
            let notice =
                format_newer_schema_notice(file_name, &found_schema, ROUTER_CONFIG_SCHEMA_V1);
            Ok((RouterConfigV1::default(), Some(notice)))
        }
        StateLoadOutcome::QuarantinedCorrupt {
            backup_path,
            reason,
        } => {
            let backup_note = backup_path
                .map(|p| format!(" (quarantined to '{}')", p.display()))
                .unwrap_or_default();
            Ok((
                RouterConfigV1::default(),
                Some(format!(
                    "{file_name} was invalid ({reason}){backup_note}; using default configuration."
                )),
            ))
        }
    }
}

/// Validates and atomically persists `router_config.json` with owner-only permissions and D18 protection.
pub fn save_router_config(path: &Path, cfg: &RouterConfigV1) -> Result<(), CoreError> {
    cfg.validate()?;
    save_versioned_json(
        path,
        MAX_ROUTER_CONFIG_BYTES as u64,
        ROUTER_CONFIG_SCHEMA_KIND,
        ROUTER_CONFIG_SCHEMA_VERSION,
        cfg,
        true,
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use speedia_router_protocol::RoutingPreset;

    use super::*;

    static CFG_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = CFG_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("speedia_cfg_{tag}_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn loads_defaults_round_trips_and_protects_newer_schema() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("router_config.json");

        let (defaults, warn) = load_router_config(&path).expect("missing returns defaults");
        assert!(warn.is_none());
        assert_eq!(defaults, RouterConfigV1::default());

        let custom = RouterConfigV1 {
            preset: RoutingPreset::Fastest,
            max_in_flight_per_worker: 2,
            ..RouterConfigV1::default()
        };
        save_router_config(&path, &custom).expect("save custom config");

        let (loaded, warn) = load_router_config(&path).expect("load saved config");
        assert!(warn.is_none());
        assert_eq!(loaded, custom);

        // Newer schema must be left untouched and refuse overwrite.
        let future_json = r#"{"schema":"speedia.router_config.v2","mode":"both","future":true}"#;
        fs::write(&path, future_json).expect("write future schema");
        let (fallback, notice) = load_router_config(&path).expect("newer schema read-only");
        assert_eq!(fallback, RouterConfigV1::default());
        assert!(notice.is_some());
        assert_eq!(fs::read_to_string(&path).expect("read"), future_json);
        assert!(matches!(
            save_router_config(&path, &custom),
            Err(CoreError::NewerSchema { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quarantines_corrupt_config_and_falls_back_to_defaults() {
        let dir = temp_dir("corrupt");
        let path = dir.join("router_config.json");
        fs::write(&path, b"{broken").expect("write corrupt config");

        let (cfg, notice) = load_router_config(&path).expect("corrupt falls back");
        assert_eq!(cfg, RouterConfigV1::default());
        assert!(notice.is_some());
        assert!(!path.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
