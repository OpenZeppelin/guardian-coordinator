pub mod schema;

use std::time::{Duration, Instant};

use diesel::pg::PgConnection;
use diesel::prelude::*;
use diesel_async::AsyncPgConnection;
use diesel_async::pooled_connection::AsyncDieselConnectionManager;
use diesel_async::pooled_connection::deadpool::Pool;
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};

use crate::secret::CredentialUrl;

pub const MIGRATIONS: EmbeddedMigrations = embed_migrations!("migrations");

pub(crate) const MIGRATION_ADVISORY_LOCK_KEY: i64 = 0x4743_4f4f_5244_4e54;
const MIGRATION_LOCK_TIMEOUT: Duration = Duration::from_secs(60);
const MIGRATION_LOCK_POLL: Duration = Duration::from_millis(500);

pub type PgPool = Pool<AsyncPgConnection>;

#[derive(diesel::QueryableByName)]
struct AdvisoryLockAcquired {
    #[diesel(sql_type = diesel::sql_types::Bool)]
    acquired: bool,
}

pub async fn run_migrations(database_url: &CredentialUrl) -> Result<(), String> {
    let url = database_url.clone();
    tokio::task::spawn_blocking(move || {
        let mut conn = PgConnection::establish(url.expose_secret()).map_err(|e| {
            format!(
                "failed to connect to {} for migrations: {e}",
                url.scheme_and_host()
            )
        })?;

        let deadline = Instant::now() + MIGRATION_LOCK_TIMEOUT;
        loop {
            let attempt = diesel::RunQueryDsl::get_result::<AdvisoryLockAcquired>(
                diesel::sql_query(format!(
                    "SELECT pg_try_advisory_lock({MIGRATION_ADVISORY_LOCK_KEY}) AS acquired"
                )),
                &mut conn,
            )
            .map_err(|e| format!("failed to attempt the migration advisory lock: {e}"))?;
            if attempt.acquired {
                break;
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "timed out after {}s waiting for the migration advisory lock",
                    MIGRATION_LOCK_TIMEOUT.as_secs()
                ));
            }
            std::thread::sleep(MIGRATION_LOCK_POLL);
        }

        let result = conn
            .run_pending_migrations(MIGRATIONS)
            .map(|_| ())
            .map_err(|e| format!("failed to run migrations: {e}"));

        let _ = diesel::RunQueryDsl::execute(
            diesel::sql_query(format!(
                "SELECT pg_advisory_unlock({MIGRATION_ADVISORY_LOCK_KEY})"
            )),
            &mut conn,
        );

        result
    })
    .await
    .map_err(|e| format!("migration task failed: {e}"))?
}

pub fn build_pool(database_url: &CredentialUrl, max_size: usize) -> Result<PgPool, String> {
    let manager =
        AsyncDieselConnectionManager::<AsyncPgConnection>::new(database_url.expose_secret());
    Pool::builder(manager)
        .max_size(max_size)
        .build()
        .map_err(|e| format!("failed to build the Postgres pool: {e}"))
}
