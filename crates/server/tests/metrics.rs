// The suites start the server with both families.
#![cfg(all(feature = "stellar", feature = "evm"))]

mod common;

use std::time::Duration;

use common::rpc_proxy::{Mode, RpcProxy};
use common::{StartOptions, env, key, session, start_with};
use coordinator_core::limits::RateLimitConfig;
use coordinator_core::metrics::MetricsConfig;
use coordinator_core::operator::handlers::MAX_SESSION_TTL_SECS;
use coordinator_core::sweep::SweepConfig;
use coordinator_server::OperatorSettings;
use ed25519_dalek::{Signer, SigningKey};
use reqwest::StatusCode;
use serde_json::{Value, json};

const TOKEN: &str = "metrics-test-token-0123456789";

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn identifier_like(value: &str) -> bool {
    let hex64 = value.len() >= 64 && value.chars().filter(|c| c.is_ascii_hexdigit()).count() >= 64;
    value.starts_with("stellar:")
        || value.starts_with("evm:")
        || value.contains("external:")
        || value.contains("delegated:")
        || value.contains("://")
        || value.contains("127.0.0.1")
        || value.contains("localhost")
        || hex64
}

fn label_values(text: &str) -> Vec<String> {
    let mut values = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        if let (Some(open), Some(close)) = (line.find('{'), line.rfind('}')) {
            for pair in line[open + 1..close].split("\",") {
                if let Some((_, value)) = pair.split_once("=\"") {
                    values.push(value.trim_end_matches('"').to_owned());
                }
            }
        }
    }
    values
}

async fn operator_login(base: &str, operator: &SigningKey) {
    let public_key = hex::encode(operator.verifying_key().as_bytes());
    let client = reqwest::Client::new();
    let challenge: Value = client
        .post(format!("{base}/operator/auth/challenge"))
        .json(&json!({"public_key": public_key}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let message = challenge["message"].as_str().unwrap().as_bytes();
    let verified = client
        .post(format!("{base}/operator/auth/verify"))
        .json(&json!({
            "public_key": public_key,
            "nonce": challenge["nonce"],
            "signature": hex::encode(operator.sign(message).to_bytes()),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(verified.status(), StatusCode::OK);
}

#[tokio::test]
#[ignore = "needs Postgres, local Stellar and Anvil: scripts/test-e2e.sh"]
async fn the_scrape_covers_every_family_and_carries_no_identifiers() {
    let port = free_port();
    let proxy = RpcProxy::start(&env("STELLAR_LOCAL_RPC_URL")).await;
    let second = RpcProxy::start(&env("STELLAR_LOCAL_RPC_URL")).await;
    let operator = SigningKey::from_bytes(&[0x51; 32]);
    let allowlist = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("metrics-operators-{}.json", std::process::id()));
    std::fs::write(
        &allowlist,
        json!({"operators": [{
            "public_key": hex::encode(operator.verifying_key().as_bytes()),
            "permissions": ["dashboard:read"]
        }]})
        .to_string(),
    )
    .unwrap();
    let base = start_with(StartOptions {
        stellar_rpc_urls: vec![proxy.url.clone(), second.url.clone()],
        sweep: Some(SweepConfig {
            first_delay: Some(std::time::Duration::ZERO),
            ..SweepConfig::default()
        }),
        operator: Some(OperatorSettings {
            allowlist_path: allowlist,
            origins: Vec::new(),
            session_ttl_secs: MAX_SESSION_TTL_SECS,
        }),
        rate_limits: RateLimitConfig {
            verify_per_min: 2,
            ..RateLimitConfig::default()
        },
        metrics: Some(MetricsConfig {
            addr: format!("127.0.0.1:{port}").parse().unwrap(),
            path: "/metrics".into(),
            bearer_token: Some(TOKEN.into()),
        }),
        ..StartOptions::default()
    })
    .await;

    let a = key(0x44);
    let cookie = session(&base, &a).await;
    let listed = common::get(
        &base,
        &format!(
            "/stellar/proposals?account_id={}",
            common::stellar::account_id()
        ),
        &cookie,
    )
    .await;
    assert!(
        listed.status.is_success()
            || listed.status == StatusCode::NOT_FOUND
            || listed.status == StatusCode::FORBIDDEN
    );
    let registered = common::stellar::register(&base, &a, &cookie).await;
    assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
    let expiration = common::latest_ledger().await + 500;
    let mut proposals = Vec::new();
    for _ in 0..2 {
        let created = common::stellar::create(
            &base,
            &a,
            &cookie,
            expiration,
            common::stellar::random_digest(),
        )
        .await;
        assert_eq!(
            created.reply.status,
            StatusCode::OK,
            "{}",
            created.reply.body
        );
        proposals.push(
            created.reply.body["proposal_id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let cancelled = common::post(
        &base,
        &format!("/stellar/proposals/{}/cancel", proposals[0]),
        json!({"account_id": common::stellar::account_id(), "signer_id": a.signer_id}),
        Some(&cookie),
    )
    .await;
    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
    proxy.set(Mode::Down);
    second.set(Mode::Down);
    let refused = common::get(
        &base,
        &format!(
            "/stellar/proposals/{}?account_id={}",
            proposals[1],
            common::stellar::account_id()
        ),
        &cookie,
    )
    .await;
    common::assert_code(&refused, StatusCode::BAD_GATEWAY, "rpc_unavailable");
    proxy.set(Mode::Forward);
    second.set(Mode::Forward);
    operator_login(&base, &operator).await;

    let challenge = common::challenge(&base, &a).await;
    for _ in 0..3 {
        common::verify(&base, common::verify_body(&a, &challenge, b"wrong"), None).await;
    }
    proxy.set(Mode::Down);
    let _ = session(&base, &key(0x45)).await;
    reqwest::get(format!("{base}/nowhere/at/all/{}", "ab".repeat(32)))
        .await
        .unwrap();
    proxy.set(Mode::WrongNetwork);
    tokio::time::sleep(coordinator_core::metrics::REFRESH_EVERY + Duration::from_secs(1)).await;

    let client = reqwest::Client::new();
    let unauthorized = client
        .get(format!("http://127.0.0.1:{port}/metrics"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let text = client
        .get(format!("http://127.0.0.1:{port}/metrics"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for name in [
        "coordinator_http_requests_total",
        "coordinator_http_request_duration_seconds",
        "coordinator_http_requests_in_flight",
        "coordinator_rpc_calls_total",
        "coordinator_rpc_call_duration_seconds",
        "coordinator_rpc_fallbacks_total",
        "coordinator_network_health",
        "coordinator_network_rpc_urls_usable",
        "coordinator_network_observation_age_seconds",
        "coordinator_rate_limited_total",
        "coordinator_db_pool_connections",
        "coordinator_db_pool_available",
        "coordinator_db_pool_waiting",
        "coordinator_sweep_runs_total",
        "coordinator_sweep_deleted_total",
        "coordinator_proposals_deleted_total",
        "coordinator_lifecycle_reads_refused_total",
        "coordinator_rpc_identity_mismatches_total",
        "coordinator_operator_actions_total",
        "coordinator_build_info",
        "coordinator_db_pool_acquire_duration_seconds",
        "coordinator_storage_operation_duration_seconds",
        "process_resident_memory_bytes",
        "process_open_fds",
    ] {
        assert!(text.contains(name), "{name} missing from the scrape");
    }
    assert!(text.contains("operation=\"POST /stellar/auth/verify\""));
    assert!(text.contains("operation=\"unmatched\""));
    assert!(text.contains("outcome=\"authentication_failed\""));
    assert!(text.contains("limit=\"verify\""));
    assert!(text.contains("reason=\"cancelled\""));
    assert!(text.contains("action=\"login\""));
    assert!(text.contains("store=\"proposals\",operation=\"create\""));
    assert!(text.contains("kind=\"proposals\""));
    let leaks: Vec<String> = label_values(&text)
        .into_iter()
        .filter(|v| identifier_like(v))
        .collect();
    assert!(leaks.is_empty(), "identifier-like label values: {leaks:?}");

    let api = reqwest::get(format!("{base}/metrics")).await.unwrap();
    assert_ne!(
        api.status(),
        StatusCode::OK,
        "the API port does not serve metrics"
    );
}
