#![allow(dead_code)]

use super::*;
use coordinator_stellar::encoding::encode_base64;
use ed25519_dalek::Signer;
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const ACCOUNT_WASM: &str = "1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a";

pub fn account_address() -> String {
    env("STELLAR_LOCAL_ACCOUNT")
}

pub fn account_id() -> String {
    format!("stellar:{NETWORK}:{}", account_address())
}

pub fn random_digest() -> [u8; 32] {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut hasher = Sha256::new();
    hasher.update(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            .to_le_bytes(),
    );
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(
        COUNTER
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .to_le_bytes(),
    );
    hasher.finalize().into()
}

pub fn ed25519(key: &Key, digest: &[u8; 32]) -> Value {
    json!({"kind": "ed25519", "value": encode_base64(&key.signing.sign(digest).to_bytes())})
}

pub async fn register(base: &str, key: &Key, cookie: &str) -> Reply {
    post(
        base,
        "/stellar/accounts",
        json!({"network": NETWORK, "account_address": account_address(), "signer_id": key.signer_id}),
        Some(cookie),
    )
    .await
}

pub struct Created {
    pub reply: Reply,
    pub digest: [u8; 32],
    pub body: Value,
}

pub async fn create(
    base: &str,
    key: &Key,
    cookie: &str,
    expiration: u32,
    digest: [u8; 32],
) -> Created {
    let body = json!({
        "account_id": account_id(),
        "signer_id": key.signer_id,
        "context_rule_id": 0,
        "nonce": (u64::from_le_bytes(digest[..8].try_into().unwrap()) >> 2).to_string(),
        "signature_expiration_ledger": expiration,
        "auth_digest": hex::encode(digest),
        "auth_entry_xdr": encode_base64(b"opaque unsigned authorization entry"),
        "payload": "{\"kind\":\"stellar_multisig_proposal\"}",
        "signature": ed25519(key, &digest),
    });
    Created {
        reply: post(base, "/stellar/proposals", body.clone(), Some(cookie)).await,
        digest,
        body,
    }
}

pub async fn approve(
    base: &str,
    key: &Key,
    cookie: &str,
    proposal_id: &str,
    digest: &[u8; 32],
) -> Reply {
    post(
        base,
        &format!("/stellar/proposals/{proposal_id}/approve"),
        json!({"account_id": account_id(), "signer_id": key.signer_id, "signature": ed25519(key, digest)}),
        Some(cookie),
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

pub async fn registered(base: &str, key: &Key) -> String {
    let cookie = session(base, key).await;
    let reply = register(base, key, &cookie).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    cookie
}
