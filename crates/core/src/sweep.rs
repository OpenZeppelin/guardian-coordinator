use std::sync::Arc;
use std::time::Duration;

use coordinator_network_api::telemetry;
use coordinator_network_api::{ExpiredBefore, Network, SweepCutoff};
use diesel::sql_types::{BigInt, Text};
use diesel_async::{AsyncPgConnection, RunQueryDsl};
use sha2::{Digest, Sha256};

use crate::secret::CredentialUrl;

pub const BATCH: i64 = 500;
pub const MIN_INTERVAL: Duration = Duration::from_secs(60);
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(3600);
pub const MAX_INTERVAL: Duration = Duration::from_secs(86_400);
pub const AUTH_LOCK_NAME: &str = "coordinator.sweep:auth";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepConfig {
    pub interval: Duration,
    /// The wait before the first sweep; `None` is 30 to 90 seconds (see
    /// `first_sweep_delay`). Tests set zero to sweep at once.
    pub first_delay: Option<Duration>,
}

impl SweepConfig {
    pub fn new(interval: Duration) -> Result<Self, String> {
        if !(MIN_INTERVAL..=MAX_INTERVAL).contains(&interval) {
            return Err("the sweep interval must be between 60 and 86400 seconds".into());
        }
        Ok(Self {
            interval,
            first_delay: None,
        })
    }
}

impl Default for SweepConfig {
    fn default() -> Self {
        Self {
            interval: DEFAULT_INTERVAL,
            first_delay: None,
        }
    }
}

pub fn lock_key(name: &str) -> i64 {
    let digest = Sha256::digest(name.as_bytes());
    i64::from_be_bytes(digest[..8].try_into().expect("eight bytes"))
}

pub fn proposal_lock_name(family: &str, network: &str) -> String {
    format!("coordinator.sweep:{family}:{network}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Swept(u64),
    Skipped,
}

#[derive(diesel::QueryableByName)]
struct Acquired {
    #[diesel(sql_type = diesel::sql_types::Bool)]
    acquired: bool,
}

/// A sweep statement that runs longer than this is cancelled; the sweep
/// reports a failure and tries again on its next run, instead of holding its
/// connection and lock indefinitely.
const SWEEP_STATEMENT_TIMEOUT: Duration = Duration::from_secs(300);

/// How long the sweep waits for a new storage connection.
const SWEEP_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

async fn connect(url: &CredentialUrl) -> Result<AsyncPgConnection, String> {
    // `storage::connect` names only the scheme and host, never credentials.
    let mut conn = tokio::time::timeout(SWEEP_CONNECT_TIMEOUT, crate::storage::connect(url))
        .await
        .map_err(|_| "the sweep timed out connecting to storage".to_string())?
        .map_err(|error| format!("the sweep could not connect to storage: {error}"))?;
    diesel::sql_query(format!(
        "SET statement_timeout = {}",
        SWEEP_STATEMENT_TIMEOUT.as_millis()
    ))
    .execute(&mut conn)
    .await
    .map_err(|_| "the sweep could not set its statement timeout".to_string())?;
    Ok(conn)
}

async fn try_lock(conn: &mut AsyncPgConnection, key: i64) -> Result<bool, String> {
    let row: Acquired = diesel::sql_query("SELECT pg_try_advisory_lock($1) AS acquired")
        .bind::<BigInt, _>(key)
        .get_result(conn)
        .await
        .map_err(|e| format!("sweep lock: {e}"))?;
    Ok(row.acquired)
}

async fn delete_batches(
    conn: &mut AsyncPgConnection,
    sql: &str,
    binds: impl Fn(
        &str,
    ) -> diesel::query_builder::BoxedSqlQuery<
        '_,
        diesel::pg::Pg,
        diesel::query_builder::SqlQuery,
    >,
) -> Result<u64, String> {
    let mut total = 0;
    loop {
        let deleted = binds(sql)
            .execute(conn)
            .await
            .map_err(|e| format!("sweep delete: {e}"))?;
        total += deleted as u64;
        if (deleted as i64) < BATCH {
            return Ok(total);
        }
    }
}

pub async fn sweep_proposals(
    url: &CredentialUrl,
    family: &str,
    network: &str,
    cutoff: Result<SweepCutoff, ()>,
) -> Result<Outcome, String> {
    let Ok(cutoff) = cutoff else {
        return Ok(Outcome::Skipped);
    };
    let mut conn = connect(url).await?;
    let key = lock_key(&proposal_lock_name(family, network));
    if !try_lock(&mut conn, key).await? {
        return Ok(Outcome::Skipped);
    }
    let (column, bound) = match cutoff.expired {
        ExpiredBefore::LedgerAtOrBelow(ledger) => ("expires_at_ledger", ledger),
        ExpiredBefore::UnixMsAtOrBelow(ms) => ("expires_at_ms", ms),
    };
    let sql = format!(
        "DELETE FROM proposals WHERE instance_id IN (SELECT instance_id FROM proposals \
         WHERE family = $1 AND network = $2 AND network_identity = $3 AND {column} <= $4 \
         ORDER BY instance_id LIMIT $5)"
    );
    let result = delete_batches(&mut conn, &sql, |sql| {
        diesel::sql_query(sql.to_owned())
            .into_boxed()
            .bind::<Text, _>(family.to_owned())
            .bind::<Text, _>(network.to_owned())
            .bind::<Text, _>(cutoff.network_identity.clone())
            .bind::<BigInt, _>(bound)
            .bind::<BigInt, _>(BATCH)
    })
    .await;
    drop(conn);
    result.map(Outcome::Swept)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthSwept {
    pub challenges: u64,
    pub sessions: u64,
}

pub async fn sweep_auth(url: &CredentialUrl) -> Result<Option<AuthSwept>, String> {
    let mut conn = connect(url).await?;
    if !try_lock(&mut conn, lock_key(AUTH_LOCK_NAME)).await? {
        return Ok(None);
    }
    let challenges = delete_batches(
        &mut conn,
        "DELETE FROM challenges WHERE nonce IN (SELECT nonce FROM challenges \
         WHERE expires_at <= now() LIMIT $1)",
        |sql| {
            diesel::sql_query(sql.to_owned())
                .into_boxed()
                .bind::<BigInt, _>(BATCH)
        },
    )
    .await?;
    let sessions = delete_batches(
        &mut conn,
        "DELETE FROM sessions WHERE session_id IN (SELECT session_id FROM sessions \
         WHERE expires_at <= now() OR revoked_at IS NOT NULL LIMIT $1)",
        |sql| {
            diesel::sql_query(sql.to_owned())
                .into_boxed()
                .bind::<BigInt, _>(BATCH)
        },
    )
    .await?;
    let operator_challenges = delete_batches(
        &mut conn,
        "DELETE FROM operator_challenges WHERE nonce IN (SELECT nonce FROM operator_challenges \
         WHERE expires_at <= now() LIMIT $1)",
        |sql| {
            diesel::sql_query(sql.to_owned())
                .into_boxed()
                .bind::<BigInt, _>(BATCH)
        },
    )
    .await?;
    let operator_sessions = delete_batches(
        &mut conn,
        "DELETE FROM operator_sessions WHERE session_id IN (SELECT session_id FROM operator_sessions \
         WHERE expires_at <= now() OR revoked_at IS NOT NULL LIMIT $1)",
        |sql| {
            diesel::sql_query(sql.to_owned())
                .into_boxed()
                .bind::<BigInt, _>(BATCH)
        },
    )
    .await?;
    Ok(Some(AuthSwept {
        challenges: challenges + operator_challenges,
        sessions: sessions + operator_sessions,
    }))
}

pub async fn sweep_family<N: Network>(url: &CredentialUrl, network: &N) {
    for name in network.networks() {
        let cutoff = network.expiry_cutoff(&name).await.map_err(|_| ());
        if cutoff.is_err() {
            // The network's clock could not be read, so nothing can be
            // judged expired; counted as a failure, because expired
            // proposals pile up while it lasts.
            sweep_run(N::FAMILY, &name, "failed");
            tracing::warn!(family = N::FAMILY, network = %name, "proposal sweep failed: the expiry cutoff could not be read");
            continue;
        }
        match sweep_proposals(url, N::FAMILY, &name, cutoff).await {
            Ok(Outcome::Swept(deleted)) => {
                sweep_run(N::FAMILY, &name, "swept");
                metrics::counter!(telemetry::SWEEP_DELETED, "kind" => "proposals")
                    .increment(deleted);
                telemetry::proposals_deleted(N::FAMILY, telemetry::DeletionReason::Swept, deleted);
                tracing::info!(family = N::FAMILY, network = %name, deleted, "proposal sweep finished");
            }
            Ok(Outcome::Skipped) => {
                sweep_run(N::FAMILY, &name, "skipped");
                tracing::info!(family = N::FAMILY, network = %name, "proposal sweep skipped");
            }
            Err(error) => {
                sweep_run(N::FAMILY, &name, "failed");
                tracing::warn!(family = N::FAMILY, network = %name, %error, "proposal sweep failed")
            }
        }
    }
}

fn sweep_run(family: &'static str, network: &str, outcome: &'static str) {
    metrics::counter!(telemetry::SWEEP_RUNS, "family" => family, "network" => network.to_owned(), "outcome" => outcome).increment(1);
}

/// The first sweep runs 30 to 90 seconds after start (never later than one
/// interval), not at once: tasks that start together in a deploy then do not
/// all connect and read the chain at the same moment, and a deploy more
/// frequent than the interval still lets sweeps run.
fn first_sweep_delay(interval: Duration) -> Duration {
    let jitter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos() % 60_000)
        .unwrap_or(0);
    (Duration::from_secs(30) + Duration::from_millis(u64::from(jitter))).min(interval)
}

fn ticker(config: SweepConfig) -> tokio::time::Interval {
    let delay = config
        .first_delay
        .unwrap_or_else(|| first_sweep_delay(config.interval));
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + delay, config.interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker
}

pub fn spawn_proposal_sweeper<N: Network>(
    url: CredentialUrl,
    config: SweepConfig,
    network: Arc<N>,
) {
    tokio::spawn(async move {
        let mut ticker = ticker(config);
        loop {
            ticker.tick().await;
            sweep_family(&url, network.as_ref()).await;
        }
    });
}

pub fn spawn_auth_sweeper(url: CredentialUrl, config: SweepConfig) {
    tokio::spawn(async move {
        let mut ticker = ticker(config);
        loop {
            ticker.tick().await;
            match sweep_auth(&url).await {
                Ok(Some(swept)) => {
                    metrics::counter!(telemetry::SWEEP_DELETED, "kind" => "challenges")
                        .increment(swept.challenges);
                    metrics::counter!(telemetry::SWEEP_DELETED, "kind" => "sessions")
                        .increment(swept.sessions);
                    sweep_run("core", "auth", "swept");
                    tracing::info!(
                        challenges = swept.challenges,
                        sessions = swept.sessions,
                        "session sweep finished"
                    )
                }
                Ok(None) => {
                    sweep_run("core", "auth", "skipped");
                    tracing::info!("session sweep skipped")
                }
                Err(error) => {
                    sweep_run("core", "auth", "failed");
                    tracing::warn!(%error, "session sweep failed")
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_keys_are_stable_and_distinct_from_the_other_locks() {
        let keys = [
            lock_key(&proposal_lock_name("stellar", "stellar-testnet")),
            lock_key(&proposal_lock_name("evm", "31337")),
            lock_key(AUTH_LOCK_NAME),
            lock_key(crate::operator::store::CHALLENGE_LOCK_NAME),
            lock_key(crate::storage::encryption::ENCRYPTION_GUARD_LOCK_NAME),
        ];
        assert_eq!(
            keys[0],
            lock_key("coordinator.sweep:stellar:stellar-testnet")
        );
        let others = [
            crate::storage::MIGRATION_ADVISORY_LOCK_KEY,
            crate::auth::store::CHALLENGE_ISSUE_LOCK_KEY,
        ];
        let all: std::collections::BTreeSet<i64> =
            keys.iter().chain(others.iter()).copied().collect();
        assert_eq!(
            all.len(),
            keys.len() + others.len(),
            "every advisory lock key is distinct"
        );
    }

    #[test]
    fn the_first_sweep_waits_but_not_past_one_interval() {
        let delay = first_sweep_delay(Duration::from_secs(3600));
        assert!(delay >= Duration::from_secs(30) && delay < Duration::from_secs(90));
        assert_eq!(
            first_sweep_delay(Duration::from_secs(20)),
            Duration::from_secs(20)
        );
    }

    #[test]
    fn the_interval_has_a_lower_bound() {
        assert!(SweepConfig::new(Duration::from_secs(59)).is_err());
        assert!(SweepConfig::new(Duration::from_secs(60)).is_ok());
        assert!(SweepConfig::new(Duration::from_secs(86_400)).is_ok());
        assert!(SweepConfig::new(Duration::from_secs(86_401)).is_err());
    }
}
