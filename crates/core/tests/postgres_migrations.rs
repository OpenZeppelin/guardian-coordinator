use coordinator_core::secret::CredentialUrl;
use std::time::Duration;

use coordinator_core::storage::{build_pool, build_pool_with, run_migrations};
use diesel::sql_types::BigInt;
use diesel_async::RunQueryDsl;

#[derive(diesel::QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    count: i64,
}

fn database_url() -> CredentialUrl {
    CredentialUrl::new(
        std::env::var("COORDINATOR_TEST_DATABASE_URL")
            .expect("COORDINATOR_TEST_DATABASE_URL must be set; run scripts/test-postgres.sh"),
    )
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn migrations_apply_twice_and_create_every_table() {
    let url = database_url();
    run_migrations(&url).await.unwrap();
    run_migrations(&url).await.unwrap();

    let pool = build_pool(&url, 2).unwrap();
    let mut conn = pool.get().await.unwrap();
    let tables: Count = diesel::sql_query(
        "SELECT count(*) AS count FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_name IN \
         ('accounts','proposals','proposal_signatures','sessions','session_signers','challenges')",
    )
    .get_result(&mut conn)
    .await
    .unwrap();
    assert_eq!(tables.count, 6);
}

#[tokio::test]
#[ignore = "needs Postgres: scripts/test-postgres.sh"]
async fn a_request_waiting_for_a_busy_pool_gives_up_after_the_timeout() {
    let pool = build_pool_with(&database_url(), 1, Some(Duration::from_millis(300))).unwrap();
    let held = pool.get().await.unwrap();
    let waited = tokio::time::timeout(Duration::from_secs(5), pool.get())
        .await
        .expect("the wait for a connection is bounded");
    assert!(waited.is_err());
    drop(held);
    assert!(pool.get().await.is_ok());
}
