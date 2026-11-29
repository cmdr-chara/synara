//! Shared HTTP admission helpers for local preview/static API routes.
//!
//! Loopback trust is keyed to the request's Host authority, not only to the
//! bind address: Tailscale Serve and similar local proxies reach the server
//! from loopback while exposing it to other devices. Those requests carry the
//! externally visible hostname and therefore must authenticate like any other
//! remote client.

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

fn split_authority(authority: &str) -> Option<(String, Option<u16>)> {
    let authority = authority.trim();
    if authority.is_empty()
        || authority
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
    {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = rest[..end].to_ascii_lowercase();
        let port = if rest.len() == end + 1 {
            None
        } else {
            rest[end + 1..]
                .strip_prefix(':')
                .and_then(|value| value.parse::<u16>().ok())
        };
        return Some((host, port));
    }
    if authority.matches(':').count() > 1 {
        return Some((authority.to_ascii_lowercase(), None));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()),
        None => (authority, None),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.trim_end_matches('.').to_ascii_lowercase(), port))
}

pub(crate) fn request_host(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::HOST)?.to_str().ok()?;
    split_authority(value).map(|(host, _)| host)
}

pub(crate) fn loopback_host_name(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    if host == "::1" {
        return true;
    }
    host.parse::<std::net::Ipv4Addr>()
        .map(|ip| ip.octets()[0] == 127)
        .unwrap_or(false)
}

pub(crate) fn request_host_is_loopback(headers: &HeaderMap) -> bool {
    let Some(host) = request_host(headers) else {
        return true;
    };
    loopback_host_name(&host)
}

pub(crate) fn remote_resource_token() -> &'static str {
    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOKEN.get_or_init(|| {
        let mut bytes = [0u8; 32];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut bytes);
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

fn json_unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::CACHE_CONTROL, "no-store")],
        "Unauthorized",
    )
        .into_response()
}

fn forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        [(header::CACHE_CONTROL, "no-store")],
        "Forbidden",
    )
        .into_response()
}

/// Admission for sensitive HTTP API routes. Pure loopback deployments retain
/// the upstream local-trust behavior; any non-loopback Host authority, public
/// URL, configured token or SSH forward requires a live authenticated session.
/// Browser origins are checked before credentials so cross-origin pages and
/// DNS-rebinding hostnames fail closed.
pub(crate) fn authorize_http_request(
    headers: &HeaderMap,
) -> Result<Option<crate::auth_http::AuthenticatedSession>, Response> {
    if headers.get(header::HOST).is_some() && request_host(headers).is_none() {
        return Err(forbidden());
    }
    let cfg = crate::native_ws::config();
    let request_origin = crate::native_ws::request_origin(headers);
    let raw_origin = headers.get("origin").and_then(|value| value.to_str().ok());
    if crate::native_ws::should_reject_untrusted_request_origin(raw_origin, &request_origin, cfg) {
        return Err(forbidden());
    }
    if request_host_is_loopback(headers) && !crate::ws_relay::websocket_auth_required() {
        return Ok(None);
    }
    if request_host_is_loopback(headers)
        && headers
            .get("x-synara-remote-resource-token")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|token| {
                crate::auth_sessions::timing_safe_equal(
                    token.as_bytes(),
                    remote_resource_token().as_bytes(),
                )
            })
    {
        return Ok(None);
    }
    crate::auth_http::authenticate(headers)
        .map(Some)
        .ok_or_else(json_unauthorized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_parsing_accepts_loopback_forms() {
        assert!(loopback_host_name("localhost"));
        assert!(loopback_host_name("foo.localhost"));
        assert!(loopback_host_name("127.0.0.1"));
        assert!(loopback_host_name("127.1.2.3"));
        assert!(loopback_host_name("::1"));
        assert!(!loopback_host_name("example.com"));
        assert!(!loopback_host_name("10.0.0.8"));
    }

    #[test]
    fn authority_parser_strips_ports_and_ipv6_brackets() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:8080".parse().unwrap());
        assert!(request_host_is_loopback(&headers));
        headers.insert(header::HOST, "[::1]:8080".parse().unwrap());
        assert!(request_host_is_loopback(&headers));
        headers.insert(header::HOST, "machine.tailnet.ts.net".parse().unwrap());
        assert!(!request_host_is_loopback(&headers));
    }

    #[test]
    fn invalid_or_missing_host_defaults_fail_closed_shape() {
        let headers = HeaderMap::new();
        assert!(request_host_is_loopback(&headers));
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "".parse().unwrap());
        assert!(request_host(&headers).is_none());
    }
}
