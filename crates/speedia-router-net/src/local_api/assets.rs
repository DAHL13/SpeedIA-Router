//! Compile-time embedded UI static assets served strictly from memory (zero runtime FS reads).

use bytes::Bytes;
use http::{Response, StatusCode, header};
use http_body_util::{BodyExt, Full};

use crate::local_api::routes::{HttpBody, apply_security_headers};

/// Maximum URL path length accepted when looking up embedded static assets.
const MAX_ASSET_PATH_LEN: usize = 256;

/// Single static UI file embedded into the binary at compile time via `build.rs`.
#[derive(Debug, Clone, Copy)]
pub struct EmbeddedAsset {
    /// Forward-slash URL path starting with `'/'` (for example `"/index.html"`).
    pub path: &'static str,
    /// Exact HTTP `Content-Type` header value.
    pub content_type: &'static str,
    /// Raw file contents compiled directly into `.rodata`.
    pub bytes: &'static [u8],
}

/// Strictly looks up an embedded asset by exact URL path without touching the filesystem.
///
/// Rejects relative paths, backslashes, traversal segments (`..`), NUL bytes, and oversized paths.
pub fn find_embedded_asset(
    assets: &'static [EmbeddedAsset],
    path: &str,
) -> Option<&'static EmbeddedAsset> {
    if path.is_empty()
        || path.len() > MAX_ASSET_PATH_LEN
        || !path.starts_with('/')
        || path.contains("..")
        || path.contains('\\')
        || path.contains('\0')
    {
        return None;
    }
    assets.iter().find(|asset| asset.path == path)
}

/// Builds a `200 OK` HTTP response for an embedded static asset with full security headers.
pub fn serve_embedded_asset(asset: &'static EmbeddedAsset) -> Response<HttpBody> {
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, asset.content_type)
        .body(Full::new(Bytes::from_static(asset.bytes)).boxed())
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()));
    apply_security_headers(&mut resp);
    resp
}
