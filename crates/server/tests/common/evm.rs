#![allow(dead_code)]

use super::{DEPLOYMENT, Reply, env, token_of};
use coordinator_evm::crypto::{SessionMessage, address_of, word_address, word_u64};
use k256::ecdsa::SigningKey;
use reqwest::StatusCode;
use serde_json::{Value, json};

pub const CHAIN: &str = "31337";
pub const COOKIE: &str = "guardian_evm_session_31337";
pub const ANVIL_SENDER: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";

pub struct Wallet {
    pub key: SigningKey,
    pub address: String,
}

pub fn wallet(seed: u8) -> Wallet {
    let key = SigningKey::from_slice(&[seed; 32]).unwrap();
    let address = format!("0x{}", hex::encode(address_of(key.verifying_key())));
    Wallet { key, address }
}

pub fn sign(wallet: &Wallet, prehash: &[u8; 32]) -> String {
    let (signature, recovery) = wallet.key.sign_prehash_recoverable(prehash).unwrap();
    let mut bytes = signature.to_bytes().to_vec();
    bytes.push(recovery.to_byte() + 27);
    format!("0x{}", hex::encode(bytes))
}

pub async fn send(
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
    token: Option<&str>,
    base: &str,
) -> Reply {
    let mut request = reqwest::Client::new().request(method, format!("{base}{path}"));
    if let Some(body) = body {
        request = request.json(&body);
    }
    if let Some(token) = token {
        request = request.header("cookie", format!("{COOKIE}={token}"));
    }
    let response = request.send().await.unwrap();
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

pub async fn post(base: &str, path: &str, body: Value, token: Option<&str>) -> Reply {
    send(reqwest::Method::POST, path, Some(body), token, base).await
}

pub async fn get(base: &str, path: &str, token: &str) -> Reply {
    send(reqwest::Method::GET, path, None, Some(token), base).await
}

pub fn digest(challenge: &Value, deployment: &str, wallet: &Wallet) -> [u8; 32] {
    SessionMessage {
        chain_id: 31337,
        wallet: hex::decode(&wallet.address[2..])
            .unwrap()
            .try_into()
            .unwrap(),
        deployment: deployment.into(),
        nonce: hex::decode(challenge["nonce"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap(),
        issued_at: challenge["issued_at"].as_u64().unwrap(),
        expires_at: challenge["expires_at"].as_u64().unwrap(),
    }
    .digest()
}

pub async fn login_with(base: &str, wallet: &Wallet, deployment: &str) -> Reply {
    let challenge = post(
        base,
        "/evm/auth/challenge",
        json!({"network": CHAIN, "signer_id": wallet.address}),
        None,
    )
    .await;
    assert_eq!(challenge.status, StatusCode::OK, "{}", challenge.body);
    let typed = &challenge.body["typed_data"];
    assert_eq!(typed["domain"]["chainId"], 31337);
    assert_eq!(
        typed["message"]["deployment"], DEPLOYMENT,
        "the signed message names the deployment"
    );
    let signature = sign(wallet, &digest(&challenge.body, deployment, wallet));
    post(
        base,
        "/evm/auth/verify",
        json!({
            "network": CHAIN,
            "signer_id": wallet.address,
            "nonce": challenge.body["nonce"],
            "proof": {"kind": "eip712", "value": signature},
        }),
        None,
    )
    .await
}

pub async fn session(base: &str, wallet: &Wallet) -> String {
    let reply = login_with(base, wallet, DEPLOYMENT).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    token_of(&reply.set_cookie.unwrap())
}

pub fn account() -> String {
    env("EVM_LOCAL_ACCOUNT")
}

pub fn account_id() -> String {
    format!("evm:{CHAIN}:{}", account())
}

pub async fn register(base: &str, wallet: &Wallet, token: &str) -> Reply {
    register_with(base, wallet, token, &env("EVM_LOCAL_VALIDATOR")).await
}

pub async fn register_with(base: &str, wallet: &Wallet, token: &str, validator: &str) -> Reply {
    post(
        base,
        "/evm/accounts",
        json!({
            "network": CHAIN,
            "account_address": account(),
            "multisig_validator_address": validator,
            "signer_id": wallet.address,
        }),
        Some(token),
    )
    .await
}

pub fn fresh_hash(round: u64) -> [u8; 32] {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let mut data = word_u64(nanos ^ (round << 40)).to_vec();
    data.extend(word_address(&[0xab; 20]));
    coordinator_evm::crypto::keccak(&data)
}

pub async fn create(
    base: &str,
    wallet: &Wallet,
    token: &str,
    hash: &[u8; 32],
    nonce: impl std::fmt::Display,
) -> Reply {
    post(
        base,
        "/evm/proposals",
        json!({
            "account_id": account_id(),
            "signer_id": wallet.address,
            "user_op_hash": format!("0x{}", hex::encode(hash)),
            "nonce": nonce.to_string(),
            "ttl_seconds": 3600,
            "payload": "{\"user_operation\":\"opaque\"}",
            "signature": {"kind": "ecdsa", "value": sign(wallet, hash)},
        }),
        Some(token),
    )
    .await
}

pub async fn approve(base: &str, wallet: &Wallet, token: &str, id: &str, hash: &[u8; 32]) -> Reply {
    post(
        base,
        &format!("/evm/proposals/{id}/approve"),
        json!({"account_id": account_id(), "signer_id": wallet.address, "signature": {"kind": "ecdsa", "value": sign(wallet, hash)}}),
        Some(token),
    )
    .await
}

static FINALITY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn finality_window() -> tokio::sync::MutexGuard<'static, ()> {
    FINALITY.lock().await
}

pub async fn set_entrypoint_nonce(key: u64, nonce: u128) {
    let selector = &coordinator_evm::crypto::keccak(b"setNonce(address,uint192,uint256)")[..4];
    let mut data = selector.to_vec();
    data.extend(word_address(
        &hex::decode(&account()[2..]).unwrap().try_into().unwrap(),
    ));
    data.extend(word_u64(key));
    data.extend(coordinator_evm::u256::parse_decimal(&nonce.to_string()).unwrap());
    let reply: Value = reqwest::Client::new()
        .post(env("EVM_LOCAL_RPC_URL"))
        .json(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "eth_sendTransaction", "params": [{
                "from": ANVIL_SENDER,
                "to": env("EVM_LOCAL_ENTRYPOINT"),
                "data": format!("0x{}", hex::encode(data)),
            }]}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(reply.get("result").is_some(), "setNonce failed: {reply}");
}

pub async fn set_entrypoint_nonce_words(key: [u8; 32], nonce: [u8; 32]) {
    let selector = &coordinator_evm::crypto::keccak(b"setNonce(address,uint192,uint256)")[..4];
    let mut data = selector.to_vec();
    data.extend(word_address(
        &hex::decode(&account()[2..]).unwrap().try_into().unwrap(),
    ));
    data.extend(key);
    data.extend(nonce);
    let reply: Value = reqwest::Client::new()
        .post(env("EVM_LOCAL_RPC_URL"))
        .json(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "eth_sendTransaction", "params": [{
                "from": ANVIL_SENDER,
                "to": env("EVM_LOCAL_ENTRYPOINT"),
                "data": format!("0x{}", hex::encode(data)),
            }]}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(reply.get("result").is_some(), "setNonce failed: {reply}");
}

pub async fn create_with(
    base: &str,
    wallet: &Wallet,
    token: &str,
    hash: &[u8; 32],
    nonce: &str,
    ttl_seconds: u64,
) -> Reply {
    post(
        base,
        "/evm/proposals",
        json!({
            "account_id": account_id(),
            "signer_id": wallet.address,
            "user_op_hash": format!("0x{}", hex::encode(hash)),
            "nonce": nonce,
            "ttl_seconds": ttl_seconds,
            "payload": "{\"user_operation\":\"opaque\"}",
            "signature": {"kind": "ecdsa", "value": sign(wallet, hash)},
        }),
        Some(token),
    )
    .await
}

pub fn signers_of(proposal: &Value) -> Vec<String> {
    proposal["signatures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["signer_id"].as_str().unwrap().to_owned())
        .collect()
}

pub async fn mine(blocks: u64) {
    let reply: Value = reqwest::Client::new()
        .post(env("EVM_LOCAL_RPC_URL"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "anvil_mine", "params": [blocks]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(reply.get("error").is_none(), "anvil_mine failed: {reply}");
}

/// Puts runtime code at an address on Anvil and mines a block, so reads at
/// the latest block see it. The block moves the finalized block too, so the
/// caller holds `finality_window()`, as for `mine`.
pub async fn set_code(address: &str, code: &str) {
    let reply: Value = reqwest::Client::new()
        .post(env("EVM_LOCAL_RPC_URL"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "anvil_setCode", "params": [address, code]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        reply.get("error").is_none(),
        "anvil_setCode failed: {reply}"
    );
    mine(1).await;
}

/// The runtime code at an address on Anvil, as hex.
pub async fn code_at(address: &str) -> String {
    let reply: Value = reqwest::Client::new()
        .post(env("EVM_LOCAL_RPC_URL"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "eth_getCode", "params": [address, "latest"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    reply["result"]
        .as_str()
        .unwrap_or_else(|| panic!("eth_getCode failed: {reply}"))
        .to_owned()
}

/// Calls `configure(account, signers, threshold)` on a mock validator. The
/// transaction mines a block, so the caller holds `finality_window()`.
pub async fn configure_validator(validator: &str, account: &str, signers: &[&str], threshold: u64) {
    let word =
        |address: &str| word_address(&hex::decode(&address[2..]).unwrap().try_into().unwrap());
    let mut data =
        coordinator_evm::crypto::keccak(b"configure(address,address[],uint64)")[..4].to_vec();
    data.extend(word(account));
    data.extend(word_u64(0x60));
    data.extend(word_u64(threshold));
    data.extend(word_u64(signers.len() as u64));
    for signer in signers {
        data.extend(word(signer));
    }
    let reply: Value = reqwest::Client::new()
        .post(env("EVM_LOCAL_RPC_URL"))
        .json(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "eth_sendTransaction", "params": [{
                "from": ANVIL_SENDER,
                "to": validator,
                "data": format!("0x{}", hex::encode(data)),
            }]}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(reply.get("result").is_some(), "configure failed: {reply}");
}

/// The nonce key of every proposal that is never executed. The fixture
/// account is shared by every test of a run and the server refuses a create
/// that adds a ninth distinct nonce key to an account's active proposals
/// (and a fifth to one proposer's), so tests share one key unless they
/// execute a nonce on chain, and those leave no active proposal in their own
/// key when they end.
pub const SHARED_KEY: u64 = 1 << 40;

/// A nonce in the shared key, for a proposal no test executes. Proposal ids
/// differ by their `user_op_hash` (`fresh_hash`).
pub fn fresh_nonce(sequence: u64) -> u128 {
    (u128::from(SHARED_KEY) << 64) + u128::from(sequence)
}

/// A nonce in a key of its own, for a test that executes it on chain
/// (`set_entrypoint_nonce`), which would consume every other proposal in its
/// key. Few tests may hold one at once: see `SHARED_KEY`.
pub fn own_key_nonce(sequence: u64) -> u128 {
    let key = 1
        + (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
            >> 8)
            % (u64::MAX >> 16);
    (u128::from(key) << 64) + u128::from(sequence)
}

pub fn key_of(nonce: u128) -> u64 {
    (nonce >> 64) as u64
}
