// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use common::stellar::*;
use common::*;
use reqwest::StatusCode;
use serde_json::json;

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn registration_reads_rules_from_chain() {
    let base = start().await;
    let (a, outsider) = (key(0x44), key(0x46));
    let cookie = session(&base, &a).await;

    let first = register(&base, &a, &cookie).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_eq!(first.body["account_id"], account_id());
    assert_eq!(first.body["account_wasm_hash"], ACCOUNT_WASM);
    assert_eq!(first.body["signer_rule_ids"], json!([0]));
    assert_eq!(first.body["rule_set"], "complete");
    let again = register(&base, &a, &cookie).await;
    assert_eq!(
        again.body["created_at"], first.body["created_at"],
        "registration is idempotent"
    );

    let outsider_cookie = session(&base, &outsider).await;
    let refused = register(&base, &outsider, &outsider_cookie).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["code"], "signer_not_authorized");

    let not_held = register(&base, &key(0x45), &cookie).await;
    assert_eq!(
        not_held.status,
        StatusCode::UNAUTHORIZED,
        "the acting signer must be in the session"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn proposal_round_trip_with_bundle() {
    let base = start().await;
    let (a, b, outsider) = (key(0x44), key(0x45), key(0x46));
    let ca = registered(&base, &a).await;
    let cb = session(&base, &b).await;
    let expiration = latest_ledger().await + 2_000;

    let created = create(&base, &a, &ca, expiration, random_digest()).await;
    assert_eq!(
        created.reply.status,
        StatusCode::OK,
        "{}",
        created.reply.body
    );
    let proposal = &created.reply.body;
    let id = proposal["proposal_id"].as_str().unwrap().to_owned();
    assert_eq!(proposal["proposer"], a.signer_id);
    assert_eq!(signers_of(proposal), vec![a.signer_id.clone()]);
    assert_eq!(
        proposal["rule_snapshot"]["signers"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(proposal["rule_snapshot"]["signers"][0]["kind"], "ed25519");
    assert_eq!(
        proposal["auth_entry_xdr"], created.body["auth_entry_xdr"],
        "entry stored as sent"
    );

    let duplicate = post(&base, "/stellar/proposals", created.body.clone(), Some(&ca)).await;
    assert_eq!(duplicate.status, StatusCode::OK);
    assert_eq!(
        signers_of(&duplicate.body).len(),
        1,
        "a repeated create stores nothing new"
    );

    let approved = approve(&base, &b, &cb, &id, &created.digest).await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    assert_eq!(
        signers_of(&approved.body),
        vec![a.signer_id.clone(), b.signer_id.clone()]
    );
    let twice = approve(&base, &b, &cb, &id, &created.digest).await;
    assert_eq!(twice.status, StatusCode::CONFLICT);
    assert_eq!(twice.body["code"], "proposal_already_signed");
    let wrong = approve(&base, &b, &cb, &id, &random_digest()).await;
    assert_eq!(
        wrong.body["code"], "proposal_already_signed",
        "membership and duplicate checks come first"
    );

    let bundle = get(
        &base,
        &format!(
            "/stellar/proposals/{id}/executable?account_id={}",
            account_id()
        ),
        &cb,
    )
    .await;
    assert_eq!(bundle.status, StatusCode::OK, "{}", bundle.body);
    assert_eq!(
        bundle.body["network_passphrase"],
        env("STELLAR_LOCAL_PASSPHRASE")
    );
    let entries = bundle.body["signatures"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .all(|e| !e["signer_xdr"].as_str().unwrap().is_empty())
    );

    let listed = common::list_all(
        &format!("/stellar/proposals?account_id={}", account_id()),
        |path| {
            let (base, cb) = (base.clone(), cb.clone());
            async move { get(&base, &path, &cb).await }
        },
    )
    .await;
    assert!(
        listed.body["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["proposal_id"] == id)
    );

    let co = session(&base, &outsider).await;
    let hidden = get(
        &base,
        &format!("/stellar/proposals/{id}?account_id={}", account_id()),
        &co,
    )
    .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND, "{}", hidden.body);
    assert_eq!(hidden.body["code"], "proposal_not_found");
    let outsider_list = get(
        &base,
        &format!("/stellar/proposals?account_id={}", account_id()),
        &co,
    )
    .await;
    assert_eq!(
        outsider_list.status,
        StatusCode::OK,
        "list filters instead of failing"
    );
    assert!(
        !outsider_list.body["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["proposal_id"] == id)
    );

    let not_proposer = post(
        &base,
        &format!("/stellar/proposals/{id}/cancel"),
        json!({"account_id": account_id(), "signer_id": b.signer_id}),
        Some(&cb),
    )
    .await;
    assert_eq!(not_proposer.body["code"], "authorization_failed");
    let cancelled = post(
        &base,
        &format!("/stellar/proposals/{id}/cancel"),
        json!({"account_id": account_id(), "signer_id": a.signer_id}),
        Some(&ca),
    )
    .await;
    assert_eq!(cancelled.status, StatusCode::OK);
    let gone = get(
        &base,
        &format!("/stellar/proposals/{id}?account_id={}", account_id()),
        &ca,
    )
    .await;
    assert_eq!(gone.body["code"], "proposal_not_found");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn concurrent_approvals_keep_every_signature_and_survive_restart() {
    let base = start().await;
    let (a, b, d, e) = (key(0x44), key(0x45), key(0x47), key(0x48));
    let ca = registered(&base, &a).await;
    let (cb, cd, ce) = (
        session(&base, &b).await,
        session(&base, &d).await,
        session(&base, &e).await,
    );
    let expiration = latest_ledger().await + 2_000;

    for round in 0..5 {
        let created = create(&base, &a, &ca, expiration, random_digest()).await;
        assert_eq!(
            created.reply.status,
            StatusCode::OK,
            "{}",
            created.reply.body
        );
        let id = created.reply.body["proposal_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (rb, rd, re, rb2) = tokio::join!(
            approve(&base, &b, &cb, &id, &created.digest),
            approve(&base, &d, &cd, &id, &created.digest),
            approve(&base, &e, &ce, &id, &created.digest),
            approve(&base, &b, &cb, &id, &created.digest),
        );
        assert_eq!(
            (rd.status, re.status),
            (StatusCode::OK, StatusCode::OK),
            "round {round}"
        );
        let mut same_signer = [rb.status, rb2.status];
        same_signer.sort();
        assert_eq!(
            same_signer,
            [StatusCode::OK, StatusCode::CONFLICT],
            "round {round}: one of two duplicate approvals wins: {} / {}",
            rb.body,
            rb2.body
        );

        let restarted = start().await;
        let after = get(
            &restarted,
            &format!("/stellar/proposals/{id}?account_id={}", account_id()),
            &ca,
        )
        .await;
        assert_eq!(after.status, StatusCode::OK, "{}", after.body);
        let mut signers = signers_of(&after.body);
        assert_eq!(signers[0], a.signer_id, "proposer first");
        signers.sort();
        let mut expected = vec![
            a.signer_id.clone(),
            b.signer_id.clone(),
            d.signer_id.clone(),
            e.signer_id.clone(),
        ];
        expected.sort();
        assert_eq!(signers, expected, "round {round}: no approval lost");
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn create_checks_expiry_rule_and_lifecycle() {
    let base = start().await;
    let a = key(0x44);
    let ca = registered(&base, &a).await;
    let latest = latest_ledger().await;

    let expired = create(&base, &a, &ca, latest, random_digest()).await;
    assert_eq!(
        expired.reply.body["code"], "stellar_entry_expired",
        "{}",
        expired.reply.body
    );
    let too_far = create(&base, &a, &ca, latest + 200_000, random_digest()).await;
    assert_eq!(too_far.reply.body["code"], "stellar_expiration_too_far");

    let mut missing_rule = create(&base, &a, &ca, latest + 100, random_digest())
        .await
        .body;
    missing_rule["context_rule_id"] = json!(9);
    let digest: [u8; 32] = hex::decode(missing_rule["auth_digest"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    missing_rule["signature"] = ed25519(&a, &digest);
    let reply = post(&base, "/stellar/proposals", missing_rule, Some(&ca)).await;
    assert_eq!(reply.body["code"], "stellar_rule_not_found");
    assert_eq!(reply.body["meta"]["context_rule_id"], 9);

    let short = create(&base, &a, &ca, latest_ledger().await + 3, random_digest()).await;
    assert_eq!(short.reply.status, StatusCode::OK, "{}", short.reply.body);
    let id = short.reply.body["proposal_id"].as_str().unwrap().to_owned();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let reply = get(
            &base,
            &format!("/stellar/proposals/{id}?account_id={}", account_id()),
            &ca,
        )
        .await;
        if reply.body["code"] == "proposal_not_found" {
            break;
        }
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        assert!(
            std::time::Instant::now() < deadline,
            "proposal never expired"
        );
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    let listed = get(
        &base,
        &format!("/stellar/proposals?account_id={}", account_id()),
        &ca,
    )
    .await;
    assert!(
        !listed.body["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["proposal_id"] == id)
    );
}
