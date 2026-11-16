// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use common::{NETWORK, get as stellar_get, start};
use reqwest::StatusCode;
use serde_json::Value;

struct Resume(&'static [&'static str]);

impl Drop for Resume {
    fn drop(&mut self) {
        let _ = Command::new(self.0[0]).args(&self.0[1..]).status();
    }
}

fn run(args: &[&str]) {
    assert!(
        Command::new(args[0])
            .args(&args[1..])
            .status()
            .unwrap()
            .success(),
        "{args:?}"
    );
}

async fn health(base: &str, family: &str, network: &str) -> Value {
    let status: Value = reqwest::get(format!("{base}/status"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    status["domains"][family]["health"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["network"] == network)
        .cloned()
        .unwrap()
}

async fn wait_for(base: &str, family: &str, network: &str, wanted: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let h = health(base, family, network).await;
        if h["status"] == wanted {
            return h;
        }
        assert!(
            Instant::now() < deadline,
            "{family}/{network} never became {wanted}: {h}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn ready(base: &str) -> StatusCode {
    reqwest::get(format!("{base}/ready"))
        .await
        .unwrap()
        .status()
}

#[tokio::test]
#[ignore = "pauses the local networks; run alone via scripts/test-e2e.sh"]
async fn an_outage_of_one_network_leaves_the_other_serving_and_deletes_nothing() {
    let base = start().await;
    wait_for(&base, "stellar", NETWORK, "healthy").await;
    wait_for(&base, "evm", "31337", "healthy").await;

    let a = common::key(0x44);
    let stellar_cookie = common::stellar::registered(&base, &a).await;
    let expiration = common::latest_ledger().await + 2_000;
    let stellar = common::stellar::create(
        &base,
        &a,
        &stellar_cookie,
        expiration,
        common::stellar::random_digest(),
    )
    .await;
    assert_eq!(
        stellar.reply.status,
        StatusCode::OK,
        "{}",
        stellar.reply.body
    );
    let stellar_path = format!(
        "/stellar/proposals/{}?account_id={}",
        stellar.reply.body["proposal_id"].as_str().unwrap(),
        common::stellar::account_id()
    );

    let w = common::evm::wallet(0x44);
    let evm_token = common::evm::session(&base, &w).await;
    assert_eq!(
        common::evm::register(&base, &w, &evm_token).await.status,
        StatusCode::OK
    );
    let nonce = common::evm::fresh_nonce(77);
    let evm = common::evm::create(&base, &w, &evm_token, &common::evm::fresh_hash(7), nonce).await;
    assert_eq!(evm.status, StatusCode::OK, "{}", evm.body);
    let evm_path = format!(
        "/evm/proposals/{}?account_id={}",
        evm.body["proposal_id"].as_str().unwrap(),
        common::evm::account_id()
    );

    {
        run(&["docker", "pause", "coordinator-stellar-local"]);
        let _resume = Resume(&["docker", "unpause", "coordinator-stellar-local"]);
        let down = wait_for(&base, "stellar", NETWORK, "unavailable").await;
        assert!(down["observation_age_ms"].as_i64().unwrap() < 1_500);
        assert!(
            down["last_success_at"].is_string(),
            "the last success stays visible"
        );
        assert_eq!(
            health(&base, "evm", "31337").await["status"],
            "healthy",
            "EVM unaffected"
        );
        assert_eq!(
            ready(&base).await,
            StatusCode::OK,
            "one network down does not make the process unready"
        );

        let failed = stellar_get(&base, &stellar_path, &stellar_cookie).await;
        assert_eq!(failed.status, StatusCode::BAD_GATEWAY);
        assert_eq!(failed.body["code"], "rpc_unavailable");
        let other = common::evm::get(&base, &evm_path, &evm_token).await;
        assert_eq!(
            other.status,
            StatusCode::OK,
            "EVM still serves: {}",
            other.body
        );
    }
    wait_for(&base, "stellar", NETWORK, "healthy").await;
    let kept = stellar_get(&base, &stellar_path, &stellar_cookie).await;
    assert_eq!(
        kept.status,
        StatusCode::OK,
        "a failed read deleted nothing: {}",
        kept.body
    );

    {
        run(&["pkill", "-STOP", "-x", "anvil"]);
        let _resume = Resume(&["pkill", "-CONT", "-x", "anvil"]);
        wait_for(&base, "evm", "31337", "unavailable").await;
        assert_eq!(
            health(&base, "stellar", NETWORK).await["status"],
            "healthy",
            "Stellar unaffected"
        );
        assert_eq!(ready(&base).await, StatusCode::OK);

        let failed = common::evm::get(&base, &evm_path, &evm_token).await;
        assert_eq!(failed.status, StatusCode::BAD_GATEWAY);
        assert_eq!(failed.body["code"], "rpc_unavailable");
        let other = stellar_get(&base, &stellar_path, &stellar_cookie).await;
        assert_eq!(
            other.status,
            StatusCode::OK,
            "Stellar still serves: {}",
            other.body
        );
    }
    wait_for(&base, "evm", "31337", "healthy").await;
    let kept = common::evm::get(&base, &evm_path, &evm_token).await;
    assert_eq!(
        kept.status,
        StatusCode::OK,
        "a failed read deleted nothing: {}",
        kept.body
    );
}
