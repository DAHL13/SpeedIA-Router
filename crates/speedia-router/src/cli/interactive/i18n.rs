//! Bilingual (`es` / `en`) localization and system locale detection for the interactive CLI.

use speedia_router_protocol::{
    NetVerdict, NodeMode, NodeRuntimeState, PeerRole, PeerStatus, RoutingPreset,
};

/// Supported interactive CLI languages matching the SpeedIA ecosystem (`es` / `en`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    Es,
    En,
}

impl Lang {
    /// Detects the active language using precedence:
    /// 1. Explicit CLI flag (`--lang es|en`)
    /// 2. `SPEEDIA_LANG` environment variable
    /// 3. OS user locale on Windows (`GetUserDefaultLocaleName`)
    /// 4. POSIX locale environment variables (`LC_ALL`, `LC_MESSAGES`, `LANG`)
    /// 5. Fallback to English (`Lang::En`)
    pub(crate) fn detect(cli_override: Option<Self>) -> Self {
        if let Some(lang) = cli_override {
            return lang;
        }
        if let Ok(raw) = std::env::var("SPEEDIA_LANG")
            && let Some(parsed) = Self::parse_override(&raw)
        {
            return parsed;
        }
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

    /// Parses an explicit `es` / `en` override tag.
    pub(crate) fn parse_override(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        if lower == "es" || lower.starts_with("es-") || lower.starts_with("es_") {
            Some(Self::Es)
        } else if lower == "en" || lower.starts_with("en-") || lower.starts_with("en_") {
            Some(Self::En)
        } else {
            None
        }
    }

    /// Maps a POSIX or BCP-47 locale tag to [`Lang`].
    pub(crate) fn from_locale_tag(tag: &str) -> Self {
        let lower = tag.trim().to_ascii_lowercase();
        if lower.starts_with("es") {
            Self::Es
        } else {
            Self::En
        }
    }

    /// Returns the toggled language (`Es` <-> `En`).
    pub(crate) const fn toggle(self) -> Self {
        match self {
            Self::Es => Self::En,
            Self::En => Self::Es,
        }
    }

    /// Short uppercase badge (`ES` / `EN`).
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::Es => "ES",
            Self::En => "EN",
        }
    }

    /// Selects a localized static string literal.
    pub(crate) const fn t(self, es: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Es => es,
            Self::En => en,
        }
    }

    pub(crate) const fn mode_label(self, mode: NodeMode) -> &'static str {
        match mode {
            NodeMode::Worker => self.t("Worker (PC con GPU)", "Worker (GPU PC)"),
            NodeMode::Coordinator => self.t("Coordinador", "Coordinator"),
            NodeMode::Both => self.t(
                "Ambos (Coordinador + Worker)",
                "Both (Coordinator + Worker)",
            ),
        }
    }

    pub(crate) const fn role_label(self, role: PeerRole) -> &'static str {
        match role {
            PeerRole::Worker => "Worker",
            PeerRole::Coordinator => self.t("Coordinador", "Coordinator"),
            PeerRole::Observer => self.t("Observador", "Observer"),
            PeerRole::Controller => self.t("Controlador", "Controller"),
        }
    }

    pub(crate) const fn peer_status_label(self, status: PeerStatus) -> &'static str {
        match status {
            PeerStatus::Active => self.t("Activo", "Active"),
            PeerStatus::Paused => self.t("Pausado", "Paused"),
            PeerStatus::Revoked => self.t("Revocado", "Revoked"),
        }
    }

    pub(crate) const fn runtime_state_label(self, state: NodeRuntimeState) -> &'static str {
        match state {
            NodeRuntimeState::Ready => self.t("Listo", "Ready"),
            NodeRuntimeState::Loading => self.t("Cargando", "Loading"),
            NodeRuntimeState::Paused => self.t("Pausado", "Paused"),
            NodeRuntimeState::Degraded => self.t("Degradado", "Degraded"),
            NodeRuntimeState::Offline => self.t("Sin conexión", "Offline"),
        }
    }

    pub(crate) const fn preset_label(self, preset: RoutingPreset) -> &'static str {
        match preset {
            RoutingPreset::Balanced => self.t("Equilibrado", "Balanced"),
            RoutingPreset::Fastest => self.t("Máxima velocidad", "Fastest"),
            RoutingPreset::PreferredNode => {
                self.t("Nodo preferido + respaldo", "Preferred node + fallback")
            }
        }
    }

    pub(crate) const fn verdict_label(self, verdict: NetVerdict) -> &'static str {
        match verdict {
            NetVerdict::Green => self.t("VERDE · Óptimo", "GREEN · Optimal"),
            NetVerdict::Yellow => self.t("AMARILLO · Apto para Modo A", "YELLOW · Good for Mode A"),
            NetVerdict::Red => self.t("ROJO · Red inestable", "RED · Unstable network"),
        }
    }
}

#[cfg(target_os = "windows")]
fn detect_windows_locale() -> Option<String> {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;

    let mut buf = [0_u16; 85];
    // SAFETY: `buf` is a writable slice of UTF-16 code units with capacity 85 (`LOCALE_NAME_MAX_LENGTH`).
    let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if len <= 1 {
        return None;
    }
    let slice = buf.get(..(len as usize).saturating_sub(1))?;
    let tag = String::from_utf16_lossy(slice);
    let trimmed = tag.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Returns `true` when this Windows process owns its own newly spawned console window
/// (i.e. launched via double-click from File Explorer rather than an existing shell).
#[cfg(target_os = "windows")]
pub(crate) fn is_owned_windows_console() -> bool {
    use windows::Win32::System::Console::GetConsoleProcessList;

    let mut pids = [0_u32; 4];
    // SAFETY: `pids` is a valid mutable slice of `u32` passed to `GetConsoleProcessList`.
    let count = unsafe { GetConsoleProcessList(&mut pids) };
    count == 1
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn is_owned_windows_console() -> bool {
    false
}
