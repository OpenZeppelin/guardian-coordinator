#![allow(dead_code)]

pub mod evm;
pub mod passkey;
pub mod rpc_proxy;
pub mod stellar;
pub mod stellar_submit;
pub mod wallet;

use std::net::SocketAddr;

use coordinator_core::HttpConfig;
use coordinator_core::auth::SessionConfig;
use coordinator_core::health::HealthConfig;
use coordinator_core::middleware::{BodyLimitConfig, CorsConfig};
use coordinator_core::proposals::store::ProposalLimits;
use coordinator_core::secret::CredentialUrl;
use coordinator_evm::config::EvmConfig;
use coordinator_server::{AppConfig, build_app};
use coordinator_stellar::auth::SessionChallenge;
use coordinator_stellar::config::StellarConfig;
use coordinator_stellar::encoding::encode_base64;
use ed25519_dalek::{Signer, SigningKey};
use reqwest::StatusCode;
use serde_json::{Value, json};

pub const NETWORK: &str = "stellar-local";
pub const COOKIE: &str = "guardian_stellar_session_stellar-local";
pub const DEPLOYMENT: &str = "coordinator.local";

pub fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} must be set; run scripts/test-e2e.sh"))
}

pub const ED25519_VERIFIER_WASM: &str =
    "60e8798db610bdaf3370d39ebda56ee1dc2c15ce1c3a9e28b528bfa24a06b477";
pub const WEBAUTHN_VERIFIER_WASM: &str =
    "e63a030d0f1a1481e36059a4837c433083b33e704c1f9625b7314795b6d72b76";

fn rpc_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(
        std::env::var("COORDINATOR_TEST_RPC_TIMEOUT_SECS").map_or(1, |secs| secs.parse().unwrap()),
    )
}

pub struct StartOptions<'a> {
    pub stellar_rpc_urls: Vec<String>,
    pub stellar_networks: Vec<&'a str>,
    pub evm_rpc_urls: Option<Vec<String>>,
    pub webauthn_allowlist: &'a [&'a str],
    /// Account code read from storage; other Wasm is read through its views.
    pub account_wasm_hashes: &'a [&'a str],
    pub health: HealthConfig,
    pub max_proposal_lifetime_ledgers: Option<u32>,
    pub rate_limits: coordinator_core::limits::RateLimitConfig,
    pub operator: Option<coordinator_server::OperatorSettings>,
    pub metrics: Option<coordinator_core::metrics::MetricsConfig>,
    pub sweep: Option<coordinator_core::sweep::SweepConfig>,
    /// No cap unless set: the e2e database is shared by the whole run.
    pub max_active_per_account: Option<i64>,
    /// Proposals observed per page when a refused create removes inactive
    /// ones; the server's page unless set.
    pub observation_page: Option<i64>,
    pub client_ip: coordinator_core::middleware::ClientIpSource,
    /// Open challenge caps, per client and in total; the defaults unless set.
    pub max_open_challenges: Option<(i64, i64)>,
}

impl Default for StartOptions<'_> {
    fn default() -> Self {
        Self {
            stellar_rpc_urls: vec![env("STELLAR_LOCAL_RPC_URL")],
            stellar_networks: vec![NETWORK],
            evm_rpc_urls: std::env::var("EVM_LOCAL_RPC_URL").ok().map(|url| vec![url]),
            webauthn_allowlist: &[WEBAUTHN_VERIFIER_WASM],
            account_wasm_hashes: &[stellar::ACCOUNT_WASM],
            health: HealthConfig::new(
                std::time::Duration::from_millis(200),
                std::time::Duration::from_millis(1500),
                std::time::Duration::from_millis(1500),
            )
            .unwrap(),
            max_proposal_lifetime_ledgers: None,
            rate_limits: coordinator_core::limits::RateLimitConfig::disabled(),
            operator: None,
            metrics: None,
            sweep: None,
            max_active_per_account: None,
            observation_page: None,
            client_ip: coordinator_core::middleware::ClientIpSource::Forwarded,
            max_open_challenges: None,
        }
    }
}

pub async fn start() -> String {
    start_with(StartOptions::default()).await
}

pub async fn start_with_webauthn_allowlist(webauthn: &[&str]) -> String {
    start_with(StartOptions {
        webauthn_allowlist: webauthn,
        ..StartOptions::default()
    })
    .await
}

pub async fn start_with(options: StartOptions<'_>) -> String {
    try_start_with(options).await.unwrap()
}

pub async fn try_start_with(options: StartOptions<'_>) -> Result<String, String> {
    let networks: Vec<Value> = options
        .stellar_networks
        .iter()
        .map(|name| {
            let mut network = json!({
                "name": name,
                "network_passphrase": env("STELLAR_LOCAL_PASSPHRASE"),
                "rpc_urls": options.stellar_rpc_urls,
                "account_wasm_hashes": options.account_wasm_hashes,
                "ed25519_verifier_wasm_hashes": [ED25519_VERIFIER_WASM],
                "webauthn_verifier_wasm_hashes": options.webauthn_allowlist
            });
            if let Some(lifetime) = options.max_proposal_lifetime_ledgers {
                network["max_proposal_lifetime_ledgers"] = json!(lifetime);
            }
            network
        })
        .collect();
    let stellar = (!networks.is_empty()).then(|| {
        StellarConfig::from_json(&json!({"networks": networks}).to_string())
            .unwrap()
            .with_rpc_timeout(rpc_timeout())
    });
    let mut evm = match options.evm_rpc_urls {
        Some(rpc_urls) => EvmConfig::from_json(
            &json!({"chains": [{
                "chain_id": 31337,
                "rpc_urls": rpc_urls,
                "entrypoint": env("EVM_LOCAL_ENTRYPOINT")
            }]})
            .to_string(),
        )
        .map(Some)
        .unwrap(),
        None => None,
    };
    for chain in evm.iter_mut().flat_map(|evm| evm.chains.values_mut()) {
        chain.timeout = rpc_timeout();
    }
    let mut session = SessionConfig::new(DEPLOYMENT.into(), false).unwrap();
    if let Some((per_client, total)) = options.max_open_challenges {
        session.max_open_challenges_per_client = per_client;
        session.max_open_challenges_total = total;
    }
    let app = build_app(AppConfig {
        database_url: CredentialUrl::new(env("COORDINATOR_TEST_DATABASE_URL")),
        pool_size: 8,
        session,
        http: HttpConfig {
            body_limit: BodyLimitConfig::default(),
            cors: CorsConfig::new(Vec::new()),
            request_timeout: coordinator_core::http::DEFAULT_REQUEST_TIMEOUT,
            client_ip: options.client_ip,
        },
        stellar,
        evm,
        health: options.health,
        limits: ProposalLimits {
            max_active_per_account: options.max_active_per_account,
            observation_page: options.observation_page,
        },
        rate_limits: options.rate_limits,
        sweep: options.sweep,
        operator: options.operator,
        metrics: options.metrics,
        storage_encryption: None,
    })
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    Ok(format!("http://{addr}"))
}

pub struct Key {
    pub signing: SigningKey,
    pub signer_id: String,
}

pub fn key(seed: u8) -> Key {
    let signing = SigningKey::from_bytes(&[seed; 32]);
    let signer_id = format!(
        "external:{}:{}",
        env("STELLAR_LOCAL_ED25519_VERIFIER"),
        hex::encode(signing.verifying_key().as_bytes())
    );
    Key { signing, signer_id }
}

pub struct Reply {
    pub status: StatusCode,
    pub body: Value,
    pub set_cookie: Option<String>,
}

pub async fn post(base: &str, path: &str, body: Value, cookie: Option<&str>) -> Reply {
    let mut request = reqwest::Client::new()
        .post(format!("{base}{path}"))
        .json(&body);
    if let Some(token) = cookie {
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
        body: response.json().await.unwrap_or(Value::Null),
        set_cookie,
    }
}

pub fn token_of(set_cookie: &str) -> String {
    set_cookie
        .split(';')
        .next()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_owned()
}

pub fn message(challenge: &Value) -> Vec<u8> {
    let bytes32 = |field: &str| -> [u8; 32] {
        hex::decode(challenge[field].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap()
    };
    SessionChallenge {
        deployment_id: challenge["deployment_id"].as_str().unwrap().into(),
        network: challenge["network"].as_str().unwrap().into(),
        network_id: bytes32("network_id"),
        signer_id: challenge["signer_id"].as_str().unwrap().into(),
        nonce: bytes32("nonce"),
        issued_at: challenge["issued_at"].as_u64().unwrap(),
        expires_at: challenge["expires_at"].as_u64().unwrap(),
    }
    .message()
}

pub async fn challenge(base: &str, key: &Key) -> Value {
    let reply = post(
        base,
        "/stellar/auth/challenge",
        json!({"network": NETWORK, "signer_id": key.signer_id}),
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body
}

pub fn verify_body(key: &Key, challenge: &Value, signed: &[u8]) -> Value {
    json!({
        "network": NETWORK,
        "signer_id": key.signer_id,
        "nonce": challenge["nonce"],
        "proof": {"kind": "ed25519", "value": encode_base64(&key.signing.sign(signed).to_bytes())},
    })
}

pub async fn login(base: &str, key: &Key, cookie: Option<&str>) -> Reply {
    let challenge = challenge(base, key).await;
    post(
        base,
        "/stellar/auth/verify",
        verify_body(key, &challenge, &message(&challenge)),
        cookie,
    )
    .await
}

pub fn signer_ids(body: &Value) -> Vec<String> {
    body["signers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["signer_id"].as_str().unwrap().to_owned())
        .collect()
}

/// A list request followed through every page (`next_cursor`), merged into
/// one `{"proposals": [...]}` body; a failed page is returned as it is. The
/// e2e database is shared by the whole run, so a fixture account can hold
/// more than one page.
pub async fn list_all<F, Fut>(path: &str, fetch: F) -> Reply
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Reply>,
{
    let mut proposals = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..1000 {
        let page_path = match &cursor {
            None => path.to_owned(),
            Some(c) => format!("{path}&cursor={c}"),
        };
        let page = fetch(page_path).await;
        if page.status != StatusCode::OK {
            return page;
        }
        proposals.extend(
            page.body["proposals"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        match page.body["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => {
                return Reply {
                    status: page.status,
                    set_cookie: page.set_cookie,
                    body: serde_json::json!({ "proposals": proposals, "next_cursor": null }),
                };
            }
        }
    }
    panic!("the list of {path} did not end");
}

pub async fn get(base: &str, path: &str, cookie: &str) -> Reply {
    let response = reqwest::Client::new()
        .get(format!("{base}{path}"))
        .header("cookie", format!("{COOKIE}={cookie}"))
        .send()
        .await
        .unwrap();
    let status = response.status();
    Reply {
        status,
        set_cookie: None,
        body: response.json().await.unwrap_or(Value::Null),
    }
}

pub async fn session(base: &str, key: &Key) -> String {
    let reply = login(base, key, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    token_of(&reply.set_cookie.unwrap())
}

pub async fn latest_ledger() -> u32 {
    let reply: Value = reqwest::Client::new()
        .post(env("STELLAR_LOCAL_RPC_URL"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "getLatestLedger"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    reply["result"]["sequence"].as_u64().unwrap() as u32
}

pub async fn challenge_for(base: &str, signer_id: &str) -> Reply {
    post(
        base,
        "/stellar/auth/challenge",
        json!({"network": NETWORK, "signer_id": signer_id}),
        None,
    )
    .await
}

pub async fn open_challenge(base: &str, signer_id: &str) -> Value {
    let reply = challenge_for(base, signer_id).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body
}

pub fn proof_body(signer_id: &str, challenge: &Value, kind: &str, value: String) -> Value {
    json!({
        "network": NETWORK,
        "signer_id": signer_id,
        "nonce": challenge["nonce"],
        "proof": {"kind": kind, "value": value},
    })
}

pub async fn verify(base: &str, body: Value, cookie: Option<&str>) -> Reply {
    post(base, "/stellar/auth/verify", body, cookie).await
}

pub fn assert_code(reply: &Reply, status: StatusCode, code: &str) {
    assert_eq!(reply.status, status, "{}", reply.body);
    assert_eq!(reply.body["code"], code, "{}", reply.body);
}
