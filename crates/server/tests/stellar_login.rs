// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use common::stellar::account_id;
use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn status_lists_the_configured_network() {
    let base = start().await;
    let status: Value = reqwest::get(format!("{base}/status"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["status"], "ok");
    for field in ["version", "git_commit", "started_at"] {
        assert!(
            status[field]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "status keeps {field}: {status}"
        );
    }
    assert!(status["uptime_seconds"].is_u64(), "{status}");
    let stellar = &status["domains"]["stellar"];
    assert_eq!(stellar["deployment_id"], DEPLOYMENT);
    assert_eq!(stellar["session_ttl_seconds"], 28800);
    let network = &stellar["networks"][0];
    assert_eq!(network["name"], NETWORK);
    assert_eq!(
        network["network_passphrase"],
        env("STELLAR_LOCAL_PASSPHRASE")
    );
    assert_eq!(
        network["network_id"],
        hex::encode(coordinator_stellar::ids::network_id(&env(
            "STELLAR_LOCAL_PASSPHRASE"
        )))
    );
    assert_eq!(
        network["verifier_wasm_hashes"],
        json!({"ed25519": [ED25519_VERIFIER_WASM], "webauthn": [WEBAUTHN_VERIFIER_WASM]})
    );
    assert_eq!(
        network["account_wasm_hashes"],
        json!([common::stellar::ACCOUNT_WASM])
    );
    assert!(
        !status.to_string().contains("localhost:8000"),
        "status must not expose RPC URLs"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn login_creates_a_session_and_the_challenge_is_single_use() {
    let base = start().await;
    let a = key(0x44);
    let challenge = challenge(&base, &a).await;
    let body = verify_body(&a, &challenge, &message(&challenge));

    let first = post(&base, "/stellar/auth/verify", body.clone(), None).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_eq!(first.body["signer_kind"], "ed25519");
    assert_eq!(signer_ids(&first.body), vec![a.signer_id.clone()]);
    let cookie = first.set_cookie.expect("a new session sets a cookie");
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));

    let replay = post(&base, "/stellar/auth/verify", body, None).await;
    assert_eq!(replay.status, StatusCode::UNAUTHORIZED);
    assert_eq!(replay.body["code"], "authentication_failed");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn proofs_for_another_deployment_or_with_bad_encoding_fail() {
    let base = start().await;
    let a = key(0x44);

    let challenge = challenge(&base, &a).await;
    let mut other = challenge.clone();
    other["deployment_id"] = json!("other.example.org");
    let reply = post(
        &base,
        "/stellar/auth/verify",
        verify_body(&a, &challenge, &message(&other)),
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(reply.body["code"], "authentication_failed");

    let mut body = verify_body(&a, &challenge, &message(&challenge));
    body["proof"]["value"] = json!("not base64");
    let reply = post(&base, "/stellar/auth/verify", body, None).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["code"], "invalid_input");

    let reply = post(
        &base,
        "/stellar/auth/challenge",
        json!({"network": "stellar-nowhere", "signer_id": a.signer_id}),
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["code"], "unsupported_stellar_network");
    assert_eq!(reply.body["meta"]["network"], "stellar-nowhere");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_second_signer_joins_and_the_old_token_stops_working() {
    let base = start().await;
    let (a, b) = (key(0x44), key(0x45));
    let first = login(&base, &a, None).await;
    let t0 = token_of(&first.set_cookie.unwrap());

    let joined = login(&base, &b, Some(&t0)).await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
    assert_eq!(
        signer_ids(&joined.body),
        vec![a.signer_id.clone(), b.signer_id.clone()]
    );
    assert_eq!(
        joined.body["expires_at"], first.body["expires_at"],
        "joining keeps the expiry"
    );
    let t1 = token_of(&joined.set_cookie.expect("a join rotates the token"));
    assert_ne!(t0, t1);

    let again = login(&base, &a, Some(&t1)).await;
    assert_eq!(again.status, StatusCode::OK);
    assert!(
        again.set_cookie.is_none(),
        "re-verifying a held signer keeps the token"
    );

    let removed = post(
        &base,
        "/stellar/auth/logout",
        json!({"network": NETWORK, "signer_id": b.signer_id}),
        Some(&t1),
    )
    .await;
    assert_eq!(removed.status, StatusCode::OK);
    assert!(removed.set_cookie.is_none());

    let revoked = post(
        &base,
        "/stellar/auth/logout",
        json!({"network": NETWORK}),
        Some(&t1),
    )
    .await;
    assert_eq!(revoked.status, StatusCode::OK);
    assert!(revoked.set_cookie.unwrap().contains("Max-Age=0"));
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_browser_left_with_a_stale_cookie_recovers_by_logging_out() {
    let base = start().await;
    let (a, b) = (key(0x44), key(0x45));
    let t0 = token_of(&login(&base, &a, None).await.set_cookie.unwrap());
    let t1 = token_of(&login(&base, &b, Some(&t0)).await.set_cookie.unwrap());

    let refused = login(&base, &a, Some(&t0)).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(refused.body["code"], "session_changed");
    assert!(refused.set_cookie.is_none());

    for body in [
        json!({"network": NETWORK, "signer_id": a.signer_id}),
        json!({"network": NETWORK}),
    ] {
        let stale = post(&base, "/stellar/auth/logout", body, Some(&t0)).await;
        assert_eq!(stale.status, StatusCode::OK, "{}", stale.body);
        assert!(
            stale.set_cookie.unwrap().contains("Max-Age=0"),
            "a logout with a stale cookie clears it"
        );
    }

    let current = get(
        &base,
        &format!("/stellar/proposals?account_id={}", account_id()),
        &t1,
    )
    .await;
    assert_ne!(
        current.status,
        StatusCode::UNAUTHORIZED,
        "a stale logout leaves the current session alone"
    );

    let fresh = login(&base, &a, None).await;
    assert_eq!(fresh.status, StatusCode::OK, "{}", fresh.body);
    assert!(fresh.set_cookie.is_some());

    let again = post(
        &base,
        "/stellar/auth/logout",
        json!({"network": NETWORK}),
        None,
    )
    .await;
    assert_eq!(again.status, StatusCode::OK);
    assert!(again.set_cookie.unwrap().contains("Max-Age=0"));
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn concurrent_joins_never_replace_the_winning_cookie() {
    let base = start().await;
    let (a, b, c) = (key(0x44), key(0x45), key(0x46));
    for round in 0..10 {
        let t0 = token_of(&login(&base, &a, None).await.set_cookie.unwrap());
        let (cb, cc) = (challenge(&base, &b).await, challenge(&base, &c).await);
        let (rb, rc) = tokio::join!(
            post(
                &base,
                "/stellar/auth/verify",
                verify_body(&b, &cb, &message(&cb)),
                Some(&t0)
            ),
            post(
                &base,
                "/stellar/auth/verify",
                verify_body(&c, &cc, &message(&cc)),
                Some(&t0)
            ),
        );
        let (winner, loser, loser_key, loser_challenge) = match (rb.status, rc.status) {
            (StatusCode::OK, StatusCode::CONFLICT) => (rb, rc, &c, &cc),
            (StatusCode::CONFLICT, StatusCode::OK) => (rc, rb, &b, &cb),
            other => panic!("round {round}: expected one winner and one conflict, got {other:?}"),
        };
        assert_eq!(loser.body["code"], "session_changed");
        assert!(
            loser.set_cookie.is_none(),
            "round {round}: the loser must not set a cookie"
        );
        assert_eq!(signer_ids(&winner.body).len(), 2);
        let t1 = token_of(&winner.set_cookie.unwrap());

        let retry = post(
            &base,
            "/stellar/auth/verify",
            verify_body(loser_key, loser_challenge, &message(loser_challenge)),
            Some(&t1),
        )
        .await;
        assert_eq!(
            retry.status,
            StatusCode::OK,
            "round {round}: {}",
            retry.body
        );
        assert_eq!(
            signer_ids(&retry.body).len(),
            3,
            "the conflict left the challenge usable"
        );
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_malformed_signer_is_reported_before_an_unserved_network() {
    // AUTHZ-8: request syntax (step 1) before the network check (step 2).
    let base = start().await;
    let a = key(0x44);
    let address = common::stellar::account_address();
    let elsewhere = format!("stellar:stellar-nowhere:{address}");
    let proposal = "00".repeat(32);
    let signature = common::stellar::ed25519(&a, &[0; 32]);
    for (signer, code) in [
        ("not-a-signer", "invalid_input"),
        (a.signer_id.as_str(), "unsupported_stellar_network"),
    ] {
        let requests = [
            (
                "/stellar/accounts".to_owned(),
                json!({"network": "stellar-nowhere", "account_address": address, "signer_id": signer}),
            ),
            (
                format!("/stellar/proposals/{proposal}/approve"),
                json!({"account_id": elsewhere, "signer_id": signer, "signature": signature}),
            ),
            (
                format!("/stellar/proposals/{proposal}/cancel"),
                json!({"account_id": elsewhere, "signer_id": signer}),
            ),
        ];
        for (path, body) in requests {
            let reply = post(&base, &path, body, None).await;
            assert_eq!(
                reply.status,
                StatusCode::BAD_REQUEST,
                "{path}: {}",
                reply.body
            );
            assert_eq!(reply.body["code"], code, "{path}");
        }
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn logging_out_a_signer_the_session_does_not_hold_changes_nothing() {
    // SESS-11: any well-formed signer id, including a form that cannot log in.
    let base = start().await;
    let a = key(0x44);
    let first = login(&base, &a, None).await;
    let token = token_of(&first.set_cookie.unwrap());
    let contract = format!("delegated:{}", common::stellar::account_address());
    let reply = post(
        &base,
        "/stellar/auth/logout",
        json!({"network": NETWORK, "signer_id": contract}),
        Some(&token),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body, json!({"success": true}));
    assert!(reply.set_cookie.is_none(), "the session was not revoked");
    let current = get(
        &base,
        &format!("/stellar/proposals?account_id={}", account_id()),
        &token,
    )
    .await;
    assert_ne!(current.status, StatusCode::UNAUTHORIZED, "{}", current.body);

    let malformed = post(
        &base,
        "/stellar/auth/logout",
        json!({"network": NETWORK, "signer_id": "delegated:nope"}),
        Some(&token),
    )
    .await;
    assert_eq!(
        malformed.status,
        StatusCode::BAD_REQUEST,
        "{}",
        malformed.body
    );
    assert_eq!(malformed.body["code"], "invalid_input");
}
