use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{Duration, Utc};
use coordinator_core::secret::CredentialUrl;
use coordinator_core::storage::{PgPool, build_pool, run_migrations};
use coordinator_core::sweep::{Outcome, lock_key, proposal_lock_name, sweep_auth, sweep_proposals};
use coordinator_network_api::{ExpiredBefore, SweepCutoff};
use diesel::sql_types::{BigInt, Bytea, Nullable, Text, Timestamptz};
use diesel_async::{AsyncConnection, AsyncPgConnection, RunQueryDsl};

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn unique() -> String {
    format!(
        "sweep-{}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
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

#[derive(diesel::QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    n: i64,
}

async fn count(pool: &PgPool, sql: &str, network: &str) -> i64 {
    let mut conn = pool.get().await.unwrap();
    diesel::sql_query(sql)
        .bind::<Text, _>(network)
        .get_result::<Count>(&mut conn)
        .await
        .unwrap()
        .n
}

async fn proposals_left(pool: &PgPool, network: &str) -> i64 {
    count(
        pool,
        "SELECT count(*) AS n FROM proposals WHERE network = $1",
        network,
    )
    .await
}

async fn signatures_left(pool: &PgPool, network: &str) -> i64 {
    count(
        pool,
        "SELECT count(*) AS n FROM proposal_signatures s JOIN proposals p USING (instance_id) WHERE p.network = $1",
        network,
    )
    .await
}

async fn seed(
    pool: &PgPool,
    family: &str,
    network: &str,
    identity: &str,
    ledger: Option<i64>,
    ms: Option<i64>,
    rows: usize,
) {
    let mut conn = pool.get().await.unwrap();
    let account = format!("{family}:{network}:acct");
    diesel::sql_query(
        "INSERT INTO accounts (account_id, family, network, address, settings, registered_by, created_at, updated_at) \
         VALUES ($1, $2, $3, 'addr', '{}'::jsonb, 'signer', now(), now()) ON CONFLICT DO NOTHING",
    )
    .bind::<Text, _>(&account)
    .bind::<Text, _>(family)
    .bind::<Text, _>(network)
    .execute(&mut conn)
    .await
    .unwrap();
    for i in 0..rows {
        let id = format!("{}-{identity}-{ledger:?}-{ms:?}-{i}", unique());
        diesel::sql_query(
            "WITH p AS (INSERT INTO proposals (account_id, proposal_id, family, network, network_identity, proposer, \
             proposer_kind, facts, snapshot, payload, representation_version, expires_at_ledger, expires_at_ms, created_at, created_at_ledger) \
             VALUES ($1, $2, $3, $4, $5, 'signer', 'ed25519', '{}'::jsonb, '{}'::jsonb, '', 1, $6, $7, now(), NULL) RETURNING instance_id) \
             INSERT INTO proposal_signatures (instance_id, signer_id, signer_kind, value, details, signed_at) \
             SELECT instance_id, 'signer', 'ed25519', '\\x00'::bytea, '{}'::jsonb, now() FROM p",
        )
        .bind::<Text, _>(&account)
        .bind::<Text, _>(&id)
        .bind::<Text, _>(family)
        .bind::<Text, _>(network)
        .bind::<Text, _>(identity)
        .bind::<Nullable<BigInt>, _>(ledger)
        .bind::<Nullable<BigInt>, _>(ms)
        .execute(&mut conn)
        .await
        .unwrap();
    }
}

fn ledger_cutoff(identity: &str, ledger: i64) -> Result<SweepCutoff, ()> {
    Ok(SweepCutoff {
        network_identity: identity.into(),
        expired: ExpiredBefore::LedgerAtOrBelow(ledger),
    })
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn the_stellar_sweep_deletes_expired_proposals_of_its_identity_only() {
    let pool = pool().await;
    let network = unique();
    seed(&pool, "stellar", &network, "aa", Some(100), None, 2).await;
    seed(&pool, "stellar", &network, "aa", Some(101), None, 1).await;
    seed(&pool, "stellar", &network, "bb", Some(50), None, 1).await;
    seed(&pool, "evm", &network, "aa", None, Some(1), 1).await;
    assert_eq!(proposals_left(&pool, &network).await, 5);

    let outcome = sweep_proposals(&url(), "stellar", &network, ledger_cutoff("aa", 100))
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Swept(2));
    assert_eq!(proposals_left(&pool, &network).await, 3);
    assert_eq!(
        signatures_left(&pool, &network).await,
        3,
        "signatures go with their proposal"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn the_evm_sweep_uses_the_expiry_time() {
    let pool = pool().await;
    let network = unique();
    let now = Utc::now().timestamp_millis();
    seed(&pool, "evm", &network, "31337", None, Some(now - 1), 1).await;
    seed(&pool, "evm", &network, "31337", None, Some(now), 1).await;
    seed(&pool, "evm", &network, "31337", None, Some(now + 60_000), 1).await;
    let outcome = sweep_proposals(
        &url(),
        "evm",
        &network,
        Ok(SweepCutoff {
            network_identity: "31337".into(),
            expired: ExpiredBefore::UnixMsAtOrBelow(now),
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        outcome,
        Outcome::Swept(2),
        "expired when now >= expires_at_ms"
    );
    assert_eq!(proposals_left(&pool, &network).await, 1);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_failed_cutoff_read_deletes_nothing() {
    let pool = pool().await;
    let network = unique();
    seed(&pool, "stellar", &network, "aa", Some(1), None, 3).await;
    let outcome = sweep_proposals(&url(), "stellar", &network, Err(()))
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Skipped);
    assert_eq!(proposals_left(&pool, &network).await, 3);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_sweep_already_running_elsewhere_is_skipped() {
    let pool = pool().await;
    let network = unique();
    seed(&pool, "stellar", &network, "aa", Some(1), None, 2).await;
    let mut holder = AsyncPgConnection::establish(url().expose_secret())
        .await
        .unwrap();
    diesel::sql_query("SELECT pg_advisory_lock($1)")
        .bind::<BigInt, _>(lock_key(&proposal_lock_name("stellar", &network)))
        .execute(&mut holder)
        .await
        .unwrap();
    let outcome = sweep_proposals(&url(), "stellar", &network, ledger_cutoff("aa", 10))
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Skipped);
    assert_eq!(proposals_left(&pool, &network).await, 2);
    drop(holder);
    let outcome = sweep_proposals(&url(), "stellar", &network, ledger_cutoff("aa", 10))
        .await
        .unwrap();
    assert_eq!(
        outcome,
        Outcome::Swept(2),
        "the lock is released with its connection"
    );
    let again = sweep_proposals(&url(), "stellar", &network, ledger_cutoff("aa", 10))
        .await
        .unwrap();
    assert_eq!(
        again,
        Outcome::Swept(0),
        "a finished sweep released its own lock"
    );
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_large_backlog_is_deleted_in_batches() {
    let pool = pool().await;
    let network = unique();
    seed(&pool, "stellar", &network, "aa", Some(1), None, 1_201).await;
    let outcome = sweep_proposals(&url(), "stellar", &network, ledger_cutoff("aa", 1))
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Swept(1_201));
    assert_eq!(proposals_left(&pool, &network).await, 0);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn expired_challenges_and_expired_or_revoked_sessions_are_deleted() {
    let pool = pool().await;
    let network = unique();
    let mut conn = pool.get().await.unwrap();
    let now = Utc::now();
    for (i, expires) in [now - Duration::seconds(1), now + Duration::seconds(300)]
        .into_iter()
        .enumerate()
    {
        let mut nonce = [0u8; 32];
        nonce[..8].copy_from_slice(
            &(UNIQUE.fetch_add(1, Ordering::Relaxed)
                + 1_000_000 * u64::from(std::process::id())
                + i as u64)
                .to_be_bytes(),
        );
        diesel::sql_query(
            "INSERT INTO challenges (nonce, family, network, signer_id, client_key, payload, issued_at, expires_at) \
             VALUES ($1, 'stellar', $2, 's', 'c', '{}'::jsonb, $3, $4)",
        )
        .bind::<Bytea, _>(nonce.to_vec())
        .bind::<Text, _>(&network)
        .bind::<Timestamptz, _>(expires - Duration::seconds(300))
        .bind::<Timestamptz, _>(expires)
        .execute(&mut conn)
        .await
        .unwrap();
    }
    for (expires, revoked) in [
        (now - Duration::seconds(1), None),
        (now + Duration::seconds(300), Some(now)),
        (now + Duration::seconds(300), None),
    ] {
        let token: [u8; 32] = rand_bytes();
        diesel::sql_query(
            "WITH s AS (INSERT INTO sessions (token_hash, family, network, issued_at, expires_at, revoked_at) \
             VALUES ($1, 'stellar', $2, $3, $4, $5) RETURNING session_id) \
             INSERT INTO session_signers (session_id, signer_id, signer_kind, joined_at) SELECT session_id, 's', 'ed25519', now() FROM s",
        )
        .bind::<Bytea, _>(token.to_vec())
        .bind::<Text, _>(&network)
        .bind::<Timestamptz, _>(expires - Duration::seconds(400))
        .bind::<Timestamptz, _>(expires)
        .bind::<Nullable<Timestamptz>, _>(revoked)
        .execute(&mut conn)
        .await
        .unwrap();
    }
    drop(conn);
    let swept = sweep_auth(&url()).await.unwrap().expect("not locked");
    assert!(swept.challenges >= 1 && swept.sessions >= 2, "{swept:?}");
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) AS n FROM challenges WHERE network = $1",
            &network
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) AS n FROM sessions WHERE network = $1",
            &network
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) AS n FROM session_signers JOIN sessions USING (session_id) WHERE network = $1",
            &network
        )
        .await,
        1
    );
}

fn rand_bytes() -> [u8; 32] {
    let seed = UNIQUE.fetch_add(1, Ordering::Relaxed);
    let mut out = [0u8; 32];
    out[..8].copy_from_slice(&seed.to_be_bytes());
    out[8..16].copy_from_slice(&u64::from(std::process::id()).to_be_bytes());
    out[16..24].copy_from_slice(
        &(Utc::now().timestamp_nanos_opt().unwrap_or_default() as u64).to_be_bytes(),
    );
    out
}
