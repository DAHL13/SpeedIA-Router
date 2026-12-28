//! Embeds `ui/dist` into `speedia-router` at compile time (`EMBEDDED_UI_ASSETS`).
//!
//! Security rules (D28 pattern from SpeedIA-Desktop):
//! - Never follows symbolic links (`symlink_metadata`).
//! - Skips hidden dotfiles and `.map` source maps.
//! - Generates a static in-memory slice; runtime never reads UI files from disk.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn content_type_for_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "html" => Some("text/html; charset=utf-8"),
        "js" | "mjs" => Some("application/javascript; charset=utf-8"),
        "css" => Some("text/css; charset=utf-8"),
        "svg" => Some("image/svg+xml"),
        "json" => Some("application/json; charset=utf-8"),
        "png" => Some("image/png"),
        "ico" => Some("image/x-icon"),
        "woff2" => Some("font/woff2"),
        "txt" => Some("text/plain; charset=utf-8"),
        _ => None,
    }
}

fn collect_assets(
    root: &Path,
    canonical_root: &Path,
    current: &Path,
    is_release: bool,
    out: &mut Vec<(String, &'static str, PathBuf)>,
) {
    let entries = match fs::read_dir(current) {
        Ok(e) => e,
        Err(err) => {
            if is_release {
                panic!(
                    "failed to read UI asset directory {}: {err}",
                    current.display()
                );
            }
            return;
        }
    };

    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    paths.sort();

    for path in paths {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        // Never follow symbolic links while embedding UI assets.
        if meta.file_type().is_symlink() {
            println!(
                "cargo:warning=Skipping symlink while embedding UI assets: {}",
                path.display()
            );
            continue;
        }

        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }

        if meta.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_assets(root, canonical_root, &path, is_release, out);
            continue;
        }

        if !meta.is_file() {
            continue;
        }

        if file_name.ends_with(".map") {
            continue;
        }

        let Some(mime) = content_type_for_extension(&path) else {
            println!(
                "cargo:warning=Skipping unsupported UI asset extension: {}",
                path.display()
            );
            continue;
        };

        let Ok(canonical) = path.canonicalize() else {
            continue;
        };
        if !canonical.starts_with(canonical_root) {
            println!(
                "cargo:warning=Skipping UI asset escaping ui/dist: {}",
                path.display()
            );
            continue;
        }

        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let mut url_path = String::from("/");
        for (idx, comp) in rel.components().enumerate() {
            if idx > 0 {
                url_path.push('/');
            }
            url_path.push_str(&comp.as_os_str().to_string_lossy());
        }

        println!("cargo:rerun-if-changed={}", path.display());
        out.push((url_path, mime, canonical));
    }
}

fn main() {
    let manifest_dir = match env::var("CARGO_MANIFEST_DIR") {
        Ok(val) => PathBuf::from(val),
        Err(err) => panic!("CARGO_MANIFEST_DIR unavailable: {err}"),
    };
    let out_dir = match env::var("OUT_DIR") {
        Ok(val) => PathBuf::from(val),
        Err(err) => panic!("OUT_DIR unavailable: {err}"),
    };

    let dist_dir = manifest_dir.join("../../ui/dist");
    println!("cargo:rerun-if-changed={}", dist_dir.display());
    println!("cargo:rerun-if-env-changed=SPEEDIA_ALLOW_EMPTY_UI");

    let dist_is_real_dir = match fs::symlink_metadata(&dist_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            panic!(
                "Refusing to embed UI assets because ui/dist is a symbolic link: {}",
                dist_dir.display()
            );
        }
        Ok(meta) => meta.is_dir(),
        Err(_) => false,
    };

    let is_release = env::var("PROFILE").as_deref() == Ok("release");
    let mut assets: Vec<(String, &'static str, PathBuf)> = Vec::new();
    let index_path = dist_dir.join("index.html");
    let has_index = dist_is_real_dir
        && fs::symlink_metadata(&index_path)
            .map(|m| m.is_file() && !m.file_type().is_symlink())
            .unwrap_or(false);

    if has_index {
        let canonical_root = dist_dir
            .canonicalize()
            .unwrap_or_else(|err| panic!("failed to canonicalize ui/dist: {err}"));
        collect_assets(
            &dist_dir,
            &canonical_root,
            &dist_dir,
            is_release,
            &mut assets,
        );
        assets.sort_by(|a, b| a.0.cmp(&b.0));
    } else {
        let allow_empty = env::var("SPEEDIA_ALLOW_EMPTY_UI").as_deref() == Ok("1");
        if is_release && !allow_empty {
            panic!(
                "ui/dist/index.html not found at {} during release build. Build the UI first (`cd ui && npm ci && npm run build`) or set SPEEDIA_ALLOW_EMPTY_UI=1.",
                dist_dir.display()
            );
        }
        println!(
            "cargo:warning=ui/dist/index.html not found at {}; building with empty EMBEDDED_UI_ASSETS",
            dist_dir.display()
        );
    }

    let mut generated = String::from(
        "/// Compile-time embedded static UI bundle served strictly from memory.\n\
         pub static EMBEDDED_UI_ASSETS: &[speedia_router_net::EmbeddedAsset] = &[\n",
    );

    for (url_path, mime, abs_path) in assets {
        let canonical = abs_path.canonicalize().unwrap_or(abs_path);
        let _ = writeln!(
            generated,
            "    speedia_router_net::EmbeddedAsset {{\n\
             \x20       path: {url_path:?},\n\
             \x20       content_type: {mime:?},\n\
             \x20       bytes: include_bytes!({:?}),\n\
             \x20   }},",
            canonical.display().to_string()
        );
    }

    generated.push_str("];\n");

    let target_rs = out_dir.join("embedded_ui_assets.rs");
    if let Err(err) = fs::write(&target_rs, generated) {
        panic!("failed to write {}: {err}", target_rs.display());
    }
}
