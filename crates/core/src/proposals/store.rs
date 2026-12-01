use chrono::{DateTime, Utc};
use coordinator_network_api::{
    AcceptedSignature, AccountTarget, Admission, CommonError, Expiry, StoredProposal,
    StoredSignature,
};
use diesel::prelude::*;
use diesel::result::{DatabaseErrorKind, Error as DieselError};
use diesel_async::scoped_futures::ScopedFutureExt;
use diesel_async::{AsyncConnection, AsyncPgConnection, RunQueryDsl};
use serde_json::Value;

use crate::auth::guard::{GuardError, SessionGuard, lock_session_share};
use crate::cursor::Position;
use crate::storage::PgPool;
use crate::storage::encryption::{Aad, ColumnCipher, ProposalColumn};
use crate::storage::schema::{accounts, proposal_signatures, proposals};

pub const REPRESENTATION_VERSION: i32 = 1;

fn storage(error: impl std::fmt::Display) -> CommonError {
    crate::storage::storage_error("proposals", error)
}

struct TxError(CommonError);

impl From<DieselError> for TxError {
    fn from(error: DieselError) -> Self {
        TxError(storage(error))
    }
}

impl From<GuardError> for TxError {
    fn from(error: GuardError) -> Self {
        TxError(error.into())
    }
}

impl From<CommonError> for TxError {
    fn from(error: CommonError) -> Self {
        TxError(error)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProposalLimits {
    pub max_active_per_account: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct AccountRow {
    pub address: String,
    pub settings: Value,
    pub created_at: DateTime<Utc>,
    pub paused_at: Option<DateTime<Utc>>,
    pub paused_reason: Option<String>,
}

pub type RawProposal = StoredProposal<Value, Value>;

pub enum CreateOutcome {
    Created(RawProposal),
    Replaced(RawProposal),
    Existing(RawProposal),
}

#[derive(Clone)]
pub struct ProposalStore {
    pool: PgPool,
    limits: ProposalLimits,
    columns: ColumnCipher,
    cursors: crate::cursor::CursorKey,
}

#[derive(Queryable)]
struct ProposalRecord {
    instance_id: i64,
    proposal_id: String,
    account_id: String,
    network: String,
    network_identity: String,
    proposer: String,
    payload: String,
    facts: Value,
    snapshot: Value,
    created_at: DateTime<Utc>,
    created_at_ledger: Option<i64>,
    address: String,
}

type ProposalColumns = (
    proposals::instance_id,
    proposals::proposal_id,
    proposals::account_id,
    proposals::network,
    proposals::network_identity,
    proposals::proposer,
    proposals::payload,
    proposals::facts,
    proposals::snapshot,
    proposals::created_at,
    proposals::created_at_ledger,
    accounts::address,
);

const PROPOSAL_COLUMNS: ProposalColumns = (
    proposals::instance_id,
    proposals::proposal_id,
    proposals::account_id,
    proposals::network,
    proposals::network_identity,
    proposals::proposer,
    proposals::payload,
    proposals::facts,
    proposals::snapshot,
    proposals::created_at,
    proposals::created_at_ledger,
    accounts::address,
);

type SignatureRow = (String, String, Vec<u8>, Value, DateTime<Utc>);

async fn load_signatures(
    conn: &mut AsyncPgConnection,
    instance_id: i64,
) -> Result<Vec<StoredSignature>, DieselError> {
    let rows: Vec<SignatureRow> = proposal_signatures::table
        .filter(proposal_signatures::instance_id.eq(instance_id))
        .order(proposal_signatures::accepted_seq.asc())
        .select((
            proposal_signatures::signer_id,
            proposal_signatures::signer_kind,
            proposal_signatures::value,
            proposal_signatures::details,
            proposal_signatures::signed_at,
        ))
        .load(conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(
            |(signer_id, kind, value, details, signed_at)| StoredSignature {
                signer_id,
                kind,
                value,
                details,
                signed_at_ms: signed_at.timestamp_millis(),
            },
        )
        .collect())
}

fn stored(record: ProposalRecord, signatures: Vec<StoredSignature>) -> RawProposal {
    StoredProposal {
        signatures,
        instance_id: record.instance_id,
        proposal_id: record.proposal_id,
        account: AccountTarget {
            account_id: record.account_id,
            network: record.network,
            address: record.address,
        },
        network_identity: record.network_identity,
        proposer: record.proposer,
        facts: record.facts,
        snapshot: record.snapshot,
        payload: record.payload,
        created_at_ms: record.created_at.timestamp_millis(),
        created_at_ledger: record.created_at_ledger,
    }
}

async fn assemble(
    conn: &mut AsyncPgConnection,
    record: ProposalRecord,
) -> Result<RawProposal, DieselError> {
    let signatures = load_signatures(conn, record.instance_id).await?;
    Ok(stored(record, signatures))
}

/// The signatures of several proposals, in acceptance order per proposal.
async fn load_signatures_of(
    conn: &mut AsyncPgConnection,
    instance_ids: &[i64],
) -> Result<std::collections::HashMap<i64, Vec<StoredSignature>>, DieselError> {
    let mut grouped: std::collections::HashMap<i64, Vec<StoredSignature>> =
        std::collections::HashMap::new();
    if instance_ids.is_empty() {
        return Ok(grouped);
    }
    let rows: Vec<(i64, SignatureRow)> = proposal_signatures::table
        .filter(proposal_signatures::instance_id.eq_any(instance_ids))
        .order((
            proposal_signatures::instance_id.asc(),
            proposal_signatures::accepted_seq.asc(),
        ))
        .select((
            proposal_signatures::instance_id,
            (
                proposal_signatures::signer_id,
                proposal_signatures::signer_kind,
                proposal_signatures::value,
                proposal_signatures::details,
                proposal_signatures::signed_at,
            ),
        ))
        .load(conn)
        .await?;
    for (instance_id, (signer_id, kind, value, details, signed_at)) in rows {
        grouped
            .entry(instance_id)
            .or_default()
            .push(StoredSignature {
                signer_id,
                kind,
                value,
                details,
                signed_at_ms: signed_at.timestamp_millis(),
            });
    }
    Ok(grouped)
}

/// One page of an account's proposals after `after` (creation time, id), one
/// row more than `limit` when more remain.
async fn list_page(
    conn: &mut AsyncPgConnection,
    account_id: &str,
    after: Option<(DateTime<Utc>, String)>,
    limit: i64,
) -> Result<Vec<ProposalRecord>, DieselError> {
    let mut query = proposals::table
        .inner_join(accounts::table)
        .filter(proposals::account_id.eq(account_id))
        .select(PROPOSAL_COLUMNS)
        .into_boxed();
    if let Some((created, id)) = after {
        query = query.filter(
            proposals::created_at.gt(created).or(proposals::created_at
                .eq(created)
                .and(proposals::proposal_id.gt(id))),
        );
    }
    query
        .order((proposals::created_at.asc(), proposals::proposal_id.asc()))
        .limit(limit + 1)
        .load(conn)
        .await
}

async fn load_instance(
    conn: &mut AsyncPgConnection,
    instance_id: i64,
) -> Result<Option<RawProposal>, DieselError> {
    let record: Option<ProposalRecord> = proposals::table
        .inner_join(accounts::table)
        .filter(proposals::instance_id.eq(instance_id))
        .select(PROPOSAL_COLUMNS)
        .first(conn)
        .await
        .optional()?;
    match record {
        Some(record) => assemble(conn, record).await.map(Some),
        None => Ok(None),
    }
}

enum AccountLock {
    Share,
    Update,
}

async fn lock_active_account(
    conn: &mut AsyncPgConnection,
    account_id: &str,
    mode: AccountLock,
) -> Result<(), TxError> {
    let query = accounts::table
        .filter(accounts::account_id.eq(account_id))
        .select((accounts::paused_at, accounts::paused_reason));
    let pause: Option<(Option<DateTime<Utc>>, Option<String>)> = match mode {
        AccountLock::Share => query.for_share().first(conn).await.optional()?,
        AccountLock::Update => query.for_update().first(conn).await.optional()?,
    };
    match pause {
        None => Err(TxError(CommonError::AccountNotFound)),
        Some((Some(paused_at), paused_reason)) => Err(TxError(CommonError::AccountPaused {
            paused_at,
            paused_reason,
        })),
        Some((None, _)) => Ok(()),
    }
}

async fn lock_instance(
    conn: &mut AsyncPgConnection,
    account_id: &str,
    instance_id: i64,
    mode: AccountLock,
) -> Result<(), TxError> {
    let query = proposals::table
        .filter(proposals::instance_id.eq(instance_id))
        .filter(proposals::account_id.eq(account_id))
        .select(proposals::instance_id);
    let found: Option<i64> = match mode {
        AccountLock::Share => query.for_share().first(conn).await.optional()?,
        AccountLock::Update => query.for_update().first(conn).await.optional()?,
    };
    found
        .map(|_| ())
        .ok_or(TxError(CommonError::ProposalNotFound))
}

async fn insert_signature(
    conn: &mut AsyncPgConnection,
    instance_id: i64,
    signature: &AcceptedSignature,
    now: DateTime<Utc>,
) -> Result<(), DieselError> {
    diesel::insert_into(proposal_signatures::table)
        .values((
            proposal_signatures::instance_id.eq(instance_id),
            proposal_signatures::signer_id.eq(&signature.signer_id),
            proposal_signatures::signer_kind.eq(&signature.kind),
            proposal_signatures::value.eq(&signature.value),
            proposal_signatures::details.eq(&signature.details),
            proposal_signatures::signed_at.eq(now),
        ))
        .execute(conn)
        .await
        .map(|_| ())
}

impl ProposalStore {
    pub fn new(pool: PgPool, limits: ProposalLimits) -> Self {
        Self {
            pool,
            limits,
            columns: ColumnCipher::plaintext(),
            cursors: crate::cursor::CursorKey::ephemeral(),
        }
    }

    /// Seal list cursors with the deployment's shared key
    /// (`CursorKey::shared`), so a cursor works on every task.
    pub fn with_cursor_key(mut self, cursors: crate::cursor::CursorKey) -> Self {
        self.cursors = cursors;
        self
    }

    /// An opaque cursor continuing `account_id`'s list after `position`.
    pub fn seal_cursor(&self, account_id: &str, position: &Position) -> String {
        self.cursors.seal(position, account_id)
    }

    /// The position in a cursor this store issued for `account_id`.
    pub fn open_cursor(&self, account_id: &str, cursor: &str) -> Option<Position> {
        self.cursors.open(cursor, account_id)
    }

    /// Seal sensitive columns with `columns` (see `storage::encryption`).
    pub fn with_encryption(mut self, columns: ColumnCipher) -> Self {
        self.columns = columns;
        self
    }

    fn open(&self, mut proposal: RawProposal) -> Result<RawProposal, CommonError> {
        let aad = |column| Aad::Proposal {
            account_id: &proposal.account.account_id,
            proposal_id: &proposal.proposal_id,
            column,
        };
        let facts = self
            .columns
            .open_json(&aad(ProposalColumn::Facts), proposal.facts.take())
            .map_err(storage)?;
        let snapshot = self
            .columns
            .open_json(&aad(ProposalColumn::Snapshot), proposal.snapshot.take())
            .map_err(storage)?;
        let payload = self
            .columns
            .open_text(
                &aad(ProposalColumn::Payload),
                std::mem::take(&mut proposal.payload),
            )
            .map_err(storage)?;
        proposal.facts = facts;
        proposal.snapshot = snapshot;
        proposal.payload = payload;
        Ok(proposal)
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
        crate::storage::acquire(&self.pool, "proposals", operation)
            .await
            .map_err(storage)
    }

    pub async fn register(
        &self,
        guard: &SessionGuard,
        account: &AccountTarget,
        settings: Value,
    ) -> Result<DateTime<Utc>, CommonError> {
        let settings_aad = Aad::AccountSettings {
            account_id: &account.account_id,
        };
        let sealed = self
            .columns
            .seal_json(&settings_aad, &settings)
            .map_err(storage)?;
        let columns = &self.columns;
        let settings_aad = &settings_aad;
        let (mut conn, _timer) = self.conn("register").await?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let now = Utc::now();
                let session = lock_session_share(conn, guard).await?;
                session.still_live()?;
                let inserted: Option<DateTime<Utc>> = diesel::insert_into(accounts::table)
                    .values((
                        accounts::account_id.eq(&account.account_id),
                        accounts::family.eq(guard.family),
                        accounts::network.eq(&account.network),
                        accounts::address.eq(&account.address),
                        accounts::settings.eq(&sealed),
                        accounts::registered_by.eq(&guard.signer_id),
                        accounts::created_at.eq(now),
                        accounts::updated_at.eq(now),
                    ))
                    .on_conflict_do_nothing()
                    .returning(accounts::created_at)
                    .get_result(conn)
                    .await
                    .optional()?;
                if let Some(created_at) = inserted {
                    return Ok(created_at);
                }
                let (stored, created_at): (Value, DateTime<Utc>) = accounts::table
                    .filter(accounts::account_id.eq(&account.account_id))
                    .select((accounts::settings, accounts::created_at))
                    .for_update()
                    .first(conn)
                    .await?;
                let stored = columns
                    .open_json(settings_aad, stored)
                    .map_err(|error| TxError(storage(error)))?;
                if stored != settings {
                    return Err(TxError(CommonError::AccountSettingsConflict));
                }
                // Checked again after the account lock, as the other writes do.
                session.still_live()?;
                // Not gated by a pause (Stellar REG-7, AUTHZ-7): a paused
                // account records its new registrant and stays paused.
                diesel::update(
                    accounts::table.filter(accounts::account_id.eq(&account.account_id)),
                )
                .set((
                    accounts::registered_by.eq(&guard.signer_id),
                    accounts::updated_at.eq(now),
                ))
                .execute(conn)
                .await?;
                Ok(created_at)
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
    }

    pub async fn account(&self, account_id: &str) -> Result<Option<AccountRow>, CommonError> {
        let (mut conn, _timer) = self.conn("account").await?;
        type Columns = (
            String,
            Value,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            Option<String>,
        );
        let row: Option<Columns> = accounts::table
            .filter(accounts::account_id.eq(account_id))
            .select((
                accounts::address,
                accounts::settings,
                accounts::created_at,
                accounts::paused_at,
                accounts::paused_reason,
            ))
            .first(&mut conn)
            .await
            .optional()
            .map_err(storage)?;
        row.map(
            |(address, settings, created_at, paused_at, paused_reason)| {
                Ok(AccountRow {
                    address,
                    settings: self
                        .columns
                        .open_json(&Aad::AccountSettings { account_id }, settings)
                        .map_err(storage)?,
                    created_at,
                    paused_at,
                    paused_reason,
                })
            },
        )
        .transpose()
    }

    pub async fn create(
        &self,
        guard: &SessionGuard,
        account: &AccountTarget,
        proposer_kind: &str,
        admission: Admission<Value, Value>,
    ) -> Result<CreateOutcome, CommonError> {
        let limit = self.limits.max_active_per_account;
        let aad = |column| Aad::Proposal {
            account_id: &account.account_id,
            proposal_id: &admission.proposal_id,
            column,
        };
        let facts = self
            .columns
            .seal_json(&aad(ProposalColumn::Facts), &admission.facts)
            .map_err(storage)?;
        let snapshot = self
            .columns
            .seal_json(&aad(ProposalColumn::Snapshot), &admission.snapshot)
            .map_err(storage)?;
        let payload = self
            .columns
            .seal_text(&aad(ProposalColumn::Payload), &admission.payload)
            .map_err(storage)?;
        let (mut conn, _timer) = self.conn("create").await?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let now = Utc::now();
                let session = lock_session_share(conn, guard).await?;
                lock_active_account(conn, &account.account_id, AccountLock::Update).await?;
                let now_ms = now.timestamp_millis();
                let same_id = proposals::table
                    .filter(proposals::account_id.eq(&account.account_id))
                    .filter(proposals::proposal_id.eq(&admission.proposal_id));
                let replaced = match (&admission.expiry, admission.observed_ledger) {
                    (Expiry::UnixMs(_), _) => {
                        diesel::delete(same_id.filter(proposals::expires_at_ms.le(now_ms)))
                            .execute(conn)
                            .await?
                    }
                    (Expiry::Ledger(_), Some(latest)) => {
                        diesel::delete(same_id.filter(proposals::expires_at_ledger.le(latest)))
                            .execute(conn)
                            .await?
                    }
                    (Expiry::Ledger(_), None) => 0,
                } > 0;
                let existing: Option<ProposalRecord> = proposals::table
                    .inner_join(accounts::table)
                    .filter(proposals::account_id.eq(&account.account_id))
                    .filter(proposals::proposal_id.eq(&admission.proposal_id))
                    .select(PROPOSAL_COLUMNS)
                    .first(conn)
                    .await
                    .optional()?;
                if let Some(record) = existing {
                    return Ok(CreateOutcome::Existing(assemble(conn, record).await?));
                }
                if let Some(limit) = limit {
                    let mut counted = proposals::table
                        .filter(proposals::account_id.eq(&account.account_id))
                        .into_boxed();
                    match (&admission.expiry, admission.observed_ledger) {
                        (Expiry::UnixMs(_), _) => {
                            counted = counted.filter(
                                proposals::expires_at_ms
                                    .is_null()
                                    .or(proposals::expires_at_ms.gt(now_ms)),
                            );
                        }
                        (Expiry::Ledger(_), Some(latest)) => {
                            counted = counted.filter(
                                proposals::expires_at_ledger
                                    .is_null()
                                    .or(proposals::expires_at_ledger.gt(latest)),
                            );
                        }
                        (Expiry::Ledger(_), None) => {}
                    }
                    let active: i64 = counted.count().get_result(conn).await?;
                    if active >= limit {
                        return Err(TxError(CommonError::PendingProposalsLimit));
                    }
                }
                let (expires_at_ledger, expires_at_ms) = match admission.expiry {
                    Expiry::Ledger(ledger) => (Some(i64::from(ledger)), None),
                    Expiry::UnixMs(ms) => (None, Some(ms)),
                };
                session.still_live()?;
                let instance_id: i64 = diesel::insert_into(proposals::table)
                    .values((
                        proposals::account_id.eq(&account.account_id),
                        proposals::proposal_id.eq(&admission.proposal_id),
                        proposals::family.eq(guard.family),
                        proposals::network.eq(&account.network),
                        proposals::network_identity.eq(&admission.network_identity),
                        proposals::proposer.eq(&admission.first_signature.signer_id),
                        proposals::proposer_kind.eq(proposer_kind),
                        proposals::facts.eq(&facts),
                        proposals::snapshot.eq(&snapshot),
                        proposals::payload.eq(&payload),
                        proposals::representation_version.eq(REPRESENTATION_VERSION),
                        proposals::expires_at_ledger.eq(expires_at_ledger),
                        proposals::expires_at_ms.eq(expires_at_ms),
                        proposals::created_at.eq(now),
                        proposals::created_at_ledger.eq(admission.created_at_ledger),
                    ))
                    .returning(proposals::instance_id)
                    .get_result(conn)
                    .await?;
                insert_signature(conn, instance_id, &admission.first_signature, now).await?;
                let created = load_instance(conn, instance_id)
                    .await?
                    .ok_or(TxError(CommonError::ProposalNotFound))?;
                Ok(if replaced {
                    CreateOutcome::Replaced(created)
                } else {
                    CreateOutcome::Created(created)
                })
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
        .and_then(|outcome| {
            Ok(match outcome {
                CreateOutcome::Created(proposal) => CreateOutcome::Created(self.open(proposal)?),
                CreateOutcome::Replaced(proposal) => CreateOutcome::Replaced(self.open(proposal)?),
                CreateOutcome::Existing(proposal) => CreateOutcome::Existing(self.open(proposal)?),
            })
        })
    }

    pub async fn load(
        &self,
        account_id: &str,
        proposal_id: &str,
    ) -> Result<Option<RawProposal>, CommonError> {
        let (mut conn, _timer) = self.conn("load").await?;
        // One snapshot for the proposal and its signatures: a cancel or sweep
        // between two separate reads would return the row without them.
        let proposal: Option<RawProposal> = conn
            .build_transaction()
            .read_only()
            .repeatable_read()
            .run(|conn| {
                async move {
                    let record: Option<ProposalRecord> = proposals::table
                        .inner_join(accounts::table)
                        .filter(proposals::account_id.eq(account_id))
                        .filter(proposals::proposal_id.eq(proposal_id))
                        .select(PROPOSAL_COLUMNS)
                        .first(conn)
                        .await
                        .optional()?;
                    match record {
                        None => Ok(None),
                        Some(record) => assemble(conn, record).await.map(Some),
                    }
                }
                .scope_boxed()
            })
            .await
            .map_err(storage)?;
        proposal.map(|proposal| self.open(proposal)).transpose()
    }

    /// One page of the account's stored proposals in creation order, after
    /// `after`, and the position to continue from when more remain. The
    /// page's signatures are read in one query.
    pub async fn list(
        &self,
        account_id: &str,
        after: Option<&Position>,
        limit: i64,
    ) -> Result<(Vec<RawProposal>, Option<Position>), CommonError> {
        let after = match after {
            None => None,
            Some(position) => Some((
                DateTime::from_timestamp_micros(position.created_at_micros).ok_or_else(|| {
                    CommonError::InvalidInput {
                        detail: "cursor time out of range".into(),
                    }
                })?,
                position.id.clone(),
            )),
        };
        let (mut conn, _timer) = self.conn("list").await?;
        // One snapshot for the page and its signatures, as in `load`.
        let (records, mut signatures) = conn
            .build_transaction()
            .read_only()
            .repeatable_read()
            .run(|conn| {
                async move {
                    let records = list_page(conn, account_id, after, limit).await?;
                    // Not the lookahead row past `limit`: it only says more remain.
                    let ids: Vec<i64> = records
                        .iter()
                        .take(limit as usize)
                        .map(|record| record.instance_id)
                        .collect();
                    let signatures = load_signatures_of(conn, &ids).await?;
                    Ok::<_, DieselError>((records, signatures))
                }
                .scope_boxed()
            })
            .await
            .map_err(storage)?;
        let mut records = records;
        let next = if records.len() as i64 > limit {
            records.truncate(limit as usize);
            records.last().map(|record| Position {
                created_at_micros: record.created_at.timestamp_micros(),
                id: record.proposal_id.clone(),
            })
        } else {
            None
        };
        let mut out = Vec::with_capacity(records.len());
        for record in records {
            let own = signatures.remove(&record.instance_id).unwrap_or_default();
            out.push(self.open(stored(record, own))?);
        }
        Ok((out, next))
    }

    pub async fn append_signature(
        &self,
        guard: &SessionGuard,
        account_id: &str,
        instance_id: i64,
        signature: &AcceptedSignature,
    ) -> Result<RawProposal, CommonError> {
        let (mut conn, _timer) = self.conn("append_signature").await?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let now = Utc::now();
                let session = lock_session_share(conn, guard).await?;
                lock_active_account(conn, account_id, AccountLock::Share).await?;
                lock_instance(conn, account_id, instance_id, AccountLock::Share).await?;
                session.still_live()?;
                insert_signature(conn, instance_id, signature, now)
                    .await
                    .map_err(|error| match error {
                        DieselError::DatabaseError(DatabaseErrorKind::UniqueViolation, _) => {
                            TxError(CommonError::ProposalAlreadySigned)
                        }
                        DieselError::DatabaseError(DatabaseErrorKind::ForeignKeyViolation, _) => {
                            TxError(CommonError::ProposalNotFound)
                        }
                        other => TxError(storage(other)),
                    })?;
                load_instance(conn, instance_id)
                    .await?
                    .ok_or(TxError(CommonError::ProposalNotFound))
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
        .and_then(|proposal| self.open(proposal))
    }

    pub async fn delete_instances(&self, instance_ids: &[i64]) -> Result<(), CommonError> {
        if instance_ids.is_empty() {
            return Ok(());
        }
        let (mut conn, _timer) = self.conn("delete_instances").await?;
        diesel::delete(proposals::table.filter(proposals::instance_id.eq_any(instance_ids)))
            .execute(&mut conn)
            .await
            .map(|_| ())
            .map_err(storage)
    }

    pub async fn cancel(
        &self,
        guard: &SessionGuard,
        account_id: &str,
        instance_id: i64,
    ) -> Result<(), CommonError> {
        let (mut conn, _timer) = self.conn("cancel").await?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let session = lock_session_share(conn, guard).await?;
                lock_active_account(conn, account_id, AccountLock::Share).await?;
                lock_instance(conn, account_id, instance_id, AccountLock::Update).await?;
                let proposer: String = proposals::table
                    .filter(proposals::instance_id.eq(instance_id))
                    .select(proposals::proposer)
                    .first(conn)
                    .await?;
                if proposer != guard.signer_id {
                    return Err(TxError(CommonError::AuthorizationFailed));
                }
                session.still_live()?;
                diesel::delete(proposals::table.filter(proposals::instance_id.eq(instance_id)))
                    .execute(conn)
                    .await?;
                Ok(())
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
    }
}
