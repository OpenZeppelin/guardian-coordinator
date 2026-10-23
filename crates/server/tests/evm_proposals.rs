mod common;

use common::evm::*;
use common::{env, start};
use reqwest::StatusCode;
use serde_json::Value;

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_login_binds_the_deployment_and_registration_reads_the_validator() {
    let base = start().await;
    let (a, outsider) = (wallet(0x44), wallet(0x46));

    let wrong = login_with(&base, &a, "other.example.org").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.body["code"], "authentication_failed");

    let token = session(&base, &a).await;
    let registered = register(&base, &a, &token).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    assert_eq!(registered.body["account_id"], account_id());
    assert_eq!(registered.body["threshold"], 2);
    assert_eq!(registered.body["signers"].as_array().unwrap().len(), 4);

    let not_installed = register_with(&base, &a, &token, &env("EVM_LOCAL_OTHER_VALIDATOR")).await;
    assert_eq!(not_installed.status, StatusCode::BAD_REQUEST);
    assert_eq!(not_installed.body["code"], "evm_validator_not_installed");

    let outsider_token = session(&base, &outsider).await;
    let refused = register(&base, &outsider, &outsider_token).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    let status: Value = reqwest::get(format!("{base}/status"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["domains"]["evm"]["networks"][0]["chain_id"], 31337);
    assert_eq!(status["domains"]["evm"]["networks"][0]["name"], "31337");
    assert_eq!(
        status["domains"]["evm"]["deployment_id"],
        status["domains"]["stellar"]["deployment_id"]
    );
    assert!(
        status["domains"]["stellar"].is_object(),
        "both families in one deployment"
    );
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_concurrent_approvals_restart_bundle_and_consumption() {
    let base = start().await;
    let (a, b, d, e) = (wallet(0x44), wallet(0x45), wallet(0x47), wallet(0x48));
    let ta = session(&base, &a).await;
    assert_eq!(register(&base, &a, &ta).await.status, StatusCode::OK);
    let (tb, td, te) = (
        session(&base, &b).await,
        session(&base, &d).await,
        session(&base, &e).await,
    );

    let base_nonce = fresh_nonce(0);
    for round in 0..3u64 {
        let hash = fresh_hash(round);
        let nonce = base_nonce + u128::from(round);
        let created = create(&base, &a, &ta, &hash, nonce).await;
        assert_eq!(created.status, StatusCode::OK, "{}", created.body);
        let id = created.body["proposal_id"].as_str().unwrap().to_owned();

        let (rb, rd, re, rb2) = tokio::join!(
            approve(&base, &b, &tb, &id, &hash),
            approve(&base, &d, &td, &id, &hash),
            approve(&base, &e, &te, &id, &hash),
            approve(&base, &b, &tb, &id, &hash),
        );
        assert_eq!(
            (rd.status, re.status),
            (StatusCode::OK, StatusCode::OK),
            "round {round}"
        );
        let mut duplicate = [rb.status, rb2.status];
        duplicate.sort();
        assert_eq!(
            duplicate,
            [StatusCode::OK, StatusCode::CONFLICT],
            "round {round}"
        );

        let restarted = start().await;
        let after = get(
            &restarted,
            &format!("/evm/proposals/{id}?account_id={}", account_id()),
            &ta,
        )
        .await;
        assert_eq!(after.status, StatusCode::OK, "{}", after.body);
        assert_eq!(
            signers_of(&after.body).len(),
            4,
            "round {round}: no approval lost"
        );
        assert_eq!(signers_of(&after.body)[0], a.address);

        let bundle = get(
            &base,
            &format!("/evm/proposals/{id}/executable?account_id={}", account_id()),
            &tb,
        )
        .await;
        assert_eq!(bundle.status, StatusCode::OK);
        assert_eq!(bundle.body["signatures"].as_array().unwrap().len(), 4);
    }

    let hash = fresh_hash(99);
    let nonce = base_nonce + 50;
    let created = create(&base, &a, &ta, &hash, nonce).await;
    let id = created.body["proposal_id"].as_str().unwrap().to_owned();
    set_entrypoint_nonce(key_of(nonce), nonce + 1).await;
    let pending = get(
        &base,
        &format!("/evm/proposals/{id}?account_id={}", account_id()),
        &ta,
    )
    .await;
    assert_eq!(
        pending.status,
        StatusCode::OK,
        "not deleted before the consuming block is final: {}",
        pending.body
    );
    mine(3).await;
    let gone = get(
        &base,
        &format!("/evm/proposals/{id}?account_id={}", account_id()),
        &ta,
    )
    .await;
    assert_eq!(
        gone.body["code"], "proposal_not_found",
        "an executed proposal is deleted: {}",
        gone.body
    );
    let listed = get(
        &base,
        &format!("/evm/proposals?account_id={}", account_id()),
        &ta,
    )
    .await;
    assert!(
        !listed.body["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["proposal_id"] == id)
    );

    let wrong_family = get(
        &base,
        &format!(
            "/evm/proposals?account_id=stellar:stellar-local:{}",
            env("STELLAR_LOCAL_ACCOUNT")
        ),
        &ta,
    )
    .await;
    assert_eq!(wrong_family.body["code"], "unsupported_for_network");
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_wide_nonces_use_their_key_and_overflow_is_refused() {
    let base = start().await;
    let a = wallet(0x44);
    let token = session(&base, &a).await;
    assert_eq!(register(&base, &a, &token).await.status, StatusCode::OK);

    let nonce = fresh_nonce(7);
    let key = key_of(nonce);
    let hash = fresh_hash(500);
    let created = create(&base, &a, &token, &hash, nonce).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    assert_eq!(created.body["nonce"], nonce.to_string());
    let path = format!(
        "/evm/proposals/{}?account_id={}",
        created.body["proposal_id"].as_str().unwrap(),
        account_id()
    );

    set_entrypoint_nonce(key + 1, nonce + 1).await;
    mine(3).await;
    assert_eq!(
        get(&base, &path, &token).await.status,
        StatusCode::OK,
        "another key does not consume it"
    );

    set_entrypoint_nonce(key, nonce + 1).await;
    mine(3).await;
    assert_eq!(
        get(&base, &path, &token).await.body["code"],
        "proposal_not_found"
    );

    let too_big = "1".repeat(80);
    let refused = create(&base, &a, &token, &fresh_hash(501), too_big).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.body["code"], "invalid_input");
}
