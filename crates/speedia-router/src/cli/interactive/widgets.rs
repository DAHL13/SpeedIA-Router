//! Inline interactive terminal widgets built on `crossterm` (no alternate screen).
//!
//! Design invariants:
//! - Never enables alternate screen so pairing codes (`XXXX-XXXX`), 1-line tokens
//!   (`spdr-pair-v1:...`), and agent keys (`spdr-*`) remain selectable and copyable.
//! - Always filters Windows duplicate `KeyEventKind::Release` events (processes `Press` only).
//! - Always restores raw mode and cursor visibility via RAII [`RawModeGuard`] on exit or error.
//! - Clamps rendered menu lines to terminal width so `MoveUp` redraws never leave ghost lines.

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossterm::cursor::{Hide, MoveToColumn, MoveUp, Show};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::execute;
use crossterm::queue;
use crossterm::terminal::{self, Clear, ClearType};
use speedia_router_protocol::strip_control_chars;
use zeroize::Zeroizing;

use super::i18n::Lang;
use super::theme::{CYAN_PRIMARY, STATUS_ERR, Theme, ZINC_MUTED, ZINC_TEXT};

/// RAII guard that enables raw mode (and optionally hides cursor / enables bracketed paste)
/// and guarantees clean restoration on `Drop`.
pub(crate) struct RawModeGuard {
    hide_cursor: bool,
    bracketed_paste: bool,
}

impl RawModeGuard {
    pub(crate) fn enter(hide_cursor: bool, bracketed_paste: bool) -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut stdout = io::stdout();
        if hide_cursor {
            let _ = execute!(stdout, Hide);
        }
        if bracketed_paste {
            let _ = execute!(stdout, EnableBracketedPaste);
        }
        Ok(Self {
            hide_cursor,
            bracketed_paste,
        })
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        if self.bracketed_paste {
            let _ = execute!(stdout, DisableBracketedPaste);
        }
        if self.hide_cursor {
            let _ = execute!(stdout, Show);
        }
        let _ = stdout.flush();
        let _ = terminal::disable_raw_mode();
    }
}

/// One selectable option in an inline menu.
#[derive(Debug, Clone)]
pub(crate) struct SelectOption {
    pub(crate) label: String,
    pub(crate) detail: Option<String>,
}

impl SelectOption {
    pub(crate) fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: None,
        }
    }

    pub(crate) fn with_detail(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: Some(detail.into()),
        }
    }
}

/// Result returned by [`select_inline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectOutcome {
    Selected(usize),
    Cancelled,
    ToggleLang,
    Interrupt,
}

/// Result returned by [`prompt_text_inline`] and [`prompt_secret_inline`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TextOutcome {
    Submitted(String),
    Cancelled,
    Interrupt,
}

/// Result returned by [`confirm_inline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmOutcome {
    Yes,
    No,
    Cancelled,
    Interrupt,
}

/// Clears the terminal screen cleanly (scrollback preserved) when transitioning between top-level views.
pub(crate) fn clear_view() {
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        Clear(ClearType::All),
        crossterm::cursor::MoveTo(0, 0)
    );
}

/// Truncates a plain display string to `max_chars` without splitting UTF-8 codepoints.
pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    if max_chars <= 1 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn current_cols() -> usize {
    terminal::size()
        .map(|(cols, _)| usize::from(cols).max(40))
        .unwrap_or(80)
}

fn is_ctrl_c(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

#[allow(clippy::too_many_arguments)]
fn render_select_lines(
    theme: Theme,
    lang: Lang,
    prompt: &str,
    options: &[SelectOption],
    cursor: usize,
    allow_lang_toggle: bool,
    show_back: bool,
    cols: usize,
) -> Vec<String> {
    let max_text = cols.saturating_sub(4);
    let mut lines = Vec::with_capacity(options.len() + 3);
    lines.push(format!(
        "  {}",
        theme.bright(&truncate_chars(prompt, max_text))
    ));

    // Align detail column cleanly while fitting within current terminal width.
    let label_col = options
        .iter()
        .map(|o| o.label.chars().count())
        .max()
        .unwrap_or(16)
        .min(cols.saturating_sub(22).max(16));

    for (idx, opt) in options.iter().enumerate() {
        let selected = idx == cursor;
        let pointer = if selected {
            if theme.unicode { "›" } else { ">" }
        } else {
            " "
        };
        let num = idx + 1;
        let label_trimmed = truncate_chars(&opt.label, label_col);
        let pad = label_col.saturating_sub(label_trimmed.chars().count());
        let base_len = 8 + label_trimmed.chars().count() + pad;

        let detail_part = match &opt.detail {
            Some(detail) if cols > base_len + 6 => {
                let avail = cols.saturating_sub(base_len + 4);
                let trimmed_detail = truncate_chars(detail, avail);
                format!("{}  {}", " ".repeat(pad), theme.muted(&trimmed_detail))
            }
            _ => String::new(),
        };

        if selected {
            let prefix = theme.paint(&format!("  {pointer} {num}."), CYAN_PRIMARY, true);
            let lbl = theme.paint(&label_trimmed, ZINC_TEXT, true);
            lines.push(format!("{prefix} {lbl}{detail_part}"));
        } else {
            let prefix = theme.paint(&format!("  {pointer} {num}."), ZINC_MUTED, false);
            lines.push(format!("{prefix} {label_trimmed}{detail_part}"));
        }
    }

    lines.push(String::new());
    lines.push(format!(
        "  {}",
        theme.nav_hint(lang, allow_lang_toggle, show_back)
    ));
    lines
}

fn write_raw_block(stdout: &mut io::Stdout, lines: &[String], prev_lines: usize) -> io::Result<()> {
    if prev_lines > 0 {
        let up = u16::try_from(prev_lines).unwrap_or(u16::MAX);
        queue!(
            stdout,
            MoveUp(up),
            MoveToColumn(0),
            Clear(ClearType::FromCursorDown)
        )?;
    } else {
        queue!(stdout, MoveToColumn(0), Clear(ClearType::FromCursorDown))?;
    }
    for line in lines {
        write!(stdout, "{line}\r\n")?;
    }
    stdout.flush()
}

/// Interactive inline single-select widget styled like `agy` (`↑/↓ Navigate · Enter Select`).
pub(crate) fn select_inline(
    theme: Theme,
    lang: Lang,
    prompt: &str,
    options: &[SelectOption],
    initial_index: usize,
    allow_lang_toggle: bool,
    show_back: bool,
) -> io::Result<SelectOutcome> {
    if options.is_empty() {
        return Ok(SelectOutcome::Cancelled);
    }

    let _guard = RawModeGuard::enter(true, false)?;
    let mut stdout = io::stdout();
    let mut cursor = initial_index.min(options.len() - 1);
    let mut prev_lines = 0_usize;

    loop {
        let cols = current_cols();
        let lines = render_select_lines(
            theme,
            lang,
            prompt,
            options,
            cursor,
            allow_lang_toggle,
            show_back,
            cols,
        );
        write_raw_block(&mut stdout, &lines, prev_lines)?;
        prev_lines = lines.len();

        let ev = event::read()?;
        let Event::Key(key) = ev else {
            continue;
        };
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            continue;
        }
        if is_ctrl_c(key) {
            return Ok(SelectOutcome::Interrupt);
        }

        match key.code {
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('K') => {
                cursor = if cursor == 0 {
                    options.len() - 1
                } else {
                    cursor - 1
                };
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('J') => {
                cursor = (cursor + 1) % options.len();
            }
            KeyCode::Home => {
                cursor = 0;
            }
            KeyCode::End => {
                cursor = options.len() - 1;
            }
            KeyCode::Enter => {
                return Ok(SelectOutcome::Selected(cursor));
            }
            KeyCode::Esc | KeyCode::Backspace => {
                return Ok(SelectOutcome::Cancelled);
            }
            KeyCode::Char('l') | KeyCode::Char('L') if allow_lang_toggle => {
                return Ok(SelectOutcome::ToggleLang);
            }
            KeyCode::Char(d @ '1'..='9') => {
                let target = (d as u8 - b'1') as usize;
                if target < options.len() {
                    cursor = target;
                    let cols = current_cols();
                    let final_lines = render_select_lines(
                        theme,
                        lang,
                        prompt,
                        options,
                        cursor,
                        allow_lang_toggle,
                        show_back,
                        cols,
                    );
                    write_raw_block(&mut stdout, &final_lines, prev_lines)?;
                    return Ok(SelectOutcome::Selected(cursor));
                }
            }
            _ => {}
        }
    }
}

/// Interactive inline Yes/No confirmation prompt.
pub(crate) fn confirm_inline(
    theme: Theme,
    lang: Lang,
    prompt: &str,
    default_yes: bool,
) -> io::Result<ConfirmOutcome> {
    let options = vec![
        SelectOption::new(lang.t("Sí", "Yes")),
        SelectOption::new("No"),
    ];
    let initial = if default_yes { 0 } else { 1 };
    match select_inline(theme, lang, prompt, &options, initial, false, true)? {
        SelectOutcome::Selected(0) => Ok(ConfirmOutcome::Yes),
        SelectOutcome::Selected(_) => Ok(ConfirmOutcome::No),
        SelectOutcome::Cancelled | SelectOutcome::ToggleLang => Ok(ConfirmOutcome::Cancelled),
        SelectOutcome::Interrupt => Ok(ConfirmOutcome::Interrupt),
    }
}

/// Interactive inline text input supporting default values, paste, Backspace, and Esc cancel.
pub(crate) fn prompt_text_inline(
    theme: Theme,
    lang: Lang,
    label: &str,
    default_value: Option<&str>,
    placeholder: Option<&str>,
) -> io::Result<TextOutcome> {
    prompt_text_internal(theme, lang, label, default_value, placeholder, false)
}

/// Sensitive inline input returning a zeroized buffer (for pairing codes or tokens).
pub(crate) fn prompt_secret_inline(
    theme: Theme,
    lang: Lang,
    label: &str,
    placeholder: Option<&str>,
) -> io::Result<Result<Zeroizing<String>, TextOutcome>> {
    match prompt_text_internal(theme, lang, label, None, placeholder, false)? {
        TextOutcome::Submitted(s) => Ok(Ok(Zeroizing::new(s))),
        other => Ok(Err(other)),
    }
}

fn prompt_text_internal(
    theme: Theme,
    lang: Lang,
    label: &str,
    default_value: Option<&str>,
    placeholder: Option<&str>,
    mask_chars: bool,
) -> io::Result<TextOutcome> {
    let _guard = RawModeGuard::enter(false, true)?;
    let mut stdout = io::stdout();
    let mut buf = String::new();
    let mut prev_lines = 0_usize;

    let hint_text = match default_value {
        Some(def) if !def.is_empty() => format!(
            "{} ({}: {def}) · Esc {}",
            lang.t("Enter confirmar", "Enter submit"),
            lang.t("por defecto", "default"),
            lang.t("cancelar", "cancel")
        ),
        _ => format!(
            "{} · Esc {}",
            lang.t("Enter confirmar", "Enter submit"),
            lang.t("cancelar", "cancel")
        ),
    };

    loop {
        let cols = current_cols();
        let display_val = if buf.is_empty() {
            if let Some(def) = default_value.filter(|s| !s.is_empty()) {
                theme.muted(def)
            } else if let Some(ph) = placeholder {
                theme.muted(ph)
            } else {
                String::new()
            }
        } else if mask_chars {
            "*".repeat(buf.chars().count())
        } else {
            // Keep visible tail when pasting a long token so the input line never wraps.
            let max_show = cols.saturating_sub(6).max(20);
            let char_count = buf.chars().count();
            if char_count > max_show {
                let tail: String = buf
                    .chars()
                    .skip(char_count.saturating_sub(max_show - 1))
                    .collect();
                format!("…{tail}")
            } else {
                buf.clone()
            }
        };

        let arrow = if theme.unicode { "›" } else { ">" };
        let lines = vec![
            format!(
                "  {}",
                theme.bright(&truncate_chars(label, cols.saturating_sub(4)))
            ),
            format!("  {} {display_val}", theme.paint(arrow, CYAN_PRIMARY, true)),
            format!(
                "  {}",
                theme.muted(&truncate_chars(&hint_text, cols.saturating_sub(4)))
            ),
        ];
        write_raw_block(&mut stdout, &lines, prev_lines)?;
        prev_lines = lines.len();

        let ev = event::read()?;
        match ev {
            Event::Paste(pasted) => {
                let cleaned = strip_control_chars(&pasted);
                if buf.len().saturating_add(cleaned.len()) <= 2048 {
                    buf.push_str(cleaned.trim());
                }
            }
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                if is_ctrl_c(key) {
                    return Ok(TextOutcome::Interrupt);
                }
                match key.code {
                    KeyCode::Enter => {
                        let trimmed = buf.trim();
                        let value = if trimmed.is_empty() {
                            default_value.unwrap_or("").to_owned()
                        } else {
                            trimmed.to_owned()
                        };
                        return Ok(TextOutcome::Submitted(value));
                    }
                    KeyCode::Esc => {
                        return Ok(TextOutcome::Cancelled);
                    }
                    KeyCode::Backspace => {
                        buf.pop();
                    }
                    KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        buf.clear();
                    }
                    KeyCode::Char(ch) if !ch.is_control() && buf.len() < 2048 => {
                        buf.push(ch);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Pauses until the user presses Enter or Esc (used after reports and on fatal Windows double-click errors).
pub(crate) fn wait_for_continue(theme: Theme, lang: Lang, custom_prompt: Option<&str>) {
    let msg = custom_prompt.unwrap_or_else(|| {
        lang.t(
            "Pulsa Enter para continuar...",
            "Press Enter to continue...",
        )
    });
    println!("\n  {}", theme.muted(msg));
    let _ = io::stdout().flush();

    if let Ok(_guard) = RawModeGuard::enter(true, false) {
        loop {
            match event::read() {
                Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => {
                    if is_ctrl_c(key)
                        || matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' '))
                    {
                        break;
                    }
                }
                Err(_) => break,
                _ => {}
            }
        }
    } else {
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
    }
}

/// Displays a prominent error message and waits for Enter before returning.
pub(crate) fn show_error_and_wait(theme: Theme, lang: Lang, message: &str) {
    println!(
        "\n  {} {}",
        theme.paint(theme.icon(super::theme::Tone::Err), STATUS_ERR, true),
        theme.paint(message, STATUS_ERR, false)
    );
    wait_for_continue(theme, lang, None);
}

/// Non-blocking single-key poll used inside async live consoles (`tokio::select!`).
pub(crate) fn poll_key_press(timeout: Duration) -> io::Result<Option<KeyEvent>> {
    if !event::poll(timeout)? {
        return Ok(None);
    }
    match event::read()? {
        Event::Key(key) if key.kind == KeyEventKind::Press => Ok(Some(key)),
        _ => Ok(None),
    }
}

/// RAII animated inline loading spinner that renders immediately (0 ms black-screen gap)
/// and guarantees clean line clearing + cursor restoration on `Drop`.
pub(crate) struct SpinnerGuard {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl SpinnerGuard {
    /// Starts an inline spinner on the current line.
    pub(crate) fn start(theme: Theme, message: &str) -> Self {
        const UNICODE_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        const ASCII_FRAMES: [&str; 4] = ["|", "/", "-", "\\"];

        let frames: &'static [&'static str] = if theme.unicode {
            &UNICODE_FRAMES
        } else {
            &ASCII_FRAMES
        };

        // Write frame 0 synchronously before spawning so there is never an empty black screen.
        {
            let mut stdout = io::stdout();
            let _ = execute!(stdout, Hide);
            let frame0 = theme.paint(frames[0], CYAN_PRIMARY, true);
            let _ = write!(stdout, "\r  {frame0} {}", theme.bright(message));
            let _ = stdout.flush();
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let msg_owned = message.to_owned();
        let handle = std::thread::spawn(move || {
            let mut idx = 1_usize;
            while !stop_bg.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(80));
                if stop_bg.load(Ordering::Acquire) {
                    break;
                }
                let frame = theme.paint(frames[idx % frames.len()], CYAN_PRIMARY, true);
                let mut stdout = io::stdout();
                let _ = queue!(stdout, MoveToColumn(0), Clear(ClearType::CurrentLine));
                let _ = write!(stdout, "  {frame} {}", theme.bright(&msg_owned));
                let _ = stdout.flush();
                idx = idx.wrapping_add(1);
            }
        });

        Self {
            stop,
            handle: Some(handle),
        }
    }

    /// Clears the screen and immediately shows an animated spinner so transitions never go black.
    pub(crate) fn clear_and_start(theme: Theme, message: &str) -> Self {
        clear_view();
        println!();
        Self::start(theme, message)
    }
}

impl Drop for SpinnerGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let mut stdout = io::stdout();
        let _ = queue!(stdout, MoveToColumn(0), Clear(ClearType::CurrentLine), Show);
        let _ = stdout.flush();
    }
}

/// Runs `work` while displaying an animated inline spinner on the current line.
pub(crate) fn with_spinner<T, F>(theme: Theme, message: &str, work: F) -> T
where
    F: FnOnce() -> T,
{
    let _spinner = SpinnerGuard::start(theme, message);
    work()
}

/// Clears the screen and runs `work` while displaying an animated spinner.
pub(crate) fn clear_and_spin<T, F>(theme: Theme, message: &str, work: F) -> T
where
    F: FnOnce() -> T,
{
    let _spinner = SpinnerGuard::clear_and_start(theme, message);
    work()
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn truncate_chars_respects_unicode_boundaries() {
        assert_eq!(truncate_chars("hola", 10), "hola");
        assert_eq!(truncate_chars("Configuración", 6), "Confi…");
        assert_eq!(truncate_chars("abc", 1), "a");
        assert_eq!(truncate_chars("abc", 0), "");
    }

    #[test]
    fn render_select_lines_produces_expected_plain_ascii_layout() {
        let opts = vec![
            SelectOption::with_detail("Worker (GPU PC)", "Recommended for PC 2"),
            SelectOption::new("Exit"),
        ];
        let lines = render_select_lines(
            Theme::plain_ascii(),
            Lang::En,
            "Choose role:",
            &opts,
            0,
            true,
            false,
            80,
        );
        assert_eq!(lines[0], "  Choose role:");
        assert!(lines[1].starts_with("  > 1. Worker (GPU PC)"));
        assert!(lines[1].contains("Recommended for PC 2"));
        assert!(lines[2].starts_with("    2. Exit"));
        assert!(lines[4].contains("Up/Down Navigate"));
        assert!(lines[4].contains("Language (EN)"));
    }
}
