//! Shared strict loopback URL validation and default-browser launcher for the local Web Panel.
//!
//! Used by both `speedia-router serve --open-panel` and `speedia-router-app` so URL checks and
//! platform launch hardening live in one canonical place.

use std::process::Command;

/// Validates that a bootstrap launch URL strictly targets
/// `http://127.0.0.1:<expected_port>/?t=<hex>` (`1..=256` ASCII hexadecimal digits).
pub fn is_safe_bootstrap_url(url: &str, expected_port: u16) -> bool {
    let prefix = format!("http://127.0.0.1:{expected_port}/?t=");
    let Some(token) = url.strip_prefix(&prefix) else {
        return false;
    };
    !token.is_empty() && token.len() <= 256 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Opens a validated loopback bootstrap URL in the OS default browser without logging the token.
///
/// - On Windows, resolves `%SystemRoot%\System32\rundll32.exe` directly when available.
/// - On Unix (macOS/Linux), reaps the spawned launcher process on a detached thread to avoid zombies.
pub fn open_loopback_panel_in_browser(url: &str, expected_port: u16) -> Result<(), String> {
    if !is_safe_bootstrap_url(url, expected_port) {
        return Err("refusing to open non-loopback or malformed panel launch URL".to_owned());
    }

    #[cfg(target_os = "windows")]
    {
        use std::path::PathBuf;

        let rundll32 = std::env::var_os("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32").join("rundll32.exe"))
            .filter(|candidate| candidate.is_file())
            .unwrap_or_else(|| PathBuf::from("rundll32.exe"));

        Command::new(rundll32)
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to launch system default browser: {err}"))
    }

    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|err| format!("failed to launch system default browser: {err}"))?;
        let _ = std::thread::Builder::new()
            .name("browser-launcher-reaper".to_owned())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut child = Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|err| format!("failed to launch system default browser: {err}"))?;
        let _ = std::thread::Builder::new()
            .name("browser-launcher-reaper".to_owned())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", unix)))]
    {
        Err("launching a default browser is not supported on this platform".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_strict_loopback_bootstrap_urls_only() {
        assert!(is_safe_bootstrap_url(
            "http://127.0.0.1:4669/?t=0123456789abcdefABCDEF",
            4669
        ));
        let max_hex = "a".repeat(256);
        assert!(is_safe_bootstrap_url(
            &format!("http://127.0.0.1:4669/?t={max_hex}"),
            4669
        ));

        let too_long = "a".repeat(257);
        for bad in [
            "http://127.0.0.1:4670/?t=abcdef".to_owned(),
            "http://localhost:4669/?t=abcdef".to_owned(),
            "https://127.0.0.1:4669/?t=abcdef".to_owned(),
            "http://127.0.0.1:4669/?t=".to_owned(),
            "http://127.0.0.1:4669/?t=abc&x=1".to_owned(),
            "http://127.0.0.1:4669/?t=not-hex!".to_owned(),
            "https://example.com/?t=abcdef".to_owned(),
            format!("http://127.0.0.1:4669/?t={too_long}"),
        ] {
            assert!(!is_safe_bootstrap_url(&bad, 4669), "must reject {bad}");
        }
    }
}
