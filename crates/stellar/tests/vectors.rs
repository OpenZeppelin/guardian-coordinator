use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use coordinator_network_api::access::{
    acting_signer, authorized_as, require_member, require_proposer, require_session_member,
};
use coordinator_network_api::{Actor, COMMON_ERROR_CODES, Liveness, Member, WireError};
use coordinator_stellar::auth::{
    SessionChallenge, check_verifier, decode_proof, sep53_hash, session_webauthn_challenge,
    verify_proof,
};
use coordinator_stellar::chain::{classic_account, instance_executable};
use coordinator_stellar::delegated::{
    ChainState, DEFAULT_MAX_ENTRY_BYTES, DelegatedEntry, DelegatedSigner, chain_check,
    classic_account_check,
};
use coordinator_stellar::encoding::{decode_canonical_base64, decode_lower_hex, decode_xdr};
use coordinator_stellar::expiry::{check_create_window, check_rule_valid, is_expired, liveness};
use coordinator_stellar::flows::{
    CreateRequest, account_code, rule_from_simulation, rule_snapshot, snapshot_signers,
};
use coordinator_stellar::ids::{
    AccountId, ContractAddress, DelegatedAddress, NetworkName, SignerId, SignerKind,
    VerifierAllowlists, VerifierInstance, account_key, classify, network_id,
};
use coordinator_stellar::ledger;
use coordinator_stellar::proposal::{proposal_id, proposal_id_preimage};
use coordinator_stellar::rpc::{Simulation, passphrase_matches};
use coordinator_stellar::signature::{ApprovalContext, bundle_values, verify_approval};
use coordinator_stellar::webauthn::DEFAULT_MAX_SIG_DATA_BYTES;
use coordinator_stellar::{STELLAR_ERROR_CODES, StellarError};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use stellar_xdr::{LedgerEntryData, ScVal};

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

const SESSION_STAGE_ERROR: &str = "stellar_session_signer_limit";

const PINNED_CASES: &[(&str, usize)] = &[
    ("networks", 19),
    ("strkeys", 25),
    ("create_requests", 27),
    ("auth_digests", 12),
    ("signers", 50),
    ("auth_payloads", 16),
    ("ledger_keys", 13),
    ("signin", 91),
    ("signatures", 87),
    ("classic_accounts", 8),
    ("expiry", 20),
    ("proposal_ids", 5),
    ("account_ids", 14),
    ("live", 35),
];

const RUN_HERE: &[(&str, Option<&str>)] = &[
    ("networks", None),
    ("strkeys", None),
    ("create_requests", None),
    ("signers", None),
    ("ledger_keys", None),
    ("signin", Some("message")),
    ("signin", Some("sep53")),
    ("signin", Some("verify")),
    ("signin", Some("acting_signer")),
    ("signin", Some("membership")),
    ("classic_accounts", None),
    ("signatures", None),
    ("expiry", None),
    ("proposal_ids", None),
    ("account_ids", None),
    ("live", None),
];

const RUN_WITH_POSTGRES: &[(&str, Option<&str>)] = &[("signin", Some("logout"))];

const RUN_IN_CLIENT: &[(&str, &str, &str)] = &[(
    "signin/client-",
    include_str!("../../../packages/stellar-client/test/vectors.test.ts"),
    "describe('client challenge checks'",
)];

fn run_in_client(id: &str) -> bool {
    RUN_IN_CLIENT
        .iter()
        .any(|(prefix, _, _)| id.starts_with(prefix))
}

const RUN_ELSEWHERE: &[(&str, &str, &str)] = &[
    (
        "live/onchain-verifier-crosscheck",
        include_str!("vectors.rs"),
        "fn onchain_crosscheck()",
    ),
    (
        "live/local-webauthn-proof-refused-on-chain",
        include_str!("local_network.rs"),
        "fn deployed_verifier_refuses_sign_in_proofs()",
    ),
];
const NOT_RUN: &[(&str, &str)] = &[
    (
        "auth_digests/",
        "app work: the app computes the digest; the coordinator stores the entry without decoding it (PROP-3)",
    ),
    (
        "auth_payloads/",
        "app work: the app assembles the AuthPayload at submission from the bundle",
    ),
    (
        "live/real-entry-",
        "app work: the app decodes a submitted entry; the coordinator does not decode entries",
    ),
    (
        "live/host-order-crosscheck",
        "evidence from the vector generator for AuthPayload ordering",
    ),
    (
        "live/local-nonce-consumed-",
        "recorded on the generator's local network; tests/local_network.rs checks consumption on ours",
    ),
];

fn not_run(id: &str) -> Option<&'static str> {
    NOT_RUN
        .iter()
        .find(|(prefix, _)| id.starts_with(prefix))
        .map(|(_, reason)| *reason)
}

fn group_cases(group: &str) -> impl Iterator<Item = &'static Value> {
    let cases = &vectors()[group];
    cases["cases"]
        .as_array()
        .or_else(|| cases.as_array())
        .unwrap()
        .iter()
}

fn runnable(group: &str, check: Option<&'static str>) -> impl Iterator<Item = &'static Value> {
    group_cases(group).filter(move |c| {
        check.is_none_or(|check| c["check"] == check) && not_run(s(&c["id"])).is_none()
    })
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
fn strkeys() {
    let mut checked = 0;
    for case in cases("strkeys") {
        let raw = s(&case["input"]["strkey"]);
        let parsed = match s(&case["input"]["type"]) {
            "contract" => ContractAddress::parse(raw).map(|address| address.0),
            "account" => account_key(raw),
            other => panic!("{}: unknown strkey type {other}", case["id"]),
        };
        match case["expected"]["valid"].as_bool().unwrap() {
            true => assert_eq!(
                hex::encode(parsed.unwrap()),
                s(&case["expected"]["payload"]),
                "{}",
                case["id"]
            ),
            false => assert!(parsed.is_none(), "{}", case["id"]),
        }
        checked += 1;
    }
    assert_eq!(checked, 25);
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
            assert_eq!(hex::encode(session_webauthn_challenge(&message)), bytes);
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
fn login_proofs() {
    let allowlists = default_allowlists();
    let mut checked = 0;
    for case in runnable("signin", Some("verify")) {
        let input = &case["input"];
        let request = &input["request"];
        let stored = challenge(&input["stored_challenge"]);
        let result = SignerId::parse(s(&request["signer_id"])).and_then(|signer| {
            let proof = decode_proof(
                &signer,
                s(&request["proof"]["kind"]),
                s(&request["proof"]["value"]),
                DEFAULT_MAX_SIG_DATA_BYTES,
            )?;
            if stored.signer_id != s(&request["signer_id"])
                || hex::encode(stored.nonce) != s(&request["nonce"])
            {
                return Err(StellarError::authentication_failed());
            }
            verify_proof(&stored, &signer, &proof)?;
            match &signer {
                SignerId::External { .. } => check_verifier(
                    &signer,
                    proof.kind(),
                    verifier_instance(&input["chain"]["verifier_instance"]),
                    &allowlists,
                ),
                SignerId::Delegated(_) => classic_account_check(
                    stub_thresholds(&input["chain"]["account"]),
                    s(&request["signer_id"]),
                )
                .map(|()| SignerKind::Delegated),
            }
        });
        match case["expected"]["error"]["code"].as_str() {
            Some(SESSION_STAGE_ERROR) => {
                assert!(result.is_ok(), "{}: the proof is valid", case["id"])
            }
            Some(_) => assert_error(case, result),
            None => assert_eq!(
                result.unwrap().as_str(),
                s(&case["expected"]["signer_kind"]),
                "{}",
                case["id"]
            ),
        }
        checked += 1;
    }
    assert_eq!(checked, runnable("signin", Some("verify")).count());
    assert_eq!(checked, 49);
}

fn approval_context<'a>(
    signer: &'a SignerId,
    snapshot_kind: &str,
    account: &'a ContractAddress,
    proposal: &Value,
    digest: &'a [u8; 32],
) -> ApprovalContext<'a> {
    ApprovalContext {
        signer,
        snapshot_kind: SignerKind::parse_supported(snapshot_kind).unwrap(),
        account,
        network_id: network_id(s(&proposal["network_passphrase"])),
        auth_digest: digest,
        max_webauthn_bytes: DEFAULT_MAX_SIG_DATA_BYTES,
        max_delegated_bytes: DEFAULT_MAX_ENTRY_BYTES,
    }
}

fn delegated_chain(
    signer: &SignerId,
    entry: &DelegatedEntry,
    chain: &Value,
    proposal_expiration: u32,
) -> Result<(), StellarError> {
    let SignerId::Delegated(DelegatedAddress::Account(key)) = signer else {
        panic!("not a delegated account signer");
    };
    chain_check(
        &DelegatedSigner {
            signer_id: &signer.to_string(),
            g_address: &stellar_strkey::ed25519::PublicKey(*key).to_string(),
        },
        entry,
        &ChainState::from_reads(
            stub_account(&chain["account"]).as_ref(),
            chain["delegated_nonce_entry_exists"]
                .as_bool()
                .unwrap()
                .then(stub_nonce_entry)
                .as_ref(),
            u32_of(&chain["latest_ledger"]),
        )
        .unwrap(),
        proposal_expiration,
        u32_of(&chain["max_proposal_lifetime_ledgers"]),
    )
}

#[test]
fn approvals() {
    assert!(
        group_cases("signatures")
            .all(|c| c["check"].is_null() || c["check"] == "delegated_preimage"),
        "a signatures case has a check no test reads"
    );
    let mut checked = 0;
    for case in runnable("signatures", None).filter(|c| c["check"].is_null()) {
        let input = &case["input"];
        let proposal = &input["proposal"];
        let acting = SignerId::parse(s(&input["acting_signer"]["signer_id"])).unwrap();
        let account = ContractAddress::parse(s(&proposal["account_address"])).unwrap();
        let digest: [u8; 32] = hex::decode(s(&proposal["auth_digest"]))
            .unwrap()
            .try_into()
            .unwrap();
        let context = approval_context(
            &acting,
            s(&input["acting_signer"]["kind"]),
            &account,
            proposal,
            &digest,
        );
        let result = verify_approval(
            &context,
            s(&input["request"]["signature"]["kind"]),
            s(&input["request"]["signature"]["value"]),
        )
        .and_then(|verified| match &verified.delegated {
            Some(entry) => delegated_chain(
                &acting,
                entry,
                &input["chain"],
                u32_of(&proposal["signature_expiration_ledger"]),
            )
            .map(|()| verified),
            None => Ok(verified),
        });
        if case["expected"].get("error").is_some() {
            assert_error(case, result);
        } else {
            let verified = result.unwrap_or_else(|e| panic!("{}: {}", case["id"], error_json(&e)));
            let expected = &case["expected"];
            let (auth_payload_value, delegated_entry) =
                bundle_values(verified.kind, &verified.value);
            match expected["auth_payload_value_hex"].as_str() {
                Some(hex_value) => assert_eq!(
                    hex::encode(decode_canonical_base64(&auth_payload_value).unwrap()),
                    hex_value,
                    "{}",
                    case["id"]
                ),
                None => assert_eq!(
                    auth_payload_value,
                    s(&expected["auth_payload_value_xdr"]),
                    "{}",
                    case["id"]
                ),
            }
            assert_eq!(
                delegated_entry,
                (verified.kind == SignerKind::Delegated)
                    .then(|| s(&input["request"]["signature"]["value"]).to_owned()),
                "{}",
                case["id"]
            );
            if let Some(entry) = &verified.delegated {
                assert_eq!(
                    hex::encode(entry.signed_hash(context.network_id)),
                    s(&input["value_components"]["signed_hash"]),
                    "{}",
                    case["id"]
                );
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 86);
    assert_eq!(
        checked,
        runnable("signatures", None)
            .filter(|c| c["check"].is_null())
            .count()
    );
}

#[test]
fn delegated_preimage_golden_vector() {
    use stellar_xdr::{
        InvokeContractArgs, Limits, ScMap, ScMapEntry, ScSymbol, ScVec, SorobanAddressCredentials,
        SorobanAuthorizationEntry, SorobanAuthorizedFunction, SorobanAuthorizedInvocation,
        SorobanCredentials, WriteXdr,
    };
    let case = group_cases("signatures")
        .find(|c| c["check"] == "delegated_preimage")
        .unwrap();
    let input = &case["input"];
    let key = account_key(s(&input["signer"])).unwrap();
    let account = ContractAddress::parse(s(&input["account_address"])).unwrap();
    let digest = hex::decode(s(&input["auth_digest"])).unwrap();
    let symbol = |name: &str| ScVal::Symbol(ScSymbol(name.try_into().unwrap()));
    let bytes = |value: &[u8]| ScVal::Bytes(value.to_vec().try_into().unwrap());
    let unsigned = SorobanAuthorizationEntry {
        credentials: SorobanCredentials::Address(SorobanAddressCredentials {
            address: coordinator_stellar::ledger::classic_account_address(key),
            nonce: s(&input["nonce"]).parse().unwrap(),
            signature_expiration_ledger: u32_of(&input["signature_expiration_ledger"]),
            signature: ScVal::Vec(Some(ScVec(
                vec![ScVal::Map(Some(ScMap(
                    vec![
                        ScMapEntry {
                            key: symbol("public_key"),
                            val: bytes(&key),
                        },
                        ScMapEntry {
                            key: symbol("signature"),
                            val: bytes(&[0; 64]),
                        },
                    ]
                    .try_into()
                    .unwrap(),
                )))]
                .try_into()
                .unwrap(),
            ))),
        }),
        root_invocation: SorobanAuthorizedInvocation {
            function: SorobanAuthorizedFunction::ContractFn(InvokeContractArgs {
                contract_address: account.to_sc_address(),
                function_name: ScSymbol("__check_auth".try_into().unwrap()),
                args: vec![bytes(&digest)].try_into().unwrap(),
            }),
            sub_invocations: Default::default(),
        },
    };
    let encoded = unsigned.to_xdr(Limits::none()).unwrap();
    let entry = DelegatedEntry::decode(&encoded, DEFAULT_MAX_ENTRY_BYTES).unwrap();
    let network = network_id(s(&input["network_passphrase"]));
    assert_eq!(
        hex::encode(entry.signed_hash(network)),
        s(&case["expected"]["signed_hash"])
    );
    assert_eq!(
        hex::encode(Sha256::digest(
            hex::decode(s(&case["expected"]["preimage"])).unwrap()
        )),
        s(&case["expected"]["signed_hash"])
    );
    use ed25519_dalek::Signer;
    let signature = ed25519_dalek::SigningKey::from_bytes(&[0x11; 32])
        .sign(&entry.signed_hash(network))
        .to_bytes();
    assert_eq!(hex::encode(signature), s(&case["expected"]["signature"]));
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
    "a latest ledger more than 720 below creation can be a lagging RPC; the proposal is hidden but kept (docs/DESIGN.md, deviations), not deleted as LIFE-13 says",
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

#[test]
fn every_case_runs_or_is_listed_as_not_run() {
    for (group, pinned) in PINNED_CASES {
        assert_eq!(
            group_cases(group).count(),
            *pinned,
            "{group}: the vector file changed its case count; update the tests and PINNED_CASES"
        );
    }
    let groups: BTreeSet<&str> = vectors()
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, v)| v.is_array() || v.get("cases").is_some_and(Value::is_array))
        .map(|(k, _)| k.as_str())
        .filter(|k| !["conventions"].contains(k))
        .collect();
    let pinned: BTreeSet<&str> = PINNED_CASES.iter().map(|(g, _)| *g).collect();
    assert_eq!(groups, pinned, "a vector group is not pinned");

    let handled = |group: &str, check: &Value| {
        RUN_HERE
            .iter()
            .chain(RUN_WITH_POSTGRES)
            .any(|(g, c)| *g == group && c.is_none_or(|c| check == c))
    };
    for group in &pinned {
        for case in group_cases(group) {
            let id = s(&case["id"]);
            assert!(
                not_run(id).is_some() || run_in_client(id) || handled(group, &case["check"]),
                "{id}: no test runs this case; run it or list it in NOT_RUN with a reason"
            );
        }
    }
    for (id, source, test) in RUN_ELSEWHERE {
        assert!(
            group_cases("live").any(|c| c["id"] == *id),
            "RUN_ELSEWHERE entry {id} matches no case"
        );
        assert!(
            source.contains(test),
            "{id} is handled by {test}, which no longer exists"
        );
    }
    for (prefix, source, test) in RUN_IN_CLIENT {
        assert!(
            pinned
                .iter()
                .any(|g| group_cases(g).any(|c| s(&c["id"]).starts_with(prefix))),
            "RUN_IN_CLIENT entry {prefix} matches no case"
        );
        assert!(
            source.contains(test),
            "{prefix} is handled by {test} in the Stellar client, which no longer exists"
        );
    }
    for (prefix, _) in NOT_RUN {
        assert!(
            pinned
                .iter()
                .any(|g| group_cases(g).any(|c| s(&c["id"]).starts_with(prefix))),
            "NOT_RUN entry {prefix} matches no case"
        );
    }
}

#[test]
fn rpc_passphrase_checks() {
    let mut checked = 0;
    for case in cases_with("networks", "passphrase_check") {
        let input = &case["input"];
        let matches = passphrase_matches(
            s(&input["configured_passphrase"]),
            s(&input["rpc_passphrase"]),
        );
        assert_eq!(matches, case["expected"]["match"], "{}", case["id"]);
        assert_eq!(matches, case["expected"]["url_usable"], "{}", case["id"]);
        checked += 1;
    }
    assert_eq!(checked, 4);
}

#[test]
fn create_request_syntax() {
    let network = s(&vectors()["defaults"]["network"]);
    // A network with every limit at its default (LIM-1, LIM-2).
    let config = coordinator_stellar::config::StellarConfig::from_json(
        &json!({"networks": [{
            "name": network,
            "network_passphrase": "vectors",
            "rpc_urls": ["http://127.0.0.1:1"],
            "account_wasm_hashes": ["00".repeat(32)],
            "ed25519_verifier_wasm_hashes": [],
            "webauthn_verifier_wasm_hashes": [],
        }]})
        .to_string(),
    )
    .unwrap();
    let limits = &config.networks[network];
    assert_eq!(
        limits.payload_max_bytes as u64,
        vectors()["defaults"]["limits"]["payload_bytes"]
            .as_u64()
            .unwrap()
    );
    assert_eq!(
        limits.auth_entry_max_bytes as u64,
        vectors()["defaults"]["limits"]["auth_entry_bytes"]
            .as_u64()
            .unwrap()
    );
    let mut checked = 0;
    for case in runnable("create_requests", None) {
        let request = &case["input"]["request"];
        let result = serde_json::from_value::<CreateRequest>(request.clone())
            .map_err(|e| StellarError::invalid_input(e.to_string()))
            .and_then(|request| {
                let account = AccountId::parse(&request.account_id, |name| name == network)?;
                let checked = request.check(limits)?;
                Ok((request, account, checked))
            });
        let expected = &case["expected"];
        if expected.get("error").is_some() {
            assert_error(case, result.map(|(_, account, _)| account.to_string()));
        } else {
            assert_eq!(expected["accepted"], true, "{}", case["id"]);
            let (request, account, checked) = result
                .unwrap_or_else(|e| panic!("{}: refused with {}", case["id"], error_json(&e)));
            let stored = json!({
                "account_id": account.to_string(),
                "account_address": account.address.to_strkey(),
                "context_rule_id": request.context_rule_id,
                "nonce": checked.nonce.to_string(),
                "signature_expiration_ledger": request.signature_expiration_ledger,
                "auth_digest": hex::encode(checked.digest),
                "auth_entry_bytes": checked.entry.len(),
                "auth_entry_sha256": hex::encode(Sha256::digest(&checked.entry)),
            });
            assert_eq!(stored, expected["stored"], "{}", case["id"]);
        }
        checked += 1;
    }
    assert_eq!(checked, 27);
}

fn session_signers(session: &Value) -> Option<Vec<Actor>> {
    session["signers"].as_array().map(|signers| {
        signers
            .iter()
            .map(|signer| Actor {
                signer_id: s(&signer["signer_id"]).to_owned(),
                signer_kind: s(&signer["signer_kind"]).to_owned(),
            })
            .collect()
    })
}

fn acting(session: Option<&[Actor]>, raw: &Value) -> Result<Actor, StellarError> {
    let raw = raw
        .as_str()
        .ok_or_else(|| StellarError::invalid_input("signer_id is required"))?;
    let signer_id = SignerId::parse(raw)?.to_string();
    Ok(acting_signer(session, &signer_id)?)
}

#[test]
fn acting_signers() {
    let mut checked = 0;
    for case in runnable("signin", Some("acting_signer")) {
        let input = &case["input"];
        let session = session_signers(&input["session"]);
        let result = acting(session.as_deref(), &input["signer_id"]);
        match case["expected"].get("error") {
            Some(_) => assert_error(case, result),
            None => {
                let actor = result.unwrap();
                assert_eq!(
                    json!({"signer_id": actor.signer_id, "signer_kind": actor.signer_kind}),
                    case["expected"]["acting_signer"],
                    "{}",
                    case["id"]
                );
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 9);
}

#[test]
fn proposal_membership() {
    let mut checked = 0;
    for case in runnable("signin", Some("membership")) {
        let input = &case["input"];
        let session = session_signers(&input["session"]).unwrap();
        let proposal = &input["proposal"];
        let members: Vec<Member> = proposal["rule_snapshot"]["signers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| Member {
                signer_id: s(&m["signer_id"]).to_owned(),
                kind: s(&m["kind"]).to_owned(),
            })
            .collect();
        let expected = &case["expected"];
        match s(&input["operation"]) {
            "list" => assert_eq!(
                authorized_as(&members, &session).is_some(),
                expected["visible"],
                "{}",
                case["id"]
            ),
            operation => {
                let result = match operation {
                    "get" => require_session_member(&members, &session)
                        .cloned()
                        .map_err(StellarError::from),
                    "approve" => acting(Some(&session), &input["signer_id"]).and_then(|actor| {
                        require_member(&members, &actor)?;
                        Ok(actor)
                    }),
                    "cancel" => acting(Some(&session), &input["signer_id"]).and_then(|actor| {
                        require_proposer(s(&proposal["proposer"]), &actor)?;
                        Ok(actor)
                    }),
                    other => panic!("{}: unknown operation {other}", case["id"]),
                };
                match expected.get("error") {
                    Some(_) => assert_error(case, result),
                    None => assert_eq!(
                        result.unwrap().signer_id,
                        s(&expected["authorized_as"]),
                        "{}",
                        case["id"]
                    ),
                }
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 10);
}

fn xdr<T: stellar_xdr::ReadXdr>(value: &Value) -> T {
    decode_xdr(&decode_canonical_base64(s(value)).unwrap()).unwrap()
}

fn live_instance(case: &Value) {
    let instance = instance_executable(&xdr::<LedgerEntryData>(&case["input"]["entry_xdr"]));
    let expected = &case["expected"];
    assert_eq!(expected["present"], true, "{}", case["id"]);
    match instance.unwrap() {
        VerifierInstance::Wasm(hash) => {
            assert_eq!(expected["executable"], "wasm", "{}", case["id"]);
            assert_eq!(
                hex::encode(hash),
                s(&expected["wasm_hash"]),
                "{}",
                case["id"]
            );
        }
        VerifierInstance::NotWasm => assert_ne!(expected["executable"], "wasm", "{}", case["id"]),
    }
}

fn live_account_code(case: &Value) {
    let input = &case["input"];
    let address = ContractAddress::parse(s(&input["account_address"])).unwrap();
    assert_eq!(
        ledger::to_base64(&ledger::contract_instance(&address)),
        s(&input["ledger_key_xdr"]),
        "{}",
        case["id"]
    );
    let data = (!input["entry_xdr"].is_null()).then(|| xdr::<LedgerEntryData>(&input["entry_xdr"]));
    let result = account_code(data.as_ref());
    match case["expected"].get("error") {
        Some(_) => assert_error(case, result),
        None => {
            assert_eq!(case["expected"]["code_check"], "passed", "{}", case["id"]);
            assert_eq!(
                hex::encode(result.unwrap()),
                s(&case["expected"]["wasm_hash"]),
                "{}",
                case["id"]
            );
        }
    }
}

fn live_rules(case: &Value) {
    let input = &case["input"];
    let instances: BTreeMap<ContractAddress, VerifierInstance> = input["verifier_instances"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                ContractAddress::parse(s(&v["contract"])).unwrap(),
                instance_executable(&xdr::<LedgerEntryData>(&v["entry_xdr"])).unwrap(),
            )
        })
        .collect();
    let allowlists = allowlists(&input["allowlists"]);
    let rules: Vec<Value> = input["get_context_rule"]
        .as_array()
        .unwrap()
        .iter()
        .map(|read| {
            let rule_id = u32_of(&read["rule_id"]);
            let simulation = Simulation::Returned {
                value: xdr::<ScVal>(&read["result_xdr"]),
                latest_ledger: u32_of(&read["latest_ledger"]),
            };
            let (rule, read_at) = rule_from_simulation(rule_id, simulation)
                .unwrap()
                .expect("the recorded rule exists");
            let signers = snapshot_signers(&rule, &instances, &allowlists);
            serde_json::to_value(rule_snapshot(&rule, read_at, signers)).unwrap()
        })
        .collect();
    assert_eq!(
        Value::from(rules),
        case["expected"]["rules"],
        "{}",
        case["id"]
    );

    let missing = Simulation::Failed {
        error: s(&input["get_context_rule_999"]["error"]).to_owned(),
        latest_ledger: 0,
    };
    assert_eq!(
        rule_from_simulation(999, missing).unwrap(),
        None,
        "{}",
        case["id"]
    );
    assert_eq!(
        error_json(&StellarError::RuleNotFound {
            context_rule_id: 999
        }),
        case["expected"]["rule_999"],
        "{}",
        case["id"]
    );
}

fn live_classic_nonce(case: &Value) {
    let input = &case["input"];
    let key = account_key(s(&input["address"])).unwrap();
    let nonce: i64 = s(&input["nonce"]).parse().unwrap();
    assert_eq!(
        ledger::to_base64(&ledger::entry_nonce(
            coordinator_stellar::ledger::classic_account_address(key),
            nonce
        )),
        s(&input["nonce_ledger_key_xdr"]),
        "{}",
        case["id"]
    );
    let reads = &input["get_ledger_entries"];
    let nonce_entry = xdr::<LedgerEntryData>(&reads["entry_xdr"]);
    let state =
        ChainState::from_reads(None, Some(&nonce_entry), u32_of(&reads["latest_ledger"])).unwrap();
    assert_eq!(
        state.nonce_exists, case["expected"]["consumed"],
        "{}",
        case["id"]
    );
}

fn live_nonce(case: &Value) {
    let input = &case["input"];
    let address = ContractAddress::parse(s(&input["address"])).unwrap();
    let nonce: i64 = s(&input["nonce"]).parse().unwrap();
    assert_eq!(
        ledger::to_base64(&ledger::entry_nonce(address.to_sc_address(), nonce)),
        s(&input["nonce_ledger_key_xdr"]),
        "{}",
        case["id"]
    );
    let reads = &input["get_ledger_entries"];
    let latest = u32_of(&reads["latest_ledger"]);
    let expiration = u32_of(&input["signature_expiration_ledger"]);
    let present = reads.get("entry_xdr").is_some_and(|v| !v.is_null())
        || reads["entries"].as_array().is_some_and(|entries| {
            entries
                .iter()
                .any(|e| e["key"] == input["nonce_ledger_key_xdr"])
        });
    let expected = &case["expected"];
    if expected["consumed"] == true {
        assert!(present, "{}", case["id"]);
        assert_eq!(
            error_json(&StellarError::NonceConsumed {
                address: address.to_strkey(),
                nonce
            }),
            expected["create"],
            "{}",
            case["id"]
        );
    } else {
        assert_eq!(expected["expired"], true, "{}", case["id"]);
        assert!(!present, "{}", case["id"]);
        assert!(is_expired(latest, expiration), "{}", case["id"]);
        assert_error(
            &json!({"id": case["id"], "expected": {"error": expected["create"]}}),
            check_create_window(latest, expiration, 121_680),
        );
        assert_eq!(
            liveness(latest, expiration, Some(i64::from(latest)), true, false),
            Liveness::Expired,
            "{}",
            case["id"]
        );
    }
}

#[test]
fn live_recorded_state() {
    let configured = s(&vectors()["defaults"]["network_passphrase"]);
    let mut checked = 0;
    for case in
        runnable("live", None).filter(|c| RUN_ELSEWHERE.iter().all(|(id, _, _)| c["id"] != *id))
    {
        let id = s(&case["id"]);
        match id {
            "live/network" => {
                let served = s(&case["input"]["get_network"]["passphrase"]);
                assert_eq!(
                    passphrase_matches(configured, served),
                    case["expected"]["passphrase_matches_configuration"],
                    "{id}"
                );
                assert_eq!(
                    hex::encode(network_id(served)),
                    s(&case["expected"]["network_id"]),
                    "{id}"
                );
            }
            _ if id.starts_with("live/instance-") => live_instance(case),
            _ if id.starts_with("live/account-code-") => live_account_code(case),
            _ if id.starts_with("live/rules-") => live_rules(case),
            "live/nonce-consumed-smart-account" | "live/expired-entry-nonce-evicted" => {
                live_nonce(case)
            }
            "live/nonce-consumed-classic-account" => live_classic_nonce(case),
            "live/state-archival-settings" => live_state_archival(case),
            other => panic!("{other}: no test reads this live case; run it or add it to NOT_RUN"),
        }
        checked += 1;
    }
    assert_eq!(checked, 24);
}

fn live_state_archival(case: &Value) {
    let key: stellar_xdr::LedgerKey = xdr(&case["input"]["ledger_key_xdr"]);
    assert_eq!(key, ledger::state_archival_settings(), "{}", case["id"]);
    let data: LedgerEntryData = xdr(&case["input"]["entry_xdr"]);
    let settings = ledger::state_archival(&data).expect("a state archival entry");
    assert_eq!(
        u64::from(settings.max_entry_ttl),
        case["expected"]["max_entry_ttl"].as_u64().unwrap()
    );
    assert_eq!(
        u64::from(settings.min_temporary_ttl),
        case["expected"]["min_temporary_ttl"].as_u64().unwrap()
    );
    assert_eq!(
        coordinator_stellar::config::DEFAULT_MAX_PROPOSAL_LIFETIME_LEDGERS
            <= settings.max_entry_ttl,
        case["expected"]["default_max_proposal_lifetime_within_max_entry_ttl"]
            .as_bool()
            .unwrap()
    );
    assert!(
        ledger::state_archival(&LedgerEntryData::Ttl(stellar_xdr::TtlEntry {
            key_hash: stellar_xdr::Hash([0; 32]),
            live_until_ledger_seq: 1,
        }))
        .is_none()
    );
}

fn vector(id: &str) -> &'static Value {
    let group = id.split('/').next().unwrap();
    group_cases(group)
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("{id} is not in the vector file"))
}

fn external_key_data(signer_id: &str) -> Vec<u8> {
    match SignerId::parse(signer_id).unwrap() {
        SignerId::External { key_data, .. } => key_data,
        SignerId::Delegated(_) => panic!("{signer_id}: the crosscheck covers external signers"),
    }
}

#[test]
fn onchain_crosscheck() {
    let case = vector("live/onchain-verifier-crosscheck");
    let results = case["expected"]["results"].as_array().unwrap();
    for result in results {
        let id = s(&result["vector"]);
        let input = &vector(id)["input"];
        let (payload, signer_id, value, accepted) = match s(&result["purpose"]) {
            "approval" => {
                let digest: [u8; 32] = hex::decode(s(&input["proposal"]["auth_digest"]))
                    .unwrap()
                    .try_into()
                    .unwrap();
                let signer_id = s(&input["acting_signer"]["signer_id"]);
                let signature = &input["request"]["signature"];
                let acting = SignerId::parse(signer_id).unwrap();
                let account = ContractAddress::parse(
                    "CAAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQC526",
                )
                .unwrap();
                let accepted = verify_approval(
                    &approval_context(
                        &acting,
                        s(&input["acting_signer"]["kind"]),
                        &account,
                        &input["proposal"],
                        &digest,
                    ),
                    s(&signature["kind"]),
                    s(&signature["value"]),
                )
                .is_ok();
                (digest.to_vec(), signer_id, s(&signature["value"]), accepted)
            }
            "authentication" => {
                let stored = challenge(&input["stored_challenge"]);
                let request = &input["request"];
                let signer_id = s(&request["signer_id"]);
                let signer = SignerId::parse(signer_id).unwrap();
                let accepted = decode_proof(
                    &signer,
                    s(&request["proof"]["kind"]),
                    s(&request["proof"]["value"]),
                    DEFAULT_MAX_SIG_DATA_BYTES,
                )
                .and_then(|proof| verify_proof(&stored, &signer, &proof))
                .is_ok();
                (
                    Sha256::digest(stored.message()).to_vec(),
                    signer_id,
                    s(&request["proof"]["value"]),
                    accepted,
                )
            }
            other => panic!("{id}: unknown purpose {other}"),
        };
        let mut arguments = payload;
        arguments.extend(external_key_data(signer_id));
        arguments.extend(decode_canonical_base64(value).unwrap());
        assert_eq!(
            hex::encode(Sha256::digest(&arguments)),
            s(&result["arguments_sha256"]),
            "{id}: the vector no longer matches the recorded call"
        );
        let verdict = if accepted { "accepted" } else { "refused" };
        assert_eq!(verdict, s(&result["guardian"]), "{id}");
        if accepted {
            let chain_must = match s(&result["purpose"]) {
                "approval" => "accepted",
                _ => "refused",
            };
            assert_eq!(s(&result["chain"]), chain_must, "{id}: SIG-10 / AUTH-10");
        }
    }
    assert_eq!(results.len(), 58);
    assert_eq!(case["expected"]["sig10_violations"], 0);
    assert_eq!(case["expected"]["auth10_violations"], 0);
}

fn stub_account(account: &Value) -> Option<LedgerEntryData> {
    use stellar_xdr::{
        AccountEntry, AccountEntryExt, AccountId, PublicKey, SequenceNumber, String32, Thresholds,
        Uint256,
    };
    stub_thresholds(account).map(|thresholds| {
        LedgerEntryData::Account(AccountEntry {
            account_id: AccountId(PublicKey::PublicKeyTypeEd25519(Uint256([0; 32]))),
            balance: 0,
            seq_num: SequenceNumber(0),
            num_sub_entries: 0,
            inflation_dest: None,
            flags: 0,
            home_domain: String32::default(),
            thresholds: Thresholds(thresholds),
            signers: Default::default(),
            ext: AccountEntryExt::V0,
        })
    })
}

fn stub_nonce_entry() -> LedgerEntryData {
    LedgerEntryData::Ttl(stellar_xdr::TtlEntry {
        key_hash: stellar_xdr::Hash([0; 32]),
        live_until_ledger_seq: 0,
    })
}

fn stub_thresholds(account: &Value) -> Option<[u8; 4]> {
    account["exists"].as_bool().unwrap().then(|| {
        hex::decode(s(&account["thresholds"]))
            .unwrap()
            .try_into()
            .unwrap()
    })
}

#[test]
fn classic_accounts() {
    let mut checked = 0;
    for case in runnable("classic_accounts", None) {
        let input = &case["input"];
        let signer_id = format!("delegated:{}", s(&input["address"]));
        let thresholds = (!input["account_entry_xdr"].is_null()).then(|| {
            classic_account(&xdr::<LedgerEntryData>(&input["account_entry_xdr"])).unwrap()
        });
        if let Some(thresholds) = thresholds {
            assert_eq!(
                hex::encode(thresholds),
                s(&input["thresholds"]),
                "{}",
                case["id"]
            );
        }
        let result = classic_account_check(thresholds, &signer_id);
        match case["expected"].get("error") {
            Some(_) => assert_error(case, result),
            None => {
                assert_eq!(case["expected"]["ok"], true, "{}", case["id"]);
                result.unwrap_or_else(|e| panic!("{}: {}", case["id"], error_json(&e)));
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 8);
}
