//! Its own binary, so no other test creates proposals on the fixture account
//! while it counts them.
// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use common::evm::*;
use common::{StartOptions, start, start_with};
use reqwest::StatusCode;

fn ids(reply: &common::Reply) -> Vec<String> {
    reply.body["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["proposal_id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn an_executed_proposal_no_list_saw_does_not_hold_the_cap() {
    let a = wallet(0x44);
    // Count what the shared account holds now (a list also removes executed
    // and expired rows), then allow exactly one more.
    let probe = start().await;
    let token = session(&probe, &a).await;
    assert_eq!(register(&probe, &a, &token).await.status, StatusCode::OK);
    let path = format!("/evm/proposals?account_id={}", account_id());
    let held = common::list_all(&path, |p| {
        let (base, token) = (probe.clone(), token.clone());
        async move { get(&base, &p, &token).await }
    })
    .await;
    let cap = ids(&held).len() as i64 + 1;

    let base = start_with(StartOptions {
        max_active_per_account: Some(cap),
        ..StartOptions::default()
    })
    .await;
    let token = session(&base, &a).await;
    let first_nonce = fresh_nonce(900);
    let first = create(&base, &a, &token, &fresh_hash(900), first_nonce).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);

    let second_hash = fresh_hash(901);
    let refused = create(&base, &a, &token, &second_hash, fresh_nonce(901)).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "pending_proposals_limit");

    // Executed on chain: the entry point's nonce moves past it. No list runs.
    let window = finality_window().await;
    set_entrypoint_nonce(key_of(first_nonce), first_nonce + 1).await;
    mine(3).await;
    drop(window);

    let second = create(&base, &a, &token, &fresh_hash(902), fresh_nonce(902)).await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
}
