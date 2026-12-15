// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use common::stellar::{ed25519, random_digest};
use common::{
    NETWORK, StartOptions, challenge, env, key, latest_ledger, message, session, start_with,
    verify_body,
};
use coordinator_core::operator::handlers::MAX_SESSION_TTL_SECS;
use coordinator_server::OperatorSettings;
use coordinator_stellar::encoding::encode_base64;
use ed25519_dalek::{Signer, SigningKey};
use reqwest::StatusCode;
use serde_json::{Value, json};

const COOKIE: &str = "guardian_coordinator_operator_session";
const ALLOWED_ORIGIN: &str = "https://ops.example.org";
static FILES: AtomicU32 = AtomicU32::new(0);

struct Op {
    signing: SigningKey,
    public_key: String,
}

fn op(seed: u8) -> Op {
    let signing = SigningKey::from_bytes(&[seed; 32]);
    let public_key = hex::encode(signing.verifying_key().as_bytes());
    Op {
        signing,
        public_key,
    }
}

fn write_allowlist(path: &Path, entries: &[(&Op, &[&str])]) {
    let operators: Vec<Value> = entries
        .iter()
        .map(|(o, permissions)| json!({"public_key": o.public_key, "permissions": permissions}))
        .collect();
    std::fs::write(path, json!({"operators": operators}).to_string()).unwrap();
}

fn allowlist_path() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    dir.join(format!(
        "operators-{}-{}.json",
        std::process::id(),
        FILES.fetch_add(1, Ordering::Relaxed)
    ))
}

async fn start(path: &Path) -> String {
    start_with(StartOptions {
        operator: Some(OperatorSettings {
            allowlist_path: path.to_path_buf(),
            origins: vec![ALLOWED_ORIGIN.into()],
            session_ttl_secs: MAX_SESSION_TTL_SECS,
        }),
        ..StartOptions::default()
    })
    .await
}

struct Reply {
    status: StatusCode,
    body: Value,
    set_cookie: Option<String>,
    cors: Option<String>,
}

async fn call(
    base: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    cookie: Option<&str>,
    origin: Option<&str>,
) -> Reply {
    let client = reqwest::Client::new();
    let mut request = match method {
        "GET" => client.get(format!("{base}{path}")),
        _ => client
            .post(format!("{base}{path}"))
            .json(&body.unwrap_or_else(|| json!({}))),
    };
    if let Some(token) = cookie {
        request = request.header("cookie", format!("{COOKIE}={token}"));
    }
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
    };
    let set_cookie = header("set-cookie");
    let cors = header("access-control-allow-origin");
    Reply {
        status,
        set_cookie,
        cors,
        body: response.json().await.unwrap_or(Value::Null),
    }
}

async fn operator_challenge(base: &str, o: &Op) -> Value {
    let reply = call(
        base,
        "POST",
        "/operator/auth/challenge",
        Some(json!({"public_key": o.public_key})),
        None,
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body
}

async fn verify_signed(base: &str, o: &Op, challenge: &Value, signed: &[u8]) -> Reply {
    call(
        base,
        "POST",
        "/operator/auth/verify",
        Some(json!({
            "public_key": o.public_key,
            "nonce": challenge["nonce"],
            "signature": hex::encode(o.signing.sign(signed).to_bytes()),
        })),
        None,
        None,
    )
    .await
}

async fn login(base: &str, o: &Op) -> String {
    let challenge = operator_challenge(base, o).await;
    let reply = verify_signed(
        base,
        o,
        &challenge,
        challenge["message"].as_str().unwrap().as_bytes(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let cookie = reply.set_cookie.unwrap();
    cookie
        .split(';')
        .next()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_owned()
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn operators_log_in_with_listed_keys_only() {
    let path = allowlist_path();
    let (admin, stranger) = (op(0x61), op(0x63));
    write_allowlist(&path, &[(&admin, &["dashboard:read", "accounts:pause"])]);
    let base = start(&path).await;

    let cookie = login(&base, &admin).await;
    let me = call(&base, "GET", "/operator/session", None, Some(&cookie), None).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    assert_eq!(me.body["public_key"], admin.public_key);
    assert_eq!(
        me.body["permissions"],
        json!(["accounts:pause", "dashboard:read"])
    );

    let unlisted = operator_challenge(&base, &stranger).await;
    assert_eq!(
        unlisted["message"].as_str().unwrap().lines().count(),
        7,
        "same shape as a listed key"
    );
    let refused = verify_signed(
        &base,
        &stranger,
        &unlisted,
        unlisted["message"].as_str().unwrap().as_bytes(),
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(refused.set_cookie.is_none());

    let c = operator_challenge(&base, &admin).await;
    let wrong = verify_signed(&base, &admin, &c, b"something else").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let ok = verify_signed(&base, &admin, &c, c["message"].as_str().unwrap().as_bytes()).await;
    assert_eq!(
        ok.status,
        StatusCode::OK,
        "a failed attempt leaves the challenge open"
    );
    let reused = verify_signed(&base, &admin, &c, c["message"].as_str().unwrap().as_bytes()).await;
    assert_eq!(
        reused.status,
        StatusCode::UNAUTHORIZED,
        "a challenge is single use"
    );

    let logout = call(
        &base,
        "POST",
        "/operator/auth/logout",
        None,
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(logout.status, StatusCode::OK);
    assert!(logout.set_cookie.unwrap().contains("Max-Age=0"));
    let after = call(&base, "GET", "/operator/session", None, Some(&cookie), None).await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn signer_and_operator_proofs_are_not_interchangeable() {
    let path = allowlist_path();
    let admin = op(0x44);
    write_allowlist(&path, &[(&admin, &["dashboard:read"])]);
    let base = start(&path).await;

    let signer = key(0x44);
    let stellar_challenge = challenge(&base, &signer).await;
    let operator_c = operator_challenge(&base, &admin).await;
    let refused = verify_signed(&base, &admin, &operator_c, &message(&stellar_challenge)).await;
    assert_eq!(
        refused.status,
        StatusCode::UNAUTHORIZED,
        "a signer message is no operator proof"
    );

    let operator_message = operator_c["message"].as_str().unwrap().as_bytes();
    let reply = common::verify(
        &base,
        verify_body(&signer, &stellar_challenge, operator_message),
        None,
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::UNAUTHORIZED,
        "an operator message is no signer proof"
    );

    let signer_cookie = session(&base, &signer).await;
    let as_operator = call(
        &base,
        "GET",
        "/operator/session",
        None,
        Some(&signer_cookie),
        None,
    )
    .await;
    assert_eq!(
        as_operator.status,
        StatusCode::UNAUTHORIZED,
        "a signer session grants no operator access"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn removing_a_key_ends_its_sessions_for_good() {
    let path = allowlist_path();
    let admin = op(0x64);
    write_allowlist(&path, &[(&admin, &["dashboard:read"])]);
    let base = start(&path).await;
    let first = login(&base, &admin).await;
    let second = login(&base, &admin).await;

    write_allowlist(&path, &[]);
    let removed = call(&base, "GET", "/operator/session", None, Some(&first), None).await;
    assert_eq!(removed.status, StatusCode::UNAUTHORIZED);

    write_allowlist(&path, &[(&admin, &["dashboard:read"])]);
    for cookie in [&first, &second] {
        let revived = call(&base, "GET", "/operator/session", None, Some(cookie), None).await;
        assert_eq!(
            revived.status,
            StatusCode::UNAUTHORIZED,
            "re-adding the key revives no session"
        );
    }
    let fresh = login(&base, &admin).await;
    let ok = call(&base, "GET", "/operator/session", None, Some(&fresh), None).await;
    assert_eq!(ok.status, StatusCode::OK);

    std::fs::write(&path, "{ not json").unwrap();
    let broken = call(&base, "GET", "/operator/session", None, Some(&fresh), None).await;
    assert_eq!(
        broken.status,
        StatusCode::UNAUTHORIZED,
        "a broken allowlist refuses everyone"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn permissions_and_origins_are_enforced() {
    let path = allowlist_path();
    let reader = op(0x65);
    write_allowlist(&path, &[(&reader, &["dashboard:read"])]);
    let base = start(&path).await;
    let cookie = login(&base, &reader).await;
    let account_id = format!("stellar:{NETWORK}:{}", env("STELLAR_LOCAL_MIXED_ACCOUNT"));

    let denied = call(
        &base,
        "POST",
        &format!("/operator/accounts/{account_id}/pause"),
        Some(json!({"reason": "test"})),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);
    assert_eq!(denied.body["code"], "operator_forbidden");
    assert_eq!(denied.body["meta"]["permission"], "accounts:pause");

    let elsewhere = call(
        &base,
        "GET",
        "/operator/session",
        None,
        Some(&cookie),
        Some("https://evil.example"),
    )
    .await;
    assert_eq!(elsewhere.status, StatusCode::FORBIDDEN);
    assert_eq!(elsewhere.body["meta"]["reason"], "origin");
    let allowed = call(
        &base,
        "GET",
        "/operator/session",
        None,
        Some(&cookie),
        Some(ALLOWED_ORIGIN),
    )
    .await;
    assert_eq!(allowed.status, StatusCode::OK);
    assert!(
        allowed.cors.is_none(),
        "operator routes send no CORS headers"
    );

    let missing = call(
        &base,
        "GET",
        "/operator/accounts/stellar:nowhere:CNONE",
        None,
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.body["code"], "account_not_found");

    let two_origins = reqwest::Client::new()
        .get(format!("{base}/operator/session"))
        .header("cookie", format!("{COOKIE}={cookie}"))
        .header("origin", ALLOWED_ORIGIN)
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(
        two_origins.status(),
        StatusCode::FORBIDDEN,
        "a second Origin is refused"
    );

    // Postgres text cannot hold a NUL: refused as input, not a storage error.
    let nul_filter = call(
        &base,
        "GET",
        "/operator/accounts?family=a%00b",
        None,
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        nul_filter.status,
        StatusCode::BAD_REQUEST,
        "{}",
        nul_filter.body
    );
    let nul_account = call(
        &base,
        "GET",
        "/operator/accounts/a%00b",
        None,
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(
        nul_account.status,
        StatusCode::BAD_REQUEST,
        "{}",
        nul_account.body
    );
}

async fn create_on_mixed(base: &str, cookie: &str) -> common::Reply {
    let a = key(0x44);
    let digest = random_digest();
    common::post(
        base,
        "/stellar/proposals",
        json!({
            "account_id": format!("stellar:{NETWORK}:{}", env("STELLAR_LOCAL_MIXED_ACCOUNT")),
            "signer_id": a.signer_id,
            "context_rule_id": 0,
            "nonce": (u64::from_le_bytes(digest[..8].try_into().unwrap()) >> 2).to_string(),
            "signature_expiration_ledger": latest_ledger().await + 500,
            "auth_digest": hex::encode(digest),
            "auth_entry_xdr": encode_base64(b"opaque unsigned authorization entry"),
            "payload": "{}",
            "signature": ed25519(&a, &digest),
        }),
        Some(cookie),
    )
    .await
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_paused_account_refuses_mutations_until_unpaused() {
    let path = allowlist_path();
    let admin = op(0x66);
    write_allowlist(&path, &[(&admin, &["dashboard:read", "accounts:pause"])]);
    let base = start(&path).await;
    let ops = login(&base, &admin).await;

    let a = key(0x44);
    let signer = session(&base, &a).await;
    let mixed = env("STELLAR_LOCAL_MIXED_ACCOUNT");
    let account_id = format!("stellar:{NETWORK}:{mixed}");
    let register = || async {
        common::post(
            &base,
            "/stellar/accounts",
            json!({"network": NETWORK, "account_address": mixed, "signer_id": a.signer_id}),
            Some(&signer),
        )
        .await
    };
    assert_eq!(register().await.status, StatusCode::OK);
    let before = create_on_mixed(&base, &signer).await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.body);
    let proposal_id = before.body["proposal_id"].as_str().unwrap().to_owned();

    let path_pause = format!("/operator/accounts/{account_id}/pause");
    let missing_reason = call(
        &base,
        "POST",
        &path_pause,
        Some(json!({})),
        Some(&ops),
        None,
    )
    .await;
    assert_eq!(missing_reason.status, StatusCode::BAD_REQUEST);
    let paused = call(
        &base,
        "POST",
        &path_pause,
        Some(json!({"reason": "incident 1"})),
        Some(&ops),
        None,
    )
    .await;
    assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);
    assert_eq!(paused.body["changed"], true);
    assert_eq!(paused.body["paused_by"], admin.public_key);
    let again = call(
        &base,
        "POST",
        &path_pause,
        Some(json!({"reason": "incident 2"})),
        Some(&ops),
        None,
    )
    .await;
    assert_eq!(again.body["changed"], false);
    assert_eq!(
        again.body["paused_reason"], "incident 1",
        "the first pause wins"
    );

    let refused = create_on_mixed(&base, &signer).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "GUARDIAN_ACCOUNT_PAUSED");
    let registered_again = register().await;
    assert_eq!(
        registered_again.status,
        StatusCode::OK,
        "register is not gated by a pause: {}",
        registered_again.body
    );
    assert_eq!(refused.body["meta"]["paused_reason"], "incident 1");
    assert!(
        refused.body["meta"].get("paused_by").is_none(),
        "signers never see the operator key"
    );
    let cancel = common::post(
        &base,
        &format!("/stellar/proposals/{proposal_id}/cancel"),
        json!({"account_id": account_id, "signer_id": a.signer_id}),
        Some(&signer),
    )
    .await;
    assert_eq!(cancel.status, StatusCode::CONFLICT, "{}", cancel.body);
    let read = common::get(
        &base,
        &format!("/stellar/proposals?account_id={account_id}"),
        &signer,
    )
    .await;
    assert_eq!(read.status, StatusCode::OK, "reads still work");
    let detail = call(
        &base,
        "GET",
        &format!("/operator/accounts/{account_id}"),
        None,
        Some(&ops),
        None,
    )
    .await;
    assert_eq!(
        detail.body["paused_reason"], "incident 1",
        "re-registering keeps the pause"
    );
    assert!(detail.body["stored_proposals"].as_i64().unwrap() >= 1);

    let listed = call(
        &base,
        "GET",
        "/operator/accounts?family=stellar&paused=true&limit=500",
        None,
        Some(&ops),
        None,
    )
    .await;
    assert!(
        listed.body["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|acc| acc["account_id"] == account_id)
    );

    let unpaused = call(
        &base,
        "POST",
        &format!("/operator/accounts/{account_id}/unpause"),
        Some(json!({})),
        Some(&ops),
        None,
    )
    .await;
    assert_eq!(unpaused.status, StatusCode::OK, "{}", unpaused.body);
    assert_eq!(unpaused.body["changed"], true);
    assert!(unpaused.body["paused_by"].is_null());
    let after = create_on_mixed(&base, &signer).await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.body);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn listing_pages_through_accounts_with_a_cursor_bound_to_its_filters() {
    let path = allowlist_path();
    let reader = op(0x67);
    write_allowlist(&path, &[(&reader, &["dashboard:read"])]);
    let base = start(&path).await;
    let cookie = login(&base, &reader).await;
    let signer = session(&base, &key(0x44)).await;
    for account in ["STELLAR_LOCAL_ACCOUNT", "STELLAR_LOCAL_DELEGATED_ACCOUNT"] {
        let registered = common::post(
            &base,
            "/stellar/accounts",
            json!({"network": NETWORK, "account_address": env(account), "signer_id": key(0x44).signer_id}),
            Some(&signer),
        )
        .await;
        assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    }

    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let path = match &cursor {
            Some(c) => format!("/operator/accounts?family=stellar&limit=1&cursor={c}"),
            None => "/operator/accounts?family=stellar&limit=1".to_owned(),
        };
        let page = call(&base, "GET", &path, None, Some(&cookie), None).await;
        assert_eq!(page.status, StatusCode::OK, "{}", page.body);
        let accounts = page.body["accounts"].as_array().unwrap();
        assert!(accounts.len() <= 1);
        seen.extend(
            accounts
                .iter()
                .map(|a| a["account_id"].as_str().unwrap().to_owned()),
        );
        match page.body["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
        assert!(seen.len() < 1_000);
    }
    let unique: std::collections::BTreeSet<_> = seen.iter().collect();
    assert_eq!(unique.len(), seen.len(), "no account appears twice");
    assert!(
        seen.iter()
            .any(|id| id.ends_with(&env("STELLAR_LOCAL_ACCOUNT")))
    );
    assert!(seen.iter().all(|id| id.starts_with("stellar:")));

    let first = call(
        &base,
        "GET",
        "/operator/accounts?family=stellar&limit=1",
        None,
        Some(&cookie),
        None,
    )
    .await;
    let next = first.body["next_cursor"]
        .as_str()
        .expect("at least two stellar accounts give a second page");
    let mismatched = call(
        &base,
        "GET",
        &format!("/operator/accounts?family=evm&limit=1&cursor={next}"),
        None,
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(mismatched.status, StatusCode::BAD_REQUEST);
    let bad_limit = call(
        &base,
        "GET",
        "/operator/accounts?limit=501",
        None,
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(bad_limit.status, StatusCode::BAD_REQUEST);
}

/// Registers the EVM `account` with `validator`, acting as `wallet`.
async fn register_evm(
    base: &str,
    wallet: &common::evm::Wallet,
    token: &str,
    account: &str,
    validator: &str,
) -> common::Reply {
    common::evm::post(
        base,
        "/evm/accounts",
        json!({
            "network": common::evm::CHAIN,
            "account_address": account,
            "multisig_validator_address": validator,
            "signer_id": wallet.address,
        }),
        Some(token),
    )
    .await
}

/// Proposes a fresh operation on the EVM `account` as `wallet`.
async fn create_on_evm(
    base: &str,
    wallet: &common::evm::Wallet,
    token: &str,
    account: &str,
) -> common::Reply {
    let hash = common::evm::fresh_hash(0);
    common::evm::post(
        base,
        "/evm/proposals",
        json!({
            "account_id": format!("evm:{}:{account}", common::evm::CHAIN),
            "signer_id": wallet.address,
            "user_op_hash": format!("0x{}", hex::encode(hash)),
            "nonce": common::evm::fresh_nonce(0).to_string(),
            "ttl_seconds": 3600,
            "payload": "{\"user_operation\":\"opaque\"}",
            "signature": {"kind": "ecdsa", "value": common::evm::sign(wallet, &hash)},
        }),
        Some(token),
    )
    .await
}

#[tokio::test]
#[ignore = "needs Postgres, Anvil and a local Stellar network: scripts/test-e2e.sh"]
async fn a_paused_evm_account_keeps_its_validator_until_unpaused() {
    use common::evm::{
        code_at, configure_validator, finality_window, fresh_hash, mine, set_code, wallet,
    };
    let fresh_address = |round| format!("0x{}", hex::encode(&fresh_hash(round)[12..]));
    // This test's own account and two copies of the fixture validator's code,
    // each configured with `a`. The account first answers 1 (true) to every
    // call, so both validators count as installed; it then becomes a copy of
    // the fixture account whose only installed validator is the second.
    let (account, first, second) = (fresh_address(21), fresh_address(22), fresh_address(23));
    let a = wallet(0x44);
    let validator_code = code_at(&env("EVM_LOCAL_VALIDATOR")).await;
    let account_code = code_at(&env("EVM_LOCAL_ACCOUNT")).await;
    let window = finality_window().await;
    set_code(&account, "0x600160005260206000f3").await;
    for validator in [&first, &second] {
        set_code(validator, &validator_code).await;
        configure_validator(validator, &account, &[&a.address], 1).await;
    }
    mine(1).await;
    drop(window);

    let path = allowlist_path();
    let admin = op(0x68);
    write_allowlist(&path, &[(&admin, &["dashboard:read", "accounts:pause"])]);
    let base = start(&path).await;
    let ops = login(&base, &admin).await;
    let token = common::evm::session(&base, &a).await;
    let account_id = format!("evm:{}:{account}", common::evm::CHAIN);

    let registered = register_evm(&base, &a, &token, &account, &first).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    let paused = call(
        &base,
        "POST",
        &format!("/operator/accounts/{account_id}/pause"),
        Some(json!({"reason": "incident 3"})),
        Some(&ops),
        None,
    )
    .await;
    assert_eq!(paused.status, StatusCode::OK, "{}", paused.body);

    let same = register_evm(&base, &a, &token, &account, &first).await;
    assert_eq!(same.status, StatusCode::OK, "{}", same.body);
    let detail = call(
        &base,
        "GET",
        &format!("/operator/accounts/{account_id}"),
        None,
        Some(&ops),
        None,
    )
    .await;
    assert_eq!(
        detail.body["paused_reason"], "incident 3",
        "the account stays paused: {}",
        detail.body
    );
    let both_installed = register_evm(&base, &a, &token, &account, &second).await;
    assert_eq!(
        both_installed.status,
        StatusCode::CONFLICT,
        "{}",
        both_installed.body
    );
    assert_eq!(both_installed.body["code"], "account_settings_conflict");

    // The account uninstalls the first validator: only the second is left.
    let slot = format!("0x{:0>64}", &second[2..]);
    let window = finality_window().await;
    set_code(&account, &account_code).await;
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
    mine(1).await;
    drop(window);

    let refused = register_evm(&base, &a, &token, &account, &second).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "GUARDIAN_ACCOUNT_PAUSED");
    assert_eq!(refused.body["meta"]["paused_reason"], "incident 3");
    // The stored validator is still the first: a create reads it, finds it
    // uninstalled and stops before the pause is looked at.
    let stored = create_on_evm(&base, &a, &token, &account).await;
    assert_eq!(stored.status, StatusCode::BAD_REQUEST, "{}", stored.body);
    assert_eq!(stored.body["code"], "evm_validator_not_installed");

    let unpaused = call(
        &base,
        "POST",
        &format!("/operator/accounts/{account_id}/unpause"),
        Some(json!({})),
        Some(&ops),
        None,
    )
    .await;
    assert_eq!(unpaused.status, StatusCode::OK, "{}", unpaused.body);
    let moved = register_evm(&base, &a, &token, &account, &second).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    assert_eq!(moved.body["multisig_validator_address"], second.as_str());
    assert_eq!(moved.body["created_at"], registered.body["created_at"]);
    let created = create_on_evm(&base, &a, &token, &account).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    assert_eq!(
        created.body["signer_snapshot"]["multisig_validator_address"],
        second.as_str()
    );
}
