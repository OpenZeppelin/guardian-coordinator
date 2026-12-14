use std::sync::Arc;

use chrono::{DateTime, Utc};
use coordinator_network_api::CommonError;
use diesel::prelude::*;
use diesel_async::scoped_futures::ScopedFutureExt;
use diesel_async::{AsyncConnection, AsyncPgConnection, RunQueryDsl};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use utoipa::ToSchema;

use crate::cursor::Position;
use crate::storage::PgPool;
use crate::storage::schema::{
    accounts, operator_actions, operator_challenges, operator_sessions, proposals,
};
use crate::sweep::lock_key;

pub const CHALLENGES_PER_KEY: i64 = 8;
pub const CHALLENGES_PER_CLIENT: i64 = 64;
pub const CHALLENGES_TOTAL: i64 = 10_000;
pub const CHALLENGE_LOCK_NAME: &str = "coordinator.operator.challenge";

struct TxError(CommonError);

impl From<diesel::result::Error> for TxError {
    fn from(error: diesel::result::Error) -> Self {
        TxError(storage(error))
    }
}

fn storage(error: impl std::fmt::Display) -> CommonError {
    crate::storage::storage_error("operator", error)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorSession {
    pub session_id: i64,
    pub public_key: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Login,
    Logout,
    Pause,
    Unpause,
    RevokedRemovedKey,
    PermissionDenied,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Login => "login",
            Action::Logout => "logout",
            Action::Pause => "pause",
            Action::Unpause => "unpause",
            Action::RevokedRemovedKey => "revoked_removed_key",
            Action::PermissionDenied => "permission_denied",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct OperatorAccount {
    pub account_id: String,
    pub family: String,
    pub network: String,
    pub address: String,
    pub registered_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub paused_at: Option<String>,
    pub paused_reason: Option<String>,
    pub paused_by: Option<String>,
}

type AccountRow = (
    String,
    String,
    String,
    String,
    String,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<String>,
);

fn account_view(row: AccountRow) -> OperatorAccount {
    let (
        account_id,
        family,
        network,
        address,
        registered_by,
        created_at,
        updated_at,
        paused_at,
        paused_reason,
        paused_by,
    ) = row;
    OperatorAccount {
        account_id,
        family,
        network,
        address,
        registered_by,
        created_at: created_at.to_rfc3339(),
        updated_at: updated_at.to_rfc3339(),
        paused_at: paused_at.map(|t| t.to_rfc3339()),
        paused_reason,
        paused_by,
    }
}

macro_rules! account_columns {
    () => {
        (
            accounts::account_id,
            accounts::family,
            accounts::network,
            accounts::address,
            accounts::registered_by,
            accounts::created_at,
            accounts::updated_at,
            accounts::paused_at,
            accounts::paused_reason,
            accounts::paused_by,
        )
    };
}

#[derive(Debug, Clone, Default)]
pub struct AccountFilter {
    pub family: Option<String>,
    pub network: Option<String>,
    pub paused: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseChange {
    Pause,
    Unpause,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseOutcome {
    pub account: OperatorAccount,
    pub changed: bool,
}

#[derive(Clone)]
pub struct OperatorStore {
    pool: PgPool,
    /// Issuers queue here, not on the lock: `storage::acquire_locked`.
    issuing: Arc<Semaphore>,
}

async fn audit(
    conn: &mut AsyncPgConnection,
    public_key: &str,
    action: Action,
    account_id: Option<&str>,
    reason: Option<&str>,
    changed: bool,
    detail: Value,
) -> Result<(), diesel::result::Error> {
    diesel::insert_into(operator_actions::table)
        .values((
            operator_actions::at.eq(Utc::now()),
            operator_actions::public_key.eq(public_key),
            operator_actions::action.eq(action.as_str()),
            operator_actions::account_id.eq(account_id),
            operator_actions::reason.eq(reason),
            operator_actions::changed.eq(changed),
            operator_actions::detail.eq(detail),
        ))
        .execute(conn)
        .await?;
    Ok(())
}

/// Counts an audited action; called once its transaction has committed, so
/// a rolled-back audit row is never counted.
fn count_action(action: Action) {
    coordinator_network_api::telemetry::operator_action(action.as_str());
}

impl OperatorStore {
    /// A store alone on its pool. Stores sharing a pool take their gates
    /// from one `IssuingGates` (`with_gates`).
    pub fn new(pool: PgPool) -> Self {
        let gates = crate::storage::IssuingGates::new(&pool);
        Self::with_gates(pool, &gates)
    }

    pub fn with_gates(pool: PgPool, gates: &crate::storage::IssuingGates) -> Self {
        Self {
            issuing: gates.operator.clone(),
            pool,
        }
    }

    async fn conn(
        &self,
        operation: &'static str,
    ) -> Result<
        (
            diesel_async::pooled_connection::deadpool::Object<AsyncPgConnection>,
            crate::storage::OperationTimer,
        ),
        CommonError,
    > {
        crate::storage::acquire(&self.pool, "operator", operation)
            .await
            .map_err(storage)
    }

    pub async fn issue_challenge(
        &self,
        public_key: &str,
        client_key: &str,
        nonce: [u8; 32],
        issued_at: DateTime<Utc>,
        expires_at: DateTime<Utc>,
    ) -> Result<(), CommonError> {
        let (_turn, mut conn, _timer) = crate::storage::acquire_locked(
            &self.pool,
            &self.issuing,
            "operator",
            "issue_challenge",
        )
        .await
        .map_err(storage)?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                diesel::sql_query("SELECT pg_advisory_xact_lock($1)")
                    .bind::<diesel::sql_types::BigInt, _>(lock_key(CHALLENGE_LOCK_NAME))
                    .execute(conn)
                    .await?;
                if crate::storage::request_deadline_passed() {
                    return Err(TxError(storage(crate::storage::DEADLINE_PASSED_AT_LOCK)));
                }
                // Read after the lock, as in `AuthStore::issue_challenge`;
                // the new challenge keeps the times it was signed with.
                let now = Utc::now();
                let open = || {
                    operator_challenges::table
                        .filter(operator_challenges::consumed_at.is_null())
                        .filter(operator_challenges::expires_at.gt(now))
                };
                let (for_client, earliest): (i64, Option<DateTime<Utc>>) = open()
                    .filter(operator_challenges::client_key.eq(client_key))
                    .select((
                        diesel::dsl::count_star(),
                        diesel::dsl::min(operator_challenges::expires_at),
                    ))
                    .get_result(conn)
                    .await?;
                if for_client >= CHALLENGES_PER_CLIENT {
                    return Err(TxError(CommonError::RateLimitExceeded {
                        retry_after_secs: earliest
                            .map_or(1, |at| crate::storage::secs_until(now, at)),
                    }));
                }
                let total: i64 = open().count().get_result(conn).await?;
                if total >= CHALLENGES_TOTAL {
                    return Err(TxError(CommonError::RateLimitExceeded {
                        retry_after_secs: 1,
                    }));
                }
                let for_key: Vec<Vec<u8>> = open()
                    .filter(operator_challenges::public_key.eq(public_key))
                    .filter(operator_challenges::client_key.eq(client_key))
                    .select(operator_challenges::nonce)
                    .order(operator_challenges::issued_at.asc())
                    .load(conn)
                    .await?;
                let excess = (for_key.len() as i64 + 1 - CHALLENGES_PER_KEY).max(0) as usize;
                if excess > 0 {
                    diesel::delete(
                        operator_challenges::table
                            .filter(operator_challenges::nonce.eq_any(&for_key[..excess])),
                    )
                    .execute(conn)
                    .await?;
                }
                diesel::insert_into(operator_challenges::table)
                    .values((
                        operator_challenges::nonce.eq(nonce.to_vec()),
                        operator_challenges::public_key.eq(public_key),
                        operator_challenges::client_key.eq(client_key),
                        operator_challenges::issued_at.eq(issued_at),
                        operator_challenges::expires_at.eq(expires_at),
                    ))
                    .execute(conn)
                    .await?;
                Ok(())
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
    }

    pub async fn open_challenge(
        &self,
        nonce: &[u8; 32],
        now: DateTime<Utc>,
    ) -> Result<Option<(String, DateTime<Utc>, DateTime<Utc>)>, CommonError> {
        let (mut conn, _timer) = self.conn("open_challenge").await?;
        operator_challenges::table
            .filter(operator_challenges::nonce.eq(nonce.to_vec()))
            .filter(operator_challenges::consumed_at.is_null())
            .filter(operator_challenges::expires_at.gt(now))
            .select((
                operator_challenges::public_key,
                operator_challenges::issued_at,
                operator_challenges::expires_at,
            ))
            .first(&mut conn)
            .await
            .optional()
            .map_err(storage)
    }

    pub async fn login(
        &self,
        nonce: &[u8; 32],
        public_key: &str,
        token_hash: [u8; 32],
        ttl: chrono::Duration,
    ) -> Result<Option<OperatorSession>, CommonError> {
        let (mut conn, _timer) = self.conn("login").await?;
        let now = Utc::now();
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let consumed = diesel::update(
                    operator_challenges::table
                        .filter(operator_challenges::nonce.eq(nonce.to_vec()))
                        .filter(operator_challenges::public_key.eq(public_key))
                        .filter(operator_challenges::consumed_at.is_null())
                        .filter(operator_challenges::expires_at.gt(now)),
                )
                .set(operator_challenges::consumed_at.eq(now))
                .execute(conn)
                .await?;
                if consumed != 1 {
                    return Ok(None);
                }
                let expires_at = now + ttl;
                let session_id: i64 = diesel::insert_into(operator_sessions::table)
                    .values((
                        operator_sessions::token_hash.eq(token_hash.to_vec()),
                        operator_sessions::public_key.eq(public_key),
                        operator_sessions::issued_at.eq(now),
                        operator_sessions::expires_at.eq(expires_at),
                    ))
                    .returning(operator_sessions::session_id)
                    .get_result(conn)
                    .await?;
                audit(conn, public_key, Action::Login, None, None, true, json!({})).await?;
                Ok(Some(OperatorSession {
                    session_id,
                    public_key: public_key.to_owned(),
                    expires_at,
                }))
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
        .inspect(|session| {
            if session.is_some() {
                count_action(Action::Login);
            }
        })
    }

    pub async fn session(
        &self,
        token_hash: &[u8; 32],
    ) -> Result<Option<OperatorSession>, CommonError> {
        let (mut conn, _timer) = self.conn("session").await?;
        operator_sessions::table
            .filter(operator_sessions::token_hash.eq(token_hash.to_vec()))
            .filter(operator_sessions::revoked_at.is_null())
            .filter(operator_sessions::expires_at.gt(Utc::now()))
            .select((
                operator_sessions::session_id,
                operator_sessions::public_key,
                operator_sessions::expires_at,
            ))
            .first::<(i64, String, DateTime<Utc>)>(&mut conn)
            .await
            .optional()
            .map(|row| {
                row.map(|(session_id, public_key, expires_at)| OperatorSession {
                    session_id,
                    public_key,
                    expires_at,
                })
            })
            .map_err(storage)
    }

    pub async fn logout(&self, session: &OperatorSession) -> Result<(), CommonError> {
        let (mut conn, _timer) = self.conn("logout").await?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let revoked = diesel::update(
                    operator_sessions::table
                        .filter(operator_sessions::session_id.eq(session.session_id))
                        .filter(operator_sessions::revoked_at.is_null()),
                )
                .set(operator_sessions::revoked_at.eq(Utc::now()))
                .execute(conn)
                .await?;
                if revoked > 0 {
                    audit(
                        conn,
                        &session.public_key,
                        Action::Logout,
                        None,
                        None,
                        true,
                        json!({}),
                    )
                    .await?;
                }
                Ok(revoked > 0)
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
        .map(|audited| {
            if audited {
                count_action(Action::Logout);
            }
        })
    }

    pub async fn revoke_key(&self, public_key: &str) -> Result<u64, CommonError> {
        let (mut conn, _timer) = self.conn("revoke_key").await?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let revoked = diesel::update(
                    operator_sessions::table
                        .filter(operator_sessions::public_key.eq(public_key))
                        .filter(operator_sessions::revoked_at.is_null()),
                )
                .set(operator_sessions::revoked_at.eq(Utc::now()))
                .execute(conn)
                .await? as u64;
                if revoked > 0 {
                    audit(
                        conn,
                        public_key,
                        Action::RevokedRemovedKey,
                        None,
                        None,
                        true,
                        json!({"sessions": revoked}),
                    )
                    .await?;
                }
                Ok(revoked)
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
        .inspect(|revoked| {
            if *revoked > 0 {
                count_action(Action::RevokedRemovedKey);
            }
        })
    }

    pub async fn record_denial(
        &self,
        public_key: &str,
        permission: &str,
        account_id: Option<&str>,
    ) -> Result<(), CommonError> {
        let (mut conn, _timer) = self.conn("record_denial").await?;
        audit(
            &mut conn,
            public_key,
            Action::PermissionDenied,
            account_id,
            None,
            false,
            json!({"permission": permission}),
        )
        .await
        .map_err(storage)
        .inspect(|()| count_action(Action::PermissionDenied))
    }

    pub async fn set_pause(
        &self,
        account_id: &str,
        change: PauseChange,
        reason: Option<&str>,
        public_key: &str,
    ) -> Result<PauseOutcome, CommonError> {
        let (mut conn, _timer) = self.conn("set_pause").await?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let current: Option<Option<DateTime<Utc>>> = accounts::table
                    .filter(accounts::account_id.eq(account_id))
                    .select(accounts::paused_at)
                    .for_update()
                    .first(conn)
                    .await
                    .optional()?;
                let Some(paused_at) = current else {
                    return Err(TxError(CommonError::AccountNotFound));
                };
                let now = Utc::now();
                let changed = match (change, paused_at) {
                    (PauseChange::Pause, None) => {
                        diesel::update(accounts::table.filter(accounts::account_id.eq(account_id)))
                            .set((
                                accounts::paused_at.eq(Some(now)),
                                accounts::paused_reason.eq(reason),
                                accounts::paused_by.eq(Some(public_key)),
                                accounts::updated_at.eq(now),
                            ))
                            .execute(conn)
                            .await?;
                        true
                    }
                    (PauseChange::Unpause, Some(_)) => {
                        diesel::update(accounts::table.filter(accounts::account_id.eq(account_id)))
                            .set((
                                accounts::paused_at.eq(None::<DateTime<Utc>>),
                                accounts::paused_reason.eq(None::<String>),
                                accounts::paused_by.eq(None::<String>),
                                accounts::updated_at.eq(now),
                            ))
                            .execute(conn)
                            .await?;
                        true
                    }
                    (PauseChange::Pause, Some(_)) | (PauseChange::Unpause, None) => false,
                };
                let action = match change {
                    PauseChange::Pause => Action::Pause,
                    PauseChange::Unpause => Action::Unpause,
                };
                audit(
                    conn,
                    public_key,
                    action,
                    Some(account_id),
                    reason,
                    changed,
                    json!({}),
                )
                .await?;
                let row: AccountRow = accounts::table
                    .filter(accounts::account_id.eq(account_id))
                    .select(account_columns!())
                    .first(conn)
                    .await?;
                Ok(PauseOutcome {
                    account: account_view(row),
                    changed,
                })
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
        .inspect(|_| {
            count_action(match change {
                PauseChange::Pause => Action::Pause,
                PauseChange::Unpause => Action::Unpause,
            })
        })
    }

    pub async fn account(
        &self,
        account_id: &str,
    ) -> Result<Option<(OperatorAccount, i64)>, CommonError> {
        let (mut conn, _timer) = self.conn("account").await?;
        // The account and its proposal count from one snapshot.
        conn.build_transaction()
            .read_only()
            .repeatable_read()
            .run(|conn| {
                async move {
                    let row: Option<AccountRow> = accounts::table
                        .filter(accounts::account_id.eq(account_id))
                        .select(account_columns!())
                        .first(conn)
                        .await
                        .optional()?;
                    let Some(row) = row else {
                        return Ok(None);
                    };
                    let stored: i64 = proposals::table
                        .filter(proposals::account_id.eq(account_id))
                        .count()
                        .get_result(conn)
                        .await?;
                    Ok::<_, diesel::result::Error>(Some((account_view(row), stored)))
                }
                .scope_boxed()
            })
            .await
            .map_err(storage)
    }

    pub async fn accounts(
        &self,
        filter: &AccountFilter,
        after: Option<&Position>,
        limit: i64,
    ) -> Result<(Vec<OperatorAccount>, Option<Position>), CommonError> {
        let (mut conn, _timer) = self.conn("accounts").await?;
        let mut query = accounts::table.select(account_columns!()).into_boxed();
        if let Some(family) = &filter.family {
            query = query.filter(accounts::family.eq(family.clone()));
        }
        if let Some(network) = &filter.network {
            query = query.filter(accounts::network.eq(network.clone()));
        }
        match filter.paused {
            Some(true) => query = query.filter(accounts::paused_at.is_not_null()),
            Some(false) => query = query.filter(accounts::paused_at.is_null()),
            None => {}
        }
        if let Some(position) = after {
            let created =
                DateTime::from_timestamp_micros(position.created_at_micros).ok_or_else(|| {
                    CommonError::InvalidInput {
                        detail: "cursor time out of range".into(),
                    }
                })?;
            query = query.filter(
                accounts::created_at.gt(created).or(accounts::created_at
                    .eq(created)
                    .and(accounts::account_id.gt(position.id.clone()))),
            );
        }
        let rows: Vec<AccountRow> = query
            .order((accounts::created_at.asc(), accounts::account_id.asc()))
            .limit(limit + 1)
            .load(&mut conn)
            .await
            .map_err(storage)?;
        let more = rows.len() as i64 > limit;
        let page: Vec<AccountRow> = rows.into_iter().take(limit as usize).collect();
        let next = if more {
            page.last().map(|row| Position {
                created_at_micros: row.5.timestamp_micros(),
                id: row.0.clone(),
            })
        } else {
            None
        };
        Ok((page.into_iter().map(account_view).collect(), next))
    }
}
