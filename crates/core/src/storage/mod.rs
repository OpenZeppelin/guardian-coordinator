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

/// Operations that wait on one deployment-wide advisory lock run at most this
/// many at a time per process. The lock serializes them anyway, so a larger
/// number adds no throughput, only waiters that each hold a pooled connection
/// and starve every other store of the pool.
pub const LOCKED_OPERATIONS: usize = 2;

/// The turns of the two issuance gates on one pool: the family challenge
/// gate and the operator challenge gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IssuingTurns {
    pub challenges: usize,
    /// `0`: the operator store queues at the challenge gate.
    pub operator: usize,
}

/// How the two issuance gates of a pool of `max_size` split one budget of
/// turns. A turn can hold a pooled connection while it waits on its advisory
/// lock, so from a pool of 2 up the two gates together hold at most
/// `max_size - 1` connections, and at most `LOCKED_OPERATIONS` each, leaving
/// at least one connection for everything else. Where the budget has two
/// turns or more (a pool of 3 up), the operator gate has its own, so an
/// operator sign-in never queues behind family challenge requests waiting at
/// their gate. A pool of 2 has one turn to give, and both stores share it in
/// arrival order. A pool of 1 cannot keep a connection free: each gate keeps
/// one turn, so an operator sign-in queues for the connection behind at most
/// one family issuer, not behind every queued one.
pub fn locked_operations(max_size: usize) -> IssuingTurns {
    if max_size <= 1 {
        return IssuingTurns {
            challenges: 1,
            operator: 1,
        };
    }
    let budget = (2 * LOCKED_OPERATIONS).min(max_size - 1);
    let operator = LOCKED_OPERATIONS.min(budget / 2);
    IssuingTurns {
        challenges: budget - operator,
        operator,
    }
}

/// The issuance gates of one pool. Every store issuing on the pool takes its
/// gate from the same `IssuingGates`, so they share one budget.
#[derive(Clone)]
pub struct IssuingGates {
    pub challenges: std::sync::Arc<tokio::sync::Semaphore>,
    pub operator: std::sync::Arc<tokio::sync::Semaphore>,
}

impl IssuingGates {
    pub fn new(pool: &PgPool) -> Self {
        let turns = locked_operations(pool.status().max_size);
        let challenges = std::sync::Arc::new(tokio::sync::Semaphore::new(turns.challenges));
        let operator = match turns.operator {
            0 => challenges.clone(),
            turns => std::sync::Arc::new(tokio::sync::Semaphore::new(turns)),
        };
        Self {
            challenges,
            operator,
        }
    }
}

/// Whether the deadline of the request this task serves has passed. An
/// issuance checks it again once it holds its advisory lock: the wait for the
/// lock can outlast the deadline, and the caller then has its `504` already.
pub fn request_deadline_passed() -> bool {
    coordinator_network_api::pool::request_deadline().is_some_and(|at| Instant::now() >= at)
}

/// The error of an issuance whose request's deadline passed while it waited
/// for its advisory lock; its transaction inserts nothing.
pub const DEADLINE_PASSED_AT_LOCK: &str =
    "the request's deadline passed while waiting for the lock";

/// Runs `work` unless `deadline` passes first; `None` when it did, or had
/// already passed, in which case `work` is never polled.
async fn by<F: std::future::Future>(deadline: Option<Instant>, work: F) -> Option<F::Output> {
    match deadline {
        None => Some(work.await),
        Some(at) if Instant::now() >= at => None,
        Some(at) => tokio::time::timeout_at(at.into(), work).await.ok(),
    }
}

/// A turn at `gate`, then a pooled connection, for an operation that waits on
/// a global lock: queued requests hold no connection. The turn and the
/// connection share one bound, the pool's wait timeout from now, so the
/// operation starts no later than it would have without the gate. It is also
/// bounded by the request's deadline (`pool::within_request`): a handler runs
/// on after its request got `504`, and a challenge issued then would only
/// fill the open-challenge caps for its lifetime, so none is started.
pub async fn acquire_locked<'a>(
    pool: &PgPool,
    gate: &'a tokio::sync::Semaphore,
    store: &'static str,
    operation: &'static str,
) -> Result<Locked<'a>, String> {
    acquire_locked_if(pool, gate, store, operation, || {
        Ok::<(), std::convert::Infallible>(())
    })
    .await?
    .map_err(|never| match never {})
}

/// A turn at an issuance gate, the pooled connection and the operation's timer.
pub type Locked<'a> = (
    tokio::sync::SemaphorePermit<'a>,
    diesel_async::pooled_connection::deadpool::Object<AsyncPgConnection>,
    OperationTimer,
);

/// `acquire_locked`, asking `admit` once the turn is held and before a
/// connection is taken. A request that waited for its turn can have been
/// refused meanwhile for a reason known outside the database; `Ok(Err(_))`
/// then answers it with `admit`'s refusal, without a connection, and hands
/// the turn on.
pub async fn acquire_locked_if<'a, E>(
    pool: &PgPool,
    gate: &'a tokio::sync::Semaphore,
    store: &'static str,
    operation: &'static str,
    admit: impl FnOnce() -> Result<(), E>,
) -> Result<Result<Locked<'a>, E>, String> {
    let request = coordinator_network_api::pool::request_deadline();
    let deadline = match (
        pool.timeouts().wait.map(|wait| Instant::now() + wait),
        request,
    ) {
        (Some(waited), Some(request)) => Some(waited.min(request)),
        (waited, request) => waited.or(request),
    };
    let turn = by(deadline, gate.acquire())
        .await
        .ok_or("timed out waiting for a turn at a locked operation")?
        .map_err(|_| "the locked operation's gate is closed")?;
    if let Err(refused) = admit() {
        return Ok(Err(refused));
    }
    let (conn, timer) = by(deadline, acquire(pool, store, operation))
        .await
        .ok_or("timed out waiting for a connection for a locked operation")?
        .map_err(|e| e.to_string())?;
    if request.is_some_and(|at| Instant::now() >= at) {
        return Err("the request's deadline passed before the locked operation started".into());
    }
    Ok(Ok((turn, conn, timer)))
}

/// Whole seconds from `now` until `at`, rounded up and at least 1: a retry
/// time that never sends a client back before `at`.
pub fn secs_until(now: chrono::DateTime<chrono::Utc>, at: chrono::DateTime<chrono::Utc>) -> u32 {
    let millis = (at - now).num_milliseconds().max(1);
    u32::try_from((millis + 999) / 1000).unwrap_or(u32::MAX)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_issuance_gates_together_leave_a_connection_free() {
        // (pool, challenge turns, operator turns); 0 operator turns share the
        // challenge gate.
        for (max_size, challenges, operator) in [
            (1, 1, 1),
            (2, 1, 0),
            (3, 1, 1),
            (4, 2, 1),
            (5, 2, 2),
            (6, 2, 2),
            (16, 2, 2),
            (256, 2, 2),
        ] {
            let turns = locked_operations(max_size);
            assert_eq!(
                turns,
                IssuingTurns {
                    challenges,
                    operator
                },
                "pool of {max_size}"
            );
            assert!(turns.challenges >= 1, "pool of {max_size}");
            if max_size > 1 {
                assert!(
                    turns.challenges + turns.operator < max_size,
                    "pool of {max_size}: one connection stays free"
                );
            }
            if max_size >= 3 {
                assert!(
                    turns.operator >= 1,
                    "pool of {max_size}: operators queue apart"
                );
            }
        }
    }

    #[test]
    fn a_pool_of_two_shares_one_turn_between_both_stores() {
        let url = CredentialUrl::new("postgres://test@127.0.0.1:1/test".into());
        let gates = IssuingGates::new(&build_pool(&url, 2).unwrap());
        assert!(std::sync::Arc::ptr_eq(&gates.challenges, &gates.operator));
        assert_eq!(gates.challenges.available_permits(), 1);
        let gates = IssuingGates::new(&build_pool(&url, 4).unwrap());
        assert!(!std::sync::Arc::ptr_eq(&gates.challenges, &gates.operator));
        assert_eq!(gates.challenges.available_permits(), 2);
        assert_eq!(gates.operator.available_permits(), 1);
    }

    #[tokio::test]
    async fn a_locked_operation_never_starts_after_the_request_deadline() {
        // Nothing listens there; no connection may even be attempted.
        let url = CredentialUrl::new("postgres://test@127.0.0.1:1/test".into());
        let pool = build_pool_with(&url, 4, Some(Duration::from_secs(30))).unwrap();
        let gate = IssuingGates::new(&pool).challenges;
        assert_eq!(gate.available_permits(), 2);
        let held = gate.acquire_many(2).await.unwrap();

        let started = Instant::now();
        let queued = coordinator_network_api::pool::within_request(
            started + Duration::from_millis(100),
            acquire_locked(&pool, &gate, "test", "queued"),
        )
        .await;
        assert_eq!(
            queued.err().as_deref(),
            Some("timed out waiting for a turn at a locked operation")
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the request's deadline, not the pool's wait, ended the wait"
        );

        drop(held);
        let late = coordinator_network_api::pool::within_request(
            Instant::now(),
            acquire_locked(&pool, &gate, "test", "late"),
        )
        .await;
        assert!(late.is_err());
        assert_eq!(pool.status().size, 0, "no connection was taken");
        assert_eq!(gate.available_permits(), 2, "no turn is kept");
    }
}
