//! `GET /api/canvas-asset/{sha256}` — content-addressed canvas asset bytes.
//! The shell's design canvas renderer fetches images and fonts through this
//! endpoint instead of the WS RPC, since binary payloads belong on HTTP.

use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

fn sniff_mime(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        "image/png"
    } else if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        "image/jpeg"
    } else if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.len() >= 4 && &bytes[0..4] == b"wOF2" {
        "font/woff2"
    } else if bytes.len() >= 4 && &bytes[0..4] == b"wOFF" {
        "font/woff"
    } else if bytes.len() >= 5 && &bytes[0..5] == b"<svg " || bytes.starts_with(b"<?xml") {
        "image/svg+xml"
    } else {
        "application/octet-stream"
    }
}

pub async fn canvas_asset(Path(key): Path<String>, headers: HeaderMap) -> Response {
    if let Err(response) = crate::http_security::authorize_http_request(&headers) {
        return response;
    }
    let Ok(bytes) = crate::design_canvas::get_asset(&key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = sniff_mime(&bytes);
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        bytes,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_known_formats() {
        assert_eq!(sniff_mime(b"\x89PNG\r\n\x1a\nrest"), "image/png");
        assert_eq!(sniff_mime(b"wOF2rest-of-file"), "font/woff2");
        assert_eq!(sniff_mime(b"GIF89a....."), "image/gif");
        assert_eq!(sniff_mime(b"random"), "application/octet-stream");
    }
}
