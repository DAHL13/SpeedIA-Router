//! Strict parser and validator for the shared `speedia-hw-profile` v1 contract.
//!
//! Designed for 1:1 parity with `SpeedIA-Web/src/schemas/hw-profile.ts`:
//! - Strict 4096-byte UTF-8 size limit.
//! - Rejects unknown/privacy-sensitive keys (`hostname`, `username`, `serial`, `paths`,
//!   `__proto__`, `constructor`, `prototype`, etc.).
//! - Rejects control characters and invalid lengths in `cpuModel`.
//! - Requires `vramGb > 0` whenever `gpuMemoryType == "dedicated"`.

use serde::{Deserialize, Serialize};

use crate::{contains_control_chars, strip_control_chars};

/// Expected `"schema"` string for `speedia-hw-profile` v1.
pub const HW_PROFILE_SCHEMA_ID: &str = "speedia-hw-profile";

/// Expected `"schemaVersion"` integer for `speedia-hw-profile` v1.
pub const HW_PROFILE_SCHEMA_VERSION: u32 = 1;

/// Strict maximum UTF-8 byte length of a `speedia-hw-profile` JSON payload (4 KiB).
pub const MAX_HW_PROFILE_BYTES: usize = 4096;

/// Maximum character length of `cpuModel` after trimming.
pub const MAX_CPU_MODEL_LENGTH: usize = 80;

/// Allowed string values for `ramType`.
pub const RAM_TYPES: [&str; 5] = ["ddr4", "ddr5", "lpddr", "unified", "unknown"];

/// Allowed string values for `gpuMemoryType`.
pub const GPU_MEMORY_TYPES: [&str; 4] = ["dedicated", "uma", "unified", "none"];

/// Allowed string values for `cpuVendor`.
pub const CPU_VENDORS: [&str; 4] = ["intel", "amd", "apple", "other"];

const ALLOWED_KEYS: [&str; 9] = [
    "schema",
    "schemaVersion",
    "ramGb",
    "ramType",
    "gpuMemoryType",
    "vramGb",
    "cpuVendor",
    "cpuCores",
    "cpuModel",
];

const FORBIDDEN_PROTOTYPE_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];

/// System RAM memory technology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RamType {
    Ddr4,
    Ddr5,
    Lpddr,
    Unified,
    Unknown,
}

impl RamType {
    fn from_wire(value: &str) -> Option<Self> {
        match value {
            "ddr4" => Some(Self::Ddr4),
            "ddr5" => Some(Self::Ddr5),
            "lpddr" => Some(Self::Lpddr),
            "unified" => Some(Self::Unified),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// GPU memory architecture classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuMemoryType {
    Dedicated,
    Uma,
    Unified,
    None,
}

impl GpuMemoryType {
    fn from_wire(value: &str) -> Option<Self> {
        match value {
            "dedicated" => Some(Self::Dedicated),
            "uma" => Some(Self::Uma),
            "unified" => Some(Self::Unified),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// CPU vendor classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CpuVendor {
    Intel,
    Amd,
    Apple,
    Other,
}

impl CpuVendor {
    fn from_wire(value: &str) -> Option<Self> {
        match value {
            "intel" => Some(Self::Intel),
            "amd" => Some(Self::Amd),
            "apple" => Some(Self::Apple),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// Shared privacy-preserving hardware summary (`speedia-hw-profile` v1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HwProfileV1 {
    pub schema: String,
    pub schema_version: u32,
    pub ram_gb: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_type: Option<RamType>,
    pub gpu_memory_type: GpuMemoryType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_vendor: Option<CpuVendor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_model: Option<String>,
}

/// Machine-readable error codes matching `HwProfileErrorCode` in `SpeedIA-Web`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HwProfileErrorCode {
    EmptyInput,
    PayloadTooLarge,
    InvalidJson,
    InvalidType,
    UnsupportedSchema,
    UnsupportedVersion,
    UnknownFields,
    InvalidRamGb,
    InvalidRamType,
    InvalidGpuMemoryType,
    InvalidVramGb,
    VramRequiredForDedicated,
    InvalidCpuVendor,
    InvalidCpuCores,
    InvalidCpuModelLength,
    InvalidCpuModelControlChars,
    ValidationFailed,
}

/// Structured validation error returned by [`parse_hw_profile_json`] and [`HwProfileV1::validate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HwProfileError {
    pub code: HwProfileErrorCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    pub message: String,
}

impl HwProfileError {
    fn new(code: HwProfileErrorCode, path: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            code,
            path: path.map(str::to_owned),
            fields: Vec::new(),
            message: message.into(),
        }
    }

    fn unknown_fields(fields: Vec<String>) -> Self {
        let message = if fields.is_empty() {
            "Rejected disallowed fields for privacy.".to_owned()
        } else {
            format!(
                "Rejected disallowed fields for privacy: {}.",
                fields.join(", ")
            )
        };
        Self {
            code: HwProfileErrorCode::UnknownFields,
            path: None,
            fields,
            message,
        }
    }
}

/// Defensively sanitizes a CPU model string for plain-text rendering:
/// strips C0/DEL/C1 control characters, trims whitespace, caps at 80 characters, and trims again.
pub fn sanitize_cpu_model(raw: &str) -> String {
    let stripped = strip_control_chars(raw);
    let trimmed = stripped.trim();
    let truncated: String = trimmed.chars().take(MAX_CPU_MODEL_LENGTH).collect();
    truncated.trim().to_owned()
}

fn sanitize_key_label(key: &str) -> String {
    strip_control_chars(key).chars().take(40).collect()
}

impl HwProfileV1 {
    /// Validates an in-memory [`HwProfileV1`] against all `speedia-hw-profile` v1 constraints.
    pub fn validate(&self) -> Result<(), Vec<HwProfileError>> {
        let mut errors = Vec::new();

        if self.schema != HW_PROFILE_SCHEMA_ID {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::UnsupportedSchema,
                Some("schema"),
                format!("The \"schema\" field must be exactly \"{HW_PROFILE_SCHEMA_ID}\"."),
            ));
        }

        if self.schema_version != HW_PROFILE_SCHEMA_VERSION {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::UnsupportedVersion,
                Some("schemaVersion"),
                format!("The \"schemaVersion\" field must be {HW_PROFILE_SCHEMA_VERSION}."),
            ));
        }

        if !self.ram_gb.is_finite() || self.ram_gb < 1.0 || self.ram_gb > 1024.0 {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::InvalidRamGb,
                Some("ramGb"),
                "The \"ramGb\" field must be a finite number between 1 and 1024.",
            ));
        }

        if let Some(vram) = self.vram_gb
            && (!vram.is_finite() || vram < 0.0 || vram > 512.0)
        {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::InvalidVramGb,
                Some("vramGb"),
                "The \"vramGb\" field must be a finite number between 0 and 512.",
            ));
        }

        if self.gpu_memory_type == GpuMemoryType::Dedicated {
            let valid_dedicated = self
                .vram_gb
                .is_some_and(|vram| vram.is_finite() && vram > 0.0);
            if !valid_dedicated {
                errors.push(HwProfileError::new(
                    HwProfileErrorCode::VramRequiredForDedicated,
                    Some("vramGb"),
                    "When \"gpuMemoryType\" is \"dedicated\", \"vramGb\" must be greater than 0.",
                ));
            }
        }

        if let Some(cores) = self.cpu_cores
            && !(1..=512).contains(&cores)
        {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::InvalidCpuCores,
                Some("cpuCores"),
                "The \"cpuCores\" field must be an integer between 1 and 512.",
            ));
        }

        if let Some(cpu_model) = &self.cpu_model {
            if contains_control_chars(cpu_model) {
                errors.push(HwProfileError::new(
                    HwProfileErrorCode::InvalidCpuModelControlChars,
                    Some("cpuModel"),
                    "The \"cpuModel\" field must not contain control characters.",
                ));
            }
            let trimmed_len = cpu_model.trim().chars().count();
            if trimmed_len == 0 || trimmed_len > MAX_CPU_MODEL_LENGTH {
                errors.push(HwProfileError::new(
                    HwProfileErrorCode::InvalidCpuModelLength,
                    Some("cpuModel"),
                    format!(
                        "The \"cpuModel\" field must be between 1 and {MAX_CPU_MODEL_LENGTH} characters."
                    ),
                ));
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// Safely parses and validates a JSON string conforming to `speedia-hw-profile` v1.
///
/// Enforces a strict 4096-byte UTF-8 size cap, rejects unknown/PII keys, prototype keys,
/// out-of-range numbers, non-integer counts, and control characters in `cpuModel`.
pub fn parse_hw_profile_json(raw: &str) -> Result<HwProfileV1, Vec<HwProfileError>> {
    if raw.trim().is_empty() {
        return Err(vec![HwProfileError::new(
            HwProfileErrorCode::EmptyInput,
            None,
            "Provide a JSON profile before importing.",
        )]);
    }

    if raw.len() > MAX_HW_PROFILE_BYTES {
        return Err(vec![HwProfileError::new(
            HwProfileErrorCode::PayloadTooLarge,
            None,
            format!(
                "The JSON exceeds the maximum allowed size of {MAX_HW_PROFILE_BYTES} bytes (4 KB)."
            ),
        )]);
    }

    let parsed: serde_json::Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => {
            return Err(vec![HwProfileError::new(
                HwProfileErrorCode::InvalidJson,
                None,
                "The input is not valid JSON.",
            )]);
        }
    };

    let Some(map) = parsed.as_object() else {
        return Err(vec![HwProfileError::new(
            HwProfileErrorCode::InvalidType,
            None,
            "The profile must be a plain JSON object.",
        )]);
    };

    let proto_keys: Vec<String> = map
        .keys()
        .filter(|key| FORBIDDEN_PROTOTYPE_KEYS.contains(&key.as_str()))
        .map(|key| sanitize_key_label(key))
        .collect();
    if !proto_keys.is_empty() {
        return Err(vec![HwProfileError::unknown_fields(proto_keys)]);
    }

    let mut errors = Vec::new();

    let unknown_keys: Vec<String> = map
        .keys()
        .filter(|key| !ALLOWED_KEYS.contains(&key.as_str()))
        .map(|key| sanitize_key_label(key))
        .collect();
    if !unknown_keys.is_empty() {
        errors.push(HwProfileError::unknown_fields(unknown_keys));
    }

    // schema
    let schema = match map.get("schema").and_then(serde_json::Value::as_str) {
        Some(value) if value == HW_PROFILE_SCHEMA_ID => Some(value.to_owned()),
        _ => {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::UnsupportedSchema,
                Some("schema"),
                format!("The \"schema\" field must be exactly \"{HW_PROFILE_SCHEMA_ID}\"."),
            ));
            None
        }
    };

    // schemaVersion (exact integer 1)
    let schema_version = match map.get("schemaVersion").and_then(serde_json::Value::as_u64) {
        Some(ver) if ver == u64::from(HW_PROFILE_SCHEMA_VERSION) => Some(HW_PROFILE_SCHEMA_VERSION),
        _ => {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::UnsupportedVersion,
                Some("schemaVersion"),
                format!("The \"schemaVersion\" field must be {HW_PROFILE_SCHEMA_VERSION}."),
            ));
            None
        }
    };

    // ramGb
    let ram_gb = match map.get("ramGb").and_then(serde_json::Value::as_f64) {
        Some(value) if value.is_finite() && (1.0..=1024.0).contains(&value) => Some(value),
        _ => {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::InvalidRamGb,
                Some("ramGb"),
                "The \"ramGb\" field must be a finite number between 1 and 1024.",
            ));
            None
        }
    };

    // ramType (optional)
    let ram_type = match map.get("ramType") {
        None => None,
        Some(value) => match value.as_str().and_then(RamType::from_wire) {
            Some(parsed_ram_type) => Some(parsed_ram_type),
            None => {
                errors.push(HwProfileError::new(
                    HwProfileErrorCode::InvalidRamType,
                    Some("ramType"),
                    format!(
                        "The \"ramType\" field must be one of: {}.",
                        RAM_TYPES.join(", ")
                    ),
                ));
                None
            }
        },
    };

    // gpuMemoryType
    let gpu_memory_type = match map
        .get("gpuMemoryType")
        .and_then(serde_json::Value::as_str)
        .and_then(GpuMemoryType::from_wire)
    {
        Some(parsed_gpu) => Some(parsed_gpu),
        None => {
            errors.push(HwProfileError::new(
                HwProfileErrorCode::InvalidGpuMemoryType,
                Some("gpuMemoryType"),
                format!(
                    "The \"gpuMemoryType\" field must be one of: {}.",
                    GPU_MEMORY_TYPES.join(", ")
                ),
            ));
            None
        }
    };

    // vramGb (optional, required > 0 if dedicated)
    let vram_gb = match map.get("vramGb") {
        None => None,
        Some(value) => match value.as_f64() {
            Some(vram) if vram.is_finite() && (0.0..=512.0).contains(&vram) => Some(vram),
            _ => {
                errors.push(HwProfileError::new(
                    HwProfileErrorCode::InvalidVramGb,
                    Some("vramGb"),
                    "The \"vramGb\" field must be a finite number between 0 and 512.",
                ));
                None
            }
        },
    };

    if gpu_memory_type == Some(GpuMemoryType::Dedicated) && vram_gb.is_none_or(|v| v <= 0.0) {
        errors.push(HwProfileError::new(
            HwProfileErrorCode::VramRequiredForDedicated,
            Some("vramGb"),
            "When \"gpuMemoryType\" is \"dedicated\", \"vramGb\" must be greater than 0.",
        ));
    }

    // cpuVendor (optional)
    let cpu_vendor = match map.get("cpuVendor") {
        None => None,
        Some(value) => match value.as_str().and_then(CpuVendor::from_wire) {
            Some(parsed_vendor) => Some(parsed_vendor),
            None => {
                errors.push(HwProfileError::new(
                    HwProfileErrorCode::InvalidCpuVendor,
                    Some("cpuVendor"),
                    format!(
                        "The \"cpuVendor\" field must be one of: {}.",
                        CPU_VENDORS.join(", ")
                    ),
                ));
                None
            }
        },
    };

    // cpuCores (optional integer 1..=512)
    let cpu_cores = match map.get("cpuCores") {
        None => None,
        Some(value) => match value.as_u64() {
            Some(cores) if (1..=512).contains(&cores) => u16::try_from(cores).ok(),
            _ => {
                errors.push(HwProfileError::new(
                    HwProfileErrorCode::InvalidCpuCores,
                    Some("cpuCores"),
                    "The \"cpuCores\" field must be an integer between 1 and 512.",
                ));
                None
            }
        },
    };

    // cpuModel (optional string, no control chars, trimmed len 1..=80)
    let cpu_model = match map.get("cpuModel") {
        None => None,
        Some(value) => match value.as_str() {
            Some(raw_model) => {
                let mut model_valid = true;
                if contains_control_chars(raw_model) {
                    model_valid = false;
                    errors.push(HwProfileError::new(
                        HwProfileErrorCode::InvalidCpuModelControlChars,
                        Some("cpuModel"),
                        "The \"cpuModel\" field must not contain control characters.",
                    ));
                }
                let trimmed_len = raw_model.trim().chars().count();
                if trimmed_len == 0 || trimmed_len > MAX_CPU_MODEL_LENGTH {
                    model_valid = false;
                    errors.push(HwProfileError::new(
                        HwProfileErrorCode::InvalidCpuModelLength,
                        Some("cpuModel"),
                        format!(
                            "The \"cpuModel\" field must be between 1 and {MAX_CPU_MODEL_LENGTH} characters."
                        ),
                    ));
                }
                if model_valid {
                    Some(sanitize_cpu_model(raw_model))
                } else {
                    None
                }
            }
            None => {
                errors.push(HwProfileError::new(
                    HwProfileErrorCode::InvalidCpuModelLength,
                    Some("cpuModel"),
                    format!(
                        "The \"cpuModel\" field must be between 1 and {MAX_CPU_MODEL_LENGTH} characters."
                    ),
                ));
                None
            }
        },
    };

    if !errors.is_empty() {
        return Err(errors);
    }

    // Reject duplicate keys in the raw JSON input using strict typed deserialization.
    if serde_json::from_str::<HwProfileV1>(raw).is_err() {
        return Err(vec![HwProfileError::new(
            HwProfileErrorCode::InvalidJson,
            None,
            "The input JSON contains duplicate or malformed fields.",
        )]);
    }

    match (schema, schema_version, ram_gb, gpu_memory_type) {
        (Some(schema), Some(schema_version), Some(ram_gb), Some(gpu_memory_type)) => {
            Ok(HwProfileV1 {
                schema,
                schema_version,
                ram_gb,
                ram_type,
                gpu_memory_type,
                vram_gb,
                cpu_vendor,
                cpu_cores,
                cpu_model,
            })
        }
        _ => Err(vec![HwProfileError::new(
            HwProfileErrorCode::ValidationFailed,
            None,
            format!("The profile does not match {HW_PROFILE_SCHEMA_ID} v1."),
        )]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_dedicated_profile_and_sanitizes_cpu_model() {
        let raw = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 32,
            "ramType": "ddr5",
            "gpuMemoryType": "dedicated",
            "vramGb": 16,
            "cpuVendor": "amd",
            "cpuCores": 8,
            "cpuModel": "  AMD Ryzen 7 7800X3D  "
        }"#;
        let profile = parse_hw_profile_json(raw).expect("valid hw profile");
        assert_eq!(profile.schema, HW_PROFILE_SCHEMA_ID);
        assert_eq!(profile.schema_version, 1);
        assert_eq!(profile.ram_gb, 32.0);
        assert_eq!(profile.ram_type, Some(RamType::Ddr5));
        assert_eq!(profile.gpu_memory_type, GpuMemoryType::Dedicated);
        assert_eq!(profile.vram_gb, Some(16.0));
        assert_eq!(profile.cpu_vendor, Some(CpuVendor::Amd));
        assert_eq!(profile.cpu_cores, Some(8));
        assert_eq!(profile.cpu_model.as_deref(), Some("AMD Ryzen 7 7800X3D"));
        assert!(profile.validate().is_ok());
    }

    #[test]
    fn rejects_payload_over_4096_bytes() {
        let padding = " ".repeat(MAX_HW_PROFILE_BYTES);
        let raw = format!(
            r#"{{"schema":"speedia-hw-profile","schemaVersion":1,"ramGb":16,"gpuMemoryType":"none"{padding}}}"#
        );
        assert!(raw.len() > MAX_HW_PROFILE_BYTES);
        let errors = parse_hw_profile_json(&raw).expect_err("must reject > 4096 bytes");
        assert_eq!(errors[0].code, HwProfileErrorCode::PayloadTooLarge);
    }

    #[test]
    fn rejects_pii_and_prototype_unknown_fields() {
        let pii_raw = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 32,
            "gpuMemoryType": "uma",
            "hostname": "MY-LAPTOP",
            "username": "alice"
        }"#;
        let errors = parse_hw_profile_json(pii_raw).expect_err("must reject hostname/username");
        assert!(errors.iter().any(|e| {
            e.code == HwProfileErrorCode::UnknownFields
                && e.fields.iter().any(|f| f == "hostname")
                && e.fields.iter().any(|f| f == "username")
        }));

        let proto_raw = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 16,
            "gpuMemoryType": "none",
            "__proto__": {}
        }"#;
        let proto_errors = parse_hw_profile_json(proto_raw).expect_err("must reject __proto__");
        assert_eq!(proto_errors[0].code, HwProfileErrorCode::UnknownFields);
        assert_eq!(proto_errors[0].fields, vec!["__proto__".to_owned()]);
    }

    #[test]
    fn rejects_dedicated_gpu_without_positive_vram() {
        let missing_vram = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 32,
            "gpuMemoryType": "dedicated"
        }"#;
        let err1 = parse_hw_profile_json(missing_vram).expect_err("dedicated without vram");
        assert!(
            err1.iter()
                .any(|e| e.code == HwProfileErrorCode::VramRequiredForDedicated)
        );

        let zero_vram = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 32,
            "gpuMemoryType": "dedicated",
            "vramGb": 0
        }"#;
        let err2 = parse_hw_profile_json(zero_vram).expect_err("dedicated with zero vram");
        assert!(
            err2.iter()
                .any(|e| e.code == HwProfileErrorCode::VramRequiredForDedicated)
        );
    }

    #[test]
    fn rejects_control_chars_and_overlong_cpu_model() {
        let ctrl_raw = "{\"schema\":\"speedia-hw-profile\",\"schemaVersion\":1,\"ramGb\":16,\"gpuMemoryType\":\"none\",\"cpuModel\":\"Intel\\u0007Core\"}";
        let err_ctrl = parse_hw_profile_json(ctrl_raw).expect_err("control chars must fail");
        assert!(
            err_ctrl
                .iter()
                .any(|e| e.code == HwProfileErrorCode::InvalidCpuModelControlChars)
        );

        let c1_raw = "{\"schema\":\"speedia-hw-profile\",\"schemaVersion\":1,\"ramGb\":16,\"gpuMemoryType\":\"none\",\"cpuModel\":\"Intel\\u0085Core\"}";
        let err_c1 = parse_hw_profile_json(c1_raw).expect_err("C1 control chars must fail");
        assert!(
            err_c1
                .iter()
                .any(|e| e.code == HwProfileErrorCode::InvalidCpuModelControlChars)
        );

        let long_model = "A".repeat(MAX_CPU_MODEL_LENGTH + 1);
        let long_raw = format!(
            r#"{{"schema":"speedia-hw-profile","schemaVersion":1,"ramGb":16,"gpuMemoryType":"none","cpuModel":"{long_model}"}}"#
        );
        let err_len = parse_hw_profile_json(&long_raw).expect_err("overlong cpuModel must fail");
        assert!(
            err_len
                .iter()
                .any(|e| e.code == HwProfileErrorCode::InvalidCpuModelLength)
        );
    }

    #[test]
    fn rejects_non_integer_cpu_cores_and_null_optional_fields() {
        let float_cores = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 16,
            "gpuMemoryType": "uma",
            "cpuCores": 8.5
        }"#;
        let err = parse_hw_profile_json(float_cores).expect_err("float cpuCores must fail");
        assert!(
            err.iter()
                .any(|e| e.code == HwProfileErrorCode::InvalidCpuCores)
        );

        let null_vram = r#"{
            "schema": "speedia-hw-profile",
            "schemaVersion": 1,
            "ramGb": 16,
            "gpuMemoryType": "uma",
            "vramGb": null
        }"#;
        let err_null = parse_hw_profile_json(null_vram).expect_err("null vramGb must fail");
        assert!(
            err_null
                .iter()
                .any(|e| e.code == HwProfileErrorCode::InvalidVramGb)
        );
    }
}
