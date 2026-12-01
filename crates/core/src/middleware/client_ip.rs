//! Shared client-IP extraction for rate-limit keying.
//!
//! Precedence: `X-Forwarded-For` (rightmost entry) → `X-Real-IP` →
//! axum `ConnectInfo<SocketAddr>` → `None`.
//!
//! `X-Forwarded-For` is parsed from the trusted end: each proxy appends
//! the address it observed, so the rightmost entry is the one vouched
//! for by the nearest proxy (the production ALB, whose append mode is
//! pinned by guardian-commons `terraform/modules/service`), while any prefix is client-supplied and
//! must not influence keying. An unparseable rightmost entry means the
//! chain did not come from a trusted proxy: the header is ignored and so
//! is `X-Real-IP`, and the connection address is used.
//!
//! With no proxy in front (direct exposure, local dev), a single-entry
//! `X-Forwarded-For` or an `X-Real-IP` is attacker-controlled and the
//! derived identity is best-effort; deployed topologies restrict
//! ingress to the load balancer.

use axum::{extract::ConnectInfo, http::Request};
use std::net::{IpAddr, SocketAddr};

pub fn extract_client_ip<B>(req: &Request<B>) -> Option<String> {
    if let Some(ip) = extract_forwarded_for_ip(req) {
        return Some(ip);
    }
    if !req.headers().contains_key("x-forwarded-for")
        && let Some(ip) = extract_real_ip(req)
    {
        return Some(ip);
    }
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|connect_info| connect_info.0.ip().to_string())
}

fn extract_forwarded_for_ip<B>(req: &Request<B>) -> Option<String> {
    let forwarded = req
        .headers()
        .get_all("x-forwarded-for")
        .iter()
        .next_back()?;
    let value = forwarded.to_str().ok()?;
    value
        .rsplit(',')
        .next()?
        .trim()
        .parse::<IpAddr>()
        .ok()
        .map(|ip| ip.to_string())
}

fn extract_real_ip<B>(req: &Request<B>) -> Option<String> {
    let real_ip = req.headers().get("x-real-ip")?;
    let value = real_ip.to_str().ok()?;
    value.parse::<IpAddr>().ok().map(|ip| ip.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(headers: &[(&str, &str)], peer: Option<&str>) -> Request<()> {
        let mut builder = Request::builder().uri("/");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let mut request = builder.body(()).unwrap();
        if let Some(peer) = peer {
            request
                .extensions_mut()
                .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        }
        request
    }

    const PEER: Option<&str> = Some("10.0.0.7:4000");

    #[test]
    fn the_rightmost_forwarded_entry_wins_over_a_client_supplied_prefix() {
        let request = request(
            &[
                ("x-forwarded-for", "1.1.1.1, 203.0.113.9"),
                ("x-real-ip", "2.2.2.2"),
            ],
            PEER,
        );
        assert_eq!(extract_client_ip(&request).as_deref(), Some("203.0.113.9"));
    }

    #[test]
    fn an_unreadable_forwarded_header_falls_back_to_the_connection_not_to_real_ip() {
        for forwarded in ["not-an-address", "203.0.113.9, x", ""] {
            let request = request(
                &[("x-forwarded-for", forwarded), ("x-real-ip", "2.2.2.2")],
                PEER,
            );
            assert_eq!(
                extract_client_ip(&request).as_deref(),
                Some("10.0.0.7"),
                "forwarded: {forwarded:?}"
            );
        }
    }

    #[test]
    fn real_ip_is_used_only_without_a_forwarded_header() {
        let request = request(&[("x-real-ip", "2.2.2.2")], PEER);
        assert_eq!(extract_client_ip(&request).as_deref(), Some("2.2.2.2"));
    }

    #[test]
    fn the_connection_address_is_the_last_resort() {
        assert_eq!(
            extract_client_ip(&request(&[], PEER)).as_deref(),
            Some("10.0.0.7")
        );
        assert_eq!(extract_client_ip(&request(&[], None)), None);
    }
}
