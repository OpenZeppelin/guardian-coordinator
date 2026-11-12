use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::State;
use axum::routing::post;
use coordinator_evm::abi;
use coordinator_evm::config::EvmConfig;
use coordinator_evm::family::{EvmFamily, RegisterRequest};
use coordinator_network_api::{AccountTarget, Actor, Proposals};
use serde_json::{Value, json};

const ACCOUNT: [u8; 20] = [0xaa; 20];
const VALIDATOR: [u8; 20] = [0xbb; 20];
const SIGNER: [u8; 20] = [0xcc; 20];
const HEAD: &str = "0x2a";

fn hex0x(bytes: &[u8]) -> String {
    format!("0x{}", hex::encode(bytes))
}

fn word(n: u64) -> Vec<u8> {
    let mut word = vec![0u8; 24];
    word.extend(n.to_be_bytes());
    word
}

fn selector(calldata: &[u8]) -> String {
    hex::encode(&calldata[..4])
}

async fn handle(
    State(blocks): State<Arc<Mutex<Vec<Value>>>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let result = match body["method"].as_str() {
        Some("eth_chainId") => json!("0x7a69"),
        Some("eth_blockNumber") => json!(HEAD),
        Some("eth_call") => {
            blocks.lock().unwrap().push(body["params"][1].clone());
            let data = body["params"][0]["data"].as_str().unwrap();
            let called = &data[2..10];
            let answer = if called == selector(&abi::is_validator_installed(&VALIDATOR)) {
                word(1)
            } else if called == selector(&abi::get_signers(&ACCOUNT, 0, 1)) {
                let mut out = word(32);
                out.extend(word(1));
                out.extend(word(32));
                out.extend(word(20));
                out.extend(SIGNER);
                out.extend([0u8; 12]);
                out
            } else {
                word(1)
            };
            json!(hex0x(&answer))
        }
        _ => json!(null),
    };
    Json(json!({"jsonrpc": "2.0", "id": 1, "result": result}))
}

#[tokio::test]
async fn the_signer_snapshot_is_read_at_one_block() {
    let blocks = Arc::new(Mutex::new(Vec::new()));
    let app = axum::Router::new()
        .route("/", post(handle))
        .with_state(blocks.clone());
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
    let registration = family
        .register(
            &account,
            &actor,
            RegisterRequest {
                network: "31337".into(),
                account_address: hex0x(&ACCOUNT),
                multisig_validator_address: hex0x(&VALIDATOR),
                signer_id: hex0x(&SIGNER),
            },
        )
        .await
        .unwrap();
    assert_eq!(registration.details.signers, vec![hex0x(&SIGNER)]);
    assert_eq!(*blocks.lock().unwrap(), vec![json!(HEAD); 4]);
}
