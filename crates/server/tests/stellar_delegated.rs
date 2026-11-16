// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use common::wallet::Wallet;
use common::*;
use coordinator_stellar::encoding::encode_base64;
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn wallet() -> Wallet {
    Wallet::from_env("STELLAR_LOCAL_WALLET_SECRET")
}

fn account_id_of(env_name: &str) -> String {
    format!("stellar:{NETWORK}:{}", env(env_name))
}

async fn wallet_login(base: &str, wallet: &Wallet, cookie: Option<&str>) -> Reply {
    let challenge = open_challenge(base, &wallet.signer_id()).await;
    let proof = wallet.sep53_proof(&message(&challenge));
    verify(
        base,
        proof_body(&wallet.signer_id(), &challenge, "delegated", proof),
        cookie,
    )
    .await
}

async fn wallet_session(base: &str, wallet: &Wallet) -> String {
    let reply = wallet_login(base, wallet, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    token_of(&reply.set_cookie.unwrap())
}

fn unfunded_wallet() -> Wallet {
    let mut seed = [0u8; 32];
    seed[..16].copy_from_slice(
        &std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            .to_be_bytes(),
    );
    seed[16..].copy_from_slice(&Sha256::digest(b"unfunded")[..16]);
    Wallet::from_seed(seed)
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn wallet_signs_in_registers_and_lists() {
    let base = start().await;
    let wallet = wallet();
    let reply = wallet_login(&base, &wallet, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["signer_kind"], "delegated");
    assert_eq!(signer_ids(&reply.body), vec![wallet.signer_id()]);
    let token = token_of(&reply.set_cookie.unwrap());

    let registered = post(
        &base,
        "/stellar/accounts",
        json!({
            "network": NETWORK,
            "account_address": env("STELLAR_LOCAL_DELEGATED_ACCOUNT"),
            "signer_id": wallet.signer_id(),
        }),
        Some(&token),
    )
    .await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    assert_eq!(registered.body["signer_rule_ids"], json!([0]));

    let listed = get(
        &base,
        &format!(
            "/stellar/proposals?account_id={}",
            account_id_of("STELLAR_LOCAL_DELEGATED_ACCOUNT")
        ),
        &token,
    )
    .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn multikey_wallet_is_refused() {
    let base = start().await;
    let wallet = Wallet::from_env("STELLAR_LOCAL_MULTIKEY_WALLET_SECRET");
    let a = key(0x44);
    let token = session(&base, &a).await;
    let challenge = open_challenge(&base, &wallet.signer_id()).await;
    let body = proof_body(
        &wallet.signer_id(),
        &challenge,
        "delegated",
        wallet.sep53_proof(&message(&challenge)),
    );
    for _ in 0..2 {
        let reply = verify(&base, body.clone(), Some(&token)).await;
        assert_code(
            &reply,
            StatusCode::BAD_REQUEST,
            "stellar_signer_unsupported",
        );
        assert_eq!(reply.body["meta"]["reason"], "classic_account_multikey");
        assert_eq!(reply.body["meta"]["signer_id"], wallet.signer_id());
        assert!(reply.set_cookie.is_none());
    }
    let held = login(&base, &a, Some(&token)).await;
    assert_eq!(held.status, StatusCode::OK, "{}", held.body);
    assert!(
        held.set_cookie.is_none(),
        "the session's token did not rotate"
    );
    assert_eq!(
        signer_ids(&held.body),
        vec![a.signer_id.clone()],
        "the refused join added no signer, and the repeated refusal shows the challenge stayed unconsumed"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn missing_classic_account_is_refused() {
    let base = start().await;
    let wallet = unfunded_wallet();
    let reply = wallet_login(&base, &wallet, None).await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "stellar_signer_unsupported",
    );
    assert_eq!(reply.body["meta"]["reason"], "classic_account_not_found");
    assert!(reply.set_cookie.is_none());
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn sep53_refusals() {
    let base = start().await;
    let wallet = wallet();
    let challenge = open_challenge(&base, &wallet.signer_id()).await;
    let message = message(&challenge);
    let other = unfunded_wallet();
    let unprefixed: [u8; 32] = Sha256::digest(&message).into();
    let mut without_newline = b"Stellar Signed Message:".to_vec();
    without_newline.extend(&message);
    let refused = [
        encode_base64(&wallet.sign(&message)),
        encode_base64(&wallet.sign(&unprefixed)),
        encode_base64(&wallet.sign(&Sha256::digest(&without_newline))),
        other.sep53_proof(&message),
    ];
    for proof in refused {
        let reply = verify(
            &base,
            proof_body(&wallet.signer_id(), &challenge, "delegated", proof),
            None,
        )
        .await;
        assert_code(&reply, StatusCode::UNAUTHORIZED, "authentication_failed");
    }
    let reply = verify(
        &base,
        proof_body(
            &wallet.signer_id(),
            &challenge,
            "delegated",
            encode_base64(&[0; 65]),
        ),
        None,
    )
    .await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_input");

    let reply = verify(
        &base,
        proof_body(
            &wallet.signer_id(),
            &challenge,
            "delegated",
            wallet.sep53_proof(&message),
        ),
        None,
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "refused proofs left the challenge usable: {}",
        reply.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn delegated_contract_id_is_refused_at_challenge_and_verify() {
    let base = start().await;
    let contract_id = format!("delegated:{}", env("STELLAR_LOCAL_PASSKEY_ACCOUNT"));
    let reply = challenge_for(&base, &contract_id).await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "stellar_signer_unsupported",
    );
    assert_eq!(
        reply.body["meta"]["reason"],
        "delegated_address_unsupported"
    );

    let wallet = wallet();
    let challenge = open_challenge(&base, &wallet.signer_id()).await;
    let reply = verify(
        &base,
        proof_body(
            &contract_id,
            &challenge,
            "delegated",
            wallet.sep53_proof(&message(&challenge)),
        ),
        None,
    )
    .await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "stellar_signer_unsupported",
    );
    assert_eq!(
        reply.body["meta"]["reason"],
        "delegated_address_unsupported"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn proof_kind_must_match_the_id() {
    let base = start().await;
    let wallet = wallet();
    let challenge = open_challenge(&base, &wallet.signer_id()).await;
    for kind in ["ed25519", "webauthn"] {
        let reply = verify(
            &base,
            proof_body(
                &wallet.signer_id(),
                &challenge,
                kind,
                wallet.sep53_proof(&message(&challenge)),
            ),
            None,
        )
        .await;
        assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_input");
    }
    let a = key(0x44);
    let challenge = open_challenge(&base, &a.signer_id).await;
    let reply = verify(
        &base,
        proof_body(
            &a.signer_id,
            &challenge,
            "delegated",
            wallet.sep53_proof(&message(&challenge)),
        ),
        None,
    )
    .await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_input");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn rpc_failure_at_sign_in_leaves_the_challenge_open() {
    let healthy = start().await;
    let broken = start_with(StartOptions {
        stellar_rpc_urls: vec!["http://127.0.0.1:9/rpc".into()],
        ..StartOptions::default()
    })
    .await;
    let wallet = wallet();
    let challenge = open_challenge(&healthy, &wallet.signer_id()).await;
    let body = proof_body(
        &wallet.signer_id(),
        &challenge,
        "delegated",
        wallet.sep53_proof(&message(&challenge)),
    );
    let failed = verify(&broken, body.clone(), None).await;
    assert_code(&failed, StatusCode::BAD_GATEWAY, "rpc_unavailable");
    assert!(failed.set_cookie.is_none());
    let retried = verify(&healthy, body, None).await;
    assert_eq!(
        retried.status,
        StatusCode::OK,
        "the failed read left the challenge unconsumed: {}",
        retried.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn full_session_join_by_missing_account_reports_the_account() {
    let base = start().await;
    let first = key(0x60);
    let mut token = token_of(&login(&base, &first, None).await.set_cookie.unwrap());
    let mut signers = vec![first.signer_id.clone()];
    for seed in 0x61..0x70 {
        let joined = login(&base, &key(seed), Some(&token)).await;
        assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
        token = token_of(&joined.set_cookie.unwrap());
        signers = signer_ids(&joined.body);
    }
    assert_eq!(signers.len(), 16);

    let missing = unfunded_wallet();
    let reply = wallet_login(&base, &missing, Some(&token)).await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "stellar_signer_unsupported",
    );
    assert_eq!(reply.body["meta"]["reason"], "classic_account_not_found");
    assert!(reply.set_cookie.is_none());

    let held = login(&base, &first, Some(&token)).await;
    assert_eq!(held.status, StatusCode::OK, "{}", held.body);
    assert_eq!(
        signer_ids(&held.body),
        signers,
        "the session did not change"
    );
}

use common::stellar_submit::{
    Applied, Prepared, Version, classic_op, delegated_entry, entry_base64, prepare_transfer,
};
use coordinator_stellar::ids::{ContractAddress, network_id};
use stellar_xdr::{
    InvokeHostFunctionResult, MuxedAccount, OperationBody, ScVal, SetOptionsOp,
    SorobanAuthorizationEntry, SorobanAuthorizedInvocation, SorobanCredentials, Uint256,
};

fn local_network() -> [u8; 32] {
    network_id(&env("STELLAR_LOCAL_PASSPHRASE"))
}

fn contract_of(env_name: &str) -> ContractAddress {
    ContractAddress::parse(&env(env_name)).unwrap()
}

fn fresh_nonce() -> i64 {
    static COUNTER: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    (nanos >> 4) + COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn delegated_signature(entry: &SorobanAuthorizationEntry) -> Value {
    json!({"kind": "delegated", "value": entry_base64(entry)})
}

async fn register_on(base: &str, cookie: &str, signer_id: &str, account_env: &str) {
    let reply = post(
        base,
        "/stellar/accounts",
        json!({"network": NETWORK, "account_address": env(account_env), "signer_id": signer_id}),
        Some(cookie),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
}

struct Facts {
    digest: [u8; 32],
    expiration: u32,
    nonce: i64,
    entry_xdr: String,
}

async fn random_facts() -> Facts {
    Facts {
        digest: common::stellar::random_digest(),
        expiration: latest_ledger().await + 1_000,
        nonce: fresh_nonce(),
        entry_xdr: encode_base64(b"opaque unsigned authorization entry"),
    }
}

fn prepared_facts(prepared: &Prepared) -> Facts {
    Facts {
        digest: prepared.digest,
        expiration: prepared.expiration(),
        nonce: prepared.nonce(),
        entry_xdr: prepared.auth_entry_xdr(),
    }
}

async fn create_on(
    base: &str,
    account_env: &str,
    signer_id: &str,
    cookie: &str,
    facts: &Facts,
    signature: Value,
) -> Reply {
    post(
        base,
        "/stellar/proposals",
        json!({
            "account_id": account_id_of(account_env),
            "signer_id": signer_id,
            "context_rule_id": 0,
            "nonce": facts.nonce.to_string(),
            "signature_expiration_ledger": facts.expiration,
            "auth_digest": hex::encode(facts.digest),
            "auth_entry_xdr": facts.entry_xdr,
            "payload": "{\"kind\":\"stellar_multisig_proposal\"}",
            "signature": signature,
        }),
        Some(cookie),
    )
    .await
}

async fn approve_on(
    base: &str,
    account_env: &str,
    id: &str,
    signer_id: &str,
    cookie: &str,
    signature: Value,
) -> Reply {
    post(
        base,
        &format!("/stellar/proposals/{id}/approve"),
        json!({"account_id": account_id_of(account_env), "signer_id": signer_id, "signature": signature}),
        Some(cookie),
    )
    .await
}

async fn proposal_of(base: &str, account_env: &str, id: &str, cookie: &str) -> Reply {
    get(
        base,
        &format!(
            "/stellar/proposals/{id}?account_id={}",
            account_id_of(account_env)
        ),
        cookie,
    )
    .await
}

async fn bundle_of(base: &str, account_env: &str, id: &str, cookie: &str) -> Value {
    let reply = get(
        base,
        &format!(
            "/stellar/proposals/{id}/executable?account_id={}",
            account_id_of(account_env)
        ),
        cookie,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body
}

async fn signature_count(base: &str, account_env: &str, id: &str, cookie: &str) -> usize {
    let reply = proposal_of(base, account_env, id, cookie).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body["signatures"].as_array().unwrap().len()
}

struct CoSign {
    base: String,
    a: Key,
    a_cookie: String,
    wallet: Wallet,
    wallet_cookie: String,
    account_env: &'static str,
}

async fn co_sign(account_env: &'static str, wallet: Wallet) -> CoSign {
    let base = start().await;
    let a = key(0x44);
    let a_cookie = session(&base, &a).await;
    register_on(&base, &a_cookie, &a.signer_id, account_env).await;
    let wallet_cookie = wallet_session(&base, &wallet).await;
    CoSign {
        base,
        a,
        a_cookie,
        wallet,
        wallet_cookie,
        account_env,
    }
}

impl CoSign {
    async fn proposal(&self, facts: &Facts) -> String {
        let reply = create_on(
            &self.base,
            self.account_env,
            &self.a.signer_id,
            &self.a_cookie,
            facts,
            common::stellar::ed25519(&self.a, &facts.digest),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.body["proposal_id"].as_str().unwrap().to_owned()
    }

    fn entry(
        &self,
        facts: &Facts,
        nonce: i64,
        expiration: u32,
        version: Version,
    ) -> SorobanAuthorizationEntry {
        delegated_entry(
            &self.wallet,
            &contract_of(self.account_env),
            &facts.digest,
            nonce,
            expiration,
            version,
            local_network(),
        )
    }

    async fn approve(&self, id: &str, signature: Value) -> Reply {
        approve_on(
            &self.base,
            self.account_env,
            id,
            &self.wallet.signer_id(),
            &self.wallet_cookie,
            signature,
        )
        .await
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn delegated_approval_and_bundle() {
    let m = co_sign("STELLAR_LOCAL_DELEGATED_ACCOUNT", wallet()).await;
    let facts = random_facts().await;
    let id = m.proposal(&facts).await;
    let entry = m.entry(&facts, fresh_nonce(), facts.expiration, Version::V1);
    let reply = m.approve(&id, delegated_signature(&entry)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let wallet_signature = reply.body["signatures"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["signer_id"] == m.wallet.signer_id().as_str())
        .cloned()
        .unwrap();
    assert_eq!(wallet_signature["kind"], "delegated");
    assert_eq!(wallet_signature["value"], entry_base64(&entry));

    let bundle = bundle_of(&m.base, m.account_env, &id, &m.a_cookie).await;
    let signatures = bundle["signatures"].as_array().unwrap();
    let ed25519 = signatures
        .iter()
        .find(|s| s["signer_id"] == m.a.signer_id.as_str())
        .unwrap();
    assert!(ed25519.get("delegated_auth_entry_xdr").is_none());
    let delegated = signatures
        .iter()
        .find(|s| s["signer_id"] == m.wallet.signer_id().as_str())
        .unwrap();
    assert_eq!(delegated["auth_payload_value"], "");
    assert_eq!(delegated["delegated_auth_entry_xdr"], entry_base64(&entry));
    assert!(delegated["signer_xdr"].as_str().is_some());
}

fn with_signature(
    entry: &SorobanAuthorizationEntry,
    signature: [u8; 64],
) -> SorobanAuthorizationEntry {
    let mut entry = entry.clone();
    let (SorobanCredentials::Address(credentials) | SorobanCredentials::AddressV2(credentials)) =
        &mut entry.credentials
    else {
        unreachable!()
    };
    let ScVal::Vec(Some(elements)) = &mut credentials.signature else {
        unreachable!()
    };
    let mut items = elements.to_vec();
    let ScVal::Map(Some(map)) = &mut items[0] else {
        unreachable!()
    };
    let mut pairs = map.to_vec();
    pairs[1].val = ScVal::Bytes(signature.to_vec().try_into().unwrap());
    items[0] = ScVal::Map(Some(stellar_xdr::ScMap(pairs.try_into().unwrap())));
    credentials.signature = ScVal::Vec(Some(stellar_xdr::ScVec(items.try_into().unwrap())));
    entry
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn delegated_approval_refusals() {
    let m = co_sign("STELLAR_LOCAL_DELEGATED_ACCOUNT", wallet()).await;
    let facts = random_facts().await;
    let id = m.proposal(&facts).await;
    let reason = |reply: &Reply| reply.body["meta"]["reason"].clone();

    let early = m.entry(&facts, fresh_nonce(), facts.expiration - 1, Version::V1);
    let reply = m.approve(&id, delegated_signature(&early)).await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_stellar_proposal");
    assert_eq!(reason(&reply), "delegated_expiration_out_of_range");

    let mut nested = m.entry(&facts, fresh_nonce(), facts.expiration, Version::V1);
    nested.root_invocation.sub_invocations = vec![SorobanAuthorizedInvocation {
        function: nested.root_invocation.function.clone(),
        sub_invocations: Default::default(),
    }]
    .try_into()
    .unwrap();
    let other_digest = Facts {
        digest: common::stellar::random_digest(),
        ..random_facts().await
    };
    let wrong_digest = m.entry(&other_digest, fresh_nonce(), facts.expiration, Version::V1);
    for entry in [nested, wrong_digest] {
        let reply = m.approve(&id, delegated_signature(&entry)).await;
        assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_stellar_proposal");
        assert_eq!(reason(&reply), "delegated_entry_invalid");
    }

    let other_network = delegated_entry(
        &m.wallet,
        &contract_of(m.account_env),
        &facts.digest,
        fresh_nonce(),
        facts.expiration,
        Version::V2,
        network_id("Public Global Stellar Network ; September 2015"),
    );
    let valid = m.entry(&facts, fresh_nonce(), facts.expiration, Version::V1);
    let sep53 = with_signature(
        &valid,
        m.wallet
            .sign(&coordinator_stellar::auth::sep53_hash(&facts.digest)),
    );
    for entry in [other_network, sep53] {
        let reply = m.approve(&id, delegated_signature(&entry)).await;
        assert_code(
            &reply,
            StatusCode::BAD_REQUEST,
            "invalid_proposal_signature",
        );
    }

    let mut source = valid.clone();
    source.credentials = SorobanCredentials::SourceAccount;
    let reply = m.approve(&id, delegated_signature(&source)).await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "stellar_credentials_unsupported",
    );
    assert_eq!(reply.body["meta"]["credentials_type"], "source_account");

    assert_eq!(
        signature_count(&m.base, m.account_env, &id, &m.a_cookie).await,
        1,
        "refused approvals store nothing"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn already_signed_comes_first() {
    let m = co_sign("STELLAR_LOCAL_DELEGATED_ACCOUNT", wallet()).await;
    let facts = random_facts().await;
    let id = m.proposal(&facts).await;
    let entry = m.entry(&facts, fresh_nonce(), facts.expiration, Version::V1);
    let reply = m.approve(&id, delegated_signature(&entry)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let reply = m
        .approve(
            &id,
            json!({"kind": "delegated", "value": encode_base64(b"garbage")}),
        )
        .await;
    assert_code(&reply, StatusCode::CONFLICT, "proposal_already_signed");
}

#[tokio::test]
#[ignore = "needs Postgres and a fresh local Stellar fixture (it merges the mutable wallet away): scripts/test-e2e.sh"]
async fn mutable_wallet_changes_after_sign_in() {
    let m = co_sign(
        "STELLAR_LOCAL_MUTABLE_ACCOUNT",
        Wallet::from_env("STELLAR_LOCAL_MUTABLE_WALLET_SECRET"),
    )
    .await;
    let facts = random_facts().await;
    let id = m.proposal(&facts).await;

    let multikey = classic_op(
        "STELLAR_LOCAL_MUTABLE_WALLET_SECRET",
        OperationBody::SetOptions(SetOptionsOp {
            med_threshold: Some(2),
            ..SetOptionsOp::default()
        }),
    )
    .await;
    assert_eq!(multikey, Applied::Success);
    let entry = m.entry(&facts, fresh_nonce(), facts.expiration, Version::V1);
    let reply = m.approve(&id, delegated_signature(&entry)).await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "stellar_signer_unsupported",
    );
    assert_eq!(reply.body["meta"]["reason"], "classic_account_multikey");

    let source = common::stellar_submit::SourceAccount::from_env();
    let merged = classic_op(
        "STELLAR_LOCAL_MUTABLE_WALLET_SECRET",
        OperationBody::AccountMerge(MuxedAccount::Ed25519(Uint256(source.public_key()))),
    )
    .await;
    assert_eq!(merged, Applied::Success);
    let reply = m.approve(&id, delegated_signature(&entry)).await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "stellar_signer_unsupported",
    );
    assert_eq!(reply.body["meta"]["reason"], "classic_account_not_found");
    assert_eq!(
        signature_count(&m.base, m.account_env, &id, &m.a_cookie).await,
        1
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn delegated_proposals_execute_on_chain() {
    let m = co_sign("STELLAR_LOCAL_DELEGATED_ACCOUNT", wallet()).await;
    let prepared = prepare_transfer(&contract_of(m.account_env), 10_000_000).await;
    let facts = prepared_facts(&prepared);
    let id = m.proposal(&facts).await;
    let nonce = fresh_nonce();
    let entry = m.entry(&facts, nonce, facts.expiration, Version::V1);
    let reply = m.approve(&id, delegated_signature(&entry)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);

    let bundle = bundle_of(&m.base, m.account_env, &id, &m.a_cookie).await;
    let account_entry = prepared.signed(&bundle);
    let resources = prepared
        .resources(&[account_entry.clone(), entry.clone()])
        .await;
    assert_eq!(
        prepared
            .submit(vec![account_entry.clone()], &resources)
            .await,
        Applied::Failed(Some(InvokeHostFunctionResult::Trapped)),
        "without the delegated entry the host has no authorization for G"
    );
    assert_eq!(
        signature_count(&m.base, m.account_env, &id, &m.a_cookie).await,
        2
    );
    assert_eq!(
        prepared
            .submit(vec![account_entry, entry], &resources)
            .await,
        Applied::Success
    );
    assert_code(
        &proposal_of(&m.base, m.account_env, &id, &m.a_cookie).await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );

    let next = random_facts().await;
    let next_id = m.proposal(&next).await;
    let reused = m.entry(&next, nonce, next.expiration, Version::V1);
    let reply = m.approve(&next_id, delegated_signature(&reused)).await;
    assert_code(&reply, StatusCode::CONFLICT, "stellar_nonce_consumed");
    assert_eq!(reply.body["meta"]["address"], m.wallet.address);
    assert_eq!(reply.body["meta"]["nonce"], nonce.to_string());
    assert_eq!(
        signature_count(&m.base, m.account_env, &next_id, &m.a_cookie).await,
        1,
        "the refused approval stored nothing"
    );

    let wallet_only = "STELLAR_LOCAL_WALLET_ONLY_ACCOUNT";
    register_on(
        &m.base,
        &m.wallet_cookie,
        &m.wallet.signer_id(),
        wallet_only,
    )
    .await;
    let prepared = prepare_transfer(&contract_of(wallet_only), 10_000_000).await;
    let facts = prepared_facts(&prepared);
    let entry = delegated_entry(
        &m.wallet,
        &contract_of(wallet_only),
        &facts.digest,
        fresh_nonce(),
        facts.expiration,
        Version::V2,
        local_network(),
    );
    let created = create_on(
        &m.base,
        wallet_only,
        &m.wallet.signer_id(),
        &m.wallet_cookie,
        &facts,
        delegated_signature(&entry),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let id = created.body["proposal_id"].as_str().unwrap().to_owned();
    let bundle = bundle_of(&m.base, wallet_only, &id, &m.wallet_cookie).await;
    assert_eq!(
        bundle["signatures"][0]["delegated_auth_entry_xdr"],
        entry_base64(&entry)
    );
    let account_entry = prepared.signed(&bundle);
    let resources = prepared
        .resources(&[account_entry.clone(), entry.clone()])
        .await;
    assert_eq!(
        prepared
            .submit(vec![account_entry, entry], &resources)
            .await,
        Applied::Success
    );
}

async fn listed_digests(base: &str, account_env: &str, cookie: &str) -> Vec<String> {
    let reply = get(
        base,
        &format!(
            "/stellar/proposals?account_id={}",
            account_id_of(account_env)
        ),
        cookie,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["auth_digest"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn delegated_create_refusals() {
    let m = co_sign("STELLAR_LOCAL_DELEGATED_ACCOUNT", wallet()).await;
    let facts = random_facts().await;
    let early = m.entry(&facts, fresh_nonce(), facts.expiration - 1, Version::V1);
    let reply = create_on(
        &m.base,
        m.account_env,
        &m.wallet.signer_id(),
        &m.wallet_cookie,
        &facts,
        delegated_signature(&early),
    )
    .await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_stellar_proposal");
    assert_eq!(
        reply.body["meta"]["reason"],
        "delegated_expiration_out_of_range"
    );
    assert!(
        !listed_digests(&m.base, m.account_env, &m.a_cookie)
            .await
            .contains(&hex::encode(facts.digest)),
        "a refused create stores no proposal"
    );

    let existing = random_facts().await;
    m.proposal(&existing).await;
    let invalid = m.entry(
        &existing,
        fresh_nonce(),
        existing.expiration - 1,
        Version::V1,
    );
    let reply = create_on(
        &m.base,
        m.account_env,
        &m.wallet.signer_id(),
        &m.wallet_cookie,
        &existing,
        delegated_signature(&invalid),
    )
    .await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_stellar_proposal");
    assert_eq!(
        reply.body["meta"]["reason"], "delegated_expiration_out_of_range",
        "the entry is checked before the existing proposal is returned"
    );
}

async fn pause(account_env: &str) {
    use diesel_async::RunQueryDsl;
    let url = coordinator_core::secret::CredentialUrl::new(env("COORDINATOR_TEST_DATABASE_URL"));
    let pool = coordinator_core::storage::build_pool(&url, 1).unwrap();
    let mut conn = pool.get().await.unwrap();
    diesel::sql_query(format!(
        "UPDATE accounts SET paused_at = now(), paused_reason = 'test' WHERE account_id = '{}'",
        account_id_of(account_env)
    ))
    .execute(&mut conn)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn pause_gate_comes_after_the_entry() {
    let m = co_sign("STELLAR_LOCAL_PAUSE_ACCOUNT", wallet()).await;
    let facts = random_facts().await;
    let id = m.proposal(&facts).await;
    pause(m.account_env).await;

    let invalid = m.entry(&facts, fresh_nonce(), facts.expiration - 1, Version::V1);
    let reply = m.approve(&id, delegated_signature(&invalid)).await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_stellar_proposal");

    let valid = m.entry(&facts, fresh_nonce(), facts.expiration, Version::V1);
    let reply = m.approve(&id, delegated_signature(&valid)).await;
    assert_code(&reply, StatusCode::CONFLICT, "GUARDIAN_ACCOUNT_PAUSED");
    assert_eq!(
        signature_count(&m.base, m.account_env, &id, &m.a_cookie).await,
        1
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn delegated_contract_signer_is_unsupported() {
    let base = start().await;
    let a = key(0x44);
    let cookie = session(&base, &a).await;
    let account_env = "STELLAR_LOCAL_AS14_ACCOUNT";
    register_on(&base, &cookie, &a.signer_id, account_env).await;
    let facts = random_facts().await;
    let reply = create_on(
        &base,
        account_env,
        &a.signer_id,
        &cookie,
        &facts,
        common::stellar::ed25519(&a, &facts.digest),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let signers: Vec<(String, String)> = reply.body["rule_snapshot"]["signers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["signer_id"].as_str().unwrap().to_owned(),
                s["kind"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        signers,
        vec![
            (a.signer_id.clone(), "ed25519".to_owned()),
            (
                format!("delegated:{}", env("STELLAR_LOCAL_PASSKEY_ACCOUNT")),
                "unsupported".to_owned()
            ),
        ]
    );
}

mod harness {
    use super::common::stellar_submit::{Version, delegated_entry, entry_base64};
    use super::common::wallet::Wallet;
    use coordinator_stellar::ids::{ContractAddress, network_id};

    #[test]
    fn delegated_entries_match_the_spec_examples() {
        let wallet = Wallet::from_seed([0x11; 32]);
        let digest: [u8; 32] =
            hex::decode("fc68e9f1b27257bb20466516ec66afd0fae32ee2227d258554bc03811f8cc85e")
                .unwrap()
                .try_into()
                .unwrap();
        let network = network_id("Test SDF Network ; September 2015");
        for (version, expected) in [
            (
                Version::V1,
                "AAAAAQAAAAAAAAAA0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAAAAAAKgBQ3yAAAAAQAAAAAQAAAAEAAAARAAAAAQAAAAIAAAAPAAAACnB1YmxpY19rZXkAAAAAAA0AAAAg0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAPAAAACXNpZ25hdHVyZQAAAAAAAA0AAABAxXuHGBiJwdgk0Jnq7ZWWUtvKeIrBOpumEL4eMCkzcfDC2tO7ekPuLr7dgY3DxuHNYw2IV4Ev0/aBBmrkCjreBwAAAAAAAAABAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEAAAAMX19jaGVja19hdXRoAAAAAQAAAA0AAAAg/Gjp8bJyV7sgRmUW7Gav0PrjLuIifSWFVLwDgR+MyF4AAAAA",
            ),
            (
                Version::V2,
                "AAAAAgAAAAAAAAAA0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAAAAAAKgBQ3yAAAAAQAAAAAQAAAAEAAAARAAAAAQAAAAIAAAAPAAAACnB1YmxpY19rZXkAAAAAAA0AAAAg0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAPAAAACXNpZ25hdHVyZQAAAAAAAA0AAABAKCXzbqYqzAJ+UWwcYAUy2/N6p8sDpGgfn35xXYNY7ZQfSvrMS8sqtP9KCXxSb/+8P11QnJaYYCtCr59pcFqVDQAAAAAAAAABAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEAAAAMX19jaGVja19hdXRoAAAAAQAAAA0AAAAg/Gjp8bJyV7sgRmUW7Gav0PrjLuIifSWFVLwDgR+MyF4AAAAA",
            ),
        ] {
            let entry = delegated_entry(
                &wallet,
                &ContractAddress([1; 32]),
                &digest,
                42,
                5_300_000,
                version,
                network,
            );
            assert_eq!(entry_base64(&entry), expected, "{version:?}");
        }
    }
}
