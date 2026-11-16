// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use std::time::{Duration, Instant};

use common::rpc_proxy::{Mode, RpcProxy};
use common::{StartOptions, env, key, session, start_with, try_start_with};
use coordinator_core::health::HealthConfig;
use reqwest::StatusCode;
use serde_json::Value;

// One recheck interval (1 s) plus two probe rounds (0.5 s each): after this the
// switched URL's identity has been checked again. Before it, reads may still try
// the URL; the spec bounds that exposure by the recheck interval.
const RECHECK_SETTLES: Duration = Duration::from_millis(2_100);

fn fast_health() -> HealthConfig {
    HealthConfig::new(
        Duration::from_millis(500),
        Duration::from_secs(3),
        Duration::from_secs(1),
    )
    .unwrap()
}

async fn health(base: &str, family: &str) -> Value {
    let status: Value = reqwest::get(format!("{base}/status"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    status["domains"][family]["health"][0].clone()
}

async fn wait_for(base: &str, family: &str, status: &str, usable: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let h = health(base, family).await;
        if h["status"] == status && h["rpc_urls_usable"] == usable {
            return h;
        }
        assert!(
            Instant::now() < deadline,
            "{family} never reached {status} with {usable} usable: {h}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn stellar_read(base: &str) {
    let cookie = session(base, &key(0x44)).await;
    assert!(!cookie.is_empty());
}

async fn evm_read(base: &str) {
    let a = common::evm::wallet(0x44);
    let token = common::evm::session(base, &a).await;
    let reply = common::evm::register(base, &a, &token).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_stellar_url_serving_another_network_is_dropped_and_recovers() {
    let proxy = RpcProxy::start(&env("STELLAR_LOCAL_RPC_URL")).await;
    let base = start_with(StartOptions {
        stellar_rpc_urls: vec![proxy.url.clone(), env("STELLAR_LOCAL_RPC_URL")],
        health: fast_health(),
        ..StartOptions::default()
    })
    .await;
    let healthy = wait_for(&base, "stellar", "healthy", 2).await;
    assert_eq!(healthy["rpc_urls_total"], 2);

    proxy.set(Mode::WrongNetwork);
    tokio::time::sleep(RECHECK_SETTLES).await;
    wait_for(&base, "stellar", "degraded", 1).await;
    proxy.reset_reads();
    stellar_read(&base).await;
    stellar_read(&base).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(
        proxy.reads(),
        0,
        "a read went through the URL that serves another network: {:?}",
        proxy.methods()
    );

    proxy.set(Mode::Forward);
    wait_for(&base, "stellar", "healthy", 2).await;
    proxy.reset_reads();
    stellar_read(&base).await;
    assert!(
        proxy.methods().iter().any(|m| m == "getLedgerEntries"),
        "a request read through the recovered URL: {:?}",
        proxy.methods()
    );
}

#[tokio::test]
#[ignore = "needs Postgres, local Stellar and Anvil: scripts/test-e2e.sh"]
async fn an_evm_url_serving_another_chain_is_dropped_and_recovers() {
    let real = env("EVM_LOCAL_RPC_URL");
    let proxy = RpcProxy::start(&real).await;
    let base = start_with(StartOptions {
        evm_rpc_urls: Some(vec![proxy.url.clone(), real]),
        health: fast_health(),
        ..StartOptions::default()
    })
    .await;
    wait_for(&base, "evm", "healthy", 2).await;

    proxy.set(Mode::WrongNetwork);
    tokio::time::sleep(RECHECK_SETTLES).await;
    wait_for(&base, "evm", "degraded", 1).await;
    proxy.reset_reads();
    evm_read(&base).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(
        proxy.reads(),
        0,
        "a read went through the URL that serves another chain: {:?}",
        proxy.methods()
    );

    proxy.set(Mode::Forward);
    wait_for(&base, "evm", "healthy", 2).await;
}

#[tokio::test]
#[ignore = "needs Postgres, local Stellar and Anvil: scripts/test-e2e.sh"]
async fn health_moves_through_degraded_and_unavailable_without_touching_the_other_family() {
    let stellar = RpcProxy::start(&env("STELLAR_LOCAL_RPC_URL")).await;
    let solo = RpcProxy::start(&env("EVM_LOCAL_RPC_URL")).await;
    let base = start_with(StartOptions {
        stellar_rpc_urls: vec![stellar.url.clone(), env("STELLAR_LOCAL_RPC_URL")],
        evm_rpc_urls: Some(vec![solo.url.clone()]),
        health: fast_health(),
        ..StartOptions::default()
    })
    .await;
    wait_for(&base, "stellar", "healthy", 2).await;
    wait_for(&base, "evm", "healthy", 1).await;

    stellar.set(Mode::Down);
    wait_for(&base, "stellar", "degraded", 1).await;
    stellar_read(&base).await;
    assert_eq!(health(&base, "evm").await["status"], "healthy");

    solo.set(Mode::Down);
    let unavailable = wait_for(&base, "evm", "unavailable", 0).await;
    assert_eq!(unavailable["rpc_urls_total"], 1);
    assert_eq!(health(&base, "stellar").await["status"], "degraded");
    let ready = reqwest::get(format!("{base}/ready")).await.unwrap();
    assert_eq!(ready.status(), StatusCode::OK);

    stellar.set(Mode::Forward);
    solo.set(Mode::Forward);
    wait_for(&base, "stellar", "healthy", 2).await;
    wait_for(&base, "evm", "healthy", 1).await;

    let status = reqwest::get(format!("{base}/status"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for url in [stellar.url.as_str(), solo.url.as_str()] {
        let host = url.trim_start_matches("http://").trim_end_matches('/');
        assert!(!status.contains(host), "status names an RPC host");
    }
    assert!(!status.contains(&env("STELLAR_LOCAL_RPC_URL")));
}

async fn max_entry_ttl() -> u32 {
    let rpc = coordinator_stellar::rpc::SorobanRpc::new(coordinator_stellar::rpc::RpcConfig {
        network: common::NETWORK.into(),
        passphrase: env("STELLAR_LOCAL_PASSPHRASE"),
        urls: vec![coordinator_core::secret::CredentialUrl::new(env(
            "STELLAR_LOCAL_RPC_URL",
        ))],
        timeout: Duration::from_secs(10),
    })
    .unwrap();
    let key = coordinator_stellar::ledger::state_archival_settings();
    let entries = rpc
        .ledger_entries(std::slice::from_ref(&key))
        .await
        .unwrap();
    coordinator_stellar::ledger::state_archival(entries.get(&key).unwrap())
        .unwrap()
        .max_entry_ttl
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn a_lifetime_above_max_entry_ttl_stops_startup() {
    let max = max_entry_ttl().await;
    let refused = try_start_with(StartOptions {
        max_proposal_lifetime_ledgers: Some(max + 1),
        ..StartOptions::default()
    })
    .await
    .unwrap_err();
    assert!(refused.contains(common::NETWORK), "{refused}");
    assert!(
        refused.contains(&(max + 1).to_string()) && refused.contains(&max.to_string()),
        "{refused}"
    );

    try_start_with(StartOptions {
        max_proposal_lifetime_ledgers: Some(max),
        ..StartOptions::default()
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn startup_continues_when_the_archival_settings_cannot_be_read() {
    let down = RpcProxy::start(&env("STELLAR_LOCAL_RPC_URL")).await;
    down.set(Mode::Down);
    let base = try_start_with(StartOptions {
        stellar_rpc_urls: vec![down.url.clone()],
        max_proposal_lifetime_ledgers: Some(u32::MAX),
        ..StartOptions::default()
    })
    .await
    .unwrap();
    assert!(
        reqwest::get(format!("{base}/status"))
            .await
            .unwrap()
            .status()
            .is_success()
    );
}
