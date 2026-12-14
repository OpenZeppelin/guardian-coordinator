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

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn proposal_writes_are_limited_per_address_across_sessions() {
    let base = start(limits(|l| l.proposal_writes_per_address_per_min = 2)).await;
    let path = format!("/stellar/proposals/{}/approve", "cd".repeat(32));
    let approve = |seed: u8| {
        json!({
            "account_id": common::stellar::account_id(),
            "signer_id": key(seed).signer_id,
            "signature": {"kind": "ed25519", "value": "AA=="},
        })
    };
    for seed in [0x46, 0x47] {
        let cookie = session_from(&base, "192.0.2.20", seed).await;
        let reply = send(
            &base,
            &path,
            Some(approve(seed)),
            "192.0.2.20",
            Some(&cookie),
        )
        .await;
        assert_ne!(
            reply.status,
            StatusCode::TOO_MANY_REQUESTS,
            "{}",
            reply.body
        );
    }
    let fresh = session_from(&base, "192.0.2.20", 0x48).await;
    assert_limited(
        &send(
            &base,
            &path,
            Some(approve(0x48)),
            "192.0.2.20",
            Some(&fresh),
        )
        .await,
    );

    let elsewhere = session_from(&base, "192.0.2.21", 0x48).await;
    let reply = send(
        &base,
        &path,
        Some(approve(0x48)),
        "192.0.2.21",
        Some(&elsewhere),
    )
    .await;
    assert_ne!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "another address is not affected: {}",
        reply.body
    );
}

/// Holds the challenge issue lock, so a request that reaches the challenge
/// store waits on it, while one refused before the store answers at once.
async fn hold_issue_lock() -> diesel_async::AsyncPgConnection {
    use diesel_async::{AsyncConnection, RunQueryDsl};
    let mut holder =
        diesel_async::AsyncPgConnection::establish(&common::env("COORDINATOR_TEST_DATABASE_URL"))
            .await
            .unwrap();
    diesel::sql_query(format!(
        "SELECT pg_advisory_lock({})",
        coordinator_core::auth::store::CHALLENGE_ISSUE_LOCK_KEY
    ))
    .execute(&mut holder)
    .await
    .unwrap();
    holder
}

/// A challenge request that gives up after a second: `None` if it waited
/// that long, which only the store's issue lock makes it do.
async fn quick_challenge(base: &str, from: &str, seed: u8) -> Option<StatusCode> {
    let request = reqwest::Client::new()
        .post(format!("{base}/stellar/auth/challenge"))
        .header("x-forwarded-for", from)
        .json(&json!({"network": NETWORK, "signer_id": key(seed).signer_id}))
        .timeout(std::time::Duration::from_secs(1))
        .send()
        .await;
    match request {
        Ok(response) => Some(response.status()),
        Err(error) if error.is_timeout() => None,
        Err(error) => panic!("{error}"),
    }
}

/// Rate limiting is off here (the harness default): the cooldown stands in
/// for the store's per-client cap, which applies either way.
#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_client_at_its_challenge_cap_cools_down_without_asking_the_store() {
    let base = start_with(StartOptions {
        max_open_challenges: Some((2, 100_000)),
        ..StartOptions::default()
    })
    .await;
    let (from, k) = ("192.0.2.30", key(0x49));
    let body = json!({"network": NETWORK, "signer_id": k.signer_id});
    let mut open = Vec::new();
    for _ in 0..2 {
        let reply = send(
            &base,
            "/stellar/auth/challenge",
            Some(body.clone()),
            from,
            None,
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        open.push(reply.body);
    }
    let refused = send(
        &base,
        "/stellar/auth/challenge",
        Some(body.clone()),
        from,
        None,
    )
    .await;
    let refused_at = std::time::Instant::now();
    assert_limited(&refused);
    let store_retry = refused.body["meta"]["retry_after_secs"].as_u64().unwrap();
    assert!(
        store_retry > 5,
        "the earliest challenge expires in about 300 s: {store_retry}"
    );

    // With the issue lock held elsewhere, a request that reached the store
    // would wait, so this answer never did.
    let holder = hold_issue_lock().await;
    let during = send(
        &base,
        "/stellar/auth/challenge",
        Some(body.clone()),
        from,
        None,
    )
    .await;
    let other_client = quick_challenge(&base, "192.0.2.31", 0x49).await;
    drop(holder);
    assert_limited(&during);
    let retry = during.body["meta"]["retry_after_secs"].as_u64().unwrap();
    assert!(
        retry > 5 && retry <= store_retry,
        "the store's retry time, counting down: {retry} after {store_retry}"
    );
    assert_ne!(
        other_client,
        Some(StatusCode::TOO_MANY_REQUESTS),
        "another client is not cooled down"
    );
    // The cooldown is checked after the request is validated, so a malformed
    // one still learns what is wrong with it.
    let malformed = send(
        &base,
        "/stellar/auth/challenge",
        Some(json!({"network": NETWORK, "signer_id": "not-a-signer"})),
        from,
        None,
    )
    .await;
    assert_eq!(
        malformed.status,
        StatusCode::BAD_REQUEST,
        "{}",
        malformed.body
    );

    // Logging in frees a slot; once the cooldown ends the store is asked again.
    let login = send(
        &base,
        "/stellar/auth/verify",
        Some(verify_body(&k, &open[0], &message(&open[0]))),
        from,
        None,
    )
    .await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.body);
    tokio::time::sleep(std::time::Duration::from_secs(5).saturating_sub(refused_at.elapsed()))
        .await;
    let served = send(&base, "/stellar/auth/challenge", Some(body), from, None).await;
    assert_eq!(served.status, StatusCode::OK, "{}", served.body);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_refusal_at_the_total_challenge_cap_starts_no_cooldown() {
    // Another server on the same database makes sure one challenge is open,
    // so a total cap of one refuses every client of this one.
    let other = start(RateLimitConfig::disabled()).await;
    let reply = send(
        &other,
        "/stellar/auth/challenge",
        Some(json!({"network": NETWORK, "signer_id": key(0x4a).signer_id})),
        "192.0.2.40",
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let base = start_with(StartOptions {
        max_open_challenges: Some((1, 1)),
        ..StartOptions::default()
    })
    .await;
    let body = json!({"network": NETWORK, "signer_id": key(0x4b).signer_id});
    assert_limited(
        &send(
            &base,
            "/stellar/auth/challenge",
            Some(body),
            "192.0.2.41",
            None,
        )
        .await,
    );

    // The next request goes to the store again: it waits on the issue lock.
    let holder = hold_issue_lock().await;
    let next = quick_challenge(&base, "192.0.2.41", 0x4b).await;
    drop(holder);
    assert_ne!(
        next,
        Some(StatusCode::TOO_MANY_REQUESTS),
        "no cooldown answered it"
    );
}
