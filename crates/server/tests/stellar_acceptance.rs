// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use common::passkey::Passkey;
use common::rpc_proxy::{Mode, RpcProxy};
use common::stellar::{ed25519, random_digest};
use common::stellar_submit::{
    Applied, Prepared, SourceAccount, Version, amount, auth_digest, call, deploy_account,
    entry_base64, external_signer, fund, native_asset, no_policies, prepare, signature_payload,
    threshold_policy, transfer, vec_of, view,
};
use common::*;
use coordinator_core::limits::RateLimitConfig;
use coordinator_stellar::auth::session_webauthn_challenge;
use coordinator_stellar::encoding::encode_base64;
use coordinator_stellar::ids::{ContractAddress, network_id};
use ed25519_dalek::{Signer, SigningKey};
use reqwest::StatusCode;
use serde_json::{Value, json};
use stellar_xdr::{
    InvokeHostFunctionResult, ScString, ScVal, SorobanAddressCredentials,
    SorobanAuthorizationEntry, SorobanAuthorizedFunction, SorobanAuthorizedInvocation,
    SorobanCredentials, VecM,
};

const XLM: i64 = 10_000_000;
const OTHER_NETWORK: &str = "stellar-other";

struct Account {
    base: String,
    address: String,
}

struct Facts {
    digest: [u8; 32],
    expiration: u32,
    nonce: i64,
    entry_xdr: String,
    payload: String,
}

fn fresh_nonce() -> i64 {
    static COUNTER: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    (nanos >> 4) + COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn fresh_key() -> Key {
    let signing = SigningKey::from_bytes(&random_digest());
    Key {
        signer_id: format!(
            "external:{}:{}",
            env("STELLAR_LOCAL_ED25519_VERIFIER"),
            hex::encode(signing.verifying_key().as_bytes())
        ),
        signing,
    }
}

const PAYLOAD: &str = "{\"kind\":\"stellar_multisig_proposal\"}";

async fn opaque_facts() -> Facts {
    Facts {
        digest: random_digest(),
        expiration: latest_ledger().await + 1_000,
        nonce: fresh_nonce(),
        entry_xdr: encode_base64(b"opaque unsigned authorization entry"),
        payload: PAYLOAD.to_owned(),
    }
}

fn prepared_facts(prepared: &Prepared) -> Facts {
    Facts {
        digest: prepared.digest,
        expiration: prepared.expiration(),
        nonce: prepared.nonce(),
        entry_xdr: prepared.auth_entry_xdr(),
        payload: PAYLOAD.to_owned(),
    }
}

fn webauthn(assertion: String) -> Value {
    json!({"kind": "webauthn", "value": assertion})
}

fn id_of(reply: &Reply) -> String {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body["proposal_id"].as_str().unwrap().to_owned()
}

fn listed_ids(reply: &Reply) -> Vec<String> {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["proposal_id"].as_str().unwrap().to_owned())
        .collect()
}

impl Account {
    fn fixture(base: &str, env_name: &str) -> Self {
        Self {
            base: base.to_owned(),
            address: env(env_name),
        }
    }

    fn deployed(base: &str, address: &ContractAddress) -> Self {
        Self {
            base: base.to_owned(),
            address: address.to_strkey(),
        }
    }

    fn id(&self) -> String {
        format!("stellar:{NETWORK}:{}", self.address)
    }

    async fn register(&self, signer_id: &str, cookie: &str) -> Reply {
        post(
            &self.base,
            "/stellar/accounts",
            json!({"network": NETWORK, "account_address": self.address, "signer_id": signer_id}),
            Some(cookie),
        )
        .await
    }

    fn create_body(&self, signer_id: &str, rule: u32, facts: &Facts, signature: Value) -> Value {
        json!({
            "account_id": self.id(),
            "signer_id": signer_id,
            "context_rule_id": rule,
            "nonce": facts.nonce.to_string(),
            "signature_expiration_ledger": facts.expiration,
            "auth_digest": hex::encode(facts.digest),
            "auth_entry_xdr": facts.entry_xdr,
            "payload": facts.payload,
            "signature": signature,
        })
    }

    async fn create(
        &self,
        signer_id: &str,
        cookie: &str,
        rule: u32,
        facts: &Facts,
        signature: Value,
    ) -> Reply {
        post(
            &self.base,
            "/stellar/proposals",
            self.create_body(signer_id, rule, facts, signature),
            Some(cookie),
        )
        .await
    }

    async fn create_as(&self, key: &Key, cookie: &str, rule: u32, facts: &Facts) -> Reply {
        self.create(
            &key.signer_id,
            cookie,
            rule,
            facts,
            ed25519(key, &facts.digest),
        )
        .await
    }

    async fn approve(&self, id: &str, signer_id: &str, cookie: &str, signature: Value) -> Reply {
        post(
            &self.base,
            &format!("/stellar/proposals/{id}/approve"),
            json!({"account_id": self.id(), "signer_id": signer_id, "signature": signature}),
            Some(cookie),
        )
        .await
    }

    async fn cancel(&self, id: &str, signer_id: &str, cookie: &str) -> Reply {
        post(
            &self.base,
            &format!("/stellar/proposals/{id}/cancel"),
            json!({"account_id": self.id(), "signer_id": signer_id}),
            Some(cookie),
        )
        .await
    }

    async fn get(&self, id: &str, cookie: &str) -> Reply {
        get(
            &self.base,
            &format!("/stellar/proposals/{id}?account_id={}", self.id()),
            cookie,
        )
        .await
    }

    async fn bundle(&self, id: &str, cookie: &str) -> Reply {
        get(
            &self.base,
            &format!(
                "/stellar/proposals/{id}/executable?account_id={}",
                self.id()
            ),
            cookie,
        )
        .await
    }

    async fn list(&self, cookie: &str) -> Reply {
        common::list_all(
            &format!("/stellar/proposals?account_id={}", self.id()),
            |path| async move { get(&self.base, &path, cookie).await },
        )
        .await
    }

    /// One list page of `limit`, from `cursor` when given.
    async fn page(&self, limit: u32, cursor: Option<&str>, cookie: &str) -> Reply {
        let from = cursor.map(|c| format!("&cursor={c}")).unwrap_or_default();
        let path = format!(
            "/stellar/proposals?account_id={}&limit={limit}{from}",
            self.id()
        );
        let reply = get(&self.base, &path, cookie).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply
    }
}

fn ed25519_verifier() -> ContractAddress {
    ContractAddress::parse(&env("STELLAR_LOCAL_ED25519_VERIFIER")).unwrap()
}

fn signer_of(key: &Key) -> ScVal {
    external_signer(&ed25519_verifier(), key.signing.verifying_key().as_bytes())
}

fn passkey_signer(passkey: &Passkey) -> ScVal {
    let key_data = hex::decode(passkey.signer_id.rsplit(':').next().unwrap()).unwrap();
    external_signer(
        &ContractAddress::parse(&env("STELLAR_LOCAL_WEBAUTHN_VERIFIER")).unwrap(),
        &key_data,
    )
}

fn signed_outside(prepared: &Prepared, keys: &[&Key]) -> SorobanAuthorizationEntry {
    prepared.signed_by(
        keys.iter()
            .map(|key| {
                (
                    signer_of(key),
                    key.signing.sign(&prepared.digest).to_bytes().to_vec(),
                )
            })
            .collect(),
    )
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

struct TwoRules {
    account: Account,
    a: Key,
    c: Key,
    b: Passkey,
}

async fn two_rule_account(base: &str) -> TwoRules {
    let source = SourceAccount::funded().await;
    let (a, c) = (key(0x44), key(0x45));
    let b = Passkey::p256_a(&env("STELLAR_LOCAL_WEBAUTHN_VERIFIER"));
    let address = deploy_account(&source, vec![signer_of(&a), signer_of(&c)], no_policies()).await;
    let add_rule = prepare(
        &source,
        call(
            &address,
            "add_context_rule",
            vec![
                vec_of(vec![ScVal::Symbol("Default".try_into().unwrap())]),
                ScVal::String(ScString("passkey".try_into().unwrap())),
                ScVal::Void,
                vec_of(vec![passkey_signer(&b)]),
                no_policies(),
            ],
        ),
        &address,
        &[0],
    )
    .await;
    assert_eq!(
        add_rule
            .execute(vec![signed_outside(&add_rule, &[&a, &c])])
            .await,
        Applied::Success
    );
    TwoRules {
        account: Account::deployed(base, &address),
        a,
        c,
        b,
    }
}

/// Rule ids only grow in the account contract, so a signer can sit in a rule
/// with a high id while low ids are taken or removed. Registration reads every
/// id below the contract's NextId, not only the first 32.
#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_signer_whose_only_rule_has_a_high_id_registers() {
    let base = start().await;
    let source = SourceAccount::funded().await;
    let (a, c) = (key(0x46), key(0x47));
    let address = deploy_account(&source, vec![signer_of(&a)], no_policies()).await;
    for n in 1..=33u32 {
        let holder = if n == 33 { &c } else { &a };
        let add_rule = prepare(
            &source,
            call(
                &address,
                "add_context_rule",
                vec![
                    vec_of(vec![ScVal::Symbol("Default".try_into().unwrap())]),
                    ScVal::String(ScString(format!("r{n}").try_into().unwrap())),
                    ScVal::Void,
                    vec_of(vec![signer_of(holder)]),
                    no_policies(),
                ],
            ),
            &address,
            &[0],
        )
        .await;
        assert_eq!(
            add_rule
                .execute(vec![signed_outside(&add_rule, &[&a])])
                .await,
            Applied::Success,
            "adding rule {n}"
        );
    }
    let account = Account::deployed(&base, &address);
    let cc = session(&base, &c).await;
    let registered = account.register(&c.signer_id, &cc).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    assert_eq!(registered.body["signer_rule_ids"], json!([33]));
    assert_eq!(registered.body["rule_set"], "complete");

    let ca = session(&base, &a).await;
    let registered = account.register(&a.signer_id, &ca).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    let ids: Vec<u32> = (0..=32).collect();
    assert_eq!(registered.body["signer_rule_ids"], json!(ids));

    // A deployment that does not list this account code reads the rules
    // through the account's views, as REG-4 describes: ids 0 to 31 only.
    let views = start_with(StartOptions {
        account_wasm_hashes: &[],
        ..StartOptions::default()
    })
    .await;
    let account = Account::deployed(&views, &address);
    let vc = session(&views, &c).await;
    assert_code(
        &account.register(&c.signer_id, &vc).await,
        StatusCode::FORBIDDEN,
        "signer_not_authorized",
    );
    let va = session(&views, &a).await;
    let registered = account.register(&a.signer_id, &va).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    let ids: Vec<u32> = (0..32).collect();
    assert_eq!(registered.body["signer_rule_ids"], json!(ids));
    assert_eq!(registered.body["rule_set"], "truncated");
    // Create reads the rule through its view for any account code.
    let created = account.create_as(&a, &va, 0, &opaque_facts().await).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_family_without_networks_is_not_served() {
    let base = start_with(StartOptions {
        stellar_networks: Vec::new(),
        ..StartOptions::default()
    })
    .await;
    let status: Value = reqwest::get(format!("{base}/status"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["status"], "ok");
    assert!(
        status["domains"].get("stellar").is_none(),
        "no Stellar network is configured: {status}"
    );
    assert!(status["domains"].get("evm").is_some(), "{status}");
    // An unconfigured family is not mounted: its paths are no operation.
    let absent = post(&base, "/stellar/auth/challenge", json!({}), None).await;
    assert_eq!(absent.status, StatusCode::NOT_FOUND, "{}", absent.body);
    assert_eq!(absent.body["code"], "not_found", "{}", absent.body);

    let base = start_with(StartOptions {
        evm_rpc_urls: None,
        ..StartOptions::default()
    })
    .await;
    let status: Value = reqwest::get(format!("{base}/status"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["domains"]["stellar"]["networks"][0]["name"], NETWORK);
    assert!(status["domains"].get("evm").is_none(), "{status}");
    let absent = post(&base, "/evm/auth/challenge", json!({}), None).await;
    assert_eq!(absent.status, StatusCode::NOT_FOUND, "{}", absent.body);
    assert_eq!(absent.body["code"], "not_found", "{}", absent.body);
}

async fn post_from(base: &str, path: &str, body: Value, from: &str) -> Reply {
    let response = reqwest::Client::new()
        .post(format!("{base}{path}"))
        .header("x-forwarded-for", from)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let set_cookie = response
        .headers()
        .get("set-cookie")
        .map(|v| v.to_str().unwrap().to_owned());
    Reply {
        status,
        set_cookie,
        body: response.json().await.unwrap_or(Value::Null),
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn another_clients_challenges_and_bad_proofs_leave_a_pending_challenge_usable() {
    let base = start_with(StartOptions {
        rate_limits: RateLimitConfig::default(),
        ..StartOptions::default()
    })
    .await;
    let signer = fresh_key();
    let (first, other) = ("198.51.100.7", "198.51.100.8");
    let request = json!({"network": NETWORK, "signer_id": signer.signer_id});
    let pending = post_from(&base, "/stellar/auth/challenge", request.clone(), first).await;
    assert_eq!(pending.status, StatusCode::OK, "{}", pending.body);

    let mut nonces = Vec::new();
    for _ in 0..8 {
        let reply = post_from(&base, "/stellar/auth/challenge", request.clone(), other).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        nonces.push(reply.body["nonce"].clone());
    }
    for attempt in 0..10 {
        let reply = post_from(
            &base,
            "/stellar/auth/verify",
            json!({
                "network": NETWORK,
                "signer_id": signer.signer_id,
                "nonce": nonces[attempt % nonces.len()],
                "proof": {"kind": "ed25519", "value": encode_base64(&[7u8; 64])},
            }),
            other,
        )
        .await;
        assert_code(&reply, StatusCode::UNAUTHORIZED, "authentication_failed");
    }

    let reply = post_from(
        &base,
        "/stellar/auth/verify",
        verify_body(&signer, &pending.body, &message(&pending.body)),
        first,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["signer_kind"], "ed25519");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn an_ed25519_approval_signature_is_not_a_sign_in_proof() {
    let base = start().await;
    let a = key(0x44);
    let cookie = session(&base, &a).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    assert_eq!(
        account.register(&a.signer_id, &cookie).await.status,
        StatusCode::OK
    );
    let facts = opaque_facts().await;
    let signature = ed25519(&a, &facts.digest);
    let created = account
        .create(&a.signer_id, &cookie, 0, &facts, signature.clone())
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);

    let challenge = challenge(&base, &a).await;
    let reply = verify(
        &base,
        proof_body(
            &a.signer_id,
            &challenge,
            "ed25519",
            signature["value"].as_str().unwrap().to_owned(),
        ),
        None,
    )
    .await;
    assert_code(&reply, StatusCode::UNAUTHORIZED, "authentication_failed");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn registration_refuses_contracts_that_are_not_smart_accounts() {
    let base = start().await;
    let a = key(0x44);
    let cookie = session(&base, &a).await;

    let native = Account::fixture(&base, "STELLAR_LOCAL_NATIVE_ASSET");
    let reply = native.register(&a.signer_id, &cookie).await;
    assert_eq!(
        reply.body["code"], "stellar_account_code_unsupported",
        "{}",
        reply.body
    );
    assert_eq!(reply.body["meta"]["reason"], "not_wasm");

    // Wasm that is not a smart account fails at its views (REG-3, CHAIN-2).
    let policy = Account::fixture(&base, "STELLAR_LOCAL_THRESHOLD_POLICY");
    let reply = policy.register(&a.signer_id, &cookie).await;
    assert_eq!(
        reply.body["code"], "rpc_validation_failed",
        "{}",
        reply.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn nested_call_proposal_collects_and_executes() {
    let base = start().await;
    let source = SourceAccount::funded().await;
    let (a, b) = (key(0x44), key(0x45));
    let address = deploy_account(&source, vec![signer_of(&a), signer_of(&b)], no_policies()).await;
    fund(&source, &address, 50 * XLM).await;
    let nested = ContractAddress::parse(&env("STELLAR_LOCAL_NESTED_TRANSFER")).unwrap();
    let prepared = prepare(
        &source,
        call(
            &nested,
            "forward",
            vec![
                ScVal::Address(native_asset().to_sc_address()),
                ScVal::Address(address.to_sc_address()),
                ScVal::Address(source.address()),
                amount(XLM),
            ],
        ),
        &address,
        &[0, 0],
    )
    .await;
    let SorobanAuthorizedFunction::ContractFn(root) = &prepared.entry.root_invocation.function
    else {
        panic!("the root is not a contract call");
    };
    assert_eq!(root.function_name.0.to_string(), "forward");
    assert_eq!(prepared.entry.root_invocation.sub_invocations.len(), 1);

    let account = Account::deployed(&base, &address);
    let ca = session(&base, &a).await;
    let cb = session(&base, &b).await;
    assert_eq!(
        account.register(&a.signer_id, &ca).await.status,
        StatusCode::OK
    );
    let facts = prepared_facts(&prepared);
    let id = id_of(&account.create_as(&a, &ca, 0, &facts).await);
    let approved = account
        .approve(&id, &b.signer_id, &cb, ed25519(&b, &facts.digest))
        .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);

    let bundle = account.bundle(&id, &ca).await;
    assert_eq!(bundle.status, StatusCode::OK, "{}", bundle.body);
    assert_eq!(
        prepared.execute(vec![prepared.signed(&bundle.body)]).await,
        Applied::Success
    );
    assert_code(
        &account.get(&id, &ca).await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );
    assert!(!listed_ids(&account.list(&ca).await).contains(&id));
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn consumed_and_failed_submissions() {
    let base = start().await;
    let source = SourceAccount::funded().await;
    let (a, b) = (key(0x44), key(0x45));
    let address = deploy_account(&source, vec![signer_of(&a), signer_of(&b)], no_policies()).await;
    fund(&source, &address, 100 * XLM).await;
    let pay = || transfer(address.to_sc_address(), source.address(), 60 * XLM);
    let first = prepare(&source, pay(), &address, &[0]).await;
    let second = prepare(&source, pay(), &address, &[0]).await;

    let account = Account::deployed(&base, &address);
    let ca = session(&base, &a).await;
    let cb = session(&base, &b).await;
    assert_eq!(
        account.register(&a.signer_id, &ca).await.status,
        StatusCode::OK
    );
    let first_facts = prepared_facts(&first);
    let second_facts = prepared_facts(&second);
    let first_id = id_of(&account.create_as(&a, &ca, 0, &first_facts).await);
    let second_id = id_of(&account.create_as(&a, &ca, 0, &second_facts).await);
    let approved = account
        .approve(
            &second_id,
            &b.signer_id,
            &cb,
            ed25519(&b, &second_facts.digest),
        )
        .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    let second_entry = second.signed(&account.bundle(&second_id, &ca).await.body);
    let second_resources = second.resources(std::slice::from_ref(&second_entry)).await;

    assert_eq!(
        first.execute(vec![signed_outside(&first, &[&a, &b])]).await,
        Applied::Success,
        "the entry is signed and submitted outside the coordinator"
    );
    assert!(!listed_ids(&account.list(&ca).await).contains(&first_id));
    assert_code(
        &account.get(&first_id, &ca).await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );
    let again = account.create_as(&a, &ca, 0, &first_facts).await;
    assert_code(&again, StatusCode::CONFLICT, "stellar_nonce_consumed");

    assert_eq!(
        second.submit(vec![second_entry], &second_resources).await,
        Applied::Failed(Some(InvokeHostFunctionResult::Trapped)),
        "the account holds less than the transfer after the first one"
    );
    let still = account.get(&second_id, &ca).await;
    assert_eq!(still.status, StatusCode::OK, "{}", still.body);
    assert_eq!(still.body["signatures"].as_array().unwrap().len(), 2);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn rule_changes_after_create_do_not_change_the_proposal() {
    let base = start().await;
    let source = SourceAccount::funded().await;
    let (a, b, c, d) = (key(0x44), key(0x45), key(0x47), key(0x48));
    let address = deploy_account(
        &source,
        vec![signer_of(&a), signer_of(&b), signer_of(&c)],
        threshold_policy(2),
    )
    .await;
    fund(&source, &address, 50 * XLM).await;
    let account = Account::deployed(&base, &address);
    let ca = session(&base, &a).await;
    assert_eq!(
        account.register(&a.signer_id, &ca).await.status,
        StatusCode::OK
    );
    let prepared = prepare(
        &source,
        transfer(address.to_sc_address(), source.address(), XLM),
        &address,
        &[0],
    )
    .await;
    let facts = prepared_facts(&prepared);
    let id = id_of(&account.create_as(&a, &ca, 0, &facts).await);

    let ScVal::U32(b_on_chain) = view(
        &source,
        call(&address, "get_signer_id", vec![signer_of(&b)]),
    )
    .await
    else {
        panic!("get_signer_id did not return a u32");
    };
    let remove = prepare(
        &source,
        call(
            &address,
            "remove_signer",
            vec![ScVal::U32(0), ScVal::U32(b_on_chain)],
        ),
        &address,
        &[0],
    )
    .await;
    assert_eq!(
        remove
            .execute(vec![signed_outside(&remove, &[&a, &c])])
            .await,
        Applied::Success
    );

    let cb = session(&base, &b).await;
    let seen = account.get(&id, &cb).await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.body);
    let approved = account
        .approve(&id, &b.signer_id, &cb, ed25519(&b, &facts.digest))
        .await;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);

    let with_b = prepared.signed(&account.bundle(&id, &ca).await.body);
    let error = prepared
        .simulation_error(std::slice::from_ref(&with_b))
        .await
        .expect("the chain refuses the removed signer");
    // A local quickstart RPC reports the account contract's error (#3016, no
    // such signer); testnet's RPC reports only the host's auth failure. The
    // submission below proves the refusal on chain either way.
    assert!(
        error.contains("#3016") || error.contains("Error(Auth, InvalidAction)"),
        "{error}"
    );
    let resources = prepared
        .resources(&[signed_outside(&prepared, &[&a, &c])])
        .await;
    assert_eq!(
        prepared.submit(vec![with_b], &resources).await,
        Applied::Failed(Some(InvokeHostFunctionResult::Trapped))
    );
    assert_eq!(account.get(&id, &ca).await.status, StatusCode::OK);

    let add = prepare(
        &source,
        call(&address, "add_signer", vec![ScVal::U32(0), signer_of(&d)]),
        &address,
        &[0],
    )
    .await;
    assert_eq!(
        add.execute(vec![signed_outside(&add, &[&a, &c])]).await,
        Applied::Success
    );
    let cd = session(&base, &d).await;
    assert!(!listed_ids(&account.list(&cd).await).contains(&id));
    assert_code(
        &account.get(&id, &cd).await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );
}

async fn with_cookie(base: &str, path: &str, body: Option<Value>, cookie: &str) -> Reply {
    let client = reqwest::Client::new();
    let request = match &body {
        Some(body) => client.post(format!("{base}{path}")).json(body),
        None => client.get(format!("{base}{path}")),
    };
    let response = request.header("cookie", cookie).send().await.unwrap();
    Reply {
        status: response.status(),
        set_cookie: None,
        body: response.json().await.unwrap_or(Value::Null),
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_session_of_one_network_does_not_open_another() {
    let base = start_with(StartOptions {
        stellar_networks: vec![NETWORK, OTHER_NETWORK],
        ..StartOptions::default()
    })
    .await;
    let (a, outsider) = (key(0x44), key(0x46));
    let token = session(&base, &a).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    let here = account.id();
    let there = format!("stellar:{OTHER_NETWORK}:{}", account.address);
    assert_eq!(
        account.register(&a.signer_id, &token).await.status,
        StatusCode::OK
    );
    let facts = opaque_facts().await;
    let id = id_of(&account.create_as(&a, &token, 0, &facts).await);

    let list = |account_id: &str| format!("/stellar/proposals?account_id={account_id}");
    let own = format!("{COOKIE}={token}");
    assert_eq!(
        with_cookie(&base, &list(&here), None, &own).await.status,
        StatusCode::OK
    );
    assert_code(
        &with_cookie(&base, &list(&there), None, &own).await,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    );

    let moved = format!("guardian_stellar_session_{OTHER_NETWORK}={token}");
    let mut create = account.create_body(&a.signer_id, 0, &facts, ed25519(&a, &facts.digest));
    create["account_id"] = json!(there);
    let acting = json!({"account_id": there, "signer_id": a.signer_id});
    let mut approve = acting.clone();
    approve["signature"] = ed25519(&a, &facts.digest);
    let refused = [
        (list(&there), None),
        (format!("/stellar/proposals/{id}?account_id={there}"), None),
        (
            format!("/stellar/proposals/{id}/executable?account_id={there}"),
            None,
        ),
        (
            "/stellar/accounts".to_owned(),
            Some(json!({
                "network": OTHER_NETWORK,
                "account_address": account.address,
                "signer_id": a.signer_id,
            })),
        ),
        ("/stellar/proposals".to_owned(), Some(create.clone())),
        (format!("/stellar/proposals/{id}/approve"), Some(approve)),
        (format!("/stellar/proposals/{id}/cancel"), Some(acting)),
    ];
    for (path, body) in refused {
        let reply = with_cookie(&base, &path, body, &moved).await;
        assert_eq!(
            (reply.status, reply.body["code"].as_str()),
            (
                StatusCode::FORBIDDEN,
                Some("stellar_session_network_mismatch")
            ),
            "{path}: {}",
            reply.body
        );
        assert_eq!(reply.body["meta"]["session_network"], NETWORK, "{path}");
        assert_eq!(
            reply.body["meta"]["account_network"], OTHER_NETWORK,
            "{path}"
        );
    }

    create["signer_id"] = json!(outsider.signer_id);
    assert_code(
        &with_cookie(&base, "/stellar/proposals", Some(create), &moved).await,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    );
    let stored = account.get(&id, &token).await;
    assert_eq!(stored.status, StatusCode::OK, "{}", stored.body);
    assert_eq!(stored.body["signatures"].as_array().unwrap().len(), 1);
}

fn transfer_entry(
    account: &ContractAddress,
    nonce: i64,
    expiration: u32,
    version: Version,
) -> SorobanAuthorizationEntry {
    let stellar_xdr::HostFunction::InvokeContract(function) = transfer(
        account.to_sc_address(),
        ed25519_verifier().to_sc_address(),
        XLM,
    ) else {
        unreachable!("transfer is a contract call");
    };
    let credentials = SorobanAddressCredentials {
        address: account.to_sc_address(),
        nonce,
        signature_expiration_ledger: expiration,
        signature: ScVal::Void,
    };
    SorobanAuthorizationEntry {
        credentials: match version {
            Version::V1 => SorobanCredentials::Address(credentials),
            Version::V2 => SorobanCredentials::AddressV2(credentials),
        },
        root_invocation: SorobanAuthorizedInvocation {
            function: SorobanAuthorizedFunction::ContractFn(function),
            sub_invocations: VecM::default(),
        },
    }
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn proposal_facts_are_stored_as_given() {
    let base = start().await;
    let a = key(0x44);
    let cookie = session(&base, &a).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    let other = Account::fixture(&base, "STELLAR_LOCAL_DELEGATED_ACCOUNT");
    for registered in [&account, &other] {
        let reply = registered.register(&a.signer_id, &cookie).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    }
    let address = ContractAddress::parse(&account.address).unwrap();
    let other_address = ContractAddress::parse(&other.address).unwrap();
    let latest = latest_ledger().await;

    let mut facts = opaque_facts().await;
    let entry_nonce = fresh_nonce();
    facts.entry_xdr = entry_base64(&transfer_entry(
        &address,
        entry_nonce,
        latest + 50,
        Version::V1,
    ));
    assert_ne!(facts.nonce, entry_nonce);
    assert_ne!(facts.expiration, latest + 50);
    let created = account.create_as(&a, &cookie, 0, &facts).await;
    let id = id_of(&created);
    let stored = account.get(&id, &cookie).await;
    for reply in [&created, &stored] {
        assert_eq!(reply.body["auth_entry_xdr"], facts.entry_xdr.as_str());
        assert_eq!(reply.body["nonce"], facts.nonce.to_string());
        assert_eq!(reply.body["signature_expiration_ledger"], facts.expiration);
        assert_eq!(reply.body["auth_digest"], hex::encode(facts.digest));
    }
    let not_xdr = opaque_facts().await;
    let reply = account.create_as(&a, &cookie, 0, &not_xdr).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["auth_entry_xdr"], not_xdr.entry_xdr.as_str());

    let local = network_id(&env("STELLAR_LOCAL_PASSPHRASE"));
    let elsewhere = network_id("Test SDF Network ; September 2015");
    let digest_of = |network: [u8; 32], entry: &SorobanAuthorizationEntry| {
        auth_digest(&signature_payload(network, entry), &[0])
    };
    let nonce = fresh_nonce();
    let expiration = latest + 1_000;
    let entry = transfer_entry(&address, nonce, expiration, Version::V2);
    let real = Facts {
        digest: digest_of(local, &entry),
        expiration,
        nonce,
        entry_xdr: entry_base64(&entry),
        payload: PAYLOAD.to_owned(),
    };
    let reply = account
        .create(
            &a.signer_id,
            &cookie,
            0,
            &real,
            ed25519(&a, &digest_of(elsewhere, &entry)),
        )
        .await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "invalid_proposal_signature",
    );

    let for_other = transfer_entry(&other_address, nonce, expiration, Version::V2);
    let other_facts = Facts {
        digest: digest_of(local, &for_other),
        expiration,
        nonce,
        entry_xdr: entry_base64(&for_other),
        payload: PAYLOAD.to_owned(),
    };
    assert_ne!(real.digest, other_facts.digest);
    let reply = other
        .create(
            &a.signer_id,
            &cookie,
            0,
            &other_facts,
            ed25519(&a, &real.digest),
        )
        .await;
    assert_code(
        &reply,
        StatusCode::BAD_REQUEST,
        "invalid_proposal_signature",
    );
    let reply = account.create_as(&a, &cookie, 0, &real).await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "the signature is good for the account it was made for: {}",
        reply.body
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_signer_outside_the_snapshot_cannot_approve() {
    let base = start().await;
    let (a, outsider) = (key(0x44), key(0x46));
    let ca = session(&base, &a).await;
    let co = session(&base, &outsider).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    assert_eq!(
        account.register(&a.signer_id, &ca).await.status,
        StatusCode::OK
    );
    let facts = opaque_facts().await;
    let id = id_of(&account.create_as(&a, &ca, 0, &facts).await);
    let reply = account
        .approve(
            &id,
            &outsider.signer_id,
            &co,
            ed25519(&outsider, &facts.digest),
        )
        .await;
    assert_code(&reply, StatusCode::NOT_FOUND, "proposal_not_found");
    let stored = account.get(&id, &ca).await;
    assert_eq!(stored.body["signatures"].as_array().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_repeated_create_returns_the_stored_proposal() {
    let base = start().await;
    let (a, b) = (key(0x44), key(0x45));
    let ca = session(&base, &a).await;
    let cb = session(&base, &b).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    assert_eq!(
        account.register(&a.signer_id, &ca).await.status,
        StatusCode::OK
    );
    let mut facts = opaque_facts().await;
    let first = account.create_as(&a, &ca, 0, &facts).await;
    let id = id_of(&first);

    for (key, cookie) in [(&a, &ca), (&b, &cb)] {
        let again = account.create_as(key, cookie, 0, &facts).await;
        assert_eq!(again.status, StatusCode::OK, "{}", again.body);
        assert_eq!(again.body["proposal_id"], id.as_str());
        assert_eq!(again.body["payload"], PAYLOAD);
        assert_eq!(again.body["created_at"], first.body["created_at"]);
        assert_eq!(
            common::stellar::signers_of(&again.body),
            vec![a.signer_id.clone()],
            "a repeated create does not store its signature"
        );
    }

    facts.payload = "{\"kind\":\"another payload\"}".to_owned();
    for (key, cookie) in [(&a, &ca), (&b, &cb)] {
        assert_code(
            &account.create_as(key, cookie, 0, &facts).await,
            StatusCode::CONFLICT,
            "proposal_payload_conflict",
        );
    }
    let stored = account.get(&id, &ca).await;
    assert_eq!(stored.body["payload"], PAYLOAD, "the first payload is kept");
    assert_eq!(stored.body["signatures"].as_array().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_create_of_an_id_stored_under_another_network_identity_is_refused() {
    use diesel_async::RunQueryDsl;
    let base = start().await;
    let a = key(0x44);
    let ca = session(&base, &a).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    assert_eq!(
        account.register(&a.signer_id, &ca).await.status,
        StatusCode::OK
    );
    let facts = opaque_facts().await;
    let id = id_of(&account.create_as(&a, &ca, 0, &facts).await);

    // As if the network had been configured with another passphrase when the
    // proposal was stored.
    let url = coordinator_core::secret::CredentialUrl::new(env("COORDINATOR_TEST_DATABASE_URL"));
    let pool = coordinator_core::storage::build_pool(&url, 1).unwrap();
    let mut conn = pool.get().await.unwrap();
    let moved = diesel::sql_query(
        "UPDATE proposals SET network_identity = 'another' \
         WHERE account_id = $1 AND proposal_id = $2",
    )
    .bind::<diesel::sql_types::Text, _>(account.id())
    .bind::<diesel::sql_types::Text, _>(&id)
    .execute(&mut conn)
    .await
    .unwrap();
    assert_eq!(moved, 1);
    assert_code(
        &account.get(&id, &ca).await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );

    assert_code(
        &account.create_as(&a, &ca, 0, &facts).await,
        StatusCode::CONFLICT,
        "proposal_network_conflict",
    );
    let kept = diesel::sql_query(
        "SELECT 1 FROM proposals \
         WHERE account_id = $1 AND proposal_id = $2 AND network_identity = 'another'",
    )
    .bind::<diesel::sql_types::Text, _>(account.id())
    .bind::<diesel::sql_types::Text, _>(&id)
    .execute(&mut conn)
    .await
    .unwrap();
    assert_eq!(kept, 1, "the row of the other identity is kept");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn list_shows_only_proposals_on_the_signers_rules() {
    let base = start().await;
    let t = two_rule_account(&base).await;
    let ca = session(&base, &t.a).await;
    let cc = session(&base, &t.c).await;
    let reply = passkey_login(&base, &t.b, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let cb = token_of(&reply.set_cookie.unwrap());
    let registered = t.account.register(&t.a.signer_id, &ca).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    assert_eq!(registered.body["signer_rule_ids"], json!([0]));
    let registered = t.account.register(&t.b.signer_id, &cb).await;
    assert_eq!(registered.body["signer_rule_ids"], json!([1]));

    let on_zero = id_of(
        &t.account
            .create_as(&t.c, &cc, 0, &opaque_facts().await)
            .await,
    );
    let facts = opaque_facts().await;
    let on_one = id_of(
        &t.account
            .create(
                &t.b.signer_id,
                &cb,
                1,
                &facts,
                webauthn(t.b.assert(&facts.digest)),
            )
            .await,
    );

    assert_eq!(
        listed_ids(&t.account.list(&ca).await),
        vec![on_zero.clone()]
    );
    assert_eq!(listed_ids(&t.account.list(&cb).await), vec![on_one.clone()]);
    assert_code(
        &t.account.get(&on_one, &ca).await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );
}

/// A page counts only proposals the session can see, so a member's page of
/// one skips proposals on other rules, and its cursor appears only when
/// another visible proposal follows.
#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_members_pages_skip_proposals_of_other_snapshots() {
    let base = start().await;
    let t = two_rule_account(&base).await;
    let ca = session(&base, &t.a).await;
    let cc = session(&base, &t.c).await;
    let reply = passkey_login(&base, &t.b, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let cb = token_of(&reply.set_cookie.unwrap());
    for (signer, cookie) in [(&t.a.signer_id, &ca), (&t.b.signer_id, &cb)] {
        let registered = t.account.register(signer, cookie).await;
        assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    }
    let first = id_of(
        &t.account
            .create_as(&t.c, &cc, 0, &opaque_facts().await)
            .await,
    );
    let facts = opaque_facts().await;
    let on_one = id_of(
        &t.account
            .create(
                &t.b.signer_id,
                &cb,
                1,
                &facts,
                webauthn(t.b.assert(&facts.digest)),
            )
            .await,
    );
    let last = id_of(
        &t.account
            .create_as(&t.c, &cc, 0, &opaque_facts().await)
            .await,
    );

    let page = t.account.page(1, None, &cb).await;
    assert_eq!(listed_ids(&page), vec![on_one]);
    assert_eq!(
        page.body["next_cursor"],
        Value::Null,
        "proposals on rule 0 neither fill the page nor add a cursor"
    );

    let page = t.account.page(1, None, &ca).await;
    assert_eq!(listed_ids(&page), vec![first]);
    let cursor = page.body["next_cursor"]
        .as_str()
        .expect("another proposal on rule 0 follows")
        .to_owned();
    let page = t.account.page(1, Some(&cursor), &ca).await;
    assert_eq!(
        listed_ids(&page),
        vec![last],
        "the rule 1 proposal is skipped"
    );
    assert_eq!(page.body["next_cursor"], Value::Null);
}

/// A session that is a member of none of the account's proposals gets one
/// empty page with a null cursor, however many proposals the account holds,
/// so it cannot count them by paging.
#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_non_member_pages_nothing_and_gets_a_null_cursor() {
    let base = start().await;
    let (a, outsider) = (key(0x44), key(0x46));
    let ca = session(&base, &a).await;
    let co = session(&base, &outsider).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    assert_eq!(
        account.register(&a.signer_id, &ca).await.status,
        StatusCode::OK
    );
    for _ in 0..2 {
        id_of(&account.create_as(&a, &ca, 0, &opaque_facts().await).await);
    }
    for limit in [1, 100] {
        let page = account.page(limit, None, &co).await;
        assert_eq!(
            page.body,
            json!({ "proposals": [], "next_cursor": null }),
            "limit {limit}"
        );
    }
    let page = account.page(1, None, &ca).await;
    assert_eq!(listed_ids(&page).len(), 1);
    assert!(page.body["next_cursor"].is_string(), "the member pages on");
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn payload_and_entry_size_limits() {
    let base = start().await;
    let a = key(0x44);
    let cookie = session(&base, &a).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    assert_eq!(
        account.register(&a.signer_id, &cookie).await.status,
        StatusCode::OK
    );

    let mut too_long = opaque_facts().await;
    too_long.payload = "p".repeat(262_145);
    let reply = account.create_as(&a, &cookie, 0, &too_long).await;
    assert_code(
        &reply,
        StatusCode::PAYLOAD_TOO_LARGE,
        "stellar_payload_too_large",
    );

    let mut too_big = opaque_facts().await;
    too_big.entry_xdr = encode_base64(&vec![0xab; 65_537]);
    let reply = account.create_as(&a, &cookie, 0, &too_big).await;
    assert_code(&reply, StatusCode::BAD_REQUEST, "invalid_stellar_proposal");
    assert_eq!(reply.body["meta"]["reason"], "entry_too_large");

    let mut largest = opaque_facts().await;
    largest.payload = "p".repeat(262_144);
    largest.entry_xdr = encode_base64(&vec![0xab; 65_536]);
    let created = account.create_as(&a, &cookie, 0, &largest).await;
    let id = id_of(&created);
    let stored = account.get(&id, &cookie).await;
    let bundle = account.bundle(&id, &cookie).await;
    let listed = account.list(&cookie).await;
    let in_list = listed.body["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["proposal_id"] == id.as_str())
        .expect("the proposal is listed");
    for body in [&created.body, &stored.body, &bundle.body, in_list] {
        assert_eq!(body["payload"], largest.payload.as_str());
        assert_eq!(body["auth_entry_xdr"], largest.entry_xdr.as_str());
    }
    let cancelled = account.cancel(&id, &a.signer_id, &cookie).await;
    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn an_rpc_outage_creates_and_deletes_nothing() {
    let proxy = RpcProxy::start(&env("STELLAR_LOCAL_RPC_URL")).await;
    let base = start_with(StartOptions {
        stellar_rpc_urls: vec![proxy.url.clone()],
        ..StartOptions::default()
    })
    .await;
    let a = key(0x44);
    let cookie = session(&base, &a).await;
    let account = Account::fixture(&base, "STELLAR_LOCAL_ACCOUNT");
    assert_eq!(
        account.register(&a.signer_id, &cookie).await.status,
        StatusCode::OK
    );
    let id = id_of(
        &account
            .create_as(&a, &cookie, 0, &opaque_facts().await)
            .await,
    );

    proxy.set(Mode::Down);
    let refused = opaque_facts().await;
    for reply in [
        account.create_as(&a, &cookie, 0, &refused).await,
        account.list(&cookie).await,
        account.get(&id, &cookie).await,
    ] {
        assert_code(&reply, StatusCode::BAD_GATEWAY, "rpc_unavailable");
    }

    proxy.set(Mode::Forward);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let before = loop {
        let reply = account.list(&cookie).await;
        if reply.status == StatusCode::OK {
            break listed_ids(&reply);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the network did not recover: {}",
            reply.body
        );
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    };
    assert!(before.contains(&id), "the outage deleted nothing");
    let retried = id_of(&account.create_as(&a, &cookie, 0, &refused).await);
    assert!(
        !before.contains(&retried),
        "the refused create stored nothing"
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn several_signers_in_one_session() {
    let base = start().await;
    let t = two_rule_account(&base).await;
    let (a, b, c, account) = (&t.a, &t.b, &t.c, &t.account);
    let first = login(&base, a, None).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let t0 = token_of(first.set_cookie.as_deref().unwrap());
    assert_eq!(
        account.register(&a.signer_id, &t0).await.status,
        StatusCode::OK
    );
    let cc = session(&base, c).await;
    let by_c_facts = opaque_facts().await;
    let by_c = id_of(&account.create_as(c, &cc, 0, &by_c_facts).await);
    let elsewhere = passkey_login(&base, b, None).await;
    let b_alone = token_of(elsewhere.set_cookie.as_deref().unwrap());
    let by_b_facts = opaque_facts().await;
    let by_b = id_of(
        &account
            .create(
                &b.signer_id,
                &b_alone,
                1,
                &by_b_facts,
                webauthn(b.assert(&by_b_facts.digest)),
            )
            .await,
    );

    let joined = passkey_login(&base, b, Some(&t0)).await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
    assert_eq!(
        signer_ids(&joined.body),
        vec![a.signer_id.clone(), b.signer_id.clone()]
    );
    assert_eq!(joined.body["expires_at"], first.body["expires_at"]);
    let t1 = token_of(
        joined
            .set_cookie
            .as_deref()
            .expect("a join sets a new cookie"),
    );
    assert_ne!(t0, t1);
    let mut both = listed_ids(&account.list(&t1).await);
    both.sort();
    let mut expected = vec![by_c.clone(), by_b.clone()];
    expected.sort();
    assert_eq!(both, expected);
    assert_code(
        &account.list(&t0).await,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    );

    let assertion = webauthn(b.assert(&by_c_facts.digest));
    assert_code(
        &account
            .approve(&by_c, &b.signer_id, &t1, assertion.clone())
            .await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );
    let mismatch = account.approve(&by_c, &a.signer_id, &t1, assertion).await;
    assert_code(
        &mismatch,
        StatusCode::BAD_REQUEST,
        "invalid_stellar_proposal",
    );
    assert_eq!(mismatch.body["meta"]["reason"], "signature_kind_mismatch");

    assert_code(
        &account
            .approve(&by_c, &c.signer_id, &t1, ed25519(c, &by_c_facts.digest))
            .await,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    );

    let by_a = id_of(&account.create_as(a, &t1, 0, &opaque_facts().await).await);
    assert_code(
        &account.cancel(&by_a, &b.signer_id, &t1).await,
        StatusCode::NOT_FOUND,
        "proposal_not_found",
    );
    let cancelled = account.cancel(&by_a, &a.signer_id, &t1).await;
    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
    assert_eq!(cancelled.body, json!({"success": true}));

    let removed = post(
        &base,
        "/stellar/auth/logout",
        json!({"network": NETWORK, "signer_id": b.signer_id}),
        Some(&t1),
    )
    .await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    let facts = opaque_facts().await;
    assert_code(
        &account
            .create(
                &b.signer_id,
                &t1,
                1,
                &facts,
                webauthn(b.assert(&facts.digest)),
            )
            .await,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    );
    assert_eq!(
        listed_ids(&account.list(&t1).await),
        vec![by_c.clone()],
        "the session now reads as A alone"
    );
    let reply = account.create_as(a, &t1, 0, &opaque_facts().await).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);

    let ended = post(
        &base,
        "/stellar/auth/logout",
        json!({"network": NETWORK}),
        Some(&t1),
    )
    .await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    assert!(ended.set_cookie.unwrap().contains("Max-Age=0"));
    assert_code(
        &account.list(&t1).await,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    );
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_seventeenth_signer_is_refused() {
    let base = start().await;
    let keys: Vec<Key> = (0..17).map(|_| fresh_key()).collect();
    let mut token = session(&base, &keys[0]).await;
    for key in &keys[1..16] {
        let joined = login(&base, key, Some(&token)).await;
        assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
        token = token_of(&joined.set_cookie.unwrap());
    }
    let refused = login(&base, &keys[16], Some(&token)).await;
    assert_code(
        &refused,
        StatusCode::CONFLICT,
        "stellar_session_signer_limit",
    );
    assert!(refused.set_cookie.is_none());

    let held = login(&base, &keys[0], Some(&token)).await;
    assert_eq!(held.status, StatusCode::OK, "{}", held.body);
    let mut expected: Vec<String> = keys[..16].iter().map(|k| k.signer_id.clone()).collect();
    let mut signers = signer_ids(&held.body);
    expected.sort();
    signers.sort();
    assert_eq!(signers, expected, "the session keeps its 16 signers");
}
