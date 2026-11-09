use std::time::Duration;

use coordinator_network_api::WireError;
use coordinator_network_api::secret::CredentialUrl;
use coordinator_stellar::chain::{
    ContextType, RULE_NOT_FOUND_MARKER, instance_executable, parse_context_rule,
};
use coordinator_stellar::ids::{ContractAddress, SignerId, VerifierInstance};
use coordinator_stellar::ledger;
use coordinator_stellar::rpc::{RpcConfig, Simulation, SorobanRpc};
use stellar_xdr::ScVal;

const ACCOUNT_WASM: &str = "1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a";
const ED25519_VERIFIER_WASM: &str =
    "60e8798db610bdaf3370d39ebda56ee1dc2c15ce1c3a9e28b528bfa24a06b477";
const SIGNER_A: &str = "d759793bbc13a2819a827c76adb6fba8a49aee007f49f2d0992d99b825ad2c48";
const SIGNER_B: &str = "6355691c178a8ff91007a7478afb955ef7352c63e7b25703984cf78b26e21a56";
const SIGNER_D: &str = "e28a8970753332bd72fef413e6b0b2ef1b4aadda7aa2c141f233712a6876b351";
const SIGNER_E: &str = "d4eec1869fb1b8a4e817516ad5a931557cb56805c3eb16e8f3a803d647df7869";

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} must be set; run scripts/test-stellar-local.sh"))
}

fn rpc_with(passphrase: &str, urls: &[&str]) -> SorobanRpc {
    SorobanRpc::new(RpcConfig {
        network: "stellar-local".into(),
        passphrase: passphrase.into(),
        urls: urls
            .iter()
            .map(|u| CredentialUrl::new(u.to_string()))
            .collect(),
        timeout: Duration::from_secs(5),
    })
    .unwrap()
}

fn rpc() -> SorobanRpc {
    let url = env("STELLAR_LOCAL_RPC_URL");
    rpc_with(&env("STELLAR_LOCAL_PASSPHRASE"), &[url.as_str()])
}

fn contract(name: &str) -> ContractAddress {
    ContractAddress::parse(&env(name)).unwrap()
}

#[tokio::test]
#[ignore = "needs a local Stellar network: scripts/test-stellar-local.sh"]
async fn reads_instances_and_nonce_absence_in_one_call() {
    let account = contract("STELLAR_LOCAL_ACCOUNT");
    let verifier = contract("STELLAR_LOCAL_ED25519_VERIFIER");
    let keys = [
        ledger::contract_instance(&account),
        ledger::contract_instance(&verifier),
        ledger::entry_nonce(account.to_sc_address(), 1_234_567_890_123),
    ];
    let entries = rpc().ledger_entries(&keys).await.unwrap();
    assert!(entries.latest_ledger > 0);
    let wasm = |key| match instance_executable(entries.get(key).unwrap()).unwrap() {
        VerifierInstance::Wasm(hash) => hex::encode(hash),
        VerifierInstance::NotWasm => "not wasm".into(),
    };
    assert_eq!(wasm(&keys[0]), ACCOUNT_WASM);
    assert_eq!(wasm(&keys[1]), ED25519_VERIFIER_WASM);
    assert!(
        entries.get(&keys[2]).is_none(),
        "unused nonce must be absent"
    );
}

#[tokio::test]
#[ignore = "needs a local Stellar network: scripts/test-stellar-local.sh"]
async fn reads_rule_count_and_rule_zero() {
    let rpc = rpc();
    let account = contract("STELLAR_LOCAL_ACCOUNT");
    let verifier = contract("STELLAR_LOCAL_ED25519_VERIFIER");

    match rpc
        .simulate_view(&account, "get_context_rules_count", vec![])
        .await
        .unwrap()
    {
        Simulation::Returned { value, .. } => assert_eq!(value, ScVal::U32(1)),
        other => panic!("count simulation failed: {other:?}"),
    }

    let Simulation::Returned {
        value,
        latest_ledger,
    } = rpc
        .simulate_view(&account, "get_context_rule", vec![ScVal::U32(0)])
        .await
        .unwrap()
    else {
        panic!("rule 0 simulation failed");
    };
    assert!(latest_ledger > 0);
    let rule = parse_context_rule(&value).unwrap();
    assert_eq!(rule.id, 0);
    assert_eq!(rule.name, "multisig");
    assert_eq!(rule.context_type, ContextType::Default);
    assert_eq!(rule.policy_count, 0);
    assert_eq!(rule.valid_until, None);
    let ids: Vec<String> = rule.signers.iter().map(|s| s.id.to_string()).collect();
    let expected: Vec<String> = [SIGNER_A, SIGNER_B, SIGNER_D, SIGNER_E]
        .iter()
        .map(|key| {
            SignerId::External {
                verifier,
                key_data: hex::decode(key).unwrap(),
            }
            .to_string()
        })
        .collect();
    assert_eq!(ids, expected);
}

#[tokio::test]
#[ignore = "needs a local Stellar network: scripts/test-stellar-local.sh"]
async fn missing_rule_reports_contract_error_3000() {
    let account = contract("STELLAR_LOCAL_ACCOUNT");
    match rpc()
        .simulate_view(&account, "get_context_rule", vec![ScVal::U32(7)])
        .await
        .unwrap()
    {
        Simulation::Failed { error, .. } => {
            assert!(
                error.contains(RULE_NOT_FOUND_MARKER),
                "unexpected error text: {error}"
            )
        }
        other => panic!("missing rule must fail, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs a local Stellar network: scripts/test-stellar-local.sh"]
async fn passphrase_mismatch_and_dead_urls_are_rpc_unavailable() {
    let url = env("STELLAR_LOCAL_RPC_URL");
    let wrong = rpc_with("Test SDF Network ; September 2015", &[url.as_str()]);
    let error = wrong.latest_ledger().await.unwrap_err();
    assert_eq!(error.code(), "rpc_unavailable");

    let dead_then_live = rpc_with(
        &env("STELLAR_LOCAL_PASSPHRASE"),
        &["http://127.0.0.1:9/rpc", url.as_str()],
    );
    assert!(
        dead_then_live.latest_ledger().await.unwrap() > 0,
        "fallback to the second URL"
    );
}

#[tokio::test]
#[ignore = "needs a local Stellar network: scripts/test-stellar-local.sh"]
async fn passkey_fixture_has_two_signers_and_threshold_two() {
    let rpc = rpc();
    let account = contract("STELLAR_LOCAL_PASSKEY_ACCOUNT");
    let Simulation::Returned { value, .. } = rpc
        .simulate_view(&account, "get_context_rule", vec![ScVal::U32(0)])
        .await
        .unwrap()
    else {
        panic!("rule 0 simulation failed");
    };
    let rule = parse_context_rule(&value).unwrap();
    assert_eq!(rule.policy_count, 1);
    let ids: Vec<String> = rule.signers.iter().map(|s| s.id.to_string()).collect();
    let expected = [
        SignerId::External {
            verifier: contract("STELLAR_LOCAL_ED25519_VERIFIER"),
            key_data: hex::decode(SIGNER_A).unwrap(),
        },
        SignerId::External {
            verifier: contract("STELLAR_LOCAL_WEBAUTHN_VERIFIER"),
            key_data: hex::decode(env("STELLAR_LOCAL_PASSKEY_KEY_DATA")).unwrap(),
        },
    ]
    .map(|id| id.to_string());
    assert_eq!(ids, expected);

    match rpc
        .simulate_view(
            &contract("STELLAR_LOCAL_THRESHOLD_POLICY"),
            "get_threshold",
            vec![ScVal::U32(0), ScVal::Address(account.to_sc_address())],
        )
        .await
        .unwrap()
    {
        Simulation::Returned { value, .. } => assert_eq!(value, ScVal::U32(2)),
        other => panic!("get_threshold simulation failed: {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs a local Stellar network: scripts/test-stellar-local.sh"]
async fn deployed_verifier_refuses_sign_in_proofs() {
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("vectors/guardian-stellar-test-vectors.json")).unwrap();
    let case = vectors["live"]["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "live/local-webauthn-proof-refused-on-chain")
        .unwrap();
    let bytes = |raw: &[u8]| ScVal::Bytes(raw.to_vec().try_into().unwrap());
    let rpc = rpc();
    let verifier = contract("STELLAR_LOCAL_WEBAUTHN_VERIFIER");
    let calls = case["input"]["calls"].as_array().unwrap();
    let results = case["expected"]["results"].as_array().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(results.len(), calls.len());
    for (call, expected) in calls.iter().zip(results) {
        assert_eq!(call["probe"], expected["probe"]);
        let args = vec![
            bytes(&hex::decode(call["signature_payload"].as_str().unwrap()).unwrap()),
            bytes(&hex::decode(call["key_data"].as_str().unwrap()).unwrap()),
            bytes(
                &coordinator_stellar::encoding::decode_canonical_base64(
                    call["sig_data_xdr"].as_str().unwrap(),
                )
                .unwrap(),
            ),
        ];
        let outcome = rpc.simulate_view(&verifier, "verify", args).await.unwrap();
        match (expected["chain"].as_str().unwrap(), outcome) {
            ("refused", Simulation::Failed { error, .. }) => assert!(
                error.contains(expected["chain_result"].as_str().unwrap()),
                "{}: {error}",
                call["probe"]
            ),
            ("accepted", Simulation::Returned { value, .. }) => {
                assert_eq!(value, ScVal::Bool(true), "{}", call["probe"])
            }
            (expected, outcome) => {
                panic!("{}: expected {expected}, got {outcome:?}", call["probe"])
            }
        }
    }
}

async fn rule_zero(
    rpc: &SorobanRpc,
    account: &ContractAddress,
) -> coordinator_stellar::chain::ContextRule {
    let Simulation::Returned { value, .. } = rpc
        .simulate_view(account, "get_context_rule", vec![ScVal::U32(0)])
        .await
        .unwrap()
    else {
        panic!("rule 0 simulation failed");
    };
    parse_context_rule(&value).unwrap()
}

fn delegated(name: &str) -> String {
    format!("delegated:{}", env(name))
}

#[tokio::test]
#[ignore = "needs a local Stellar network: scripts/test-stellar-local.sh"]
async fn delegated_fixture_reads_back() {
    let rpc = rpc();
    let a = SignerId::External {
        verifier: contract("STELLAR_LOCAL_ED25519_VERIFIER"),
        key_data: hex::decode(SIGNER_A).unwrap(),
    }
    .to_string();
    let cases = [
        (
            "STELLAR_LOCAL_DELEGATED_ACCOUNT",
            vec![a.clone(), delegated("STELLAR_LOCAL_WALLET_ADDRESS")],
            0,
        ),
        (
            "STELLAR_LOCAL_PAUSE_ACCOUNT",
            vec![a.clone(), delegated("STELLAR_LOCAL_WALLET_ADDRESS")],
            0,
        ),
        (
            "STELLAR_LOCAL_MUTABLE_ACCOUNT",
            vec![a.clone(), delegated("STELLAR_LOCAL_MUTABLE_WALLET_ADDRESS")],
            0,
        ),
        (
            "STELLAR_LOCAL_WALLET_ONLY_ACCOUNT",
            vec![delegated("STELLAR_LOCAL_WALLET_ADDRESS")],
            1,
        ),
        (
            "STELLAR_LOCAL_AS14_ACCOUNT",
            vec![a.clone(), delegated("STELLAR_LOCAL_PASSKEY_ACCOUNT")],
            0,
        ),
        (
            "STELLAR_LOCAL_MIXED_ACCOUNT",
            vec![
                a.clone(),
                SignerId::External {
                    verifier: contract("STELLAR_LOCAL_WEBAUTHN_VERIFIER"),
                    key_data: hex::decode(env("STELLAR_LOCAL_PASSKEY_KEY_DATA")).unwrap(),
                }
                .to_string(),
                delegated("STELLAR_LOCAL_WALLET_ADDRESS"),
            ],
            0,
        ),
    ];
    for (name, signers, policies) in cases {
        let rule = rule_zero(&rpc, &contract(name)).await;
        let ids: Vec<String> = rule.signers.iter().map(|s| s.id.to_string()).collect();
        assert_eq!(ids, signers, "{name}");
        assert_eq!(rule.policy_count, policies, "{name}");
    }
    match rpc
        .simulate_view(
            &contract("STELLAR_LOCAL_THRESHOLD_POLICY"),
            "get_threshold",
            vec![
                ScVal::U32(0),
                ScVal::Address(contract("STELLAR_LOCAL_WALLET_ONLY_ACCOUNT").to_sc_address()),
            ],
        )
        .await
        .unwrap()
    {
        Simulation::Returned { value, .. } => assert_eq!(value, ScVal::U32(1)),
        other => panic!("get_threshold simulation failed: {other:?}"),
    }

    let thresholds = |name: &str| {
        let key = stellar_strkey::ed25519::PublicKey::from_string(&env(name))
            .unwrap()
            .0;
        ledger::classic_account(key)
    };
    let keys = [
        thresholds("STELLAR_LOCAL_WALLET_ADDRESS"),
        thresholds("STELLAR_LOCAL_MULTIKEY_WALLET_ADDRESS"),
    ];
    let entries = rpc.ledger_entries(&keys).await.unwrap();
    let read = |key| match entries.get(key) {
        Some(stellar_xdr::LedgerEntryData::Account(account)) => account.thresholds.0,
        other => panic!("not an account entry: {other:?}"),
    };
    assert_eq!(read(&keys[0]), [1, 0, 0, 0]);
    assert_eq!(read(&keys[1]), [1, 0, 2, 0]);
}
