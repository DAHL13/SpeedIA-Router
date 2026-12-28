//! Tolerant, strictly read-only metadata snapshot loader for sibling `SpeedIA-Desktop`.
//!
//! Reads optional `engine.json` (loopback port hints only) and `hw_profile.json`
//! (`speedia-hw-profile` v1, max 4 KiB, no PII) without ever creating, modifying,
//! or quarantining files inside `SpeedIA-Desktop`'s directory.
//!
//! Missing or corrupt files produce warnings and never block Worker startup.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use speedia_router_protocol::HwProfileV1;

use crate::paths::DesktopReadOnlyPaths;
use crate::storage::path_label;

/// Loopback (`127.0.0.1`) engine ports discovered from `SpeedIA-Desktop`'s `engine.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopEnginePorts {
    pub llama_server_port: Option<u16>,
    pub ollama_port: Option<u16>,
}

/// Read-only snapshot of optional local `SpeedIA-Desktop` metadata.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DesktopSnapshot {
    pub detected: bool,
    pub config_dir: Option<PathBuf>,
    pub engine_ports: DesktopEnginePorts,
    pub hw_profile: Option<HwProfileV1>,
    pub warnings: Vec<String>,
}

impl DesktopSnapshot {
    /// Detects the standard OS `SpeedIA-Desktop` directory and loads its snapshot tolerantly.
    pub fn detect_optional() -> Self {
        match DesktopReadOnlyPaths::detect() {
            Some(paths) => paths.load_snapshot_tolerant(),
            None => Self::default(),
        }
    }

    /// Loads a snapshot from `override_dir` if provided, or auto-detects the standard location.
    pub fn load_from_optional_dir(override_dir: Option<PathBuf>) -> Self {
        match override_dir {
            Some(dir) => DesktopReadOnlyPaths::from_config_dir(dir).load_snapshot_tolerant(),
            None => Self::detect_optional(),
        }
    }
}

impl DesktopReadOnlyPaths {
    /// Reads `engine.json` and `hw_profile.json` strictly read-only and tolerantly.
    ///
    /// Never creates, writes, or quarantines any file inside `SpeedIA-Desktop`'s directory.
    /// Any missing, corrupt, oversized, symlinked, or non-loopback entries produce warnings
    /// while returning cleanly.
    pub fn load_snapshot_tolerant(&self) -> DesktopSnapshot {
        let dir = self.config_dir();
        let dir_meta = match fs::symlink_metadata(dir) {
            Ok(meta) => meta,
            Err(_) => {
                return DesktopSnapshot::default();
            }
        };
        if !dir_meta.file_type().is_dir() {
            return DesktopSnapshot {
                detected: false,
                config_dir: None,
                engine_ports: DesktopEnginePorts::default(),
                hw_profile: None,
                warnings: vec![format!(
                    "SpeedIA-Desktop path '{}' is not a regular directory; ignored",
                    path_label(dir)
                )],
            };
        }

        let mut snapshot = DesktopSnapshot {
            detected: true,
            config_dir: Some(dir.to_path_buf()),
            engine_ports: DesktopEnginePorts::default(),
            hw_profile: None,
            warnings: Vec::new(),
        };

        let engine_path = self.engine_json_path();
        if fs::symlink_metadata(&engine_path).is_ok() {
            match self.read_engine_json_bounded() {
                Ok(Some(raw)) => {
                    let (ports, parse_warnings) = parse_desktop_engine_ports(&raw);
                    snapshot.engine_ports = ports;
                    snapshot.warnings.extend(parse_warnings);
                }
                Ok(None) => {}
                Err(err) => {
                    snapshot.warnings.push(format!(
                        "Ignored SpeedIA-Desktop engine.json (read error): {err}"
                    ));
                }
            }
        }

        let hw_path = self.hw_profile_path();
        if fs::symlink_metadata(&hw_path).is_ok() {
            match self.read_hw_profile() {
                Ok(profile) => {
                    snapshot.hw_profile = profile;
                }
                Err(err) => {
                    snapshot.warnings.push(format!(
                        "Ignored SpeedIA-Desktop hw_profile.json (invalid): {err}"
                    ));
                }
            }
        }

        snapshot
    }
}

/// Parses optional loopback engine ports from `SpeedIA-Desktop`'s `engine.json`.
///
/// Tolerates unknown fields and malformed JSON (returning warnings instead of errors).
/// URL values are strictly restricted to loopback hosts (`127.0.0.1`, `[::1]`, `localhost`)
/// and valid ports (`1..=65535`); any non-loopback host is rejected with a warning.
pub fn parse_desktop_engine_ports(raw: &str) -> (DesktopEnginePorts, Vec<String>) {
    let mut ports = DesktopEnginePorts::default();
    let mut warnings = Vec::new();

    let value: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            warnings.push(format!(
                "Ignored SpeedIA-Desktop engine.json (invalid JSON): {err}"
            ));
            return (ports, warnings);
        }
    };

    let Some(obj) = value.as_object() else {
        warnings.push("Ignored SpeedIA-Desktop engine.json (expected a JSON object)".to_owned());
        return (ports, warnings);
    };

    // 1. Explicit flat port fields.
    for key in [
        "llama_server_port",
        "llamaServerPort",
        "llama_port",
        "llamaPort",
    ] {
        if ports.llama_server_port.is_none()
            && let Some(val) = obj.get(key)
        {
            ports.llama_server_port = parse_port_value(key, val, &mut warnings);
        }
    }

    for key in ["ollama_port", "ollamaPort"] {
        if ports.ollama_port.is_none()
            && let Some(val) = obj.get(key)
        {
            ports.ollama_port = parse_port_value(key, val, &mut warnings);
        }
    }

    // 2. Nested engine objects.
    for key in [
        "llama_server",
        "llamaServer",
        "llama_cpp",
        "llamaCpp",
        "llama",
    ] {
        if ports.llama_server_port.is_none()
            && let Some(nested) = obj.get(key).and_then(Value::as_object)
        {
            ports.llama_server_port = extract_port_from_object(key, nested, &mut warnings);
        }
    }

    if ports.ollama_port.is_none()
        && let Some(nested) = obj.get("ollama").and_then(Value::as_object)
    {
        ports.ollama_port = extract_port_from_object("ollama", nested, &mut warnings);
    }

    // 3. Generic top-level `port` / `url` / `base_url` / `baseUrl`, disambiguated by engine name.
    let engine_hint = ["engine", "backend", "active_engine", "provider"]
        .into_iter()
        .find_map(|k| obj.get(k).and_then(Value::as_str))
        .map(|s| s.trim().to_ascii_lowercase());

    let generic_port = if let Some(val) = obj.get("port") {
        if has_disallowed_sibling_host("host", obj, &mut warnings) {
            None
        } else {
            parse_port_value("port", val, &mut warnings)
        }
    } else {
        ["url", "base_url", "baseUrl"]
            .into_iter()
            .find_map(|k| obj.get(k).map(|v| (k, v)))
            .and_then(|(k, v)| parse_loopback_url_value(k, v, &mut warnings))
    };

    if let Some(port) = generic_port {
        match engine_hint.as_deref() {
            Some("ollama") => {
                if ports.ollama_port.is_none() {
                    ports.ollama_port = Some(port);
                }
            }
            Some("llama") | Some("llama_cpp") | Some("llama-cpp") | Some("llama-server")
            | Some("llama_server") | None => {
                if ports.llama_server_port.is_none() {
                    ports.llama_server_port = Some(port);
                }
            }
            Some(other) => {
                warnings.push(format!(
                    "Ignored generic port {port} for unrecognized engine hint '{other}'"
                ));
            }
        }
    }

    (ports, warnings)
}

fn is_loopback_host_name(host: &str) -> bool {
    let normalized = host.trim().trim_start_matches('[').trim_end_matches(']');
    normalized.eq_ignore_ascii_case("127.0.0.1")
        || normalized == "::1"
        || normalized.eq_ignore_ascii_case("localhost")
}

fn has_disallowed_sibling_host(
    field_label: &str,
    obj: &serde_json::Map<String, Value>,
    warnings: &mut Vec<String>,
) -> bool {
    for key in ["host", "bind", "address", "hostname"] {
        if let Some(val) = obj.get(key) {
            let Some(host_str) = val.as_str() else {
                warnings.push(format!(
                    "Rejected SpeedIA-Desktop {field_label}: expected string host"
                ));
                return true;
            };
            if !host_str.trim().is_empty() && !is_loopback_host_name(host_str) {
                warnings.push(format!(
                    "Rejected non-loopback host '{host_str}' in SpeedIA-Desktop {field_label}; only loopback is allowed"
                ));
                return true;
            }
        }
    }
    false
}

fn extract_port_from_object(
    prefix: &str,
    obj: &serde_json::Map<String, Value>,
    warnings: &mut Vec<String>,
) -> Option<u16> {
    if let Some(val) = obj.get("port") {
        if has_disallowed_sibling_host(&format!("{prefix}.host"), obj, warnings) {
            return None;
        }
        if let Some(port) = parse_port_value(&format!("{prefix}.port"), val, warnings) {
            return Some(port);
        }
    }
    for key in ["url", "base_url", "baseUrl", "endpoint"] {
        if let Some(val) = obj.get(key) {
            return parse_loopback_url_value(&format!("{prefix}.{key}"), val, warnings);
        }
    }
    None
}

fn parse_port_value(field: &str, val: &Value, warnings: &mut Vec<String>) -> Option<u16> {
    if let Some(raw) = val.as_u64() {
        if (1..=u16::MAX as u64).contains(&raw) {
            return u16::try_from(raw).ok();
        }
        warnings.push(format!(
            "Ignored SpeedIA-Desktop {field}: port {raw} is out of range 1..=65535"
        ));
        return None;
    }
    if let Some(s) = val.as_str() {
        if let Ok(port) = s.trim().parse::<u16>()
            && port > 0
        {
            return Some(port);
        }
        warnings.push(format!(
            "Ignored SpeedIA-Desktop {field}: invalid port string"
        ));
        return None;
    }
    warnings.push(format!(
        "Ignored SpeedIA-Desktop {field}: expected integer port"
    ));
    None
}

fn parse_loopback_url_value(field: &str, val: &Value, warnings: &mut Vec<String>) -> Option<u16> {
    let Some(raw) = val.as_str() else {
        warnings.push(format!(
            "Ignored SpeedIA-Desktop {field}: expected loopback URL string"
        ));
        return None;
    };
    let trimmed = raw.trim();
    let without_scheme = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        &trimmed[7..]
    } else if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else {
        trimmed
    };
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);

    // Reject embedded userinfo (`user@host`) to avoid URL confusion.
    if authority.contains('@') {
        warnings.push(format!(
            "Rejected SpeedIA-Desktop {field}: URL must not contain userinfo"
        ));
        return None;
    }

    let (host, port_str) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((ipv6_host, after_bracket)) = rest.split_once(']') else {
            warnings.push(format!(
                "Ignored SpeedIA-Desktop {field}: malformed IPv6 authority"
            ));
            return None;
        };
        let Some(port_part) = after_bracket.strip_prefix(':') else {
            warnings.push(format!(
                "Ignored SpeedIA-Desktop {field}: IPv6 URL is missing an explicit port"
            ));
            return None;
        };
        (ipv6_host, port_part)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, p)
    } else {
        warnings.push(format!(
            "Ignored SpeedIA-Desktop {field}: URL is missing an explicit port"
        ));
        return None;
    };

    if !is_loopback_host_name(host) {
        warnings.push(format!(
            "Rejected non-loopback host '{host}' in SpeedIA-Desktop {field}; only loopback is allowed"
        ));
        return None;
    }

    match port_str.parse::<u16>() {
        Ok(port) if port > 0 => Some(port),
        _ => {
            warnings.push(format!(
                "Ignored SpeedIA-Desktop {field}: invalid port '{port_str}'"
            ));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "speedia_desktop_snap_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp desktop dir");
        dir
    }

    #[test]
    fn loads_flat_nested_and_url_engine_ports_with_hw_profile_without_modifying_files() {
        let dir = temp_dir("valid");
        let engine_path = dir.join("engine.json");
        let hw_path = dir.join("hw_profile.json");

        let engine_json = r#"{
            "llama_server": { "url": "http://127.0.0.1:8088/v1" },
            "ollama_port": 11439
        }"#;
        let hw_json = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 32,
            "gpuMemoryType": "dedicated",
            "vramGb": 16,
            "cpuVendor": "amd",
            "cpuCores": 8,
            "cpuModel": "Ryzen 7 7800X3D"
        }"#;

        fs::write(&engine_path, engine_json).expect("write engine.json");
        fs::write(&hw_path, hw_json).expect("write hw_profile.json");

        let before_entries: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        let before_engine_mtime = fs::metadata(&engine_path)
            .expect("engine meta")
            .modified()
            .expect("engine mtime");
        let before_hw_mtime = fs::metadata(&hw_path)
            .expect("hw meta")
            .modified()
            .expect("hw mtime");

        let snap = DesktopReadOnlyPaths::from_config_dir(dir.clone()).load_snapshot_tolerant();
        assert!(snap.detected);
        assert!(snap.warnings.is_empty(), "warnings: {:?}", snap.warnings);
        assert_eq!(snap.engine_ports.llama_server_port, Some(8088));
        assert_eq!(snap.engine_ports.ollama_port, Some(11439));
        assert_eq!(snap.hw_profile.as_ref().and_then(|h| h.vram_gb), Some(16.0));

        let after_entries: Vec<_> = fs::read_dir(&dir)
            .expect("read dir after")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(before_entries, after_entries);
        assert_eq!(
            fs::metadata(&engine_path)
                .expect("engine meta after")
                .modified()
                .expect("engine mtime after"),
            before_engine_mtime
        );
        assert_eq!(
            fs::metadata(&hw_path)
                .expect("hw meta after")
                .modified()
                .expect("hw mtime after"),
            before_hw_mtime
        );
        assert_eq!(
            fs::read_to_string(&engine_path).expect("engine content"),
            engine_json
        );
        assert_eq!(fs::read_to_string(&hw_path).expect("hw content"), hw_json);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_generic_port_and_rejects_non_loopback_urls() {
        let (llama_generic, w1) = parse_desktop_engine_ports(r#"{"port":8081}"#);
        assert!(w1.is_empty());
        assert_eq!(llama_generic.llama_server_port, Some(8081));
        assert_eq!(llama_generic.ollama_port, None);

        let (ollama_generic, w2) =
            parse_desktop_engine_ports(r#"{"engine":"ollama","port":11435}"#);
        assert!(w2.is_empty());
        assert_eq!(ollama_generic.ollama_port, Some(11435));
        assert_eq!(ollama_generic.llama_server_port, None);

        let (ipv6_loopback, w3) =
            parse_desktop_engine_ports(r#"{"ollama":{"baseUrl":"http://[::1]:11436"}}"#);
        assert!(w3.is_empty());
        assert_eq!(ipv6_loopback.ollama_port, Some(11436));

        let (non_loopback, w4) = parse_desktop_engine_ports(
            r#"{"llama_server":{"url":"http://192.168.1.50:8080"},"ollama":{"url":"http://8.8.8.8:11434"}}"#,
        );
        assert_eq!(non_loopback.llama_server_port, None);
        assert_eq!(non_loopback.ollama_port, None);
        assert_eq!(w4.len(), 2);
        assert!(w4.iter().all(|msg| msg.contains("non-loopback")));

        // Split host + port rejects non-loopback sibling hosts, handles uppercase scheme, and warns on missing IPv6 port.
        let (split_remote, w5) = parse_desktop_engine_ports(
            r#"{"llama_server":{"host":"192.168.1.50","port":8080},"ollama":{"url":"http://[::1]"}}"#,
        );
        assert_eq!(split_remote.llama_server_port, None);
        assert_eq!(split_remote.ollama_port, None);
        assert_eq!(w5.len(), 2);

        let (upper_scheme, w6) = parse_desktop_engine_ports(
            r#"{"llama_server":{"url":"HTTP://127.0.0.1:8082"},"ollama":{"url":"http://[::ffff:127.0.0.1]:11434"}}"#,
        );
        assert_eq!(upper_scheme.llama_server_port, Some(8082));
        assert_eq!(upper_scheme.ollama_port, None);
        assert_eq!(w6.len(), 1);
    }

    #[test]
    fn tolerates_missing_dir_corrupt_engine_and_pii_hw_profile_without_touching_files() {
        let missing = std::env::temp_dir().join(format!(
            "speedia_desktop_does_not_exist_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&missing);
        let missing_snap = DesktopReadOnlyPaths::from_config_dir(missing).load_snapshot_tolerant();
        assert!(!missing_snap.detected);
        assert!(missing_snap.warnings.is_empty());

        let dir = temp_dir("corrupt");
        let engine_path = dir.join("engine.json");
        let hw_path = dir.join("hw_profile.json");
        fs::write(&engine_path, b"{not json").expect("write corrupt engine");
        fs::write(
            &hw_path,
            br#"{"schema":"speedia-hw-profile","schemaVersion":1,"ramGb":16,"gpuMemoryType":"none","hostname":"LEAK"}"#,
        )
        .expect("write invalid hw profile with PII");

        let snap = DesktopReadOnlyPaths::from_config_dir(dir.clone()).load_snapshot_tolerant();
        assert!(snap.detected);
        assert_eq!(snap.engine_ports, DesktopEnginePorts::default());
        assert!(snap.hw_profile.is_none());
        assert_eq!(snap.warnings.len(), 2);
        // Must NOT quarantine or remove Desktop files.
        assert!(engine_path.is_file());
        assert!(hw_path.is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
