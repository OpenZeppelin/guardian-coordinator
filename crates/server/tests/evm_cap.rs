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
    let first_nonce = own_key_nonce(900);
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
    let first_nonce = own_key_nonce(920);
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
    let b_nonce = own_key_nonce(940);
    let theirs = create(&base, &b, &token_b, &fresh_hash(940), b_nonce).await;
    assert_eq!(theirs.status, StatusCode::OK, "{}", theirs.body);
    let token_a = session(&base, &a).await;
    let a_nonce = own_key_nonce(941);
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

async fn rpc(method: &str, params: serde_json::Value) -> serde_json::Value {
    let reply: serde_json::Value = reqwest::Client::new()
        .post(common::env("EVM_LOCAL_RPC_URL"))
        .json(&serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(reply.get("error").is_none(), "{method} failed: {reply}");
    reply["result"].clone()
}

fn word(bytes: &[u8]) -> Vec<u8> {
    let mut word = vec![0u8; 32 - bytes.len()];
    word.extend(bytes);
    word
}

fn address_bytes(address: &str) -> [u8; 20] {
    hex::decode(&address[2..]).unwrap().try_into().unwrap()
}

/// A smart account of its own, a copy of the fixture account's code with the
/// fixture validator, whose signers are `signers` (threshold 2): no other
/// test creates proposals on it.
async fn own_account(signers: &[&Wallet]) -> String {
    let fixture = common::env("EVM_LOCAL_ACCOUNT");
    let validator = common::env("EVM_LOCAL_VALIDATOR");
    // A counter as well as the clock: tests that start together must not
    // share an account.
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let address = format!("0x{}", hex::encode(&fresh_hash(990 + call)[12..]));
    let code = rpc("eth_getCode", serde_json::json!([fixture, "latest"])).await;
    rpc("anvil_setCode", serde_json::json!([address, code])).await;
    // The mock account's only storage slot is its validator.
    let slot = format!("0x{}", hex::encode(word(&address_bytes(&validator))));
    rpc(
        "anvil_setStorageAt",
        serde_json::json!([address, "0x0", slot]),
    )
    .await;
    let mut data =
        coordinator_evm::crypto::keccak(b"configure(address,address[],uint64)")[..4].to_vec();
    data.extend(word(&address_bytes(&address)));
    data.extend(word(&[0x60]));
    data.extend(word(&[2]));
    data.extend(word(&[signers.len() as u8]));
    for signer in signers {
        data.extend(word(&address_bytes(&signer.address)));
    }
    // One test at a time: the transaction comes from the sender every test
    // shares, and the blocks move the finalized block.
    let window = finality_window().await;
    rpc(
        "eth_sendTransaction",
        serde_json::json!([{
            "from": ANVIL_SENDER,
            "to": validator,
            "data": format!("0x{}", hex::encode(data)),
        }]),
    )
    .await;
    mine(3).await;
    drop(window);
    address
}

/// Sets the entry point's next nonce of `address` in `key`, as executing
/// its operations would. Hold `finality_window()` around it.
async fn set_nonce_of(address: &str, key: u64, nonce: u128) {
    let mut call =
        coordinator_evm::crypto::keccak(b"setNonce(address,uint192,uint256)")[..4].to_vec();
    call.extend(word(&address_bytes(address)));
    call.extend(word(&key.to_be_bytes()));
    call.extend(word(&nonce.to_be_bytes()));
    rpc(
        "eth_sendTransaction",
        serde_json::json!([{
            "from": ANVIL_SENDER,
            "to": common::env("EVM_LOCAL_ENTRYPOINT"),
            "data": format!("0x{}", hex::encode(call)),
        }]),
    )
    .await;
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn an_account_holds_at_most_eight_nonce_keys_and_a_proposer_opens_four() {
    let (a, b, d) = (wallet(0x44), wallet(0x45), wallet(0x47));
    let address = own_account(&[&a, &b, &d]).await;
    let account_id = format!("evm:{CHAIN}:{address}");
    // No account cap is configured: the key limits apply all the same.
    let base = start().await;
    let tokens = [
        session(&base, &a).await,
        session(&base, &b).await,
        session(&base, &d).await,
    ];
    let registered = post(
        &base,
        "/evm/accounts",
        serde_json::json!({
            "network": CHAIN,
            "account_address": address,
            "multisig_validator_address": common::env("EVM_LOCAL_VALIDATOR"),
            "signer_id": a.address,
        }),
        Some(&tokens[0]),
    )
    .await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);

    let signers = [&a, &b, &d];
    let first_key = key_of(own_key_nonce(0));
    let nonce =
        |lane: u64, sequence: u64| (u128::from(first_key + lane) << 64) + u128::from(sequence);
    let mut round = 0;
    let mut create = |who: usize, lane: u64, sequence: u64, ttl_seconds: u64| {
        round += 1;
        let hash = fresh_hash(1000 + round);
        let signer = signers[who];
        let body = serde_json::json!({
            "account_id": account_id,
            "signer_id": signer.address,
            "user_op_hash": format!("0x{}", hex::encode(hash)),
            "nonce": nonce(lane, sequence).to_string(),
            "ttl_seconds": ttl_seconds,
            "payload": "{\"user_operation\":\"opaque\"}",
            "signature": {"kind": "ecdsa", "value": sign(signer, &hash)},
        });
        let (base, token) = (base.clone(), tokens[who].clone());
        async move { post(&base, "/evm/proposals", body, Some(&token)).await }
    };
    let refused = |reply: &common::Reply, what: &str| {
        assert_eq!(reply.status, StatusCode::CONFLICT, "{what}: {}", reply.body);
        assert_eq!(reply.body["code"], "pending_proposals_limit", "{what}");
    };
    let (by_a, by_b, by_d) = (0, 1, 2);

    // a opens lanes 0 to 3, its share.
    let mut ids = Vec::new();
    for lane in 0..4 {
        let created = create(by_a, lane, 0, 3_600).await;
        assert_eq!(
            created.status,
            StatusCode::OK,
            "lane {lane}: {}",
            created.body
        );
        ids.push(created.body["proposal_id"].as_str().unwrap().to_owned());
    }
    refused(
        &create(by_a, 4, 0, 3_600).await,
        "a fifth key for one proposer",
    );
    // b opens lanes 4 to 7: the account holds 8 keys.
    for lane in 4..8 {
        let created = create(by_b, lane, 0, 3_600).await;
        assert_eq!(
            created.status,
            StatusCode::OK,
            "lane {lane}: {}",
            created.body
        );
    }
    refused(&create(by_d, 8, 0, 3_600).await, "a ninth key");
    // a, at its share, cannot join a key b opened, but can add to its own;
    // d, under its share, can join b's.
    refused(
        &create(by_a, 5, 1, 3_600).await,
        "a fifth key for one proposer, held by another",
    );
    let own_lane = create(by_a, 3, 1, 3_600).await;
    assert_eq!(
        own_lane.status,
        StatusCode::OK,
        "another operation in a key of its own: {}",
        own_lane.body
    );
    let joined = create(by_d, 5, 1, 3_600).await;
    assert_eq!(
        joined.status,
        StatusCode::OK,
        "another proposer joins a held key: {}",
        joined.body
    );

    // Lane 0 expires. Its short-lived proposal is made only now, so no step
    // above depends on how fast it ran: a cancels lane 0 and d reopens it
    // for 5 seconds, and the account holds 8 keys again.
    let cancelled = post(
        &base,
        &format!("/evm/proposals/{}/cancel", ids[0]),
        serde_json::json!({"account_id": account_id, "signer_id": a.address}),
        Some(&tokens[0]),
    )
    .await;
    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
    let short_lived = create(by_d, 0, 1, 5).await;
    assert_eq!(short_lived.status, StatusCode::OK, "{}", short_lived.body);
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    let after_expiry = create(by_d, 8, 0, 3_600).await;
    assert_eq!(after_expiry.status, StatusCode::OK, "{}", after_expiry.body);
    refused(
        &create(by_d, 9, 0, 3_600).await,
        "a ninth key after the expiry",
    );

    // A cancel frees lane 1.
    let cancelled = post(
        &base,
        &format!("/evm/proposals/{}/cancel", ids[1]),
        serde_json::json!({"account_id": account_id, "signer_id": a.address}),
        Some(&tokens[0]),
    )
    .await;
    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
    let after_cancel = create(by_d, 9, 0, 3_600).await;
    assert_eq!(after_cancel.status, StatusCode::OK, "{}", after_cancel.body);
    refused(
        &create(by_d, 10, 0, 3_600).await,
        "a ninth key after the cancel",
    );

    // Lane 2 executes on chain and no list sees it: the refused create
    // removes it and tries again.
    let window = finality_window().await;
    set_nonce_of(&address, first_key + 2, nonce(2, 1)).await;
    mine(3).await;
    drop(window);
    let after_execution = create(by_d, 10, 0, 3_600).await;
    assert_eq!(
        after_execution.status,
        StatusCode::OK,
        "{}",
        after_execution.body
    );
    refused(
        &create(by_d, 11, 0, 3_600).await,
        "a ninth key after the execution",
    );
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn a_refused_create_keeps_removing_until_a_key_is_free() {
    let (a, b, d) = (wallet(0x44), wallet(0x45), wallet(0x47));
    let address = own_account(&[&a, &b, &d]).await;
    let account_id = format!("evm:{CHAIN}:{address}");
    // One stored proposal per page, so the cleanup reads many pages.
    let base = start_with(StartOptions {
        observation_page: Some(1),
        ..StartOptions::default()
    })
    .await;
    let tokens = [
        session(&base, &a).await,
        session(&base, &b).await,
        session(&base, &d).await,
    ];
    let registered = post(
        &base,
        "/evm/accounts",
        serde_json::json!({
            "network": CHAIN,
            "account_address": address,
            "multisig_validator_address": common::env("EVM_LOCAL_VALIDATOR"),
            "signer_id": a.address,
        }),
        Some(&tokens[0]),
    )
    .await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);

    let signers = [&a, &b, &d];
    let first_key = key_of(own_key_nonce(0));
    let nonce =
        |lane: u64, sequence: u64| (u128::from(first_key + lane) << 64) + u128::from(sequence);
    let mut round = 0;
    let mut create = |server: &str, token: &str, who: usize, lane: u64, sequence: u64| {
        round += 1;
        let hash = fresh_hash(1100 + round);
        let signer = signers[who];
        let body = serde_json::json!({
            "account_id": account_id,
            "signer_id": signer.address,
            "user_op_hash": format!("0x{}", hex::encode(hash)),
            "nonce": nonce(lane, sequence).to_string(),
            "ttl_seconds": 3_600,
            "payload": "{\"user_operation\":\"opaque\"}",
            "signature": {"kind": "ecdsa", "value": sign(signer, &hash)},
        });
        let (server, token) = (server.to_owned(), token.to_owned());
        async move { post(&server, "/evm/proposals", body, Some(&token)).await }
    };
    let (by_a, by_b, by_d) = (0, 1, 2);

    // Stored in this order, which is the cleanup's page order: lane 0 twice
    // (the first will execute, the second stays active and keeps the key),
    // a's lanes 1 to 3, then b's lanes 4 to 7, lane 7 last and the only
    // proposal in its key (it will execute). The account holds 8 keys.
    for (who, lane, sequence) in [
        (by_a, 0, 0),
        (by_a, 0, 1),
        (by_a, 1, 0),
        (by_a, 2, 0),
        (by_a, 3, 0),
        (by_b, 4, 0),
        (by_b, 5, 0),
        (by_b, 6, 0),
        (by_b, 7, 0),
    ] {
        let created = create(&base, &tokens[who], who, lane, sequence).await;
        assert_eq!(
            created.status,
            StatusCode::OK,
            "lane {lane}, sequence {sequence}: {}",
            created.body
        );
    }
    // d holds no key, so only the account's limit refuses a ninth. Asked of
    // another server with the default page: on `base` this refusal would
    // read every page and pause the account's next cleanup there.
    let probe = start().await;
    let probe_token = session(&probe, &d).await;
    let refused = create(&probe, &probe_token, by_d, 8, 0).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "pending_proposals_limit");

    // Executed on chain: lane 0's first operation and lane 7's. No list runs.
    let window = finality_window().await;
    set_nonce_of(&address, first_key, nonce(0, 1)).await;
    set_nonce_of(&address, first_key + 7, nonce(7, 1)).await;
    mine(3).await;
    drop(window);

    // Removing lane 0's executed proposal frees no key: the cleanup goes on
    // to lane 7's, and the create opens lane 8.
    let opened = create(&base, &tokens[by_d], by_d, 8, 0).await;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
    let listed = common::list_all(&format!("/evm/proposals?account_id={account_id}"), |p| {
        let (base, token) = (base.clone(), tokens[by_a].clone());
        async move { get(&base, &p, &token).await }
    })
    .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    let mut lanes: Vec<u64> = listed.body["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let nonce: u128 = p["nonce"].as_str().unwrap().parse().unwrap();
            key_of(nonce) - first_key
        })
        .collect();
    lanes.sort();
    assert_eq!(
        lanes,
        [0, 1, 2, 3, 4, 5, 6, 8],
        "the account holds 8 keys again, lane 0 still by its second proposal"
    );
}
