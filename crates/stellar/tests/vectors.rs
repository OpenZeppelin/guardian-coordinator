use std::collections::BTreeSet;
use std::sync::OnceLock;

use coordinator_network_api::Liveness;
use coordinator_network_api::{COMMON_ERROR_CODES, WireError};
use coordinator_stellar::auth::{
    SessionChallenge, check_verifier, decode_proof, sep53_hash, verify_proof,
    webauthn_session_challenge,
};
use coordinator_stellar::encoding::{decode_canonical_base64, decode_lower_hex, decode_xdr};
use coordinator_stellar::expiry::{check_create_window, check_rule_valid, is_expired, liveness};
use coordinator_stellar::ids::{
    AccountId, ContractAddress, NetworkName, SignerId, SignerKind, VerifierAllowlists,
    VerifierInstance, classify, network_id,
};
use coordinator_stellar::ledger;
use coordinator_stellar::proposal::{proposal_id, proposal_id_preimage};
use coordinator_stellar::signature::verify_approval;
use coordinator_stellar::{STELLAR_ERROR_CODES, StellarError};
use serde_json::{Value, json};
use stellar_xdr::ScVal;

fn vectors() -> &'static Value {
    static VECTORS: OnceLock<Value> = OnceLock::new();
    VECTORS.get_or_init(|| {
        serde_json::from_str(include_str!("vectors/guardian-stellar-test-vectors.json")).unwrap()
    })
}

fn cases(array: &str) -> impl Iterator<Item = &'static Value> {
    vectors()[array].as_array().unwrap().iter()
}

fn cases_with(array: &str, check: &'static str) -> impl Iterator<Item = &'static Value> {
    cases(array).filter(move |c| c["check"] == check)
}

fn error_json(error: &StellarError) -> Value {
    let mut meta = serde_json::Map::new();
    meta.insert("retryable".into(), Value::Bool(error.retryable()));
    meta.extend(error.meta());
    json!({"code": error.code(), "http_status": error.status().as_u16(), "meta": meta})
}

fn assert_error(case: &Value, actual: Result<impl std::fmt::Debug, StellarError>) {
    let expected = &case["expected"]["error"];
    match actual {
        Ok(value) => panic!("{}: expected {expected}, got Ok({value:?})", case["id"]),
        Err(error) => assert_eq!(&error_json(&error), expected, "{}", case["id"]),
    }
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn u32_of(value: &Value) -> u32 {
    value.as_u64().unwrap().try_into().unwrap()
}

fn allowlists(value: &Value) -> VerifierAllowlists {
    let set = |key: &str| -> BTreeSet<[u8; 32]> {
        value[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| hex::decode(s(h)).unwrap().try_into().unwrap())
            .collect()
    };
    VerifierAllowlists {
        ed25519: set("ed25519_verifier"),
        webauthn: set("webauthn_verifier"),
    }
}

fn default_allowlists() -> VerifierAllowlists {
    allowlists(&vectors()["defaults"]["allowlists"])
}

fn verifier_instance(value: &Value) -> Option<VerifierInstance> {
    match value["executable"].as_str() {
        None => None,
        Some("wasm") => Some(VerifierInstance::Wasm(
            hex::decode(s(&value["wasm_hash"]))
                .unwrap()
                .try_into()
                .unwrap(),
        )),
        Some(_) => Some(VerifierInstance::NotWasm),
    }
}

fn challenge(value: &Value) -> SessionChallenge {
    SessionChallenge {
        deployment_id: s(&value["deployment_id"]).to_owned(),
        network: s(&value["network"]).to_owned(),
        network_id: hex::decode(s(&value["network_id"]))
            .unwrap()
            .try_into()
            .unwrap(),
        signer_id: s(&value["signer_id"]).to_owned(),
        nonce: hex::decode(s(&value["nonce"])).unwrap().try_into().unwrap(),
        issued_at: value["issued_at"].as_u64().unwrap(),
        expires_at: value["expires_at"].as_u64().unwrap(),
    }
}

#[test]
fn every_error_code_in_the_vectors_is_registered() {
    fn collect(value: &Value, out: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                if let (Some(Value::String(code)), Some(_)) =
                    (map.get("code"), map.get("http_status"))
                {
                    out.insert(code.clone());
                }
                map.values().for_each(|v| collect(v, out));
            }
            Value::Array(items) => items.iter().for_each(|v| collect(v, out)),
            _ => {}
        }
    }
    let mut used = BTreeSet::new();
    collect(vectors(), &mut used);
    let registered: BTreeSet<String> = COMMON_ERROR_CODES
        .iter()
        .chain(STELLAR_ERROR_CODES)
        .map(|c| c.to_string())
        .collect();
    let missing: Vec<_> = used.difference(&registered).collect();
    assert!(
        missing.is_empty(),
        "codes used by vectors but not registered: {missing:?}"
    );
}

#[test]
fn network_ids_and_names() {
    let mut checked = 0;
    for case in cases_with("networks", "network_id") {
        assert_eq!(
            hex::encode(network_id(s(&case["input"]["network_passphrase"]))),
            s(&case["expected"]["network_id"]),
            "{}",
            case["id"]
        );
        checked += 1;
    }
    for case in cases_with("networks", "network_name") {
        assert_eq!(
            NetworkName::parse(s(&case["input"]["network_name"])).is_some(),
            case["expected"]["valid"].as_bool().unwrap(),
            "{}",
            case["id"]
        );
        checked += 1;
    }
    assert_eq!(checked, 15);
}

#[test]
fn contract_strkeys() {
    let mut checked = 0;
    for case in cases("strkeys").filter(|c| c["input"]["type"] == "contract") {
        let parsed = ContractAddress::parse(s(&case["input"]["strkey"]));
        match case["expected"]["valid"].as_bool().unwrap() {
            true => assert_eq!(
                hex::encode(parsed.unwrap().0),
                s(&case["expected"]["payload"]),
                "{}",
                case["id"]
            ),
            false => assert!(parsed.is_none(), "{}", case["id"]),
        }
        checked += 1;
    }
    assert!(checked > 0);
}

#[test]
fn account_ids() {
    for case in cases_with("account_ids", "derive") {
        let id = AccountId::derive(
            NetworkName::parse(s(&case["input"]["network"])).unwrap(),
            ContractAddress::parse(s(&case["input"]["account_address"])).unwrap(),
        )
        .to_string();
        assert_eq!(id, s(&case["expected"]["account_id"]), "{}", case["id"]);
        assert_eq!(
            id.len() as u64,
            case["expected"]["length"].as_u64().unwrap()
        );
    }
    for case in cases_with("account_ids", "parse") {
        let configured: Vec<String> = case["input"]["configured_networks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| s(n).to_owned())
            .collect();
        let parsed = AccountId::parse(s(&case["input"]["account_id"]), |n| {
            configured.iter().any(|c| c == n)
        });
        if case["expected"].get("error").is_some() {
            assert_error(case, parsed);
        } else {
            let parsed = parsed.unwrap();
            assert_eq!(parsed.network.as_str(), s(&case["expected"]["network"]));
            assert_eq!(
                parsed.address.to_strkey(),
                s(&case["expected"]["account_address"])
            );
        }
    }
}

#[test]
fn signer_ids_from_chain_and_their_kinds() {
    let mut checked = 0;
    for case in cases_with("signers", "signer_xdr") {
        let decoded = decode_canonical_base64(s(&case["input"]["signer_xdr"]))
            .and_then(|bytes| decode_xdr::<ScVal>(&bytes).ok())
            .ok_or_else(StellarError::rpc_validation_failed)
            .and_then(|value| SignerId::from_scval(&value));
        if case["expected"].get("error").is_some() {
            assert_error(case, decoded);
            checked += 1;
            continue;
        }
        let signer = decoded.unwrap_or_else(|e| panic!("{}: {e:?}", case["id"]));
        assert_eq!(
            signer.to_string(),
            s(&case["expected"]["signer_id"]),
            "{}",
            case["id"]
        );
        let verifier = match &signer {
            SignerId::External { verifier, .. } => {
                verifier_instance(&case["input"]["verifier_instances"][verifier.to_strkey()])
            }
            SignerId::Delegated(_) => None,
        };
        let kind = classify(&signer, verifier, &allowlists(&case["input"]["allowlists"]));
        assert_eq!(
            kind.as_str(),
            s(&case["expected"]["kind"]),
            "{}",
            case["id"]
        );
        checked += 1;
    }
    assert_eq!(checked, 27);
}

#[test]
fn signer_ids_from_requests() {
    let mut checked = 0;
    for case in cases_with("signers", "signer_id_local") {
        let form = SignerId::parse(s(&case["input"]["signer_id"]))
            .and_then(|signer| signer.require_supported_form());
        if case["expected"].get("error").is_some() {
            assert_error(case, form);
        } else {
            assert_eq!(
                form.unwrap().as_str(),
                s(&case["expected"]["form"]),
                "{}",
                case["id"]
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 23);
}

#[test]
fn session_messages() {
    let mut checked = 0;
    for case in cases_with("signin", "message") {
        let message = challenge(&case["input"]["challenge"]).message();
        let expected = &case["expected"];
        assert_eq!(
            String::from_utf8(message.clone()).unwrap(),
            s(&expected["message"]),
            "{}",
            case["id"]
        );
        if let Some(hex_value) = expected["message_hex"].as_str() {
            assert_eq!(hex::encode(&message), hex_value);
        }
        if let Some(hash) = expected["sha256"].as_str() {
            use sha2::Digest;
            assert_eq!(hex::encode(sha2::Sha256::digest(&message)), hash);
        }
        if let Some(bytes) = expected["webauthn_challenge_bytes"].as_str() {
            assert_eq!(hex::encode(webauthn_session_challenge(&message)), bytes);
        }
        if let Some(hash) = expected["sep53_hash"].as_str() {
            assert_eq!(hex::encode(sep53_hash(&message)), hash);
        }
        checked += 1;
    }
    for case in cases_with("signin", "sep53") {
        let message = decode_lower_hex(s(&case["input"]["message_hex"])).unwrap();
        assert_eq!(
            hex::encode(sep53_hash(&message)),
            s(&case["expected"]["sep53_hash"])
        );
        checked += 1;
    }
    assert_eq!(checked, 7);
}

#[test]
fn ed25519_login_proofs() {
    let allowlists = default_allowlists();
    let mut checked = 0;
    for case in cases_with("signin", "verify")
        .filter(|c| s(&c["id"]).starts_with("signin/ed25519") && c["input"]["session"].is_null())
    {
        let input = &case["input"];
        let request = &input["request"];
        let stored = challenge(&input["stored_challenge"]);
        let result = SignerId::parse(s(&request["signer_id"])).and_then(|signer| {
            let proof = decode_proof(
                &signer,
                s(&request["proof"]["kind"]),
                s(&request["proof"]["value"]),
            )?;
            if stored.signer_id != s(&request["signer_id"])
                || hex::encode(stored.nonce) != s(&request["nonce"])
            {
                return Err(StellarError::authentication_failed());
            }
            verify_proof(&stored, &signer, &proof)?;
            check_verifier(
                &signer,
                SignerKind::Ed25519,
                verifier_instance(&input["chain"]["verifier_instance"]),
                &allowlists,
            )
        });
        if case["expected"].get("error").is_some() {
            assert_error(case, result);
        } else {
            assert_eq!(
                result.unwrap().as_str(),
                s(&case["expected"]["signer_kind"]),
                "{}",
                case["id"]
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 16);
}

#[test]
fn ed25519_approvals() {
    let mut checked = 0;
    for case in cases("signatures").filter(|c| s(&c["id"]).starts_with("signatures/ed25519")) {
        let input = &case["input"];
        let acting = SignerId::parse(s(&input["acting_signer"]["signer_id"])).unwrap();
        let SignerId::External { key_data, .. } = &acting else {
            panic!("{}: not an external signer", case["id"]);
        };
        let digest: [u8; 32] = hex::decode(s(&input["proposal"]["auth_digest"]))
            .unwrap()
            .try_into()
            .unwrap();
        let result = verify_approval(
            SignerKind::parse_supported(s(&input["acting_signer"]["kind"])).unwrap(),
            key_data,
            &digest,
            s(&input["request"]["signature"]["kind"]),
            s(&input["request"]["signature"]["value"]),
        );
        if case["expected"].get("error").is_some() {
            assert_error(case, result);
        } else {
            assert_eq!(
                hex::encode(result.unwrap().auth_payload_value),
                s(&case["expected"]["auth_payload_value_hex"]),
                "{}",
                case["id"]
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 14);
}

#[test]
fn proposal_ids() {
    for case in cases("proposal_ids") {
        let input = &case["input"];
        let network = NetworkName::parse(s(&input["network"])).unwrap();
        let account = ContractAddress::parse(s(&input["account_address"])).unwrap();
        let digest: [u8; 32] = hex::decode(s(&input["auth_digest"]))
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(
            hex::encode(proposal_id_preimage(&network, &account, &digest)),
            s(&case["expected"]["preimage"])
        );
        assert_eq!(
            hex::encode(proposal_id(&network, &account, &digest)),
            s(&case["expected"]["proposal_id"]),
            "{}",
            case["id"]
        );
    }
}

#[test]
fn ledger_keys() {
    let mut checked = 0;
    for case in cases("ledger_keys") {
        let input = &case["input"];
        let key = match s(&input["kind"]) {
            "contract_instance" => {
                ledger::contract_instance(&ContractAddress::parse(s(&input["contract"])).unwrap())
            }
            "entry_nonce" => {
                let address = s(&input["address"]);
                let nonce: i64 = s(&input["nonce"]).parse().unwrap();
                let sc_address = match ContractAddress::parse(address) {
                    Some(contract) => contract.to_sc_address(),
                    None => match SignerId::parse(&format!("delegated:{address}")).unwrap() {
                        SignerId::Delegated(
                            coordinator_stellar::ids::DelegatedAddress::Account(key),
                        ) => ledger::classic_account_address(key),
                        other => panic!("unexpected nonce address {other:?}"),
                    },
                };
                ledger::entry_nonce(sc_address, nonce)
            }
            "account" => {
                match SignerId::parse(&format!("delegated:{}", s(&input["account"]))).unwrap() {
                    SignerId::Delegated(coordinator_stellar::ids::DelegatedAddress::Account(
                        key,
                    )) => ledger::classic_account(key),
                    other => panic!("unexpected account {other:?}"),
                }
            }
            "config_setting" => ledger::state_archival_settings(),
            "contract_code" => ledger::contract_code(
                hex::decode(s(&input["wasm_hash"]))
                    .unwrap()
                    .try_into()
                    .unwrap(),
            ),
            other => panic!("unknown ledger key kind {other}"),
        };
        assert_eq!(
            ledger::to_base64(&key),
            s(&case["expected"]["ledger_key_xdr"]),
            "{}",
            case["id"]
        );
        checked += 1;
    }
    assert_eq!(checked, 13);
}

#[test]
fn expiry_rules() {
    let mut checked = 0;
    for case in cases_with("expiry", "entry_expiration") {
        let input = &case["input"];
        let latest = u32_of(&input["latest_ledger"]);
        let expiration = u32_of(&input["signature_expiration_ledger"]);
        let lifetime = u32_of(&input["max_proposal_lifetime_ledgers"]);
        if let Some(expired) = case["expected"]["expired"].as_bool() {
            assert_eq!(is_expired(latest, expiration), expired, "{}", case["id"]);
        }
        let create = check_create_window(latest, expiration, lifetime);
        match &case["expected"]["create"] {
            Value::String(accepted) if accepted == "accepted" => {
                assert!(create.is_ok(), "{}: {create:?}", case["id"])
            }
            expected => {
                let error = create.expect_err(s(&case["id"]));
                let expected = if expected.is_object() {
                    expected
                } else {
                    &case["expected"]["error"]
                };
                assert_eq!(&error_json(&error), expected, "{}", case["id"]);
            }
        }
        checked += 1;
    }
    for case in cases_with("expiry", "rule_valid_until") {
        let input = &case["input"];
        let result = check_rule_valid(
            u32_of(&input["context_rule_id"]),
            input["valid_until"].as_u64().map(|v| v as u32),
            u32_of(&input["latest_ledger"]),
        );
        if case["expected"].get("error").is_some() {
            assert_error(case, result);
        } else {
            assert_eq!(
                result.is_ok(),
                case["expected"]["rule_valid"].as_bool().unwrap(),
                "{}",
                case["id"]
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 13);
}

const LIFECYCLE_DEVIATIONS: &[(&str, &str)] = &[(
    "expiry/lifecycle-ledger-reset",
    "a latest ledger more than 720 below creation can be a lagging RPC; the proposal is hidden but kept (RFC 0003 6.3), not deleted as LIFE-13 says",
)];

#[test]
fn lifecycle_matches_the_spec_except_recorded_deviations() {
    let mut checked = 0;
    for case in cases_with("expiry", "lifecycle") {
        let input = &case["input"];
        let state = liveness(
            u32_of(&input["latest_ledger"]),
            u32_of(&input["signature_expiration_ledger"]),
            input["created_at_ledger"].as_i64(),
            input["stored_network_id"] == input["configured_network_id"],
            input["nonce_entry_exists"].as_bool().unwrap(),
        );
        let action = match state {
            Liveness::Active => "keep",
            Liveness::Expired | Liveness::Consumed => "delete",
            Liveness::Absent => "ignore",
        };
        let expected = s(&case["expected"]["action"]);
        let id = s(&case["id"]);
        match LIFECYCLE_DEVIATIONS
            .iter()
            .find(|(deviating, _)| *deviating == id)
        {
            Some(_) => assert_eq!((expected, action), ("delete", "ignore"), "{id}"),
            None => assert_eq!(action, expected, "{id}"),
        }
        if expected == "delete" && LIFECYCLE_DEVIATIONS.iter().all(|(d, _)| *d != id) {
            let reason = match state {
                Liveness::Expired => "expired",
                Liveness::Consumed => "consumed",
                _ => "none",
            };
            assert_eq!(reason, s(&case["expected"]["deletion_reason"]), "{id}");
        }
        checked += 1;
    }
    assert_eq!(checked, 7);
}
