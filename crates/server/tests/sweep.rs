mod common;

use std::time::{Duration, Instant};

use common::stellar::{create, random_digest, registered};
use common::{env, key, latest_ledger, start};
use coordinator_core::secret::CredentialUrl;
use coordinator_core::sweep::sweep_family;
use coordinator_stellar::config::StellarConfig;
use coordinator_stellar::family::StellarFamily;
use diesel::sql_types::{BigInt, Text};
use diesel_async::{AsyncConnection, AsyncPgConnection, RunQueryDsl};
use reqwest::StatusCode;
use serde_json::json;

const SHORT: u32 = 20;

#[derive(diesel::QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    n: i64,
}

async fn stored(proposal_id: &str) -> i64 {
    let mut conn = AsyncPgConnection::establish(&env("COORDINATOR_TEST_DATABASE_URL"))
        .await
        .unwrap();
    diesel::sql_query("SELECT count(*) AS n FROM proposals WHERE proposal_id = $1")
        .bind::<Text, _>(proposal_id)
        .get_result::<Count>(&mut conn)
        .await
        .unwrap()
        .n
}

fn family() -> StellarFamily {
    StellarFamily::new(
        StellarConfig::from_json(
            &json!({"networks": [{
                "name": common::NETWORK,
                "network_passphrase": env("STELLAR_LOCAL_PASSPHRASE"),
                "rpc_urls": [env("STELLAR_LOCAL_RPC_URL")],
                "ed25519_verifier_wasm_hashes": ["60e8798db610bdaf3370d39ebda56ee1dc2c15ce1c3a9e28b528bfa24a06b477"],
                "webauthn_verifier_wasm_hashes": [common::WEBAUTHN_VERIFIER_WASM]
            }]})
            .to_string(),
        )
        .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
#[ignore = "needs Postgres and a local Stellar network: scripts/test-e2e.sh"]
async fn an_expired_stellar_proposal_is_swept_without_being_loaded() {
    let base = start().await;
    let a = key(0x44);
    let cookie = registered(&base, &a).await;
    let latest = latest_ledger().await;
    let short = create(&base, &a, &cookie, latest + SHORT, random_digest()).await;
    assert_eq!(short.reply.status, StatusCode::OK, "{}", short.reply.body);
    let long = create(&base, &a, &cookie, latest + 500, random_digest()).await;
    assert_eq!(long.reply.status, StatusCode::OK, "{}", long.reply.body);
    let short_id = short.reply.body["proposal_id"].as_str().unwrap().to_owned();
    let long_id = long.reply.body["proposal_id"].as_str().unwrap().to_owned();

    let url = CredentialUrl::new(env("COORDINATOR_TEST_DATABASE_URL"));
    let family = family();
    sweep_family(&url, &family).await;
    assert_eq!(stored(&short_id).await, 1, "not yet expired");

    let deadline = Instant::now() + Duration::from_secs(120);
    while latest_ledger().await < latest + SHORT {
        assert!(
            Instant::now() < deadline,
            "the local network stopped closing ledgers"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    sweep_family(&url, &family).await;
    assert_eq!(stored(&short_id).await, 0, "the expired proposal is gone");
    assert_eq!(stored(&long_id).await, 1, "the active proposal is kept");
}
