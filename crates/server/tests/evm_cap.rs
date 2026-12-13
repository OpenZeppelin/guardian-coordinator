//! Its own binary, so no other test creates proposals on the fixture account
//! while it counts them; the tests here take `COUNTING` for the same reason.
// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use common::evm::*;
use common::{StartOptions, start, start_with};
use reqwest::StatusCode;

static COUNTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The fixture account's active proposals, by proposer. A list also removes
/// executed and expired rows, so this is what a create counts.
async fn held(wallet: &Wallet) -> Vec<String> {
    let probe = start().await;
    let token = session(&probe, wallet).await;
    assert_eq!(
        register(&probe, wallet, &token).await.status,
        StatusCode::OK
    );
    let path = format!("/evm/proposals?account_id={}", account_id());
    let held = common::list_all(&path, |p| {
        let (base, token) = (probe.clone(), token.clone());
        async move { get(&base, &p, &token).await }
    })
    .await;
    assert_eq!(held.status, StatusCode::OK, "{}", held.body);
    held.body["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["proposer"].as_str().unwrap().to_owned())
        .collect()
}

fn of(held: &[String], wallet: &Wallet) -> i64 {
    held.iter().filter(|p| **p == wallet.address).count() as i64
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn an_executed_proposal_no_list_saw_does_not_hold_the_cap() {
    let _counting = COUNTING.lock().await;
    let a = wallet(0x44);
    // Allow `a` exactly one more proposal: either the account cap or a's
    // share (half the cap) is then reached, whichever comes first.
    let held = held(&a).await;
    let cap = (held.len() as i64 + 1).max(2 * (of(&held, &a) + 1));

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

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn an_executed_proposal_no_list_saw_does_not_hold_the_account_cap() {
    let _counting = COUNTING.lock().await;
    let (a, b, d) = (wallet(0x44), wallet(0x45), wallet(0x47));
    let held = held(&a).await;
    // A share that leaves `a` room for two more, so its second create is
    // refused by the account cap, which b and d fill, and not by its share.
    let share = (of(&held, &a) + 2).max((held.len() as i64 + 2) / 2);
    let base = start_with(StartOptions {
        max_active_per_account: Some(2 * share),
        ..StartOptions::default()
    })
    .await;
    let token_a = session(&base, &a).await;
    let first_nonce = fresh_nonce(920);
    let first = create(&base, &a, &token_a, &fresh_hash(920), first_nonce).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);

    let mut free = 2 * share - held.len() as i64 - 1;
    let mut round = 930;
    for filler in [&b, &d] {
        let token = session(&base, filler).await;
        let room = (share - of(&held, filler)).clamp(0, free);
        for _ in 0..room {
            round += 1;
            let created = create(
                &base,
                filler,
                &token,
                &fresh_hash(round),
                fresh_nonce(round),
            )
            .await;
            assert_eq!(created.status, StatusCode::OK, "{}", created.body);
        }
        free -= room;
    }
    assert_eq!(free, 0, "b and d filled the account");

    let refused = create(&base, &a, &token_a, &fresh_hash(921), fresh_nonce(921)).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "pending_proposals_limit");

    // Executed on chain: the entry point's nonce moves past it. No list runs.
    let window = finality_window().await;
    set_entrypoint_nonce(key_of(first_nonce), first_nonce + 1).await;
    mine(3).await;
    drop(window);

    let second = create(&base, &a, &token_a, &fresh_hash(922), fresh_nonce(922)).await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn a_signer_at_its_share_leaves_room_for_the_others() {
    let _counting = COUNTING.lock().await;
    let (a, b) = (wallet(0x44), wallet(0x45));
    let held = held(&a).await;
    let (mine, theirs) = (of(&held, &a), of(&held, &b));
    let others = held.len() as i64 - mine - theirs;
    // A share that `a` can still add to and that leaves the account room for
    // one more of b's after a has filled its share.
    let share = (mine + 1).max(theirs + others + 1);
    let base = start_with(StartOptions {
        max_active_per_account: Some(2 * share),
        ..StartOptions::default()
    })
    .await;
    let token_a = session(&base, &a).await;
    for round in 0..(share - mine) as u64 {
        let created = create(
            &base,
            &a,
            &token_a,
            &fresh_hash(910 + round),
            fresh_nonce(910 + round),
        )
        .await;
        assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    }
    let refused = create(&base, &a, &token_a, &fresh_hash(909), fresh_nonce(909)).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "pending_proposals_limit");

    let token_b = session(&base, &b).await;
    let other = create(&base, &b, &token_b, &fresh_hash(908), fresh_nonce(908)).await;
    assert_eq!(other.status, StatusCode::OK, "{}", other.body);
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn a_refused_create_keeps_removing_until_its_own_slot_is_free() {
    let _counting = COUNTING.lock().await;
    let (a, b) = (wallet(0x44), wallet(0x45));
    let before = held(&a).await;
    let own = of(&before, &a);
    let others = before.len() as i64 - own;
    // A share `a` can still add two to, of a cap that b's one more never
    // fills: a's refusals below are by its share alone.
    let share = (own + 2).max(others + 2);
    // One stored proposal per page, so the cleanup reads many pages: b's
    // executed proposal is on an earlier page than a's.
    let base = start_with(StartOptions {
        max_active_per_account: Some(2 * share),
        observation_page: Some(1),
        ..StartOptions::default()
    })
    .await;
    let token_b = session(&base, &b).await;
    let b_nonce = fresh_nonce(940);
    let theirs = create(&base, &b, &token_b, &fresh_hash(940), b_nonce).await;
    assert_eq!(theirs.status, StatusCode::OK, "{}", theirs.body);
    let token_a = session(&base, &a).await;
    let a_nonce = fresh_nonce(941);
    let first = create(&base, &a, &token_a, &fresh_hash(941), a_nonce).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    for round in 0..(share - own - 1) as u64 {
        let created = create(
            &base,
            &a,
            &token_a,
            &fresh_hash(950 + round),
            fresh_nonce(950 + round),
        )
        .await;
        assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    }
    // a is at its share. Asked of another server: on `base` this refusal
    // would read every page and pause the account's next cleanup there.
    let probe = start_with(StartOptions {
        max_active_per_account: Some(2 * share),
        ..StartOptions::default()
    })
    .await;
    let probe_token = session(&probe, &a).await;
    let refused = create(&probe, &a, &probe_token, &fresh_hash(943), fresh_nonce(943)).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "pending_proposals_limit");

    // Executed on chain, b's first and then a's. No list runs.
    let window = finality_window().await;
    set_entrypoint_nonce(key_of(b_nonce), b_nonce + 1).await;
    set_entrypoint_nonce(key_of(a_nonce), a_nonce + 1).await;
    mine(3).await;
    drop(window);

    // Removing b's executed proposal frees only b's slot; the cleanup goes on
    // to a's and the create is stored.
    let next = create(&base, &a, &token_a, &fresh_hash(942), fresh_nonce(942)).await;
    assert_eq!(next.status, StatusCode::OK, "{}", next.body);
    let after = held(&a).await;
    assert_eq!(of(&after, &a), share, "a holds its share again");
    assert_eq!(
        of(&after, &b),
        of(&before, &b),
        "b's executed proposal is gone"
    );
}
