//! The signer list a validator returns: duplicates and non-address signers.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::post;
use coordinator_evm::abi;
use coordinator_evm::config::EvmConfig;
use coordinator_evm::error::EvmError;
use coordinator_evm::family::{EvmFamily, RegisterRequest};
use coordinator_network_api::{AccountTarget, Actor, CommonError, Proposals};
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

async fn handle(State(signers): State<Arc<Vec<Vec<u8>>>>, Json(body): Json<Value>) -> Json<Value> {
    let selector = |calldata: &[u8]| hex::encode(&calldata[..4]);
    let result = match body["method"].as_str() {
        Some("eth_chainId") => json!("0x7a69"),
        Some("eth_blockNumber") => json!("0x2a"),
        Some("eth_call") => {
            let data = body["params"][0]["data"].as_str().unwrap();
            let called = &data[2..10];
            let answer = if called == selector(&abi::is_validator_installed(&VALIDATOR)) {
                word(1)
            } else if called == selector(&abi::get_signer_count(&ACCOUNT)) {
                word(signers.len() as u64)
            } else if called == selector(&abi::get_signers(&ACCOUNT, 0, 1)) {
                bytes_array(&signers)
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
    let app = axum::Router::new()
        .route("/", post(handle))
        .with_state(Arc::new(signers));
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
async fn a_signer_that_is_not_an_address_is_an_unsupported_account() {
    let mut passkey = VALIDATOR.to_vec();
    passkey.extend([7u8; 64]);
    let error = register(vec![SIGNER.to_vec(), passkey]).await.unwrap_err();
    assert!(
        matches!(error, EvmError::Common(CommonError::InvalidInput { .. })),
        "{error:?}"
    );
}
