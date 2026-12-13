use std::sync::Arc;

use chrono::{DateTime, Utc};
use coordinator_network_api::{Challenge, CommonError};
use diesel::prelude::*;
use diesel_async::scoped_futures::ScopedFutureExt;
use diesel_async::{AsyncConnection, AsyncPgConnection, RunQueryDsl};
use tokio::sync::Semaphore;

use crate::storage::schema::{challenges, session_signers, sessions};
use crate::storage::{PgPool, secs_until};

pub use coordinator_network_api::Actor as SessionSigner;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub session_id: i64,
    pub network: String,
    pub expires_at: DateTime<Utc>,
    pub signers: Vec<SessionSigner>,
}

#[derive(Debug)]
pub struct IssueLimits {
    pub per_client: i64,
    pub total: i64,
}

#[derive(Debug)]
pub struct LoginCommit<'a> {
    pub family: &'a str,
    pub challenge: &'a Challenge,
    pub signer_kind: &'a str,
    pub presented_token_hash: Option<[u8; 32]>,
    pub new_token_hash: [u8; 32],
    pub session_ttl: chrono::Duration,
    pub max_signers: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoginOutcome {
    Created(SessionRecord),
    Joined(SessionRecord),
    AlreadyHeld(SessionRecord),
}

#[derive(Debug)]
pub enum LoginRefused {
    ChallengeUnavailable,
    SessionChanged,
    SignerLimit(usize),
    Storage(String),
}

impl From<diesel::result::Error> for LoginRefused {
    fn from(error: diesel::result::Error) -> Self {
        LoginRefused::Storage(error.to_string())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LogoutOutcome {
    Revoked,
    SignerRemoved,
    Unchanged,
    NoUsableSession,
}

impl LogoutOutcome {
    pub fn clears_cookie(&self) -> bool {
        match self {
            LogoutOutcome::Revoked | LogoutOutcome::NoUsableSession => true,
            LogoutOutcome::SignerRemoved | LogoutOutcome::Unchanged => false,
        }
    }
}

/// Why a challenge was not issued. The per-client cap is told apart from
/// the rest (the total cap included) because only that refusal is the
/// client's doing: it starts the client's `ClientCooldown`.
#[derive(Debug)]
pub enum IssueRefused {
    /// The client holds its most open challenges; the earliest of them
    /// expires in `retry_after_secs`.
    ClientCap {
        retry_after_secs: u32,
    },
    Other(CommonError),
}

/// The pause of one client's challenge requests after the store refused it
/// at its per-client cap (`RateLimits::challenge_cooldown`). The store asks
/// it again once a request holds its turn at the issuance gate, so requests
/// that queued before a refusal are answered without the database, and
/// starts it before handing the turn on.
pub trait ClientCooldown: Sync {
    /// `Err` while the client cools down.
    fn check(&self) -> Result<(), CommonError>;
    /// The store refused the client at its per-client cap.
    fn start(&self, retry_after_secs: u32);
}

/// No cooldown: every request is sent to the database.
pub struct NoCooldown;

impl ClientCooldown for NoCooldown {
    fn check(&self) -> Result<(), CommonError> {
        Ok(())
    }

    fn start(&self, _retry_after_secs: u32) {}
}

impl From<CommonError> for IssueRefused {
    fn from(error: CommonError) -> Self {
        IssueRefused::Other(error)
    }
}

impl From<diesel::result::Error> for IssueRefused {
    fn from(error: diesel::result::Error) -> Self {
        IssueRefused::Other(storage(error))
    }
}

impl From<IssueRefused> for CommonError {
    fn from(refused: IssueRefused) -> Self {
        match refused {
            IssueRefused::ClientCap { retry_after_secs } => {
                CommonError::RateLimitExceeded { retry_after_secs }
            }
            IssueRefused::Other(error) => error,
        }
    }
}

/// Challenges are issued under one lock so both caps are exact. The counts it
/// guards read partial indexes over open challenges only, so the lock is held
/// for two index lookups and an insert.
pub const CHALLENGE_ISSUE_LOCK_KEY: i64 = 0x4743_4348_414c_4c47;

#[derive(Clone)]
pub struct AuthStore {
    pool: PgPool,
    /// Issuers queue here, not on the lock: `storage::acquire_locked`.
    issuing: Arc<Semaphore>,
}

fn storage(error: impl std::fmt::Display) -> CommonError {
    crate::storage::storage_error("auth", error)
}

impl AuthStore {
    /// A store alone on its pool. Stores sharing a pool take their gates
    /// from one `IssuingGates` (`with_gates`).
    pub fn new(pool: PgPool) -> Self {
        let gates = crate::storage::IssuingGates::new(&pool);
        Self::with_gates(pool, &gates)
    }

    pub fn with_gates(pool: PgPool, gates: &crate::storage::IssuingGates) -> Self {
        Self {
            issuing: gates.challenges.clone(),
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
        crate::storage::acquire(&self.pool, "auth", operation)
            .await
            .map_err(storage)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn issue_challenge(
        &self,
        family: &str,
        challenge: &Challenge,
        client_key: &str,
        payload: serde_json::Value,
        sign_in_digest: Option<[u8; 32]>,
        limits: &IssueLimits,
        cooldown: &dyn ClientCooldown,
    ) -> Result<(), IssueRefused> {
        let issued =
            DateTime::from_timestamp(challenge.issued_at, 0).ok_or_else(|| storage("time"))?;
        let expires =
            DateTime::from_timestamp(challenge.expires_at, 0).ok_or_else(|| storage("time"))?;
        let (_turn, mut conn, _timer) = crate::storage::acquire_locked_if(
            &self.pool,
            &self.issuing,
            "auth",
            "issue_challenge",
            || cooldown.check(),
        )
        .await
        .map_err(storage)??;
        conn.transaction::<_, IssueRefused, _>(|conn| {
            async move {
                diesel::sql_query(format!(
                    "SELECT pg_advisory_xact_lock({CHALLENGE_ISSUE_LOCK_KEY})"
                ))
                .execute(conn)
                .await?;
                if crate::storage::request_deadline_passed() {
                    return Err(storage(crate::storage::DEADLINE_PASSED_AT_LOCK).into());
                }
                // Read after the lock: the wait for the gate, a connection and
                // the lock can have outlasted some of the client's challenges.
                // The new challenge keeps the times it was signed with.
                let now = Utc::now();
                let (open_for_client, earliest): (i64, Option<DateTime<Utc>>) = challenges::table
                    .filter(challenges::client_key.eq(client_key))
                    .filter(challenges::consumed_at.is_null())
                    .filter(challenges::expires_at.gt(now))
                    .select((
                        diesel::dsl::count_star(),
                        diesel::dsl::min(challenges::expires_at),
                    ))
                    .get_result(conn)
                    .await?;
                if open_for_client >= limits.per_client {
                    return Err(IssueRefused::ClientCap {
                        retry_after_secs: earliest.map_or(1, |at| secs_until(now, at)),
                    });
                }
                let open_total: i64 = challenges::table
                    .filter(challenges::consumed_at.is_null())
                    .filter(challenges::expires_at.gt(now))
                    .count()
                    .get_result(conn)
                    .await?;
                if open_total >= limits.total {
                    return Err(IssueRefused::Other(CommonError::RateLimitExceeded {
                        retry_after_secs: 1,
                    }));
                }
                diesel::insert_into(challenges::table)
                    .values((
                        challenges::nonce.eq(challenge.nonce.to_vec()),
                        challenges::family.eq(family),
                        challenges::network.eq(&challenge.network),
                        challenges::signer_id.eq(&challenge.signer_id),
                        challenges::client_key.eq(client_key),
                        challenges::payload.eq(payload),
                        challenges::issued_at.eq(issued),
                        challenges::expires_at.eq(expires),
                        challenges::sign_in_digest.eq(sign_in_digest.map(|d| d.to_vec())),
                    ))
                    .execute(conn)
                    .await?;
                Ok(())
            }
            .scope_boxed()
        })
        .await
        // Started before `_turn` is dropped, after this expression, so the
        // next request at the gate finds the client cooling down.
        .inspect_err(|refused| {
            if let IssueRefused::ClientCap { retry_after_secs } = refused {
                cooldown.start(*retry_after_secs);
            }
        })
    }

    pub async fn open_challenge(
        &self,
        family: &str,
        nonce: &[u8; 32],
        now: DateTime<Utc>,
    ) -> Result<Option<(String, String, DateTime<Utc>, DateTime<Utc>)>, CommonError> {
        let (mut conn, _timer) = self.conn("open_challenge").await?;
        challenges::table
            .filter(challenges::nonce.eq(nonce.to_vec()))
            .filter(challenges::family.eq(family))
            .filter(challenges::consumed_at.is_null())
            .filter(challenges::expires_at.gt(now))
            .select((
                challenges::network,
                challenges::signer_id,
                challenges::issued_at,
                challenges::expires_at,
            ))
            .first(&mut conn)
            .await
            .optional()
            .map_err(storage)
    }

    /// Whether an unconsumed challenge of the family has this sign-in digest.
    /// Every network of the family is searched: the digest names its own
    /// network, and a proposal on one chain must not collect a sign-in for
    /// another. Expiry is not judged here: with replicas whose clocks differ,
    /// one could take a challenge for expired and admit a create naming its
    /// digest while another still accepts a verify for it. So a challenge
    /// blocks its digest until it is consumed or deleted, and the auth sweep
    /// (`sweep::sweep_auth`, every `GUARDIAN_SWEEP_INTERVAL_SECS`) deletes it
    /// once it expired by the database's clock. No real `user_op_hash`
    /// equals a digest over a random 256-bit nonce, so the longer block
    /// refuses nothing legitimate.
    pub async fn sign_in_digest_unconsumed(
        &self,
        family: &str,
        digest: &[u8; 32],
    ) -> Result<bool, CommonError> {
        let (mut conn, _timer) = self.conn("sign_in_digest_unconsumed").await?;
        diesel::select(diesel::dsl::exists(
            challenges::table
                .filter(challenges::sign_in_digest.eq(digest.to_vec()))
                .filter(challenges::family.eq(family))
                .filter(challenges::consumed_at.is_null()),
        ))
        .get_result(&mut conn)
        .await
        .map_err(storage)
    }

    pub async fn session_by_token(
        &self,
        family: &str,
        token_hash: &[u8; 32],
        now: DateTime<Utc>,
    ) -> Result<Option<SessionRecord>, CommonError> {
        let (mut conn, _timer) = self.conn("session_by_token").await?;
        let found: Option<(i64, String, DateTime<Utc>)> = sessions::table
            .filter(sessions::token_hash.eq(token_hash.to_vec()))
            .filter(sessions::family.eq(family))
            .filter(sessions::revoked_at.is_null())
            .filter(sessions::expires_at.gt(now))
            .select((
                sessions::session_id,
                sessions::network,
                sessions::expires_at,
            ))
            .first(&mut conn)
            .await
            .optional()
            .map_err(storage)?;
        let Some((session_id, network, expires_at)) = found else {
            return Ok(None);
        };
        let signers = load_signers(&mut conn, session_id).await.map_err(storage)?;
        Ok(Some(SessionRecord {
            session_id,
            network,
            expires_at,
            signers,
        }))
    }

    pub async fn commit_login(
        &self,
        commit: LoginCommit<'_>,
    ) -> Result<LoginOutcome, LoginRefused> {
        let (mut conn, _timer) = crate::storage::acquire(&self.pool, "auth", "commit_login")
            .await
            .map_err(|e| LoginRefused::Storage(e.to_string()))?;
        conn.transaction::<_, LoginRefused, _>(|conn| {
            async move {
                let challenge = commit.challenge;
                let Some(presented) = commit.presented_token_hash else {
                    let now = Utc::now();
                    let consumed = diesel::update(
                        challenges::table
                            .filter(challenges::nonce.eq(challenge.nonce.to_vec()))
                            .filter(challenges::family.eq(commit.family))
                            .filter(challenges::network.eq(&challenge.network))
                            .filter(challenges::signer_id.eq(&challenge.signer_id))
                            .filter(challenges::consumed_at.is_null())
                            .filter(challenges::expires_at.gt(now)),
                    )
                    .set(challenges::consumed_at.eq(now))
                    .execute(conn)
                    .await?;
                    if consumed != 1 {
                        return Err(LoginRefused::ChallengeUnavailable);
                    }

                    let expires_at = now + commit.session_ttl;
                    let session_id: i64 = diesel::insert_into(sessions::table)
                        .values((
                            sessions::token_hash.eq(commit.new_token_hash.to_vec()),
                            sessions::family.eq(commit.family),
                            sessions::network.eq(&challenge.network),
                            sessions::issued_at.eq(now),
                            sessions::expires_at.eq(expires_at),
                        ))
                        .returning(sessions::session_id)
                        .get_result(conn)
                        .await?;
                    insert_signer(
                        conn,
                        session_id,
                        &challenge.signer_id,
                        commit.signer_kind,
                        now,
                    )
                    .await?;
                    return Ok(LoginOutcome::Created(SessionRecord {
                        session_id,
                        network: challenge.network.clone(),
                        expires_at,
                        signers: load_signers(conn, session_id).await?,
                    }));
                };

                let locked: Option<(i64, DateTime<Utc>, Option<DateTime<Utc>>)> = sessions::table
                    .filter(sessions::token_hash.eq(presented.to_vec()))
                    .filter(sessions::family.eq(commit.family))
                    .filter(sessions::network.eq(&challenge.network))
                    .select((
                        sessions::session_id,
                        sessions::expires_at,
                        sessions::revoked_at,
                    ))
                    .for_update()
                    .first(conn)
                    .await
                    .optional()?;
                let now = Utc::now();
                let Some((session_id, expires_at, None)) = locked else {
                    return Err(LoginRefused::SessionChanged);
                };
                if expires_at <= now {
                    return Err(LoginRefused::SessionChanged);
                }
                let consumed = diesel::update(
                    challenges::table
                        .filter(challenges::nonce.eq(challenge.nonce.to_vec()))
                        .filter(challenges::family.eq(commit.family))
                        .filter(challenges::network.eq(&challenge.network))
                        .filter(challenges::signer_id.eq(&challenge.signer_id))
                        .filter(challenges::consumed_at.is_null())
                        .filter(challenges::expires_at.gt(now)),
                )
                .set(challenges::consumed_at.eq(now))
                .execute(conn)
                .await?;
                if consumed != 1 {
                    return Err(LoginRefused::ChallengeUnavailable);
                }

                let signers = load_signers(conn, session_id).await?;
                let record = |signers| SessionRecord {
                    session_id,
                    network: challenge.network.clone(),
                    expires_at,
                    signers,
                };
                if signers.iter().any(|s| s.signer_id == challenge.signer_id) {
                    return Ok(LoginOutcome::AlreadyHeld(record(signers)));
                }
                if signers.len() >= commit.max_signers {
                    return Err(LoginRefused::SignerLimit(commit.max_signers));
                }
                insert_signer(
                    conn,
                    session_id,
                    &challenge.signer_id,
                    commit.signer_kind,
                    now,
                )
                .await?;
                diesel::update(sessions::table.filter(sessions::session_id.eq(session_id)))
                    .set(sessions::token_hash.eq(commit.new_token_hash.to_vec()))
                    .execute(conn)
                    .await?;
                Ok(LoginOutcome::Joined(record(
                    load_signers(conn, session_id).await?,
                )))
            }
            .scope_boxed()
        })
        .await
    }

    pub async fn logout(
        &self,
        family: &str,
        network: &str,
        token_hash: &[u8; 32],
        signer_id: Option<&str>,
    ) -> Result<LogoutOutcome, CommonError> {
        let (mut conn, _timer) = self.conn("logout").await?;
        conn.transaction::<_, diesel::result::Error, _>(|conn| {
            async move {
                let locked: Option<(i64, DateTime<Utc>, Option<DateTime<Utc>>)> = sessions::table
                    .filter(sessions::token_hash.eq(token_hash.to_vec()))
                    .filter(sessions::family.eq(family))
                    .filter(sessions::network.eq(network))
                    .select((
                        sessions::session_id,
                        sessions::expires_at,
                        sessions::revoked_at,
                    ))
                    .for_update()
                    .first(conn)
                    .await
                    .optional()?;
                let now = Utc::now();
                let Some((session_id, expires_at, None)) = locked else {
                    return Ok(LogoutOutcome::NoUsableSession);
                };
                if expires_at <= now {
                    return Ok(LogoutOutcome::NoUsableSession);
                }
                if let Some(signer_id) = signer_id {
                    let removed = diesel::delete(
                        session_signers::table
                            .filter(session_signers::session_id.eq(session_id))
                            .filter(session_signers::signer_id.eq(signer_id)),
                    )
                    .execute(conn)
                    .await?;
                    if removed == 0 {
                        return Ok(LogoutOutcome::Unchanged);
                    }
                    let remaining: i64 = session_signers::table
                        .filter(session_signers::session_id.eq(session_id))
                        .count()
                        .get_result(conn)
                        .await?;
                    if remaining > 0 {
                        return Ok(LogoutOutcome::SignerRemoved);
                    }
                }
                diesel::update(sessions::table.filter(sessions::session_id.eq(session_id)))
                    .set(sessions::revoked_at.eq(now))
                    .execute(conn)
                    .await?;
                Ok(LogoutOutcome::Revoked)
            }
            .scope_boxed()
        })
        .await
        .map_err(storage)
    }
}

async fn insert_signer(
    conn: &mut AsyncPgConnection,
    session_id: i64,
    signer_id: &str,
    signer_kind: &str,
    now: DateTime<Utc>,
) -> Result<(), diesel::result::Error> {
    diesel::insert_into(session_signers::table)
        .values((
            session_signers::session_id.eq(session_id),
            session_signers::signer_id.eq(signer_id),
            session_signers::signer_kind.eq(signer_kind),
            session_signers::joined_at.eq(now),
        ))
        .execute(conn)
        .await
        .map(|_| ())
}

async fn load_signers(
    conn: &mut AsyncPgConnection,
    session_id: i64,
) -> Result<Vec<SessionSigner>, diesel::result::Error> {
    let rows: Vec<(String, String)> = session_signers::table
        .filter(session_signers::session_id.eq(session_id))
        .order(session_signers::joined_seq.asc())
        .select((session_signers::signer_id, session_signers::signer_kind))
        .load(conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(signer_id, signer_kind)| SessionSigner {
            signer_id,
            signer_kind,
        })
        .collect())
}
