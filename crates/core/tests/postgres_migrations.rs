use coordinator_core::secret::CredentialUrl;
use coordinator_core::storage::{build_pool, run_migrations};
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
