// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use common::{
    COOKIE, NETWORK, StartOptions, challenge, key, message, start_with, token_of, verify_body,
};
use coordinator_core::limits::RateLimitConfig;
use reqwest::StatusCode;
use serde_json::{Value, json};

struct Reply {
    status: StatusCode,
    body: Value,
    set_cookie: Option<String>,
    cache_control: Option<String>,
}

async fn send(
    base: &str,
    path: &str,
    body: Option<Value>,
    from: &str,
    cookie: Option<&str>,
) -> Reply {
    let client = reqwest::Client::new();
    let mut request = match &body {
        Some(body) => client.post(format!("{base}{path}")).json(body),
        None => client.get(format!("{base}{path}")),
    };
    request = request.header("x-forwarded-for", from);
    if let Some(token) = cookie {
        request = request.header("cookie", format!("{COOKIE}={token}"));
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let set_cookie = response
        .headers()
        .get("set-cookie")
        .map(|v| v.to_str().unwrap().to_owned());
    let cache_control = response
        .headers()
        .get("cache-control")
        .map(|v| v.to_str().unwrap().to_owned());
    Reply {
        status,
        set_cookie,
        cache_control,
        body: response.json().await.unwrap_or(Value::Null),
    }
}

fn assert_limited(reply: &Reply) {
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        reply.body
    );
    assert_eq!(reply.body["code"], "rate_limit_exceeded");
    assert!(reply.body["meta"]["retry_after_secs"].as_u64().unwrap() >= 1);
}

fn limits(change: impl FnOnce(&mut RateLimitConfig)) -> RateLimitConfig {
    let mut config = RateLimitConfig::default();
    change(&mut config);
    config
}

async fn start(config: RateLimitConfig) -> String {
    start_with(StartOptions {
        rate_limits: config,
        ..StartOptions::default()
    })
    .await
}

async fn session_from(base: &str, from: &str, seed: u8) -> String {
    let k = key(seed);
    let challenge = challenge(base, &k).await;
    let reply = send(
        base,
        "/stellar/auth/verify",
        Some(verify_body(&k, &challenge, &message(&challenge))),
        from,
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    token_of(&reply.set_cookie.unwrap())
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn verify_is_limited_per_address_and_signer_and_a_refusal_consumes_nothing() {
    let base = start(limits(|l| l.verify_per_min = 2)).await;
    let k = key(0x44);
    let challenge = challenge(&base, &k).await;
    let wrong = verify_body(&k, &challenge, b"not the message");
    for _ in 0..2 {
        let reply = send(
            &base,
            "/stellar/auth/verify",
            Some(wrong.clone()),
            "203.0.113.7",
            None,
        )
        .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{}", reply.body);
    }
    let right = verify_body(&k, &challenge, &message(&challenge));
    assert_limited(
        &send(
            &base,
            "/stellar/auth/verify",
            Some(right.clone()),
            "203.0.113.7",
            None,
        )
        .await,
    );
    let other_address = send(
        &base,
        "/stellar/auth/verify",
        Some(right),
        "203.0.113.8",
        None,
    )
    .await;
    assert_eq!(
        other_address.status,
        StatusCode::OK,
        "the challenge stayed open: {}",
        other_address.body
    );

    // The key names the signer: from the address that is limited for 0x44, a
    // verify for 0x45's own open challenge is still judged, and the wrong
    // proof is refused with 401, not 429.
    let other = key(0x45);
    let other_challenge = common::challenge(&base, &other).await;
    let other_signer = send(
        &base,
        "/stellar/auth/verify",
        Some(verify_body(&other, &other_challenge, b"not the message")),
        "203.0.113.7",
        None,
    )
    .await;
    assert_eq!(
        other_signer.status,
        StatusCode::UNAUTHORIZED,
        "{}",
        other_signer.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_verify_that_names_no_open_challenge_for_its_signer_is_not_counted() {
    let base = start(limits(|l| l.verify_per_min = 1)).await;
    let from = "203.0.113.9";
    let k = key(0x44);
    let open = challenge(&base, &k).await;
    // A nonce no challenge was issued for, and the open challenge's nonce
    // under another signer: both stop at the lookup, before the limiter.
    let mut unknown = verify_body(&k, &open, b"not the message");
    unknown["nonce"] = json!("ab".repeat(32));
    let mut other_signer = verify_body(&k, &open, b"not the message");
    other_signer["signer_id"] = json!(key(0x45).signer_id);
    for body in [unknown.clone(), other_signer.clone(), unknown, other_signer] {
        let reply = send(&base, "/stellar/auth/verify", Some(body), from, None).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{}", reply.body);
    }
    // Had any of them been counted, this would be the second verify for
    // (address, network, 0x44) in the window and refused with 429.
    let judged = send(
        &base,
        "/stellar/auth/verify",
        Some(verify_body(&k, &open, b"not the message")),
        from,
        None,
    )
    .await;
    assert_eq!(judged.status, StatusCode::UNAUTHORIZED, "{}", judged.body);
    assert_limited(
        &send(
            &base,
            "/stellar/auth/verify",
            Some(verify_body(&k, &open, &message(&open))),
            from,
            None,
        )
        .await,
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn errors_and_rate_limit_refusals_are_not_cached() {
    let base = start(limits(|l| l.per_min = 2)).await;
    let from = "192.0.2.60";
    let unauthenticated = send(
        &base,
        &format!(
            "/stellar/proposals?account_id={}",
            common::stellar::account_id()
        ),
        None,
        from,
        None,
    )
    .await;
    assert_eq!(unauthenticated.status, StatusCode::UNAUTHORIZED);
    let rejected = send(
        &base,
        "/stellar/auth/challenge",
        Some(json!({"unknown": true})),
        from,
        None,
    )
    .await;
    assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
    let limited = send(
        &base,
        "/stellar/auth/challenge",
        Some(json!({"network": NETWORK, "signer_id": key(0x44).signer_id})),
        from,
        None,
    )
    .await;
    assert_limited(&limited);
    for reply in [unauthenticated, rejected, limited] {
        assert_eq!(
            reply.cache_control.as_deref(),
            Some("no-store"),
            "{} {}",
            reply.status,
            reply.body
        );
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn register_is_limited_per_session_and_per_account_and_address() {
    let base = start(limits(|l| l.register_per_min = 1)).await;
    let a = key(0x44);
    let cookie = session_from(&base, "198.51.100.1", 0x44).await;
    let body = json!({"network": NETWORK, "account_address": common::stellar::account_address(), "signer_id": a.signer_id});
    let first = send(
        &base,
        "/stellar/accounts",
        Some(body.clone()),
        "198.51.100.1",
        Some(&cookie),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_limited(
        &send(
            &base,
            "/stellar/accounts",
            Some(body.clone()),
            "198.51.100.1",
            Some(&cookie),
        )
        .await,
    );

    let second_session = session_from(&base, "198.51.100.1", 0x44).await;
    assert_limited(
        &send(
            &base,
            "/stellar/accounts",
            Some(body.clone()),
            "198.51.100.1",
            Some(&second_session),
        )
        .await,
    );

    let elsewhere = session_from(&base, "198.51.100.2", 0x44).await;
    let reply = send(
        &base,
        "/stellar/accounts",
        Some(body),
        "198.51.100.2",
        Some(&elsewhere),
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "another address is not affected: {}",
        reply.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn create_and_approve_share_one_per_session_limit() {
    let base = start(limits(|l| l.proposal_writes_per_min = 1)).await;
    let a = key(0x44);
    let cookie = session_from(&base, "192.0.2.10", 0x44).await;
    let approve = json!({
        "account_id": common::stellar::account_id(),
        "signer_id": a.signer_id,
        "signature": {"kind": "ed25519", "value": "AA=="},
    });
    let path = format!("/stellar/proposals/{}/approve", "ab".repeat(32));
    let first = send(
        &base,
        &path,
        Some(approve.clone()),
        "192.0.2.10",
        Some(&cookie),
    )
    .await;
    assert_ne!(
        first.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        first.body
    );
    assert_limited(
        &send(
            &base,
            &path,
            Some(approve.clone()),
            "192.0.2.10",
            Some(&cookie),
        )
        .await,
    );
    let other = session_from(&base, "192.0.2.10", 0x45).await;
    let mut as_b = approve;
    as_b["signer_id"] = json!(key(0x45).signer_id);
    let reply = send(&base, &path, Some(as_b), "192.0.2.10", Some(&other)).await;
    assert_ne!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        reply.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn the_sustained_limit_is_per_address_and_status_is_never_limited() {
    let base = start(limits(|l| l.per_min = 3)).await;
    let body = json!({"network": NETWORK, "signer_id": key(0x44).signer_id});
    for _ in 0..3 {
        let reply = send(
            &base,
            "/stellar/auth/challenge",
            Some(body.clone()),
            "192.0.2.50",
            None,
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    }
    assert_limited(
        &send(
            &base,
            "/stellar/auth/challenge",
            Some(body.clone()),
            "192.0.2.50",
            None,
        )
        .await,
    );
    let other = send(
        &base,
        "/stellar/auth/challenge",
        Some(body),
        "192.0.2.51",
        None,
    )
    .await;
    assert_eq!(other.status, StatusCode::OK);
    for _ in 0..10 {
        assert_eq!(
            send(&base, "/status", None, "192.0.2.50", None)
                .await
                .status,
            StatusCode::OK
        );
        assert_eq!(
            send(&base, "/ready", None, "192.0.2.50", None).await.status,
            StatusCode::OK
        );
    }
}

/// Behind Cloudflare every request reaches the server from Cloudflare's edge,
/// so the rightmost X-Forwarded-For entry is the same for different users;
/// GUARDIAN_CLIENT_IP_HEADER=cf-connecting-ip keys the limits on the client
/// Cloudflare served.
#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn behind_cloudflare_the_limits_key_on_the_cloudflare_client_header() {
    let base = start_with(StartOptions {
        rate_limits: limits(|l| l.per_min = 3),
        client_ip: coordinator_core::middleware::ClientIpSource::CfConnectingIp,
        ..StartOptions::default()
    })
    .await;
    let body = json!({"network": NETWORK, "signer_id": key(0x44).signer_id});
    let from = |client: &'static str| {
        let (base, body) = (base.clone(), body.clone());
        async move {
            let response = reqwest::Client::new()
                .post(format!("{base}/stellar/auth/challenge"))
                .header("x-forwarded-for", "172.64.0.9")
                .header("cf-connecting-ip", client)
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            Reply {
                status,
                set_cookie: None,
                cache_control: None,
                body: response.json().await.unwrap_or(Value::Null),
            }
        }
    };
    for _ in 0..3 {
        let reply = from("198.51.100.4").await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    }
    assert_limited(&from("198.51.100.4").await);
    // Another client through the same Cloudflare edge address is not limited.
    let other = from("198.51.100.5").await;
    assert_eq!(other.status, StatusCode::OK, "{}", other.body);
}
