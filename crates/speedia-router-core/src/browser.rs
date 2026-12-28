//! Shared strict loopback URL validation and default-browser launcher for the local Web Panel.
//!
//! Used by both `speedia-router serve --open-panel` and `speedia-router-app` so URL checks and
//! platform launch hardening live in one canonical place.

use std::process::{Command, Stdio};

/// Validates that a bootstrap launch URL strictly targets
/// `http://127.0.0.1:<expected_port>/?t=<hex>` (`expected_port > 0`, `1..=256` ASCII hex digits).
pub fn is_safe_bootstrap_url(url: &str, expected_port: u16) -> bool {
    if expected_port == 0 {
        return false;
    }
    let prefix = format!("http://127.0.0.1:{expected_port}/?t=");
    let Some(token) = url.strip_prefix(&prefix) else {
        return false;
    };
    !token.is_empty() && token.len() <= 256 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(target_os = "windows")]
fn resolve_windows_rundll32() -> Result<std::path::PathBuf, String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut buf = vec![0_u16; 260];
    // SAFETY: `buf` is a writable UTF-16 buffer for `GetSystemDirectoryW`.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let sys_dir = if len == 0 {
        return Err("could not resolve Windows System32 directory".to_owned());
    } else if len < buf.len() {
        PathBuf::from(OsString::from_wide(&buf[..len]))
    } else {
        let mut larger = vec![0_u16; len + 1];
        // SAFETY: `larger` is sized to the exact length returned by the first call.
        let len2 = unsafe { GetSystemDirectoryW(Some(&mut larger)) } as usize;
        if len2 == 0 || len2 >= larger.len() {
            return Err("could not resolve Windows System32 directory".to_owned());
        }
        PathBuf::from(OsString::from_wide(&larger[..len2]))
    };

    let candidate = sys_dir.join("rundll32.exe");
    let meta = std::fs::symlink_metadata(&candidate)
        .map_err(|_| "Windows rundll32.exe was not found in System32".to_owned())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("refusing non-regular or symlinked rundll32.exe".to_owned());
    }
    Ok(candidate)
}

/// Opens a validated loopback bootstrap URL in the OS default browser without logging the token.
///
/// - On Windows, resolves `System32\rundll32.exe` via `GetSystemDirectoryW` (never `PATH`).
/// - On Unix (macOS/Linux), detaches stdio and reaps the launcher on a background thread.
pub fn open_loopback_panel_in_browser(url: &str, expected_port: u16) -> Result<(), String> {
    if !is_safe_bootstrap_url(url, expected_port) {
        return Err("refusing to open non-loopback or malformed panel launch URL".to_owned());
    }

    #[cfg(target_os = "windows")]
    {
        let rundll32 = resolve_windows_rundll32()?;
        Command::new(rundll32)
            .args(["url.dll,FileProtocolHandler", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to launch system default browser: {err}"))
    }

    #[cfg(target_os = "macos")]
    {
        let opener = if std::path::Path::new("/usr/bin/open").is_file() {
            "/usr/bin/open"
        } else {
            "open"
        };
        let mut child = Command::new(opener)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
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
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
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
        assert!(!is_safe_bootstrap_url("http://127.0.0.1:0/?t=abcdef", 0));
    }
}
