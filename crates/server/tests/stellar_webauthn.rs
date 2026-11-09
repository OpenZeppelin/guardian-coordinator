mod common;

use common::passkey::{FLAG_UP, Form, Passkey, VALID_FLAGS};
use common::*;
use coordinator_stellar::auth::session_webauthn_challenge;
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn passkey() -> Passkey {
    Passkey::p256_a(&env("STELLAR_LOCAL_WEBAUTHN_VERIFIER"))
}

fn passkey_account() -> String {
    env("STELLAR_LOCAL_PASSKEY_ACCOUNT")
}

fn passkey_account_id() -> String {
    format!("stellar:{NETWORK}:{}", passkey_account())
}

async fn challenge_for(base: &str, signer_id: &str) -> Reply {
    post(
        base,
        "/stellar/auth/challenge",
        json!({"network": NETWORK, "signer_id": signer_id}),
        None,
    )
    .await
}

async fn open_challenge(base: &str, signer_id: &str) -> Value {
    let reply = challenge_for(base, signer_id).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body
}

fn proof_body(signer_id: &str, challenge: &Value, kind: &str, value: String) -> Value {
    json!({
        "network": NETWORK,
        "signer_id": signer_id,
        "nonce": challenge["nonce"],
        "proof": {"kind": kind, "value": value},
    })
}

async fn verify(base: &str, body: Value, cookie: Option<&str>) -> Reply {
    post(base, "/stellar/auth/verify", body, cookie).await
}

async fn passkey_login(base: &str, passkey: &Passkey, cookie: Option<&str>) -> Reply {
    let challenge = open_challenge(base, &passkey.signer_id).await;
    let assertion = passkey.assert(&session_webauthn_challenge(&message(&challenge)));
    verify(
        base,
        proof_body(&passkey.signer_id, &challenge, "webauthn", assertion),
        cookie,
    )
    .await
}

fn assert_code(reply: &Reply, status: StatusCode, code: &str) {
    assert_eq!(reply.status, status, "{}", reply.body);
    assert_eq!(reply.body["code"], code, "{}", reply.body);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_signs_in_and_lists() {
    let base = start().await;
    let passkey = passkey();
    let reply = passkey_login(&base, &passkey, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["signer_kind"], "webauthn");
    assert_eq!(signer_ids(&reply.body), vec![passkey.signer_id.clone()]);
    let token = token_of(&reply.set_cookie.expect("a new session sets a cookie"));

    let registered = post(
        &base,
        "/stellar/accounts",
        json!({"network": NETWORK, "account_address": passkey_account(), "signer_id": passkey.signer_id}),
        Some(&token),
    )
    .await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);

    let listed = get(
        &base,
        &format!("/stellar/proposals?account_id={}", passkey_account_id()),
        &token,
    )
    .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_sign_in_refusals() {
    let base = start().await;
    let passkey = passkey();
    let challenge = open_challenge(&base, &passkey.signer_id).await;
    let message = message(&challenge);
    let expected = session_webauthn_challenge(&message);
    let refused = [
        passkey.assert_with(&expected, FLAG_UP, Form::LowS),
        passkey.assert_with(&expected, VALID_FLAGS, Form::HighS),
        passkey.assert(&Sha256::digest(&message)),
        passkey.assert(&[9; 32]),
    ];
    for assertion in refused {
        let reply = verify(
            &base,
            proof_body(&passkey.signer_id, &challenge, "webauthn", assertion),
            None,
        )
        .await;
        assert_code(&reply, StatusCode::UNAUTHORIZED, "authentication_failed");
        assert!(reply.set_cookie.is_none());
    }
    let reply = verify(
        &base,
        proof_body(
            &passkey.signer_id,
            &challenge,
            "webauthn",
            passkey.assert(&expected),
        ),
        None,
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "a refused proof leaves the challenge usable: {}",
        reply.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_proof_kind_must_match_the_id() {
    let base = start().await;
    let passkey = passkey();
    let a = key(0x44);

    let challenge = open_challenge(&base, &passkey.signer_id).await;
    let reply = verify(
        &base,
        proof_body(
            &passkey.signer_id,
            &challenge,
            "ed25519",
            coordinator_stellar::encoding::encode_base64(&[0; 64]),
        ),
        None,
    )
    .await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_input");

    let challenge = open_challenge(&base, &a.signer_id).await;
    let assertion = passkey.assert(&session_webauthn_challenge(&message(&challenge)));
    let reply = verify(
        &base,
        proof_body(&a.signer_id, &challenge, "webauthn", assertion),
        None,
    )
    .await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_input");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_key_data_checks_at_challenge() {
    let base = start().await;
    let verifier = env("STELLAR_LOCAL_WEBAUTHN_VERIFIER");
    let valid = hex::decode(env("STELLAR_LOCAL_PASSKEY_KEY_DATA")).unwrap();
    let mut compressed = valid[..65].to_vec();
    compressed[0] = 0x02;
    let mut off_curve = valid[..65].to_vec();
    off_curve[64] ^= 0x01;
    for key_data in [
        valid[..64].to_vec(),
        [valid.clone(), vec![0; 257 - valid.len()]].concat(),
        compressed,
        off_curve,
    ] {
        let reply = challenge_for(
            &base,
            &format!("external:{verifier}:{}", hex::encode(key_data)),
        )
        .await;
        assert_code(
            &reply,
            StatusCode::BAD_REQUEST,
            "stellar_signer_unsupported",
        );
        assert_eq!(reply.body["meta"]["reason"], "key_data_invalid");
    }
    let reply = challenge_for(
        &base,
        &format!("external:{verifier}:{}", hex::encode(&valid).to_uppercase()),
    )
    .await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_input");
}

fn webauthn(value: String) -> Value {
    json!({"kind": "webauthn", "value": value})
}

async fn passkey_session(base: &str, passkey: &Passkey) -> String {
    let reply = passkey_login(base, passkey, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    token_of(&reply.set_cookie.unwrap())
}

async fn register_passkey_account(base: &str, signer_id: &str, cookie: &str) {
    let reply = post(
        base,
        "/stellar/accounts",
        json!({"network": NETWORK, "account_address": passkey_account(), "signer_id": signer_id}),
        Some(cookie),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
}

async fn create_on_passkey_account(
    base: &str,
    signer_id: &str,
    cookie: &str,
    digest: &[u8; 32],
    signature: Value,
) -> Reply {
    let expiration = latest_ledger().await + 1_000;
    post(
        base,
        "/stellar/proposals",
        json!({
            "account_id": passkey_account_id(),
            "signer_id": signer_id,
            "context_rule_id": 0,
            "nonce": (u64::from_le_bytes(digest[..8].try_into().unwrap()) >> 2).to_string(),
            "signature_expiration_ledger": expiration,
            "auth_digest": hex::encode(digest),
            "auth_entry_xdr": coordinator_stellar::encoding::encode_base64(b"opaque unsigned authorization entry"),
            "payload": "{\"kind\":\"stellar_multisig_proposal\"}",
            "signature": signature,
        }),
        Some(cookie),
    )
    .await
}

async fn approve_with(
    base: &str,
    proposal_id: &str,
    signer_id: &str,
    cookie: &str,
    signature: Value,
) -> Reply {
    post(
        base,
        &format!("/stellar/proposals/{proposal_id}/approve"),
        json!({"account_id": passkey_account_id(), "signer_id": signer_id, "signature": signature}),
        Some(cookie),
    )
    .await
}

async fn signature_count(base: &str, proposal_id: &str, cookie: &str) -> usize {
    let reply = get(
        base,
        &format!(
            "/stellar/proposals/{proposal_id}?account_id={}",
            passkey_account_id()
        ),
        cookie,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body["signatures"].as_array().unwrap().len()
}

struct Mixed {
    base: String,
    a: Key,
    a_cookie: String,
    passkey: Passkey,
    passkey_cookie: String,
}

async fn mixed() -> Mixed {
    let base = start().await;
    let a = key(0x44);
    let a_cookie = session(&base, &a).await;
    register_passkey_account(&base, &a.signer_id, &a_cookie).await;
    let passkey = passkey();
    let passkey_cookie = passkey_session(&base, &passkey).await;
    Mixed {
        base,
        a,
        a_cookie,
        passkey,
        passkey_cookie,
    }
}

async fn created_by_a(m: &Mixed, digest: &[u8; 32]) -> String {
    let reply = create_on_passkey_account(
        &m.base,
        &m.a.signer_id,
        &m.a_cookie,
        digest,
        common::stellar::ed25519(&m.a, digest),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body["proposal_id"].as_str().unwrap().to_owned()
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_approves_and_bundle_carries_the_assertion() {
    let m = mixed().await;
    let digest = common::stellar::random_digest();
    let id = created_by_a(&m, &digest).await;
    let assertion = m.passkey.assert(&digest);
    let reply = approve_with(
        &m.base,
        &id,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        webauthn(assertion.clone()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let kinds: Vec<&str> = reply.body["rule_snapshot"]["signers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["ed25519", "webauthn"]);

    let bundle = get(
        &m.base,
        &format!(
            "/stellar/proposals/{id}/executable?account_id={}",
            passkey_account_id()
        ),
        &m.a_cookie,
    )
    .await;
    assert_eq!(bundle.status, StatusCode::OK, "{}", bundle.body);
    let passkey_signature = bundle.body["signatures"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["signer_id"] == m.passkey.signer_id.as_str())
        .expect("the bundle holds the passkey signature");
    assert_eq!(passkey_signature["kind"], "webauthn");
    assert_eq!(passkey_signature["auth_payload_value"], assertion);
    assert!(passkey_signature["signer_xdr"].as_str().is_some());
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_approval_refusals() {
    let m = mixed().await;
    let digest = common::stellar::random_digest();
    let id = created_by_a(&m, &digest).await;
    let encode = coordinator_stellar::encoding::encode_base64;

    let oversized = common::passkey::sig_data(&[0; 4100], b"{}", &[1; 64]);
    let mut truncated = common::passkey::sig_data(&[0; 37], b"{}", &[1; 64]);
    truncated.truncate(truncated.len() - 8);
    for value in [oversized, truncated] {
        let reply = approve_with(
            &m.base,
            &id,
            &m.passkey.signer_id,
            &m.passkey_cookie,
            webauthn(encode(&value)),
        )
        .await;
        assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_stellar_proposal");
        assert_eq!(reply.body["meta"]["reason"], "webauthn_sig_data_invalid");
    }

    let session_shaped = session_webauthn_challenge(b"Guardian Stellar Session v1\nother");
    for value in [
        m.passkey.assert(&session_shaped),
        m.passkey
            .assert_with(&digest, common::passkey::FLAG_UV, Form::LowS),
        m.passkey.assert_with(&digest, VALID_FLAGS, Form::HighS),
    ] {
        let reply = approve_with(
            &m.base,
            &id,
            &m.passkey.signer_id,
            &m.passkey_cookie,
            webauthn(value),
        )
        .await;
        assert_code(
            &reply,
            StatusCode::BAD_REQUEST,
            "invalid_proposal_signature",
        );
    }

    let reply = approve_with(
        &m.base,
        &id,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        json!({"kind": "ed25519", "value": encode(&[0; 64])}),
    )
    .await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_stellar_proposal");
    assert_eq!(reply.body["meta"]["reason"], "signature_kind_mismatch");

    assert_eq!(
        signature_count(&m.base, &id, &m.a_cookie).await,
        1,
        "refused approvals store nothing"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_and_ed25519_collect_and_execute() {
    use common::stellar_submit::{Applied, prepare_transfer};
    use coordinator_stellar::ids::ContractAddress;
    use stellar_xdr::InvokeHostFunctionResult;

    let m = mixed().await;
    let account = ContractAddress::parse(&passkey_account()).unwrap();
    let prepared = prepare_transfer(&account, 10_000_000).await;
    let digest = prepared.digest;
    let created = post(
        &m.base,
        "/stellar/proposals",
        json!({
            "account_id": passkey_account_id(),
            "signer_id": m.a.signer_id,
            "context_rule_id": 0,
            "nonce": prepared.nonce().to_string(),
            "signature_expiration_ledger": prepared.expiration(),
            "auth_digest": hex::encode(digest),
            "auth_entry_xdr": prepared.auth_entry_xdr(),
            "payload": "{\"kind\":\"stellar_multisig_proposal\"}",
            "signature": common::stellar::ed25519(&m.a, &digest),
        }),
        Some(&m.a_cookie),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let id = created.body["proposal_id"].as_str().unwrap().to_owned();

    let approved = approve_with(
        &m.base,
        &id,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        webauthn(m.passkey.assert(&digest)),
    )
    .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);

    let bundle = get(
        &m.base,
        &format!(
            "/stellar/proposals/{id}/executable?account_id={}",
            passkey_account_id()
        ),
        &m.a_cookie,
    )
    .await;
    assert_eq!(bundle.status, StatusCode::OK, "{}", bundle.body);
    assert_eq!(bundle.body["signatures"].as_array().unwrap().len(), 2);

    let full = prepared.signed(&bundle.body);
    let resources = prepared.resources(&full).await;

    let mut a_only = bundle.body.clone();
    a_only["signatures"] = json!(
        bundle.body["signatures"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["signer_id"] == m.a.signer_id.as_str())
            .cloned()
            .collect::<Vec<_>>()
    );
    let refused = prepared.submit(prepared.signed(&a_only), &resources).await;
    assert_eq!(
        refused,
        Applied::Failed(Some(InvokeHostFunctionResult::Trapped)),
        "one signature traps in __check_auth: the threshold is 2, and the same resources succeed with both signatures below"
    );
    assert_eq!(
        signature_count(&m.base, &id, &m.a_cookie).await,
        2,
        "the proposal stays active after a failed submission"
    );

    assert_eq!(prepared.submit(full, &resources).await, Applied::Success);
    let after = get(
        &m.base,
        &format!(
            "/stellar/proposals/{id}?account_id={}",
            passkey_account_id()
        ),
        &m.a_cookie,
    )
    .await;
    assert_code(&after, StatusCode::NOT_FOUND, "proposal_not_found");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn approval_assertion_is_not_a_sign_in_proof() {
    let m = mixed().await;
    let challenge = open_challenge(&m.base, &m.passkey.signer_id).await;
    let digest: [u8; 32] = Sha256::digest(message(&challenge)).into();

    let id = created_by_a(&m, &digest).await;
    let assertion = m.passkey.assert(&digest);
    let approved = approve_with(
        &m.base,
        &id,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        webauthn(assertion.clone()),
    )
    .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    assert_eq!(approved.body["auth_digest"], hex::encode(digest));

    let reply = verify(
        &m.base,
        proof_body(&m.passkey.signer_id, &challenge, "webauthn", assertion),
        None,
    )
    .await;
    assert_code(&reply, StatusCode::UNAUTHORIZED, "authentication_failed");
    assert_eq!(signature_count(&m.base, &id, &m.a_cookie).await, 2);

    let tagged = m
        .passkey
        .assert(&session_webauthn_challenge(&message(&challenge)));
    let control = verify(
        &m.base,
        proof_body(&m.passkey.signer_id, &challenge, "webauthn", tagged),
        None,
    )
    .await;
    assert_eq!(
        control.status,
        StatusCode::OK,
        "the same challenge accepts the tagged proof, so the refusal was the challenge form: {}",
        control.body
    );
}

async fn listed_digests(base: &str, cookie: &str) -> Vec<String> {
    let reply = get(
        base,
        &format!("/stellar/proposals?account_id={}", passkey_account_id()),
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
async fn passkey_proposes() {
    let m = mixed().await;
    let digest = common::stellar::random_digest();
    let reply = create_on_passkey_account(
        &m.base,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        &digest,
        webauthn(m.passkey.assert(&digest)),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["proposer"], m.passkey.signer_id.as_str());
    assert_eq!(
        common::stellar::signers_of(&reply.body),
        vec![m.passkey.signer_id.clone()]
    );
    assert_eq!(reply.body["signatures"][0]["kind"], "webauthn");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_create_refusals() {
    let m = mixed().await;
    let digest = common::stellar::random_digest();
    let refused = create_on_passkey_account(
        &m.base,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        &digest,
        webauthn(
            m.passkey
                .assert_with(&digest, common::passkey::FLAG_UV, Form::LowS),
        ),
    )
    .await;
    assert_code(
        &refused,
        StatusCode::BAD_REQUEST,
        "invalid_proposal_signature",
    );

    let oversized = common::passkey::sig_data(&[0; 4100], b"{}", &[1; 64]);
    let refused = create_on_passkey_account(
        &m.base,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        &digest,
        webauthn(coordinator_stellar::encoding::encode_base64(&oversized)),
    )
    .await;
    assert_code(
        &refused,
        StatusCode::BAD_REQUEST,
        "invalid_stellar_proposal",
    );
    assert_eq!(refused.body["meta"]["reason"], "webauthn_sig_data_invalid");

    assert!(
        !listed_digests(&m.base, &m.a_cookie)
            .await
            .contains(&hex::encode(digest)),
        "a refused create stores no proposal"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_create_of_existing_proposal_returns_it_unchanged() {
    let m = mixed().await;
    let digest = common::stellar::random_digest();
    let first = create_on_passkey_account(
        &m.base,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        &digest,
        webauthn(m.passkey.assert(&digest)),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let again = create_on_passkey_account(
        &m.base,
        &m.a.signer_id,
        &m.a_cookie,
        &digest,
        common::stellar::ed25519(&m.a, &digest),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert_eq!(again.body["proposal_id"], first.body["proposal_id"]);
    assert_eq!(
        common::stellar::signers_of(&again.body),
        vec![m.passkey.signer_id.clone()],
        "PROP-16: the second create stores no signature"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn create_refuses_a_signer_not_in_the_rule() {
    let m = mixed().await;
    let outsider = Passkey::p256_b(&env("STELLAR_LOCAL_WEBAUTHN_VERIFIER"));
    let cookie = passkey_session(&m.base, &outsider).await;
    let digest = common::stellar::random_digest();
    let reply = create_on_passkey_account(
        &m.base,
        &outsider.signer_id,
        &cookie,
        &digest,
        webauthn(outsider.assert(&digest)),
    )
    .await;
    assert_code(&reply, StatusCode::FORBIDDEN, "signer_not_authorized");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn create_refuses_a_signer_whose_kind_changed() {
    let m = mixed().await;
    let restarted = start_with_webauthn_allowlist(&[]).await;
    let digest = common::stellar::random_digest();
    let reply = create_on_passkey_account(
        &restarted,
        &m.passkey.signer_id,
        &m.passkey_cookie,
        &digest,
        webauthn(m.passkey.assert(&digest)),
    )
    .await;
    assert_code(&reply, StatusCode::FORBIDDEN, "signer_not_authorized");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn snapshot_shows_the_unsupported_signer() {
    let m = mixed().await;
    let restarted = start_with_webauthn_allowlist(&[]).await;
    let digest = common::stellar::random_digest();
    let reply = create_on_passkey_account(
        &restarted,
        &m.a.signer_id,
        &m.a_cookie,
        &digest,
        common::stellar::ed25519(&m.a, &digest),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let kinds: Vec<&str> = reply.body["rule_snapshot"]["signers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["ed25519", "unsupported"]);
}

mod harness {
    use super::common::stellar_submit::{
        auth_digest, auth_payload, in_host_order, signature_payload,
    };
    use coordinator_stellar::encoding::{decode_canonical_base64, decode_xdr};
    use coordinator_stellar::ids::network_id;
    use serde_json::Value;
    use stellar_xdr::{ScVal, SorobanAuthorizationEntry, WriteXdr};

    fn b64_xdr<T: stellar_xdr::ReadXdr>(value: &Value) -> T {
        decode_xdr(&decode_canonical_base64(value.as_str().unwrap()).unwrap()).unwrap()
    }

    fn vectors() -> Value {
        serde_json::from_str(include_str!(
            "../../stellar/tests/vectors/guardian-stellar-test-vectors.json"
        ))
        .unwrap()
    }

    fn case(vectors: &Value, group: &str, id: &str) -> Value {
        vectors[group]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing"))
            .clone()
    }

    #[test]
    fn digest_matches_the_spec_example() {
        let vectors = vectors();
        let case = case(&vectors, "auth_digests", "auth_digests/v2-single-transfer");
        let entry: SorobanAuthorizationEntry = b64_xdr(&case["input"]["auth_entry_xdr"]);
        let payload = signature_payload(
            network_id(case["input"]["network_passphrase"].as_str().unwrap()),
            &entry,
        );
        assert_eq!(hex::encode(payload), case["expected"]["signature_payload"]);
        assert_eq!(
            hex::encode(auth_digest(&payload, &[0])),
            case["expected"]["auth_digest"]
        );
    }

    #[test]
    fn host_order_matches_the_spec_cases() {
        let vectors = vectors();
        for id in [
            "auth_payloads/host-order-sorted",
            "auth_payloads/host-order-external-first",
            "auth_payloads/host-order-xdr-byte-order",
            "auth_payloads/host-order-duplicate-key",
        ] {
            let case = case(&vectors, "auth_payloads", id);
            let ScVal::Map(Some(map)) = b64_xdr::<ScVal>(&case["input"]["signers_map_xdr"]) else {
                panic!("{id}: not a map");
            };
            assert_eq!(
                in_host_order(&map),
                case["expected"]["in_host_order"],
                "{id}"
            );
        }
    }

    #[test]
    fn auth_payload_matches_the_spec_encodings() {
        let vectors = vectors();
        let mut checked = 0;
        for case in vectors["auth_payloads"].as_array().unwrap() {
            let Some(expected) = case["expected"]["auth_payload_xdr"].as_str() else {
                continue;
            };
            let input = &case["input"];
            let ids: Vec<u32> = input["context_rule_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_u64().unwrap() as u32)
                .collect();
            let signers = input["signers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    (
                        b64_xdr::<ScVal>(&s["signer_xdr"]),
                        hex::decode(s["value"].as_str().unwrap()).unwrap(),
                    )
                })
                .collect();
            let encoded = auth_payload(&ids, signers)
                .to_xdr(stellar_xdr::Limits::none())
                .unwrap();
            assert_eq!(
                coordinator_stellar::encoding::encode_base64(&encoded),
                expected,
                "{}",
                case["id"]
            );
            checked += 1;
        }
        assert_eq!(checked, 12);
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn passkey_joins_an_ed25519_session() {
    let base = start().await;
    let a = key(0x44);
    let first = login(&base, &a, None).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let t0 = token_of(&first.set_cookie.unwrap());
    let passkey = passkey();

    let joined = passkey_login(&base, &passkey, Some(&t0)).await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
    assert_eq!(
        signer_ids(&joined.body),
        vec![a.signer_id.clone(), passkey.signer_id.clone()]
    );
    assert_eq!(joined.body["expires_at"], first.body["expires_at"]);
    let t1 = token_of(&joined.set_cookie.expect("a join rotates the token"));
    assert_ne!(t0, t1);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn refused_passkey_join_changes_nothing() {
    let base = start().await;
    let a = key(0x44);
    let t0 = token_of(&login(&base, &a, None).await.set_cookie.unwrap());
    let passkey = passkey();
    let challenge = open_challenge(&base, &passkey.signer_id).await;
    let expected = session_webauthn_challenge(&message(&challenge));

    let refused = verify(
        &base,
        proof_body(
            &passkey.signer_id,
            &challenge,
            "webauthn",
            passkey.assert_with(&expected, VALID_FLAGS, Form::HighS),
        ),
        Some(&t0),
    )
    .await;
    assert_code(&refused, StatusCode::UNAUTHORIZED, "authentication_failed");
    assert!(refused.set_cookie.is_none());

    let still = login(&base, &a, Some(&t0)).await;
    assert_eq!(still.status, StatusCode::OK, "{}", still.body);
    assert!(still.set_cookie.is_none(), "the token was not rotated");
    assert_eq!(signer_ids(&still.body), vec![a.signer_id.clone()]);

    let retried = verify(
        &base,
        proof_body(
            &passkey.signer_id,
            &challenge,
            "webauthn",
            passkey.assert(&expected),
        ),
        Some(&t0),
    )
    .await;
    assert_eq!(
        retried.status,
        StatusCode::OK,
        "the refused join left its challenge usable: {}",
        retried.body
    );
    assert_eq!(signer_ids(&retried.body).len(), 2);
}
