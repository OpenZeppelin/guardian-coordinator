use axum::http::{HeaderMap, HeaderValue, header};
use chrono::{DateTime, Utc};

pub fn cookie_name(family: &str, network: &str, secure: bool) -> String {
    if secure {
        format!("__Host-guardian_{family}_session_{network}")
    } else {
        format!("guardian_{family}_session_{network}")
    }
}

pub fn read_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_owned())
}

fn attributes(secure: bool) -> &'static str {
    if secure {
        "HttpOnly; SameSite=Strict; Path=/; Secure"
    } else {
        "HttpOnly; SameSite=Strict; Path=/"
    }
}

pub fn set_cookie(
    name: &str,
    token: &str,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
    secure: bool,
) -> HeaderValue {
    let max_age = (expires_at - now).num_seconds().max(0);
    let expires = expires_at.format("%a, %d %b %Y %H:%M:%S GMT");
    HeaderValue::from_str(&format!(
        "{name}={token}; {}; Max-Age={max_age}; Expires={expires}",
        attributes(secure)
    ))
    .expect("cookie values are ASCII")
}

pub fn clear_cookie(name: &str, secure: bool) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{name}=; {}; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
        attributes(secure)
    ))
    .expect("cookie values are ASCII")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_cookie_uses_host_prefix_and_secure_attribute() {
        let now = DateTime::from_timestamp(1_791_936_000, 0).unwrap();
        let value = set_cookie(
            &cookie_name("stellar", "stellar-testnet", true),
            "ab",
            now + chrono::Duration::hours(8),
            now,
            true,
        );
        let value = value.to_str().unwrap();
        assert!(value.starts_with("__Host-guardian_stellar_session_stellar-testnet=ab;"));
        assert!(value.contains("Secure"));
        assert!(value.contains("Max-Age=28800"));
        assert!(!value.contains("Domain"));
    }

    #[test]
    fn reads_the_named_cookie_among_several() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; guardian_stellar_session_x=tok; b=2"),
        );
        assert_eq!(
            read_cookie(&headers, "guardian_stellar_session_x").as_deref(),
            Some("tok")
        );
        assert_eq!(read_cookie(&headers, "missing"), None);
    }
}
