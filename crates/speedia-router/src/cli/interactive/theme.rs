//! SpeedIA visual theme (Petrol & Cyan palette, Orbital-S block mark, traffic-light badges,
//! and strict `NO_COLOR` / ASCII degradation).

use crossterm::style::{Attribute, Color, ResetColor, SetAttribute, SetForegroundColor};

use super::i18n::Lang;
use super::logo::{LOGO_COLS, render_orbital_s};

/// Palette tokens aligned with `docs/design/SPEEDIA_DESIGN_SYSTEM.md`.
pub(crate) const CYAN_PRIMARY: Color = Color::Rgb {
    r: 92,
    g: 200,
    b: 215,
}; // #5cc8d7

pub(crate) const ZINC_TEXT: Color = Color::Rgb {
    r: 250,
    g: 250,
    b: 250,
}; // #fafafa
pub(crate) const ZINC_MUTED: Color = Color::Rgb {
    r: 161,
    g: 161,
    b: 170,
}; // #a1a1aa
pub(crate) const ZINC_BORDER: Color = Color::Rgb {
    r: 113,
    g: 113,
    b: 122,
}; // #71717a

pub(crate) const STATUS_OK: Color = Color::Rgb {
    r: 74,
    g: 222,
    b: 128,
}; // #4ade80
pub(crate) const STATUS_WARN: Color = Color::Rgb {
    r: 251,
    g: 191,
    b: 36,
}; // #fbbf24
pub(crate) const STATUS_ERR: Color = Color::Rgb {
    r: 248,
    g: 113,
    b: 113,
}; // #f87171

/// Semantic status tone for accessible traffic-light badges (color + icon + text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Ok,
    Warn,
    Err,
    Muted,
    Accent,
}

/// Terminal rendering capabilities respecting `NO_COLOR` and dumb terminals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Theme {
    pub(crate) color: bool,
    pub(crate) unicode: bool,
}

impl Theme {
    /// Detects terminal color and Unicode capabilities from the environment.
    pub(crate) fn detect() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some();
        let dumb_term = std::env::var("TERM")
            .ok()
            .is_some_and(|t| t.eq_ignore_ascii_case("dumb"));
        let color = !no_color && !dumb_term;
        let unicode = !dumb_term;
        Self { color, unicode }
    }

    /// Plain ASCII / no-color theme useful for deterministic tests and constrained shells.
    #[cfg(test)]
    pub(crate) const fn plain_ascii() -> Self {
        Self {
            color: false,
            unicode: false,
        }
    }

    /// Styled text helper that emits ANSI codes only when color is enabled.
    pub(crate) fn paint(&self, text: &str, fg: Color, bold: bool) -> String {
        if !self.color {
            return text.to_owned();
        }
        let mut out = String::with_capacity(text.len() + 32);
        if bold {
            out.push_str(&format!("{}", SetAttribute(Attribute::Bold)));
        }
        out.push_str(&format!("{}{text}{}", SetForegroundColor(fg), ResetColor));
        if bold {
            out.push_str(&format!("{}", SetAttribute(Attribute::Reset)));
        }
        out
    }

    pub(crate) fn accent(&self, text: &str) -> String {
        self.paint(text, CYAN_PRIMARY, true)
    }

    pub(crate) fn bright(&self, text: &str) -> String {
        self.paint(text, ZINC_TEXT, true)
    }

    pub(crate) fn muted(&self, text: &str) -> String {
        self.paint(text, ZINC_MUTED, false)
    }

    pub(crate) fn border(&self, text: &str) -> String {
        self.paint(text, ZINC_BORDER, false)
    }

    pub(crate) fn tone_color(tone: Tone) -> Color {
        match tone {
            Tone::Ok => STATUS_OK,
            Tone::Warn => STATUS_WARN,
            Tone::Err => STATUS_ERR,
            Tone::Muted => ZINC_MUTED,
            Tone::Accent => CYAN_PRIMARY,
        }
    }

    pub(crate) fn icon(&self, tone: Tone) -> &'static str {
        if self.unicode {
            match tone {
                Tone::Ok => "●",
                Tone::Warn => "▲",
                Tone::Err => "✕",
                Tone::Muted => "○",
                Tone::Accent => "◆",
            }
        } else {
            match tone {
                Tone::Ok => "[OK]",
                Tone::Warn => "[!]",
                Tone::Err => "[X]",
                Tone::Muted => "[-]",
                Tone::Accent => "[*]",
            }
        }
    }

    /// Formats an accessible status badge combining geometric icon + color + explicit label.
    pub(crate) fn badge(&self, tone: Tone, label: &str) -> String {
        let icon = self.icon(tone);
        let combined = format!("{icon} {label}");
        self.paint(
            &combined,
            Self::tone_color(tone),
            matches!(tone, Tone::Err | Tone::Warn | Tone::Ok),
        )
    }

    /// Renders the 9-line SpeedIA Router `Orbital-S` block-art icon in Petrol & Cyan.
    pub(crate) fn orbital_s_lines(&self) -> Vec<String> {
        render_orbital_s(self.color, self.unicode)
    }

    /// Renders the brand banner with the `Orbital-S` mark on the left and vertically centered
    /// status lines on the right.
    pub(crate) fn render_banner(&self, right_lines: &[String]) -> String {
        let logo = self.orbital_s_lines();
        let total = logo.len().max(right_lines.len());
        let right_offset = logo.len().saturating_sub(right_lines.len()) / 2;
        let empty_left = " ".repeat(LOGO_COLS);
        let mut out = String::new();
        out.push('\n');
        for idx in 0..total {
            let left = logo
                .get(idx)
                .map(String::as_str)
                .unwrap_or(empty_left.as_str());
            let right = idx
                .checked_sub(right_offset)
                .and_then(|r_idx| right_lines.get(r_idx))
                .map(String::as_str)
                .unwrap_or("");
            if right.is_empty() {
                out.push_str(&format!("  {left}\n"));
            } else {
                out.push_str(&format!("  {left}   {right}\n"));
            }
        }
        out.push('\n');
        out
    }

    /// Renders an open-right framed section so long copyable tokens/codes never get corrupted
    /// by a trailing right border character when selected with a mouse.
    pub(crate) fn render_panel(&self, title: &str, body_lines: &[String]) -> String {
        let (tl, h, v, bl) = if self.unicode {
            ("╭─ ", "─", "│ ", "╰─")
        } else {
            ("+- ", "-", "| ", "+-")
        };
        let rule_len = 56_usize.saturating_sub(title.chars().count());
        let rule = h.repeat(rule_len.max(6));
        let mut out = String::new();
        out.push_str(&format!(
            "\n{}{}{}\n",
            self.border(tl),
            self.accent(title),
            self.border(&format!(" {rule}"))
        ));
        for line in body_lines {
            out.push_str(&format!("{}{line}\n", self.border(v)));
        }
        out.push_str(&format!(
            "{}\n",
            self.border(&format!("{bl}{}", h.repeat(60)))
        ));
        out
    }

    /// Formats the standard interactive footer hint line.
    pub(crate) fn nav_hint(&self, lang: Lang, allow_lang_toggle: bool, show_back: bool) -> String {
        let arrows = if self.unicode { "↑/↓" } else { "Up/Down" };
        let dot = if self.unicode { " · " } else { " | " };
        let nav = lang.t("Navegar", "Navigate");
        let select = lang.t("Seleccionar", "Select");
        let esc = if show_back {
            lang.t("Volver", "Back")
        } else {
            lang.t("Salir", "Exit")
        };
        let mut parts = vec![
            format!("{} {nav}", self.paint(arrows, CYAN_PRIMARY, true)),
            format!("{} {select}", self.paint("Enter", CYAN_PRIMARY, true)),
            format!("{} {esc}", self.paint("Esc", ZINC_MUTED, true)),
        ];
        if allow_lang_toggle {
            let lang_txt = format!(
                "{} {} ({})",
                self.paint("L", CYAN_PRIMARY, true),
                lang.t("Idioma", "Language"),
                lang.code()
            );
            parts.push(lang_txt);
        }
        parts.join(&self.muted(dot))
    }
}
