// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use std::future::Future;
use std::time::Duration;

use common::rpc_proxy::RpcProxy;
use common::stellar::{ed25519, random_digest};
use common::stellar_submit::{
    SourceAccount, Version, delegated_entry, delegated_signer, deploy_account, entry_base64,
    external_signer, no_policies,
};
use common::wallet::Wallet;
use common::*;
use coordinator_core::health::HealthConfig;
use coordinator_stellar::encoding::encode_base64;
use coordinator_stellar::ids::{ContractAddress, network_id};
use coordinator_stellar::ledger;
use reqwest::StatusCode;
use serde_json::{Value, json};

const LEDGER_READ: &str = "getLedgerEntries";
const SIMULATION: &str = "simulateTransaction";

async fn calls<T>(proxy: &RpcProxy, operation: impl Future<Output = T>) -> (T, Vec<String>) {
    proxy.reset_reads();
    let result = operation.await;
    let mut methods = proxy.methods();
    methods.sort();
    (result, methods)
}

fn ok(reply: Reply) -> Value {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn operations_stay_within_the_round_trips_of_table_6_2() {
    let source = SourceAccount::funded().await;
    let a = key(0x44);
    let b = key(0x45);
    let wallet = Wallet::from_env("STELLAR_LOCAL_WALLET_SECRET");
    let verifier = ContractAddress::parse(&env("STELLAR_LOCAL_ED25519_VERIFIER")).unwrap();
    let signer = |key: &Key| external_signer(&verifier, key.signing.verifying_key().as_bytes());
    let address = deploy_account(
        &source,
        vec![
            signer(&a),
            signer(&b),
            delegated_signer(ledger::classic_account_address(wallet.public_key())),
        ],
        no_policies(),
    )
    .await;
    let account_id = format!("stellar:{NETWORK}:{}", address.to_strkey());

    let proxy = RpcProxy::start(&env("STELLAR_LOCAL_RPC_URL")).await;
    let base = start_with(StartOptions {
        stellar_rpc_urls: vec![proxy.url.clone()],
        health: HealthConfig::new(
            Duration::from_secs(3_000),
            Duration::from_secs(3_500),
            Duration::from_secs(3_600),
        )
        .unwrap(),
        ..StartOptions::default()
    })
    .await;
    let probed = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let status: Value = reqwest::get(format!("{base}/status"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if status["domains"]["stellar"]["health"][0]["status"] == "healthy" {
            break;
        }
        assert!(
            std::time::Instant::now() < probed,
            "the first probe never finished: {status}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let nonce_base = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros() as i64;
    let none: Vec<String> = Vec::new();
    let one_read = vec![LEDGER_READ.to_owned()];

    let (_, used) = calls(&proxy, reqwest::get(format!("{base}/status"))).await;
    assert_eq!(used, none, "status");
    let (challenge_a, used) = calls(&proxy, challenge(&base, &a)).await;
    assert_eq!(used, none, "challenge");
    let (reply, used) = calls(
        &proxy,
        post(
            &base,
            "/stellar/auth/verify",
            verify_body(&a, &challenge_a, &message(&challenge_a)),
            None,
        ),
    )
    .await;
    assert_eq!(used, one_read, "verify with an external signer");
    let ca = token_of(&reply.set_cookie.unwrap());

    let wallet_challenge = open_challenge(&base, &wallet.signer_id()).await;
    let (reply, used) = calls(
        &proxy,
        verify(
            &base,
            proof_body(
                &wallet.signer_id(),
                &wallet_challenge,
                "delegated",
                wallet.sep53_proof(&message(&wallet_challenge)),
            ),
            None,
        ),
    )
    .await;
    assert_eq!(used, one_read, "verify with a classic account");
    let cw = token_of(&reply.set_cookie.unwrap());
    let cb = session(&base, &b).await;

    let (reply, used) = calls(
        &proxy,
        post(
            &base,
            "/stellar/accounts",
            json!({"network": NETWORK, "account_address": address.to_strkey(), "signer_id": a.signer_id}),
            Some(&ca),
        ),
    )
    .await;
    ok(reply);
    assert_eq!(
        used,
        vec![LEDGER_READ, LEDGER_READ],
        "register: one read (account, verifier, signer lookup), then the rules from storage"
    );

    let expiration = latest_ledger().await + 1_000;
    let create_body = |signer_id: &str, digest: &[u8; 32], signature: Value| {
        json!({
            "account_id": account_id,
            "signer_id": signer_id,
            "context_rule_id": 0,
            "nonce": (u64::from_le_bytes(digest[..8].try_into().unwrap()) >> 2).to_string(),
            "signature_expiration_ledger": expiration,
            "auth_digest": hex::encode(digest),
            "auth_entry_xdr": encode_base64(b"opaque unsigned authorization entry"),
            "payload": "{}",
            "signature": signature,
        })
    };
    let digest = random_digest();
    let (reply, used) = calls(
        &proxy,
        post(
            &base,
            "/stellar/proposals",
            create_body(&a.signer_id, &digest, ed25519(&a, &digest)),
            Some(&ca),
        ),
    )
    .await;
    let id = ok(reply)["proposal_id"].as_str().unwrap().to_owned();
    assert_eq!(
        used,
        vec![LEDGER_READ, LEDGER_READ, SIMULATION],
        "create: instance and nonce, the rule, the verifier instances"
    );

    let approve_body = |signer_id: &str, signature: Value| json!({"account_id": account_id, "signer_id": signer_id, "signature": signature});
    let (reply, used) = calls(
        &proxy,
        post(
            &base,
            &format!("/stellar/proposals/{id}/approve"),
            approve_body(&b.signer_id, ed25519(&b, &digest)),
            Some(&cb),
        ),
    )
    .await;
    ok(reply);
    assert_eq!(used, one_read, "approve with an external signer");

    let entry = |digest: &[u8; 32], nonce: i64| {
        json!({"kind": "delegated", "value": entry_base64(&delegated_entry(
            &wallet,
            &address,
            digest,
            nonce,
            expiration,
            Version::V2,
            network_id(&env("STELLAR_LOCAL_PASSPHRASE")),
        ))})
    };
    let (reply, used) = calls(
        &proxy,
        post(
            &base,
            &format!("/stellar/proposals/{id}/approve"),
            approve_body(&wallet.signer_id(), entry(&digest, nonce_base)),
            Some(&cw),
        ),
    )
    .await;
    ok(reply);
    assert_eq!(
        used,
        vec![LEDGER_READ, LEDGER_READ],
        "approve with a delegated signer: one more read"
    );

    let path = |suffix: &str| format!("/stellar/proposals{suffix}?account_id={account_id}");
    let (reply, used) = calls(&proxy, get(&base, &path(""), &ca)).await;
    assert_eq!(ok(reply)["proposals"].as_array().unwrap().len(), 1);
    assert_eq!(used, one_read, "list");
    let (reply, used) = calls(&proxy, get(&base, &path(&format!("/{id}")), &ca)).await;
    ok(reply);
    assert_eq!(used, one_read, "get");
    let (reply, used) = calls(&proxy, get(&base, &path(&format!("/{id}/executable")), &ca)).await;
    ok(reply);
    assert_eq!(used, one_read, "executable");
    let (reply, used) = calls(
        &proxy,
        post(
            &base,
            &format!("/stellar/proposals/{id}/cancel"),
            json!({"account_id": account_id, "signer_id": a.signer_id}),
            Some(&ca),
        ),
    )
    .await;
    ok(reply);
    assert_eq!(used, one_read, "cancel");

    let digest = random_digest();
    let (reply, used) = calls(
        &proxy,
        post(
            &base,
            "/stellar/proposals",
            create_body(&wallet.signer_id(), &digest, entry(&digest, nonce_base + 1)),
            Some(&cw),
        ),
    )
    .await;
    ok(reply);
    assert_eq!(
        used,
        vec![LEDGER_READ, LEDGER_READ, LEDGER_READ, SIMULATION],
        "create by a delegated proposer makes one read more than Table 6-2: the classic account \
         and the delegated nonce are read after the signature check (docs/DESIGN.md, deviations)"
    );

    let (reply, used) = calls(
        &proxy,
        post(
            &base,
            "/stellar/auth/logout",
            json!({"network": NETWORK}),
            Some(&ca),
        ),
    )
    .await;
    ok(reply);
    assert_eq!(used, none, "logout");
}
