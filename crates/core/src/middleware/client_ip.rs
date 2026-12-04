//! Shared client-IP extraction for rate-limit keying.
//!
//! Precedence: `X-Forwarded-For` (rightmost entry) → `X-Real-IP` →
//! axum `ConnectInfo<SocketAddr>` → `None`.
//!
//! `X-Forwarded-For` is parsed from the trusted end: each proxy appends
//! the address it observed, so the rightmost entry is the one vouched
//! for by the nearest proxy (the production ALB, whose append mode is
//! pinned by the AWS stack's service module in guardian-workflows), while
//! any prefix is client-supplied and must not influence keying. An unparseable rightmost entry means the
//! chain did not come from a trusted proxy: the header is ignored and so
//! is `X-Real-IP`, and the connection address is used.
//!
//! With no proxy in front (direct exposure, local dev), a single-entry
//! `X-Forwarded-For` or an `X-Real-IP` is attacker-controlled and the
//! derived identity is best-effort; deployed topologies restrict
//! ingress to the load balancer.
//!
//! Behind Cloudflare the rightmost `X-Forwarded-For` entry is Cloudflare's
//! edge, shared by every user. `GUARDIAN_CLIENT_IP_HEADER=cf-connecting-ip`
//! ([`ClientIpSource::CfConnectingIp`]) takes the address from
//! `CF-Connecting-IP` instead, which Cloudflare sets to the client it served.
//! A client that reaches the load balancer directly could set that header to
//! any address, so it is safe only when the load balancer admits Cloudflare's
//! ranges alone. Without the header, the precedence above applies.

use axum::{extract::ConnectInfo, http::Request};
use std::net::{IpAddr, SocketAddr};

/// Where the client address comes from, carried to [`extract_client_ip`] as a
/// request extension (`http::finish_with`). Absent means [`Self::Forwarded`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ClientIpSource {
    /// The rightmost `X-Forwarded-For` entry, then `X-Real-IP`, then the
    /// connection.
    #[default]
    Forwarded,
    /// `CF-Connecting-IP`, then as `Forwarded`.
    CfConnectingIp,
}

impl ClientIpSource {
    /// `GUARDIAN_CLIENT_IP_HEADER`: unset, or `cf-connecting-ip`.
    pub fn from_env() -> Result<Self, String> {
        Self::parse(std::env::var("GUARDIAN_CLIENT_IP_HEADER").ok().as_deref())
    }

    fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(|raw| raw.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") => Ok(Self::Forwarded),
            Some("cf-connecting-ip") => Ok(Self::CfConnectingIp),
            Some(other) => Err(format!(
                "GUARDIAN_CLIENT_IP_HEADER must be unset or cf-connecting-ip, not '{other}'"
            )),
        }
    }
}

pub fn extract_client_ip<B>(req: &Request<B>) -> Option<String> {
    if req.extensions().get::<ClientIpSource>() == Some(&ClientIpSource::CfConnectingIp)
        && let Some(ip) = extract_cf_connecting_ip(req)
    {
        return Some(ip);
    }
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

fn extract_cf_connecting_ip<B>(req: &Request<B>) -> Option<String> {
    let value = req.headers().get("cf-connecting-ip")?.to_str().ok()?;
    value.trim().parse::<IpAddr>().ok().map(|ip| ip.to_string())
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

    fn behind_cloudflare(headers: &[(&str, &str)]) -> Request<()> {
        let mut request = request(headers, PEER);
        request
            .extensions_mut()
            .insert(ClientIpSource::CfConnectingIp);
        request
    }

    #[test]
    fn behind_cloudflare_the_cloudflare_header_wins_over_its_edge_address() {
        // Cloudflare appends the client, the load balancer appends Cloudflare.
        let request = behind_cloudflare(&[
            ("cf-connecting-ip", "198.51.100.4"),
            ("x-forwarded-for", "198.51.100.4, 172.64.0.9"),
        ]);
        assert_eq!(extract_client_ip(&request).as_deref(), Some("198.51.100.4"));
        let v6 = behind_cloudflare(&[("cf-connecting-ip", " 2001:db8::7 ")]);
        assert_eq!(extract_client_ip(&v6).as_deref(), Some("2001:db8::7"));
    }

    #[test]
    fn behind_cloudflare_an_unreadable_header_falls_back_to_the_forwarded_address() {
        for value in ["", "not-an-address", "198.51.100.4, 1.1.1.1"] {
            let request = behind_cloudflare(&[
                ("cf-connecting-ip", value),
                ("x-forwarded-for", "172.64.0.9"),
            ]);
            assert_eq!(
                extract_client_ip(&request).as_deref(),
                Some("172.64.0.9"),
                "header: {value:?}"
            );
        }
        let without = behind_cloudflare(&[("x-forwarded-for", "172.64.0.9")]);
        assert_eq!(extract_client_ip(&without).as_deref(), Some("172.64.0.9"));
    }

    #[test]
    fn the_setting_takes_only_cloudflare_or_nothing() {
        assert_eq!(ClientIpSource::parse(None), Ok(ClientIpSource::Forwarded));
        assert_eq!(
            ClientIpSource::parse(Some(" ")),
            Ok(ClientIpSource::Forwarded)
        );
        assert_eq!(
            ClientIpSource::parse(Some(" CF-Connecting-IP ")),
            Ok(ClientIpSource::CfConnectingIp)
        );
        for other in ["x-real-ip", "x-forwarded-for", "true"] {
            assert!(ClientIpSource::parse(Some(other)).is_err(), "{other}");
        }
    }

    #[test]
    fn without_the_setting_the_cloudflare_header_is_ignored() {
        let request = request(
            &[
                ("cf-connecting-ip", "198.51.100.4"),
                ("x-forwarded-for", "172.64.0.9"),
            ],
            PEER,
        );
        assert_eq!(extract_client_ip(&request).as_deref(), Some("172.64.0.9"));
    }
}
