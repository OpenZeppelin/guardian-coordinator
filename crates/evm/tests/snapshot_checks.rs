//! The signer list a validator returns: duplicates, non-address signers and
//! a validator that reverts on the signer reads; and whether an account
//! still has the validator it is registered with.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::post;
use coordinator_evm::abi;
use coordinator_evm::config::EvmConfig;
use coordinator_evm::error::EvmError;
use coordinator_evm::family::{AccountSettings, EvmFamily, RegisterRequest};
use coordinator_network_api::{AccountTarget, Actor, CommonError, Proposals, WireError};
use serde_json::{Value, json};

const ACCOUNT: [u8; 20] = [0xaa; 20];
const VALIDATOR: [u8; 20] = [0xbb; 20];
const SIGNER: [u8; 20] = [0xcc; 20];

fn hex0x(bytes: &[u8]) -> String {
    format!("0x{}", hex::encode(bytes))
}

fn word(n: u64) -> Vec<u8> {
    let mut word = vec![0u8; 24];
    word.extend(n.to_be_bytes());
    word
}

/// ABI encoding of `bytes[]`.
fn bytes_array(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut out = word(32);
    out.extend(word(entries.len() as u64));
    let mut tails = Vec::new();
    let mut offset = 32 * entries.len() as u64;
    for entry in entries {
        out.extend(word(offset));
        let mut tail = word(entry.len() as u64);
        tail.extend(entry);
        tail.resize(32 + entry.len().div_ceil(32) * 32, 0);
        offset += tail.len() as u64;
        tails.push(tail);
    }
    out.extend(tails.concat());
    out
}

/// What the fake validator holds: its signers, and the selector of the read
/// it reverts on, if any.
struct Validator {
    signers: Vec<Vec<u8>>,
    reverts_on: Option<Vec<u8>>,
}

async fn handle(State(validator): State<Arc<Validator>>, Json(body): Json<Value>) -> Json<Value> {
    let selector = |calldata: &[u8]| hex::encode(&calldata[..4]);
    let signers = &validator.signers;
    let result = match body["method"].as_str() {
        Some("eth_chainId") => json!("0x7a69"),
        Some("eth_blockNumber") => json!("0x2a"),
        Some("eth_call") => {
            let data = body["params"][0]["data"].as_str().unwrap();
            let called = &data[2..10];
            if validator
                .reverts_on
                .as_deref()
                .is_some_and(|reverted| called == selector(reverted))
            {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "error": {"code": 3, "message": "execution reverted", "data": "0x"}
                }));
            }
            let answer = if called == selector(&abi::is_validator_installed(&VALIDATOR)) {
                word(1)
            } else if called == selector(&abi::get_signer_count(&ACCOUNT)) {
                word(signers.len() as u64)
            } else if called == selector(&abi::get_signers(&ACCOUNT, 0, 1)) {
                bytes_array(signers)
            } else {
                word(1)
            };
            json!(hex0x(&answer))
        }
        _ => json!(null),
    };
    Json(json!({"jsonrpc": "2.0", "id": 1, "result": result}))
}

async fn register(signers: Vec<Vec<u8>>) -> Result<Vec<String>, EvmError> {
    register_reverting(signers, None).await
}

async fn register_reverting(
    signers: Vec<Vec<u8>>,
    reverts_on: Option<Vec<u8>>,
) -> Result<Vec<String>, EvmError> {
    let app = axum::Router::new()
        .route("/", post(handle))
        .with_state(Arc::new(Validator {
            signers,
            reverts_on,
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = EvmConfig::from_json(&format!(
        r#"{{"chains":[{{"chain_id":31337,"rpc_urls":["{url}"],"entrypoint":"{}"}}]}}"#,
        hex0x(&[0xee; 20])
    ))
    .unwrap();
    let family = EvmFamily::new(config).unwrap();
    let account = AccountTarget {
        account_id: format!("evm:31337:{}", hex0x(&ACCOUNT)),
        network: "31337".into(),
        address: hex0x(&ACCOUNT),
    };
    let actor = Actor {
        signer_id: hex0x(&SIGNER),
        signer_kind: "ecdsa".into(),
    };
    let request = RegisterRequest {
        network: "31337".into(),
        account_address: hex0x(&ACCOUNT),
        multisig_validator_address: hex0x(&VALIDATOR),
        signer_id: hex0x(&SIGNER),
    };
    family
        .register(&account, &actor, request)
        .await
        .map(|registration| registration.details.signers)
}

#[tokio::test]
async fn distinct_address_signers_are_read() {
    let other = vec![0xdd; 20];
    assert_eq!(
        register(vec![SIGNER.to_vec(), other.clone()])
            .await
            .unwrap(),
        vec![hex0x(&SIGNER), hex0x(&other)]
    );
}

#[tokio::test]
async fn a_repeated_signer_is_a_malformed_answer() {
    let error = register(vec![SIGNER.to_vec(), SIGNER.to_vec()])
        .await
        .unwrap_err();
    assert!(
        matches!(error, EvmError::Common(CommonError::RpcValidationFailed)),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_validator_that_answers_no_signers_is_still_a_malformed_answer() {
    let error = register(Vec::new()).await.unwrap_err();
    assert!(
        matches!(error, EvmError::Common(CommonError::RpcValidationFailed)),
        "{error:?}"
    );
    assert!(error.retryable());
}

#[tokio::test]
async fn a_signer_that_is_not_an_address_is_an_unsupported_account() {
    let mut passkey = VALIDATOR.to_vec();
    passkey.extend([7u8; 64]);
    let error = register(vec![SIGNER.to_vec(), passkey]).await.unwrap_err();
    assert!(
        matches!(error, EvmError::Common(CommonError::InvalidInput { .. })),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_validator_that_reverts_on_a_signer_read_is_unsupported() {
    for read in [
        abi::get_signer_count(&ACCOUNT),
        abi::get_signers(&ACCOUNT, 0, 1),
        abi::threshold(&ACCOUNT),
    ] {
        let error = register_reverting(vec![SIGNER.to_vec()], Some(read.clone()))
            .await
            .unwrap_err();
        assert!(
            matches!(error, EvmError::ValidatorUnsupported),
            "selector {}: {error:?}",
            hex::encode(&read[..4])
        );
        assert_eq!(error.status(), http::StatusCode::BAD_REQUEST);
        assert_eq!(error.code(), "evm_validator_unsupported");
        assert!(!error.retryable(), "every retry reads the same contract");
    }
}

/// How the fake account answers `isModuleInstalled` for the stored
/// validator.
#[derive(Clone, Copy)]
enum Installed {
    Yes,
    No,
    Reverts,
    Empty,
    NotABool,
    NodeFails,
}

/// The fake account, and the calls it received: each method with its block
/// parameter, if any.
struct Account {
    installed: Installed,
    calls: std::sync::Mutex<Vec<(String, Value)>>,
}

async fn answer_installed(
    State(account): State<Arc<Account>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let method = body["method"].as_str().unwrap_or_default().to_owned();
    account
        .calls
        .lock()
        .unwrap()
        .push((method.clone(), body["params"][1].clone()));
    let result = match method.as_str() {
        "eth_chainId" => json!("0x7a69"),
        "eth_blockNumber" => json!("0x2a"),
        "eth_call" => {
            let data = body["params"][0]["data"].as_str().unwrap();
            assert_eq!(
                data,
                hex0x(&abi::is_validator_installed(&VALIDATOR)),
                "only the stored validator is asked about"
            );
            assert_eq!(body["params"][0]["to"], hex0x(&ACCOUNT));
            match account.installed {
                Installed::Yes => json!(hex0x(&word(1))),
                Installed::No => json!(hex0x(&word(0))),
                Installed::NotABool => json!(hex0x(&word(2))),
                Installed::Empty => json!("0x"),
                Installed::Reverts => {
                    return Json(json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "error": {"code": 3, "message": "execution reverted", "data": "0x"}
                    }));
                }
                Installed::NodeFails => {
                    return Json(json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "error": {"code": -32603, "message": "internal error"}
                    }));
                }
            }
        }
        _ => json!(null),
    };
    Json(json!({"jsonrpc": "2.0", "id": 1, "result": result}))
}

/// Asks whether the stored validator is superseded, with the registration
/// read at `read_at`; answers the result and the calls the account received.
async fn superseded_at(
    installed: Installed,
    read_at: Option<u64>,
) -> (Result<bool, EvmError>, Vec<(String, Value)>) {
    let state = Arc::new(Account {
        installed,
        calls: std::sync::Mutex::new(Vec::new()),
    });
    let app = axum::Router::new()
        .route("/", post(answer_installed))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = EvmConfig::from_json(&format!(
        r#"{{"chains":[{{"chain_id":31337,"rpc_urls":["{url}"],"entrypoint":"{}"}}]}}"#,
        hex0x(&[0xee; 20])
    ))
    .unwrap();
    let family = EvmFamily::new(config).unwrap();
    let account = AccountTarget {
        account_id: format!("evm:31337:{}", hex0x(&ACCOUNT)),
        network: "31337".into(),
        address: hex0x(&ACCOUNT),
    };
    let stored = AccountSettings {
        validator: hex0x(&VALIDATOR),
    };
    let result = family.settings_superseded(&account, &stored, read_at).await;
    let calls = state.calls.lock().unwrap().clone();
    (result, calls)
}

async fn superseded(installed: Installed) -> Result<bool, EvmError> {
    superseded_at(installed, Some(7)).await.0
}

#[tokio::test]
async fn a_stored_validator_still_installed_is_not_superseded() {
    assert!(!superseded(Installed::Yes).await.unwrap());
}

#[tokio::test]
async fn only_an_explicit_not_installed_answer_supersedes_the_stored_validator() {
    assert!(superseded(Installed::No).await.unwrap());
}

#[tokio::test]
async fn a_revert_does_not_supersede_the_stored_validator() {
    assert!(!superseded(Installed::Reverts).await.unwrap());
}

#[tokio::test]
async fn an_empty_answer_does_not_supersede_the_stored_validator() {
    assert!(!superseded(Installed::Empty).await.unwrap());
}

#[tokio::test]
async fn an_answer_that_is_not_a_bool_is_a_malformed_answer() {
    let error = superseded(Installed::NotABool).await.unwrap_err();
    assert!(
        matches!(error, EvmError::Common(CommonError::RpcValidationFailed)),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_failed_read_of_the_stored_validator_is_an_error() {
    let error = superseded(Installed::NodeFails).await.unwrap_err();
    assert!(
        matches!(error, EvmError::Common(CommonError::RpcUnavailable)),
        "{error:?}"
    );
    assert!(error.retryable(), "{error:?}");
}

#[tokio::test]
async fn the_stored_validator_is_read_at_the_block_registration_read() {
    let (result, calls) = superseded_at(Installed::No, Some(7)).await;
    assert!(result.unwrap());
    assert!(
        calls.iter().all(|(method, _)| method != "eth_blockNumber"),
        "{calls:?}"
    );
    let reads: Vec<&Value> = calls
        .iter()
        .filter(|(method, _)| method == "eth_call")
        .map(|(_, block)| block)
        .collect();
    assert_eq!(reads, vec![&json!("0x7")]);
}

#[tokio::test]
async fn without_a_registration_block_nothing_is_read_or_superseded() {
    let (result, calls) = superseded_at(Installed::No, None).await;
    assert!(!result.unwrap());
    assert!(calls.is_empty(), "{calls:?}");
}
