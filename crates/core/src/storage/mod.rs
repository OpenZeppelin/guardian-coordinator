pub mod encryption;
pub mod schema;
pub mod tls;

use std::time::{Duration, Instant};

use diesel::pg::PgConnection;
use diesel::prelude::*;
use diesel_async::AsyncPgConnection;
use diesel_async::RunQueryDsl as AsyncRunQueryDsl;
use diesel_async::pooled_connection::deadpool::Pool;
use diesel_async::pooled_connection::{AsyncDieselConnectionManager, ManagerConfig};
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};
use futures_util::FutureExt;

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
    let plan = tls::parse_tls_plan(database_url.expose_secret())?;
    tls::check_libpq_environment(database_url.expose_secret(), |name| {
        std::env::var(name).ok()
    })?;
    tls::client_config(&plan)?;
    if matches!(plan, tls::TlsPlan::Disable) {
        tracing::warn!(
            "the database connection is not encrypted; set sslmode=verify-full in GUARDIAN_DATABASE_URL"
        );
    }
    let libpq = CredentialUrl::new(tls::libpq_url(database_url.expose_secret(), &plan)?);
    let target = database_url.scheme_and_host();
    tokio::task::spawn_blocking(move || {
        let mut conn = PgConnection::establish(libpq.expose_secret())
            .map_err(|e| format!("failed to connect to {target} for migrations: {e}"))?;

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
    build_pool_with(database_url, max_size, None)
}

pub fn build_pool_with(
    database_url: &CredentialUrl,
    max_size: usize,
    timeout: Option<Duration>,
) -> Result<PgPool, String> {
    let connector = tls::Connector::new(database_url.expose_secret())?;
    let url = connector.url().to_owned();
    let mut config = ManagerConfig::default();
    config.custom_setup = Box::new(move |_| {
        let connector = connector.clone();
        async move {
            let mut conn = connector.connect().await?;
            if let Some(timeout) = timeout {
                AsyncRunQueryDsl::execute(
                    diesel::sql_query(format!("SET statement_timeout = {}", timeout.as_millis())),
                    &mut conn,
                )
                .await
                .map_err(diesel::ConnectionError::CouldntSetupConfiguration)?;
            }
            Ok(conn)
        }
        .boxed()
    });
    let manager = AsyncDieselConnectionManager::<AsyncPgConnection>::new_with_config(url, config);
    let mut builder = Pool::builder(manager).max_size(max_size);
    if timeout.is_some() {
        builder = builder
            .runtime(deadpool::Runtime::Tokio1)
            .wait_timeout(timeout)
            .create_timeout(timeout)
            .recycle_timeout(timeout);
    }
    builder
        .build()
        .map_err(|e| format!("failed to build the Postgres pool: {e}"))
}

pub async fn connect(database_url: &CredentialUrl) -> Result<AsyncPgConnection, String> {
    tls::Connector::new(database_url.expose_secret())?
        .connect()
        .await
        .map_err(|e| {
            format!(
                "failed to connect to {}: {e}",
                database_url.scheme_and_host()
            )
        })
}

/// Records a store operation's duration, from the moment it holds a
/// connection, when dropped, so every return path (including `?`) is counted.
/// The wait for the connection is recorded separately.
pub struct OperationTimer {
    store: &'static str,
    operation: &'static str,
    started: std::time::Instant,
}

impl Drop for OperationTimer {
    fn drop(&mut self) {
        metrics::histogram!(
            coordinator_network_api::telemetry::STORAGE_OPERATION,
            "store" => self.store,
            "operation" => self.operation
        )
        .record(self.started.elapsed().as_secs_f64());
    }
}

/// A pooled connection for one store operation. Records the wait for it
/// (`outcome` ok or failed) and, once it is held, times the operation; a
/// failed wait records no operation.
pub async fn acquire(
    pool: &PgPool,
    store: &'static str,
    operation: &'static str,
) -> Result<
    (
        diesel_async::pooled_connection::deadpool::Object<AsyncPgConnection>,
        OperationTimer,
    ),
    diesel_async::pooled_connection::deadpool::PoolError,
> {
    let waiting = std::time::Instant::now();
    let conn = pool.get().await;
    metrics::histogram!(
        coordinator_network_api::telemetry::DB_POOL_ACQUIRE,
        "store" => store,
        "outcome" => if conn.is_ok() { "ok" } else { "failed" }
    )
    .record(waiting.elapsed().as_secs_f64());
    let conn = conn?;
    Ok((
        conn,
        OperationTimer {
            store,
            operation,
            started: std::time::Instant::now(),
        },
    ))
}

/// Counts a storage error of `store`.
pub fn count_storage_error(store: &'static str) {
    metrics::counter!(coordinator_network_api::telemetry::STORAGE_ERRORS, "store" => store)
        .increment(1);
}

/// Counts a storage error of `store` and turns it into the API error.
pub fn storage_error(store: &'static str, error: impl std::fmt::Display) -> crate::CommonError {
    count_storage_error(store);
    crate::CommonError::StorageError {
        detail: error.to_string(),
    }
}
