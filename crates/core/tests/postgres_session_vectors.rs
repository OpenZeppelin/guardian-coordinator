use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{Duration, Utc};
use coordinator_core::auth::store::{AuthStore, LoginCommit, LoginOutcome, LoginRefused};
use coordinator_core::secret::{CredentialUrl, session_digest};
use coordinator_core::storage::schema::{challenges, session_signers, sessions};
use coordinator_core::storage::{PgPool, build_pool, run_migrations};
use coordinator_network_api::Challenge;
use diesel::prelude::*;
use diesel_async::RunQueryDsl;
use serde_json::{Value, json};

const FAMILY: &str = "stellar";
static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn vectors() -> &'static Value {
    static VECTORS: OnceLock<Value> = OnceLock::new();
    VECTORS.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../stellar/tests/vectors/guardian-stellar-test-vectors.json"
        ))
        .unwrap()
    })
}

fn signin(check: &str) -> impl Iterator<Item = &'static Value> {
    vectors()["signin"]
        .as_array()
        .unwrap()
        .iter()
        .filter(move |c| c["check"] == check)
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn unique() -> u64 {
    UNIQUE.fetch_add(1, Ordering::Relaxed) + u64::from(std::process::id()) * 1_000_000
}

async fn pool() -> PgPool {
    let url = CredentialUrl::new(
        std::env::var("COORDINATOR_TEST_DATABASE_URL")
            .expect("COORDINATOR_TEST_DATABASE_URL must be set; run scripts/test-postgres.sh"),
    );
    run_migrations(&url).await.unwrap();
    build_pool(&url, 8).unwrap()
}

async fn seed_session(pool: &PgPool, session: &Value) -> Option<String> {
    let signers = session["signers"].as_array()?;
    let mut conn = pool.get().await.unwrap();
    let token = format!("vector-token-{}", unique());
    let now = Utc::now();
    let session_id: i64 = diesel::insert_into(sessions::table)
        .values((
            sessions::token_hash.eq(session_digest(&token).to_vec()),
            sessions::family.eq(FAMILY),
            sessions::network.eq(s(&session["network"])),
            sessions::issued_at.eq(now),
            sessions::expires_at.eq(now + Duration::hours(1)),
        ))
        .returning(sessions::session_id)
        .get_result(&mut conn)
        .await
        .unwrap();
    for (position, signer) in signers.iter().enumerate() {
        diesel::insert_into(session_signers::table)
            .values((
                session_signers::session_id.eq(session_id),
                session_signers::signer_id.eq(s(&signer["signer_id"])),
                session_signers::signer_kind.eq(s(&signer["signer_kind"])),
                session_signers::joined_at.eq(now + Duration::milliseconds(position as i64)),
            ))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    Some(token)
}

async fn session_after(store: &AuthStore, network: &str, token: &str) -> Value {
    match store
        .session_by_token(FAMILY, &session_digest(token), Utc::now())
        .await
        .unwrap()
        .filter(|session| session.network == network)
    {
        None => Value::Null,
        Some(session) => json!({
            "network": session.network,
            "signers": session
                .signers
                .iter()
                .map(|s| json!({"signer_id": s.signer_id, "signer_kind": s.signer_kind}))
                .collect::<Vec<_>>(),
        }),
    }
}

fn without_expiry(session: &Value) -> Value {
    let mut session = session.clone();
    if let Some(map) = session.as_object_mut() {
        map.remove("expires_at");
    }
    session
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn logout_vectors() {
    let pool = pool().await;
    let store = AuthStore::new(pool.clone());
    let mut checked = 0;
    for case in signin("logout") {
        let input = &case["input"];
        let expected = &case["expected"];
        let network = s(&input["request"]["network"]);
        let signer_id = input["request"]["signer_id"].as_str();
        let (clears, after) = match seed_session(&pool, &input["session"]).await {
            None => (true, Value::Null),
            Some(token) => {
                let outcome = store
                    .logout(FAMILY, network, &session_digest(&token), signer_id)
                    .await
                    .unwrap();
                (
                    outcome.clears_cookie(),
                    session_after(&store, network, &token).await,
                )
            }
        };
        assert_eq!(clears, expected["clear_cookie"], "{}", case["id"]);
        assert_eq!(
            after,
            without_expiry(&expected["session_after"]),
            "{}",
            case["id"]
        );
        checked += 1;
    }
    assert_eq!(checked, 5);
}

const PROOF_REFUSED: &[&str] = &[
    "signin/session-join-proof-by-session-signer",
    "signin/session-join-at-limit-invalid-proof",
    "signin/session-join-at-limit-account-missing",
];

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn session_join_vectors() {
    let pool = pool().await;
    let store = AuthStore::new(pool.clone());
    let limit = vectors()["defaults"]["limits"]["signers_per_session"]
        .as_u64()
        .unwrap() as usize;
    let mut checked = 0;
    for case in signin("verify").filter(|c| {
        let id = s(&c["id"]);
        id.starts_with("signin/session-join") && !PROOF_REFUSED.contains(&id)
    }) {
        let id = s(&case["id"]);
        let input = &case["input"];
        let expected = &case["expected"];
        let token = seed_session(&pool, &input["session"]).await.unwrap();
        let network = s(&input["request"]["network"]);
        let now = Utc::now();
        let mut nonce = [0u8; 32];
        nonce[..8].copy_from_slice(&unique().to_be_bytes());
        let challenge = Challenge {
            deployment_id: s(&input["stored_challenge"]["deployment_id"]).to_owned(),
            network: network.to_owned(),
            signer_id: s(&input["request"]["signer_id"]).to_owned(),
            nonce,
            issued_at: now.timestamp(),
            expires_at: (now + Duration::minutes(5)).timestamp(),
        };
        {
            let mut conn = pool.get().await.unwrap();
            diesel::insert_into(challenges::table)
                .values((
                    challenges::nonce.eq(nonce.to_vec()),
                    challenges::family.eq(FAMILY),
                    challenges::network.eq(network),
                    challenges::signer_id.eq(&challenge.signer_id),
                    challenges::client_key.eq("vectors"),
                    challenges::payload.eq(json!({})),
                    challenges::issued_at.eq(now),
                    challenges::expires_at.eq(now + Duration::minutes(5)),
                ))
                .execute(&mut conn)
                .await
                .unwrap();
        }
        let new_token = format!("vector-token-{}", unique());
        let signer_kind = s(&input["request"]["proof"]["kind"]);
        let outcome = store
            .commit_login(LoginCommit {
                family: FAMILY,
                challenge: &challenge,
                signer_kind,
                presented_token_hash: Some(session_digest(&token)),
                new_token_hash: session_digest(&new_token),
                session_ttl: Duration::hours(1),
                max_signers: limit,
            })
            .await;
        match (outcome, expected.get("error")) {
            (Err(LoginRefused::SignerLimit(refused_at)), Some(error)) => {
                assert_eq!(error["code"], "stellar_session_signer_limit", "{id}");
                assert_eq!(error["meta"]["limit"], refused_at, "{id}");
            }
            (Ok(outcome), None) => {
                let (record, rotated) = match outcome {
                    LoginOutcome::Joined(record) => (record, true),
                    LoginOutcome::AlreadyHeld(record) => (record, false),
                    LoginOutcome::Created(_) => panic!("{id}: a join must not create a session"),
                };
                assert_eq!(rotated, expected["set_cookie"], "{id}");
                let signers: Vec<Value> = record
                    .signers
                    .iter()
                    .map(|s| json!({"signer_id": s.signer_id, "signer_kind": s.signer_kind}))
                    .collect();
                assert_eq!(Value::from(signers), expected["signers"], "{id}");
            }
            (outcome, expected) => panic!("{id}: got {outcome:?}, expected {expected:?}"),
        }
        checked += 1;
    }
    assert_eq!(checked, 6);
}
