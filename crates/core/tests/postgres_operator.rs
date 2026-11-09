use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::Utc;
use coordinator_core::operator::store::{
    CHALLENGES_PER_CLIENT, CHALLENGES_PER_KEY, OperatorStore, PauseChange,
};
use coordinator_core::secret::CredentialUrl;
use coordinator_core::storage::{PgPool, build_pool, run_migrations};
use coordinator_network_api::CommonError;
use diesel::sql_types::{BigInt, Text};
use diesel_async::{AsyncConnection, AsyncPgConnection, RunQueryDsl};

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn unique() -> u64 {
    UNIQUE.fetch_add(1, Ordering::Relaxed) + u64::from(std::process::id()) * 1_000_000
}

fn url() -> CredentialUrl {
    CredentialUrl::new(
        std::env::var("COORDINATOR_TEST_DATABASE_URL")
            .expect("COORDINATOR_TEST_DATABASE_URL must be set; run scripts/test-postgres.sh"),
    )
}

async fn pool() -> PgPool {
    run_migrations(&url()).await.unwrap();
    build_pool(&url(), 4).unwrap()
}

fn key_hex(n: u64) -> String {
    format!("{:064x}", n)
}

fn nonce(n: u64) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[..8].copy_from_slice(&n.to_be_bytes());
    out
}

#[derive(diesel::QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    n: i64,
}

async fn count(pool: &PgPool, sql: &str, bind: &str) -> i64 {
    let mut conn = pool.get().await.unwrap();
    diesel::sql_query(sql)
        .bind::<Text, _>(bind)
        .get_result::<Count>(&mut conn)
        .await
        .unwrap()
        .n
}

async fn seed_account(pool: &PgPool) -> String {
    let address = format!("C{}", unique());
    let account = format!("stellar:optest:{address}");
    let mut conn = pool.get().await.unwrap();
    diesel::sql_query(
        "INSERT INTO accounts (account_id, family, network, address, settings, registered_by, created_at, updated_at) \
         VALUES ($1, 'stellar', 'optest', $2, '{}'::jsonb, 'signer', now(), now())",
    )
    .bind::<Text, _>(&account)
    .bind::<Text, _>(&address)
    .execute(&mut conn)
    .await
    .unwrap();
    account
}

#[derive(diesel::QueryableByName)]
struct NonceRow {
    #[diesel(sql_type = diesel::sql_types::Bytea)]
    nonce: Vec<u8>,
}

async fn open_nonces(pool: &PgPool, key: &str, client: &str) -> Vec<Vec<u8>> {
    let mut conn = pool.get().await.unwrap();
    diesel::sql_query(
        "SELECT nonce FROM operator_challenges WHERE public_key = $1 AND client_key = $2 AND consumed_at IS NULL",
    )
    .bind::<Text, _>(key)
    .bind::<Text, _>(client)
    .load::<NonceRow>(&mut conn)
    .await
    .unwrap()
    .into_iter()
    .map(|r| r.nonce)
    .collect()
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_client_holds_eight_challenges_per_key_and_cannot_evict_another_clients() {
    let pool = pool().await;
    let store = OperatorStore::new(pool.clone());
    let key = key_hex(unique());
    let (operator, attacker) = (format!("op-{}", unique()), format!("attacker-{}", unique()));
    let now = Utc::now();
    let issue = |client: String, n: u64, i: i64| {
        let store = store.clone();
        let key = key.clone();
        async move {
            store
                .issue_challenge(
                    &key,
                    &client,
                    nonce(n),
                    now + chrono::Duration::milliseconds(i),
                    now + chrono::Duration::seconds(300),
                )
                .await
                .unwrap()
        }
    };
    let first = unique();
    issue(operator.clone(), first, 0).await;
    for i in 1..=20 {
        issue(attacker.clone(), unique(), i).await;
    }
    assert_eq!(
        open_nonces(&pool, &key, &operator).await,
        vec![nonce(first).to_vec()],
        "another address cannot evict it"
    );
    assert_eq!(
        open_nonces(&pool, &key, &attacker).await.len() as i64,
        CHALLENGES_PER_KEY
    );

    let mut mine = vec![nonce(first).to_vec()];
    for i in 21..(21 + CHALLENGES_PER_KEY) {
        let n = unique();
        issue(operator.clone(), n, i).await;
        mine.push(nonce(n).to_vec());
    }
    let open = open_nonces(&pool, &key, &operator).await;
    assert_eq!(open.len() as i64, CHALLENGES_PER_KEY);
    assert!(
        !open.contains(&mine[0]),
        "the oldest of this client's challenges gave way"
    );
    assert!(mine[1..].iter().all(|n| open.contains(n)));
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn one_client_address_is_bounded() {
    let pool = pool().await;
    let store = OperatorStore::new(pool);
    let client = format!("client-{}", unique());
    let now = Utc::now();
    for _ in 0..CHALLENGES_PER_CLIENT {
        store
            .issue_challenge(
                &key_hex(unique()),
                &client,
                nonce(unique()),
                now,
                now + chrono::Duration::seconds(300),
            )
            .await
            .unwrap();
    }
    let refused = store
        .issue_challenge(
            &key_hex(unique()),
            &client,
            nonce(unique()),
            now,
            now + chrono::Duration::seconds(300),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(refused, CommonError::RateLimitExceeded { .. }),
        "{refused:?}"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_challenge_logs_in_once() {
    let pool = pool().await;
    let store = OperatorStore::new(pool);
    let key = key_hex(unique());
    let n = nonce(unique());
    let now = Utc::now();
    store
        .issue_challenge(&key, "c", n, now, now + chrono::Duration::seconds(300))
        .await
        .unwrap();
    let ttl = chrono::Duration::hours(1);
    assert!(
        store
            .login(&n, &key_hex(unique()), [1; 32], ttl)
            .await
            .unwrap()
            .is_none(),
        "another key cannot use it"
    );
    let session = store
        .login(&n, &key, [2; 32], ttl)
        .await
        .unwrap()
        .expect("first use");
    assert!(
        store.login(&n, &key, [3; 32], ttl).await.unwrap().is_none(),
        "second use refused"
    );
    assert_eq!(
        store.session(&[2; 32]).await.unwrap().unwrap().session_id,
        session.session_id
    );
    assert_eq!(store.revoke_key(&key).await.unwrap(), 1);
    assert!(store.session(&[2; 32]).await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn the_first_pause_wins_and_every_call_is_audited() {
    let pool = pool().await;
    let store = OperatorStore::new(pool.clone());
    let account = seed_account(&pool).await;
    let first = store
        .set_pause(&account, PauseChange::Pause, Some("one"), "k1")
        .await
        .unwrap();
    assert!(first.changed);
    let second = store
        .set_pause(&account, PauseChange::Pause, Some("two"), "k2")
        .await
        .unwrap();
    assert!(!second.changed);
    assert_eq!(second.account.paused_reason.as_deref(), Some("one"));
    assert_eq!(second.account.paused_by.as_deref(), Some("k1"));
    let off = store
        .set_pause(&account, PauseChange::Unpause, None, "k2")
        .await
        .unwrap();
    assert!(off.changed && off.account.paused_at.is_none() && off.account.paused_by.is_none());
    let noop = store
        .set_pause(&account, PauseChange::Unpause, Some("why"), "k2")
        .await
        .unwrap();
    assert!(!noop.changed);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) AS n FROM operator_actions WHERE account_id = $1",
            &account
        )
        .await,
        4
    );
    let missing = store
        .set_pause("stellar:optest:none", PauseChange::Pause, Some("x"), "k1")
        .await
        .unwrap_err();
    assert_eq!(missing, CommonError::AccountNotFound);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) AS n FROM operator_actions WHERE account_id = $1",
            "stellar:optest:none"
        )
        .await,
        0
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_pause_waits_for_a_mutation_holding_the_account_row() {
    let pool = pool().await;
    let store = OperatorStore::new(pool.clone());
    let account = seed_account(&pool).await;
    let mut holder = AsyncPgConnection::establish(url().expose_secret())
        .await
        .unwrap();
    diesel::sql_query("BEGIN")
        .execute(&mut holder)
        .await
        .unwrap();
    diesel::sql_query("SELECT paused_at FROM accounts WHERE account_id = $1 FOR SHARE")
        .bind::<Text, _>(&account)
        .execute(&mut holder)
        .await
        .unwrap();
    let pausing = tokio::spawn({
        let store = store.clone();
        let account = account.clone();
        async move {
            store
                .set_pause(&account, PauseChange::Pause, Some("r"), "k")
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !pausing.is_finished(),
        "the pause waits for the approve that holds the row"
    );
    diesel::sql_query("COMMIT")
        .execute(&mut holder)
        .await
        .unwrap();
    let outcome = pausing.await.unwrap().unwrap();
    assert!(outcome.changed);
}
