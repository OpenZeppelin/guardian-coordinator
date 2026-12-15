// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use common::evm::*;
use common::rpc_proxy::{Mode, RpcProxy};
use common::{StartOptions, env, start, start_with};
use reqwest::StatusCode;
use serde_json::{Value, json};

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
async fn evm_registration_with_a_validator_that_reverts_on_the_signer_reads_is_refused() {
    // An "account" that answers 1 (true) to every call, so it reports any
    // module as installed, and a "validator" that reverts on every call (as
    // an installed module that is not the multisig validator might).
    let fake_account = "0x00000000000000000000000000000000c0de0a01";
    let reverting = "0x00000000000000000000000000000000c0de0a02";
    // Setting code mines blocks: not while another test waits for finality.
    let window = finality_window().await;
    // PUSH1 1 PUSH1 0 MSTORE PUSH1 32 PUSH1 0 RETURN
    set_code(fake_account, "0x600160005260206000f3").await;
    // PUSH1 0 PUSH1 0 REVERT
    set_code(reverting, "0x60006000fd").await;
    drop(window);

    let base = start().await;
    let a = wallet(0x44);
    let token = session(&base, &a).await;
    let refused = post(
        &base,
        "/evm/accounts",
        json!({
            "network": CHAIN,
            "account_address": fake_account,
            "multisig_validator_address": reverting,
            "signer_id": a.address,
        }),
        Some(&token),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    assert_eq!(refused.body["code"], "evm_validator_unsupported");
    assert_eq!(refused.body["meta"]["retryable"], false);

    // Nothing was stored for the account.
    let path = format!("/evm/proposals?account_id=evm:{CHAIN}:{fake_account}");
    let listed = get(&base, &path, &token).await;
    assert_eq!(listed.status, StatusCode::NOT_FOUND, "{}", listed.body);
    assert_eq!(listed.body["code"], "account_not_found");
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_create_with_a_registered_validator_that_now_reverts_on_the_signer_reads_is_refused() {
    // This test's own account and validator, so the fixture ones and their
    // proposals are untouched: an "account" that answers 1 (true) to every
    // call, and a copy of the fixture validator's code (it has no immutables)
    // configured with one signer for that account.
    let fake_account = "0x00000000000000000000000000000000c0de0b01";
    let validator = "0x00000000000000000000000000000000c0de0b02";
    let a = wallet(0x44);
    let window = finality_window().await;
    set_code(fake_account, "0x600160005260206000f3").await;
    set_code(validator, &code_at(&env("EVM_LOCAL_VALIDATOR")).await).await;
    configure_validator(validator, fake_account, &[&a.address], 1).await;
    drop(window);

    let base = start().await;
    let token = session(&base, &a).await;
    let registered = post(
        &base,
        "/evm/accounts",
        json!({
            "network": CHAIN,
            "account_address": fake_account,
            "multisig_validator_address": validator,
            "signer_id": a.address,
        }),
        Some(&token),
    )
    .await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    assert_eq!(registered.body["threshold"], 1);

    // The registered validator now fails every call.
    let window = finality_window().await;
    set_code(validator, "0x60006000fd").await;
    drop(window);

    let account_id = format!("evm:{CHAIN}:{fake_account}");
    let hash = fresh_hash(0);
    let refused = post(
        &base,
        "/evm/proposals",
        json!({
            "account_id": account_id,
            "signer_id": a.address,
            "user_op_hash": format!("0x{}", hex::encode(hash)),
            "nonce": fresh_nonce(0).to_string(),
            "ttl_seconds": 3600,
            "payload": "{\"user_operation\":\"opaque\"}",
            "signature": {"kind": "ecdsa", "value": sign(&a, &hash)},
        }),
        Some(&token),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    assert_eq!(refused.body["code"], "evm_validator_unsupported");
    assert_eq!(refused.body["meta"]["retryable"], false);

    // The registration stays and no proposal was stored.
    let listed = get(
        &base,
        &format!("/evm/proposals?account_id={account_id}"),
        &token,
    )
    .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(listed.body["proposals"], json!([]), "{}", listed.body);
}

/// An address no other test uses, in this run or an earlier one on the same
/// Anvil.
fn fresh_address(round: u64) -> String {
    format!("0x{}", hex::encode(&fresh_hash(round)[12..]))
}

/// Registers `account` with `validator`, acting as `wallet`.
async fn register_account(
    base: &str,
    wallet: &Wallet,
    token: &str,
    account: &str,
    validator: &str,
) -> common::Reply {
    post(
        base,
        "/evm/accounts",
        json!({
            "network": CHAIN,
            "account_address": account,
            "multisig_validator_address": validator,
            "signer_id": wallet.address,
        }),
        Some(token),
    )
    .await
}

/// Proposes a fresh operation on `account` as `wallet`.
async fn create_on(
    base: &str,
    wallet: &Wallet,
    token: &str,
    account: &str,
    round: u64,
) -> common::Reply {
    let hash = fresh_hash(round);
    post(
        base,
        "/evm/proposals",
        json!({
            "account_id": format!("evm:{CHAIN}:{account}"),
            "signer_id": wallet.address,
            "user_op_hash": format!("0x{}", hex::encode(hash)),
            "nonce": fresh_nonce(round).to_string(),
            "ttl_seconds": 3600,
            "payload": "{\"user_operation\":\"opaque\"}",
            "signature": {"kind": "ecdsa", "value": sign(wallet, &hash)},
        }),
        Some(token),
    )
    .await
}

/// Points the mock account's only storage slot, its installed validator, at
/// `validator`. Hold `finality_window()` and mine after it.
async fn install_only(account: &str, validator: &str) {
    let slot = format!("0x{:0>64}", &validator[2..]);
    let reply: Value = reqwest::Client::new()
        .post(env("EVM_LOCAL_RPC_URL"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "anvil_setStorageAt", "params": [account, "0x0", slot]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        reply.get("error").is_none(),
        "anvil_setStorageAt failed: {reply}"
    );
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_registration_with_another_installed_validator_keeps_the_registered_one() {
    // This test's own "account" that answers 1 (true) to every call, so both
    // of its validators (copies of the fixture validator's code) count as
    // installed, each configured with `a` for that account.
    let fake_account = fresh_address(1);
    let (first, second) = (fresh_address(2), fresh_address(3));
    let a = wallet(0x44);
    let validator_code = code_at(&env("EVM_LOCAL_VALIDATOR")).await;
    let window = finality_window().await;
    set_code(&fake_account, "0x600160005260206000f3").await;
    for validator in [&first, &second] {
        set_code(validator, &validator_code).await;
        configure_validator(validator, &fake_account, &[&a.address], 1).await;
    }
    mine(1).await;
    drop(window);

    let base = start().await;
    let token = session(&base, &a).await;
    let registered = register_account(&base, &a, &token, &fake_account, &first).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);

    let refused = register_account(&base, &a, &token, &fake_account, &second).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "account_settings_conflict");

    // The account is still registered with the first validator.
    let created = create_on(&base, &a, &token, &fake_account, 1).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    assert_eq!(
        created.body["signer_snapshot"]["multisig_validator_address"],
        first.as_str()
    );
    let again = register_account(&base, &a, &token, &fake_account, &first).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert_eq!(again.body["created_at"], registered.body["created_at"]);
}

/// The proposal ids of `account` the session of `token` is shown.
async fn listed_ids(base: &str, token: &str, account: &str) -> Vec<Value> {
    let listed = get(
        base,
        &format!("/evm/proposals?account_id=evm:{CHAIN}:{account}"),
        token,
    )
    .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    listed.body["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["proposal_id"].clone())
        .collect()
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_registration_follows_an_account_that_moved_to_another_validator() {
    // This test's own account, a copy of the fixture account's code, whose
    // only installed validator is its storage slot: first the fixture
    // validator with signers `a` and `b`, then a copy of its code at another
    // address with signers `c` and `d`.
    let account = fresh_address(11);
    let first = env("EVM_LOCAL_VALIDATOR");
    let second = fresh_address(12);
    let (a, b) = (wallet(0x44), wallet(0x45));
    let (c, d) = (wallet(0x49), wallet(0x4a));
    let account_code = code_at(&env("EVM_LOCAL_ACCOUNT")).await;
    let validator_code = code_at(&first).await;
    let window = finality_window().await;
    set_code(&account, &account_code).await;
    install_only(&account, &first).await;
    configure_validator(&first, &account, &[&a.address, &b.address], 2).await;
    mine(1).await;
    drop(window);

    let base = start().await;
    let (ta, tc, td) = (
        session(&base, &a).await,
        session(&base, &c).await,
        session(&base, &d).await,
    );
    let registered = register_account(&base, &a, &ta, &account, &first).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    let before = create_on(&base, &a, &ta, &account, 11).await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.body);
    assert_eq!(
        before.body["signer_snapshot"]["multisig_validator_address"],
        first.as_str()
    );

    // The account installs the second validator and uninstalls the first.
    let window = finality_window().await;
    set_code(&second, &validator_code).await;
    configure_validator(&second, &account, &[&c.address, &d.address], 2).await;
    install_only(&account, &second).await;
    mine(1).await;
    drop(window);

    // A signer of the first validator only cannot register the second, so
    // nothing is replaced.
    let outsider = register_account(&base, &a, &ta, &account, &second).await;
    assert_eq!(outsider.status, StatusCode::FORBIDDEN, "{}", outsider.body);
    assert_eq!(outsider.body["code"], "signer_not_authorized");
    let stuck = create_on(&base, &a, &ta, &account, 12).await;
    assert_eq!(stuck.status, StatusCode::BAD_REQUEST, "{}", stuck.body);
    assert_eq!(stuck.body["code"], "evm_validator_not_installed");

    let moved = register_account(&base, &c, &tc, &account, &second).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    assert_eq!(moved.body["multisig_validator_address"], second.as_str());
    assert_eq!(moved.body["created_at"], registered.body["created_at"]);

    // Registering again with the stored validator is an ordinary
    // registration.
    let again = register_account(&base, &d, &td, &account, &second).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert_eq!(again.body["created_at"], registered.body["created_at"]);

    let after = create_on(&base, &c, &tc, &account, 13).await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.body);
    assert_eq!(
        after.body["signer_snapshot"]["multisig_validator_address"],
        second.as_str()
    );

    // The proposal created under the first validator is kept, and shown to
    // the signers recorded on it only.
    let seen_by_c = listed_ids(&base, &tc, &account).await;
    assert!(
        seen_by_c.contains(&after.body["proposal_id"]),
        "{seen_by_c:?}"
    );
    assert!(
        !seen_by_c.contains(&before.body["proposal_id"]),
        "{seen_by_c:?}"
    );
    let seen_by_a = listed_ids(&base, &ta, &account).await;
    assert!(
        seen_by_a.contains(&before.body["proposal_id"]),
        "{seen_by_a:?}"
    );
    assert!(
        !seen_by_a.contains(&after.body["proposal_id"]),
        "{seen_by_a:?}"
    );

    // The first validator is no longer installed: registering with it again
    // is refused before the stored registration is looked at.
    let old = register_account(&base, &a, &ta, &account, &first).await;
    assert_eq!(old.status, StatusCode::BAD_REQUEST, "{}", old.body);
    assert_eq!(old.body["code"], "evm_validator_not_installed");
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_registration_whose_stored_settings_changed_after_its_chain_reads_is_refused() {
    // This test's own account, whose only installed validator is its storage
    // slot: first validator A (signer `a`), then validator B (signer `c`).
    let account = fresh_address(31);
    let (validator_a, validator_b) = (fresh_address(32), fresh_address(33));
    let (a, c) = (wallet(0x44), wallet(0x49));
    let account_code = code_at(&env("EVM_LOCAL_ACCOUNT")).await;
    let validator_code = code_at(&env("EVM_LOCAL_VALIDATOR")).await;
    let window = finality_window().await;
    set_code(&account, &account_code).await;
    install_only(&account, &validator_a).await;
    for (validator, signer) in [(&validator_a, &a), (&validator_b, &c)] {
        set_code(validator, &validator_code).await;
        configure_validator(validator, &account, &[&signer.address], 1).await;
    }
    mine(1).await;
    drop(window);

    // R1 goes through a coordinator whose RPC is held at its first
    // `eth_call`, after it pinned the block where A is installed; R2 goes
    // through another coordinator on the same database.
    let proxy = RpcProxy::start(&env("EVM_LOCAL_RPC_URL")).await;
    let held = start_with(StartOptions {
        evm_rpc_urls: Some(vec![proxy.url.clone()]),
        ..StartOptions::default()
    })
    .await;
    let direct = start().await;
    let (ta_held, ta, tc) = (
        session(&held, &a).await,
        session(&direct, &a).await,
        session(&direct, &c).await,
    );
    let registered = register_account(&direct, &a, &ta, &account, &validator_a).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);

    proxy.set(Mode::HeldCalls);
    let r1 = tokio::spawn({
        let (held, account, validator_a) = (held.clone(), account.clone(), validator_a.clone());
        async move { register_account(&held, &a, &ta_held, &account, &validator_a).await }
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while proxy.held() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "R1 never reached its chain reads"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    // The account moves to B, and R2 replaces A with B. Anvil serves the
    // latest block from its live state, so a block is mined first to keep
    // the state R1 pinned.
    let window = finality_window().await;
    mine(1).await;
    install_only(&account, &validator_b).await;
    mine(1).await;
    drop(window);
    let r2 = register_account(&direct, &c, &tc, &account, &validator_b).await;
    assert_eq!(r2.status, StatusCode::OK, "{}", r2.body);
    assert_eq!(r2.body["multisig_validator_address"], validator_b.as_str());

    // R1's reads, pinned to the block where A was installed, now complete.
    proxy.set(Mode::Forward);
    proxy.release();
    let r1 = r1.await.unwrap();
    assert_eq!(r1.status, StatusCode::CONFLICT, "{}", r1.body);
    assert_eq!(r1.body["code"], "account_settings_conflict");

    // B is still the stored validator.
    let created = create_on(&direct, &c, &tc, &account, 31).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    assert_eq!(
        created.body["signer_snapshot"]["multisig_validator_address"],
        validator_b.as_str()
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

    let base_nonce = own_key_nonce(0);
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
    let window = finality_window().await;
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
    drop(window);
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
    let listed = common::list_all(
        &format!("/evm/proposals?account_id={}", account_id()),
        |path| {
            let (base, ta) = (base.clone(), ta.clone());
            async move { get(&base, &path, &ta).await }
        },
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

    let nonce = own_key_nonce(7);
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

    let window = finality_window().await;
    set_entrypoint_nonce(key + 1, nonce + 1).await;
    mine(3).await;
    drop(window);
    assert_eq!(
        get(&base, &path, &token).await.status,
        StatusCode::OK,
        "another key does not consume it"
    );

    let window = finality_window().await;
    set_entrypoint_nonce(key, nonce + 1).await;
    mine(3).await;
    drop(window);
    assert_eq!(
        get(&base, &path, &token).await.body["code"],
        "proposal_not_found"
    );

    let too_big = "1".repeat(80);
    let refused = create(&base, &a, &token, &fresh_hash(501), too_big).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.body["code"], "invalid_input");
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_create_after_expiry_starts_a_new_proposal() {
    let base = start().await;
    let (a, b) = (wallet(0x44), wallet(0x45));
    let token = session(&base, &a).await;
    let token_b = session(&base, &b).await;
    assert_eq!(register(&base, &a, &token).await.status, StatusCode::OK);
    let hash = fresh_hash(601);
    let nonce = fresh_nonce(0);
    let create_with = |ttl_seconds: u64| {
        post(
            &base,
            "/evm/proposals",
            json!({
                "account_id": account_id(),
                "signer_id": a.address,
                "user_op_hash": format!("0x{}", hex::encode(hash)),
                "nonce": nonce.to_string(),
                "ttl_seconds": ttl_seconds,
                "payload": "{\"user_operation\":\"opaque\"}",
                "signature": {"kind": "ecdsa", "value": sign(&a, &hash)},
            }),
            Some(&token),
        )
    };
    let first = create_with(1).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let id = first.body["proposal_id"].as_str().unwrap().to_owned();
    let approved = approve(&base, &b, &token_b, &id, &hash).await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    let again = create_with(3_600).await;
    assert_eq!(again.body["created_at"], first.body["created_at"]);
    assert_eq!(signers_of(&again.body).len(), 2, "still the first proposal");
    // The same id described with another payload is refused, never answered
    // with the stored proposal.
    let other_payload = post(
        &base,
        "/evm/proposals",
        json!({
            "account_id": account_id(),
            "signer_id": a.address,
            "user_op_hash": format!("0x{}", hex::encode(hash)),
            "nonce": nonce.to_string(),
            "ttl_seconds": 3_600,
            "payload": "{\"user_operation\":\"something else\"}",
            "signature": {"kind": "ecdsa", "value": sign(&a, &hash)},
        }),
        Some(&token),
    )
    .await;
    refused(
        &other_payload,
        StatusCode::CONFLICT,
        "proposal_payload_conflict",
    );

    tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
    let renewed = create_with(3_600).await;
    assert_eq!(renewed.status, StatusCode::OK, "{}", renewed.body);
    assert_eq!(renewed.body["proposal_id"], id.as_str());
    assert_ne!(renewed.body["created_at"], first.body["created_at"]);
    assert_eq!(
        signers_of(&renewed.body),
        vec![a.address.clone()],
        "the expired proposal's approvals are not carried over"
    );
    let stored = get(
        &base,
        &format!("/evm/proposals/{id}?account_id={}", account_id()),
        &token,
    )
    .await;
    assert_eq!(stored.status, StatusCode::OK, "{}", stored.body);
    assert_eq!(stored.body["created_at"], renewed.body["created_at"]);
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_create_whose_lifetime_ends_while_it_waits_is_refused() {
    use diesel_async::scoped_futures::ScopedFutureExt;
    use diesel_async::{AsyncConnection, RunQueryDsl};

    let base = start().await;
    let a = wallet(0x44);
    let token = session(&base, &a).await;
    assert_eq!(register(&base, &a, &token).await.status, StatusCode::OK);

    // Another connection holds a row the create locks until well after a
    // one-second lifetime ended. It is this test's own session row and not
    // the account's, which the other tests of this file create on too.
    let session_row = hex::encode(coordinator_core::secret::session_digest(&token));
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let holder = tokio::spawn(async move {
        let mut conn =
            diesel_async::AsyncPgConnection::establish(&env("COORDINATOR_TEST_DATABASE_URL"))
                .await
                .unwrap();
        conn.transaction::<_, diesel::result::Error, _>(|conn| {
            async move {
                let held = diesel::sql_query(format!(
                    "SELECT 1 FROM sessions WHERE token_hash = '\\x{session_row}' FOR UPDATE"
                ))
                .execute(conn)
                .await?;
                assert_eq!(held, 1, "the session row is held");
                let _ = locked_tx.send(());
                tokio::time::sleep(std::time::Duration::from_millis(2_500)).await;
                Ok(())
            }
            .scope_boxed()
        })
        .await
        .unwrap();
    });
    locked_rx.await.unwrap();
    let reply = create_with(
        &base,
        &a,
        &token,
        &fresh_hash(702),
        &fresh_nonce(0).to_string(),
        1,
    )
    .await;
    holder.await.unwrap();
    refused(&reply, StatusCode::BAD_REQUEST, "invalid_evm_proposal");
    assert_eq!(reply.body["meta"]["reason"], "ttl_seconds");
}

fn refused(reply: &common::Reply, status: StatusCode, code: &str) {
    assert_eq!(reply.status, status, "{}", reply.body);
    assert_eq!(reply.body["code"], code, "{}", reply.body);
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_create_and_approve_refusals() {
    let base = start().await;
    let (a, b, d, outsider) = (wallet(0x44), wallet(0x45), wallet(0x47), wallet(0x46));
    let token = session(&base, &a).await;
    let token_b = session(&base, &b).await;
    let token_outsider = session(&base, &outsider).await;
    assert_eq!(register(&base, &a, &token).await.status, StatusCode::OK);

    let hash = fresh_hash(701);
    for ttl_seconds in [0, 608_401] {
        let reply = create_with(
            &base,
            &a,
            &token,
            &hash,
            &fresh_nonce(0).to_string(),
            ttl_seconds,
        )
        .await;
        refused(&reply, StatusCode::BAD_REQUEST, "invalid_evm_proposal");
        assert_eq!(reply.body["meta"]["reason"], "ttl_seconds", "{ttl_seconds}");
    }
    let created = create_with(
        &base,
        &a,
        &token,
        &hash,
        &fresh_nonce(0).to_string(),
        608_400,
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let id = created.body["proposal_id"].as_str().unwrap().to_owned();
    let approve_path = format!("/evm/proposals/{id}/approve");
    let approval = |signer: &Wallet, signature: String| {
        json!({
            "account_id": account_id(),
            "signer_id": signer.address,
            "signature": {"kind": "ecdsa", "value": signature},
        })
    };

    let by_another_key = post(
        &base,
        &approve_path,
        approval(&b, sign(&d, &hash)),
        Some(&token_b),
    )
    .await;
    refused(
        &by_another_key,
        StatusCode::BAD_REQUEST,
        "invalid_proposal_signature",
    );
    let over_another_hash = post(
        &base,
        &approve_path,
        approval(&b, sign(&b, &fresh_hash(702))),
        Some(&token_b),
    )
    .await;
    refused(
        &over_another_hash,
        StatusCode::BAD_REQUEST,
        "invalid_proposal_signature",
    );
    let not_a_member = post(
        &base,
        &approve_path,
        approval(&outsider, sign(&outsider, &hash)),
        Some(&token_outsider),
    )
    .await;
    // To a non-member the proposal does not exist.
    refused(&not_a_member, StatusCode::NOT_FOUND, "proposal_not_found");
    let hidden = get(
        &base,
        &format!("/evm/proposals/{id}?account_id={}", account_id()),
        &token_outsider,
    )
    .await;
    refused(&hidden, StatusCode::NOT_FOUND, "proposal_not_found");
    let listed_ids = |reply: &common::Reply| -> Vec<String> {
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.body["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["proposal_id"].as_str().unwrap().to_owned())
            .collect()
    };
    let list_path = format!("/evm/proposals?account_id={}", account_id());
    let all = |token: String| {
        let (base, list_path) = (base.clone(), list_path.clone());
        async move {
            common::list_all(&list_path, |path| {
                let (base, token) = (base.clone(), token.clone());
                async move { get(&base, &path, &token).await }
            })
            .await
        }
    };
    assert!(
        !listed_ids(&all(token_outsider.clone()).await).contains(&id),
        "a list leaves out proposals the caller is not a member of, without failing"
    );
    assert!(listed_ids(&all(token_b.clone()).await).contains(&id));
    let stored = get(
        &base,
        &format!("/evm/proposals/{id}?account_id={}", account_id()),
        &token,
    )
    .await;
    assert_eq!(
        signers_of(&stored.body),
        vec![a.address.clone()],
        "no refused approval was stored"
    );
    let good = post(
        &base,
        &approve_path,
        approval(&b, sign(&b, &hash)),
        Some(&token_b),
    )
    .await;
    assert_eq!(good.status, StatusCode::OK, "{}", good.body);
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_session_proof_for_another_chain_is_refused() {
    use coordinator_evm::crypto::SessionMessage;

    let base = start().await;
    let a = wallet(0x44);
    let challenge = post(
        &base,
        "/evm/auth/challenge",
        json!({"network": CHAIN, "signer_id": a.address}),
        None,
    )
    .await;
    assert_eq!(challenge.status, StatusCode::OK, "{}", challenge.body);
    let message = |chain_id: u64| SessionMessage {
        chain_id,
        wallet: hex::decode(&a.address[2..]).unwrap().try_into().unwrap(),
        deployment: common::DEPLOYMENT.into(),
        nonce: hex::decode(challenge.body["nonce"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap(),
        issued_at: challenge.body["issued_at"].as_u64().unwrap(),
        expires_at: challenge.body["expires_at"].as_u64().unwrap(),
    };
    let proof = |chain_id: u64| {
        json!({
            "network": CHAIN,
            "signer_id": a.address,
            "nonce": challenge.body["nonce"],
            "proof": {"kind": "eip712", "value": sign(&a, &message(chain_id).digest())},
        })
    };
    refused(
        &post(&base, "/evm/auth/verify", proof(1), None).await,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    );
    let own = post(&base, "/evm/auth/verify", proof(31337), None).await;
    assert_eq!(
        own.status,
        StatusCode::OK,
        "the refused proof left the challenge usable: {}",
        own.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_nonce_keys_above_64_bits_are_kept_apart() {
    use coordinator_evm::u256::to_decimal;

    let base = start().await;
    let a = wallet(0x44);
    let token = session(&base, &a).await;
    assert_eq!(register(&base, &a, &token).await.status, StatusCode::OK);

    let mut key = [0u8; 24];
    key.copy_from_slice(&fresh_hash(801)[..24]);
    key[0] |= 0x40;
    let mut sibling = key;
    sibling[0] ^= 0x80;
    let nonce_word = |key: [u8; 24], sequence: u64| {
        let mut word = [0u8; 32];
        word[..24].copy_from_slice(&key);
        word[24..].copy_from_slice(&sequence.to_be_bytes());
        word
    };
    let key_word = |key: [u8; 24]| {
        let mut word = [0u8; 32];
        word[8..].copy_from_slice(&key);
        word
    };
    let nonce = to_decimal(&nonce_word(key, 0));
    let hash = fresh_hash(802);
    let created = create_with(&base, &a, &token, &hash, &nonce, 3_600).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    assert_eq!(created.body["nonce"], nonce.as_str());
    let path = format!(
        "/evm/proposals/{}?account_id={}",
        created.body["proposal_id"].as_str().unwrap(),
        account_id()
    );

    let window = finality_window().await;
    set_entrypoint_nonce_words(key_word(sibling), nonce_word(sibling, 1)).await;
    mine(3).await;
    drop(window);
    assert_eq!(
        get(&base, &path, &token).await.status,
        StatusCode::OK,
        "a key that differs only above bit 64 does not consume it"
    );

    let window = finality_window().await;
    set_entrypoint_nonce_words(key_word(key), nonce_word(key, 1)).await;
    mine(3).await;
    drop(window);
    refused(
        &get(&base, &path, &token).await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );
    let again = create_with(&base, &a, &token, &hash, &nonce, 3_600).await;
    refused(&again, StatusCode::BAD_REQUEST, "invalid_evm_proposal");
    assert_eq!(again.body["meta"]["reason"], "nonce_consumed");
    let next = create_with(
        &base,
        &a,
        &token,
        &fresh_hash(803),
        &to_decimal(&nonce_word(key, 1)),
        3_600,
    )
    .await;
    assert_eq!(next.status, StatusCode::OK, "{}", next.body);
    // Cancelled, so a does not hold this key for the rest of the run.
    let cancelled = post(
        &base,
        &format!(
            "/evm/proposals/{}/cancel",
            next.body["proposal_id"].as_str().unwrap()
        ),
        json!({"account_id": account_id(), "signer_id": a.address}),
        Some(&token),
    )
    .await;
    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_list_pages_follow_the_cursor() {
    let base = start().await;
    let a = wallet(0x44);
    let token = session(&base, &a).await;
    assert_eq!(register(&base, &a, &token).await.status, StatusCode::OK);
    let mut created = Vec::new();
    for round in 0..3 {
        let hash = fresh_hash(700 + round);
        let reply = create(&base, &a, &token, &hash, fresh_nonce(700 + round)).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        created.push(reply.body["proposal_id"].as_str().unwrap().to_owned());
    }

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let path = match &cursor {
            None => format!("/evm/proposals?account_id={}&limit=1", account_id()),
            Some(c) => format!(
                "/evm/proposals?account_id={}&limit=1&cursor={c}",
                account_id()
            ),
        };
        let page = get(&base, &path, &token).await;
        assert_eq!(page.status, StatusCode::OK, "{}", page.body);
        let items = page.body["proposals"].as_array().unwrap();
        assert!(items.len() <= 1);
        seen.extend(
            items
                .iter()
                .map(|p| p["proposal_id"].as_str().unwrap().to_owned()),
        );
        pages += 1;
        match page.body["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
        assert!(pages < 500, "the cursor never ends");
    }
    for id in &created {
        assert!(seen.contains(id), "{id} missing from the pages");
    }
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), seen.len(), "a proposal appeared on two pages");

    for bad in ["&limit=0", "&limit=501", "&cursor=not-a-cursor"] {
        let reply = get(
            &base,
            &format!("/evm/proposals?account_id={}{bad}", account_id()),
            &token,
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{bad}: {}",
            reply.body
        );
        assert_eq!(reply.body["code"], "invalid_input");
    }
}

/// An approval and a sign-in proof are both ECDSA over a
/// 32-byte digest, so a proposer who states a co-signer's open session digest
/// as `user_op_hash` would turn that co-signer's approval into a login.
#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn evm_create_refuses_a_hash_that_is_an_open_sign_in_digest() {
    let base = start().await;
    let (a, v) = (wallet(0x44), wallet(0x45));
    let token = session(&base, &a).await;
    assert_eq!(register(&base, &a, &token).await.status, StatusCode::OK);

    // Everything in V's session digest comes back in the challenge response.
    let challenge = post(
        &base,
        "/evm/auth/challenge",
        json!({"network": CHAIN, "signer_id": v.address}),
        None,
    )
    .await;
    assert_eq!(challenge.status, StatusCode::OK, "{}", challenge.body);
    let sign_in = digest(&challenge.body, common::DEPLOYMENT, &v);

    let nonce = fresh_nonce(0);
    let lure = create(&base, &a, &token, &sign_in, nonce).await;
    refused(&lure, StatusCode::BAD_REQUEST, "invalid_evm_proposal");
    assert_eq!(lure.body["meta"]["reason"], "user_op_hash_is_sign_in");

    let unrelated = create(&base, &a, &token, &fresh_hash(0), nonce + 1).await;
    assert_eq!(unrelated.status, StatusCode::OK, "{}", unrelated.body);

    // What the refusal prevents: V's signature over the digest logs V in.
    let login = post(
        &base,
        "/evm/auth/verify",
        json!({
            "network": CHAIN,
            "signer_id": v.address,
            "nonce": challenge.body["nonce"],
            "proof": {"kind": "eip712", "value": sign(&v, &sign_in)},
        }),
        None,
    )
    .await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.body);

    // A consumed challenge can no longer be logged in with, so its digest is
    // an ordinary hash again.
    let after = create(&base, &a, &token, &sign_in, nonce + 2).await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.body);
}
