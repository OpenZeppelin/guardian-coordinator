use chrono::{DateTime, Utc};
use coordinator_network_api::{
    AcceptedSignature, AccountTarget, Admission, CommonError, Expiry, StoredProposal,
    StoredSignature,
};
use diesel::dsl::{InnerJoin, IntoBoxed};
use diesel::pg::Pg;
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
    /// Stored proposals read and observed per page when a refused create
    /// removes the account's inactive ones; the largest list page unless set.
    /// Not read from the environment: tests set a small page to reach
    /// several pages with few proposals.
    pub observation_page: Option<i64>,
}

impl ProposalLimits {
    /// The active proposals of an account one proposer may hold: half the
    /// cap, at least one. Only the proposer can cancel, so without a share
    /// one signer could fill the account and lock the others out until its
    /// proposals expire. Two signers together can still fill it. The share
    /// applies to single-signer accounts too: a proposal's snapshot holds the
    /// signers of one Stellar rule, not of the account, so it cannot show
    /// that nobody else could propose.
    pub fn per_proposer(&self) -> Option<i64> {
        self.max_active_per_account.map(|cap| (cap / 2).max(1))
    }
}

#[derive(Debug, Clone)]
pub struct AccountRow {
    pub address: String,
    pub settings: Value,
    pub created_at: DateTime<Utc>,
    pub paused_at: Option<DateTime<Utc>>,
    pub paused_reason: Option<String>,
    /// How many times the settings were replaced
    /// (`ProposalStore::replace_settings`); 0 after the first registration.
    pub settings_revision: i64,
}

pub type RawProposal = StoredProposal<Value, Value>;

/// The refusal of a create whose admitted expiry has passed by the time of
/// the insert. The create handler answers the family's refusal of such a
/// lifetime instead (`Proposals::proposal_lifetime_ended`), given the expiry
/// and the ledger it was judged by.
pub fn lifetime_ended() -> CommonError {
    CommonError::InvalidInput {
        detail: "the proposal's lifetime ended before it was stored".into(),
    }
}

/// What `ProposalStore::replace_settings` did, with the account's
/// `created_at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceOutcome {
    /// The stored settings were replaced.
    Replaced(DateTime<Utc>),
    /// The stored settings were the requested ones already (another
    /// registration replaced them first): only the registrant was recorded,
    /// as a registration with equal settings does.
    AlreadyStored(DateTime<Utc>),
}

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

/// A proposal row without its facts and payload: what membership needs.
/// Lists read these first and load facts and payloads only for the rows they
/// return (`list_visible`), or read facts alongside (`list_for_observation`).
#[derive(Queryable)]
struct HeadRecord {
    instance_id: i64,
    proposal_id: String,
    account_id: String,
    network: String,
    network_identity: String,
    proposer: String,
    snapshot: Value,
    created_at: DateTime<Utc>,
    created_at_ledger: Option<i64>,
    address: String,
}

impl HeadRecord {
    fn position(&self) -> Position {
        Position {
            created_at_micros: self.created_at.timestamp_micros(),
            id: self.proposal_id.clone(),
        }
    }

    fn with_body(self, facts: Value, payload: String) -> ProposalRecord {
        ProposalRecord {
            instance_id: self.instance_id,
            proposal_id: self.proposal_id,
            account_id: self.account_id,
            network: self.network,
            network_identity: self.network_identity,
            proposer: self.proposer,
            payload,
            facts,
            snapshot: self.snapshot,
            created_at: self.created_at,
            created_at_ledger: self.created_at_ledger,
            address: self.address,
        }
    }
}

type HeadColumns = (
    proposals::instance_id,
    proposals::proposal_id,
    proposals::account_id,
    proposals::network,
    proposals::network_identity,
    proposals::proposer,
    proposals::snapshot,
    proposals::created_at,
    proposals::created_at_ledger,
    accounts::address,
);

const HEAD_COLUMNS: HeadColumns = (
    proposals::instance_id,
    proposals::proposal_id,
    proposals::account_id,
    proposals::network,
    proposals::network_identity,
    proposals::proposer,
    proposals::snapshot,
    proposals::created_at,
    proposals::created_at_ledger,
    accounts::address,
);

/// Rows a list reads from storage at most per request, whatever its `limit`.
/// With an account holding more, one list could otherwise read every row of
/// an account whose operator raised or removed the cap. Ten times the
/// default cap of 100, so an account at the default cap, its expired rows not
/// yet deleted included, is read in one request. A list that reaches the
/// bound before its page is full returns what it found, with a cursor after
/// the last row it read. A non-member then gets empty pages with cursors,
/// and by following them learns the account's row count to within the
/// bound; below the bound it learns nothing.
pub const LIST_SCAN_BOUND: usize = 1_000;

/// Rows read per query while a list scans for visible proposals.
const LIST_SCAN_CHUNK: usize = 250;

/// One list page, built while rows are scanned in list order: up to `limit`
/// visible items, and where the next page starts.
struct PageScan<T> {
    limit: usize,
    found: Vec<(Position, T)>,
    scanned: usize,
    last_scanned: Option<Position>,
    more_visible: bool,
}

impl<T> PageScan<T> {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            found: Vec::new(),
            scanned: 0,
            last_scanned: None,
            more_visible: false,
        }
    }

    /// Takes the next row (`visible` is `None` for a row the caller cannot
    /// see); false once the page is decided, because a visible row follows a
    /// full page.
    fn row(&mut self, position: Position, visible: Option<T>) -> bool {
        if let Some(item) = visible {
            if self.found.len() == self.limit {
                self.more_visible = true;
                return false;
            }
            self.found.push((position.clone(), item));
        }
        self.scanned += 1;
        self.last_scanned = Some(position);
        true
    }

    /// The page and its cursor. The cursor follows the last item returned
    /// when another visible row follows it; when the scan stopped at
    /// `LIST_SCAN_BOUND` with rows left (`rows_left`), it follows the last
    /// row read, so the next request continues there. Otherwise the page is
    /// the last.
    fn finish(self, rows_left: bool) -> (Vec<T>, Option<Position>) {
        let next = if self.more_visible {
            self.found.last().map(|(position, _)| position.clone())
        } else if rows_left {
            self.last_scanned
        } else {
            None
        };
        (self.found.into_iter().map(|(_, item)| item).collect(), next)
    }
}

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

/// The facts and payloads of several proposals.
async fn load_bodies_of(
    conn: &mut AsyncPgConnection,
    instance_ids: &[i64],
) -> Result<std::collections::HashMap<i64, (Value, String)>, DieselError> {
    if instance_ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows: Vec<(i64, (Value, String))> = proposals::table
        .filter(proposals::instance_id.eq_any(instance_ids))
        .select((
            proposals::instance_id,
            (proposals::facts, proposals::payload),
        ))
        .load(conn)
        .await?;
    Ok(rows.into_iter().collect())
}

/// An account's proposals after `after` (creation time, id) in list order,
/// one row more than `limit` when more remain; the caller picks the columns.
fn page_query<'a>(
    account_id: &'a str,
    after: Option<(DateTime<Utc>, String)>,
    limit: i64,
) -> IntoBoxed<'a, InnerJoin<proposals::table, accounts::table>, Pg> {
    let mut query = proposals::table
        .inner_join(accounts::table)
        .filter(proposals::account_id.eq(account_id))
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
}

/// One page of heads: neither facts nor payloads, which can be large (a
/// Stellar auth entry), are read for rows the caller may not see.
async fn list_page(
    conn: &mut AsyncPgConnection,
    account_id: &str,
    after: Option<(DateTime<Utc>, String)>,
    limit: i64,
) -> Result<Vec<HeadRecord>, DieselError> {
    page_query(account_id, after, limit)
        .select(HEAD_COLUMNS)
        .load(conn)
        .await
}

/// The (creation time, id) key a list continues after.
fn cursor_after(after: Option<&Position>) -> Result<Option<(DateTime<Utc>, String)>, CommonError> {
    after
        .map(|position| {
            DateTime::from_timestamp_micros(position.created_at_micros)
                .map(|created| (created, position.id.clone()))
                .ok_or_else(|| CommonError::InvalidInput {
                    detail: "cursor time out of range".into(),
                })
        })
        .transpose()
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

    /// The `observation_page` of the limits this store was built with.
    pub fn observation_page(&self) -> Option<i64> {
        self.limits.observation_page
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

    fn open(&self, proposal: RawProposal) -> Result<RawProposal, CommonError> {
        self.open_columns(
            proposal,
            &[
                ProposalColumn::Facts,
                ProposalColumn::Snapshot,
                ProposalColumn::Payload,
            ],
        )
    }

    /// Opens the named columns of `proposal` and leaves the others as read.
    fn open_columns(
        &self,
        mut proposal: RawProposal,
        columns: &[ProposalColumn],
    ) -> Result<RawProposal, CommonError> {
        for &column in columns {
            let aad = Aad::Proposal {
                account_id: &proposal.account.account_id,
                proposal_id: &proposal.proposal_id,
                column,
            };
            match column {
                ProposalColumn::Facts => {
                    proposal.facts = self
                        .columns
                        .open_json(&aad, proposal.facts.take())
                        .map_err(storage)?;
                }
                ProposalColumn::Snapshot => {
                    proposal.snapshot = self
                        .columns
                        .open_json(&aad, proposal.snapshot.take())
                        .map_err(storage)?;
                }
                ProposalColumn::Payload => {
                    proposal.payload = self
                        .columns
                        .open_text(&aad, std::mem::take(&mut proposal.payload))
                        .map_err(storage)?;
                }
            }
        }
        Ok(proposal)
    }

    fn open_snapshot(&self, head: &mut HeadRecord) -> Result<(), CommonError> {
        let aad = Aad::Proposal {
            account_id: &head.account_id,
            proposal_id: &head.proposal_id,
            column: ProposalColumn::Snapshot,
        };
        head.snapshot = self
            .columns
            .open_json(&aad, head.snapshot.take())
            .map_err(storage)?;
        Ok(())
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

    /// Replaces a registered account's settings with `settings`, records the
    /// new registrant and increments the settings revision, when the
    /// revision is still `expected_revision`: the one read with the stored
    /// settings the family judged superseded. Stored settings that equal
    /// `settings` already are kept and only the registrant is recorded, as
    /// `register` does, also on a paused account, whatever the revision. A
    /// revision that changed since is `AccountSettingsConflict`, even when the
    /// settings were replaced back to the ones read; a paused account keeps
    /// its settings (`AccountPaused`). The account's proposals are left as
    /// they are.
    pub async fn replace_settings(
        &self,
        guard: &SessionGuard,
        account: &AccountTarget,
        expected_revision: i64,
        settings: Value,
    ) -> Result<ReplaceOutcome, CommonError> {
        let settings_aad = Aad::AccountSettings {
            account_id: &account.account_id,
        };
        let sealed = self
            .columns
            .seal_json(&settings_aad, &settings)
            .map_err(storage)?;
        let columns = &self.columns;
        let settings_aad = &settings_aad;
        let (mut conn, _timer) = self.conn("replace_settings").await?;
        conn.transaction::<_, TxError, _>(|conn| {
            async move {
                let now = Utc::now();
                let session = lock_session_share(conn, guard).await?;
                session.still_live()?;
                type Columns = (
                    Value,
                    DateTime<Utc>,
                    Option<DateTime<Utc>>,
                    Option<String>,
                    i64,
                );
                let row: Option<Columns> = accounts::table
                    .filter(accounts::account_id.eq(&account.account_id))
                    .select((
                        accounts::settings,
                        accounts::created_at,
                        accounts::paused_at,
                        accounts::paused_reason,
                        accounts::settings_revision,
                    ))
                    .for_update()
                    .first(conn)
                    .await
                    .optional()?;
                let (stored, created_at, paused_at, paused_reason, revision) =
                    row.ok_or(TxError(CommonError::AccountNotFound))?;
                let stored = columns
                    .open_json(settings_aad, stored)
                    .map_err(|error| TxError(storage(error)))?;
                if stored == settings {
                    // As `register` with equal settings: not gated by a pause.
                    session.still_live()?;
                    diesel::update(
                        accounts::table.filter(accounts::account_id.eq(&account.account_id)),
                    )
                    .set((
                        accounts::registered_by.eq(&guard.signer_id),
                        accounts::updated_at.eq(now),
                    ))
                    .execute(conn)
                    .await?;
                    return Ok(ReplaceOutcome::AlreadyStored(created_at));
                }
                if revision != expected_revision {
                    return Err(TxError(CommonError::AccountSettingsConflict));
                }
                // Checked again after the account lock, as the other writes do.
                session.still_live()?;
                if let Some(paused_at) = paused_at {
                    return Err(TxError(CommonError::AccountPaused {
                        paused_at,
                        paused_reason,
                    }));
                }
                diesel::update(
                    accounts::table.filter(accounts::account_id.eq(&account.account_id)),
                )
                .set((
                    accounts::settings.eq(&sealed),
                    accounts::registered_by.eq(&guard.signer_id),
                    accounts::updated_at.eq(now),
                    accounts::settings_revision.eq(revision + 1),
                ))
                .execute(conn)
                .await?;
                Ok(ReplaceOutcome::Replaced(created_at))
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
            i64,
        );
        let row: Option<Columns> = accounts::table
            .filter(accounts::account_id.eq(account_id))
            .select((
                accounts::address,
                accounts::settings,
                accounts::created_at,
                accounts::paused_at,
                accounts::paused_reason,
                accounts::settings_revision,
            ))
            .first(&mut conn)
            .await
            .optional()
            .map_err(storage)?;
        row.map(
            |(address, settings, created_at, paused_at, paused_reason, settings_revision)| {
                Ok(AccountRow {
                    address,
                    settings: self
                        .columns
                        .open_json(&Aad::AccountSettings { account_id }, settings)
                        .map_err(storage)?,
                    created_at,
                    paused_at,
                    paused_reason,
                    settings_revision,
                })
            },
        )
        .transpose()
    }

    /// Stores a proposal, or returns the stored one with its id, and says
    /// how many expired rows of the account it deleted on the way (they are
    /// deleted also when an existing proposal is returned; a refusal deletes
    /// nothing). An id stored under another network identity is refused with
    /// `ProposalNetworkConflict`, and that row is left as it is. A new
    /// proposal whose admitted expiry has passed is refused with
    /// `lifetime_ended()`. `max_observation_keys` is the family's
    /// `Proposals::MAX_OBSERVATION_KEYS_PER_ACCOUNT`, `reset_margin_ledgers`
    /// its `Proposals::RESET_MARGIN_LEDGERS`.
    pub async fn create(
        &self,
        guard: &SessionGuard,
        account: &AccountTarget,
        proposer_kind: &str,
        admission: Admission<Value, Value>,
        max_observation_keys: Option<usize>,
        reset_margin_ledgers: Option<i64>,
    ) -> Result<(CreateOutcome, u64), CommonError> {
        let limit = self.limits.max_active_per_account;
        let share = self.limits.per_proposer();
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
                let session = lock_session_share(conn, guard).await?;
                lock_active_account(conn, &account.account_id, AccountLock::Update).await?;
                // Read once both locks are held: creates for one account wait
                // for each other here, and a clock read before the wait would
                // judge expiry by a time that has already passed.
                let now = Utc::now();
                let now_ms = now.timestamp_millis();
                // Every expired row of the account goes before the cap is
                // counted, not only one with this id: expired rows do not
                // count against the cap, so short-lived proposals created in
                // a loop would otherwise pile up until the sweep. Expiry is
                // judged as the count below judges it, and, as the sweep
                // does, only rows of the network identity in use are deleted.
                let current_rows = proposals::table
                    .filter(proposals::account_id.eq(&account.account_id))
                    .filter(proposals::network_identity.eq(&admission.network_identity));
                let expired: Vec<String> = match (&admission.expiry, admission.observed_ledger) {
                    (Expiry::UnixMs(_), _) => {
                        diesel::delete(current_rows.filter(proposals::expires_at_ms.le(now_ms)))
                            .returning(proposals::proposal_id)
                            .get_results(conn)
                            .await?
                    }
                    (Expiry::Ledger(_), Some(latest)) => {
                        diesel::delete(current_rows.filter(proposals::expires_at_ledger.le(latest)))
                            .returning(proposals::proposal_id)
                            .get_results(conn)
                            .await?
                    }
                    (Expiry::Ledger(_), None) => Vec::new(),
                };
                let deleted = expired.len() as u64;
                let replaced = expired.contains(&admission.proposal_id);
                let existing: Option<ProposalRecord> = proposals::table
                    .inner_join(accounts::table)
                    .filter(proposals::account_id.eq(&account.account_id))
                    .filter(proposals::proposal_id.eq(&admission.proposal_id))
                    .select(PROPOSAL_COLUMNS)
                    .first(conn)
                    .await
                    .optional()?;
                if let Some(record) = existing {
                    // A row of another network identity (the network was
                    // configured with another identity when it was stored) is
                    // absent to every read under this one, so it is not
                    // returned. It is kept, as the cleanup above keeps it, and
                    // still holds the id, so the create is refused.
                    if record.network_identity != admission.network_identity {
                        return Err(TxError(CommonError::ProposalNetworkConflict));
                    }
                    // Returning commits the delete above, so the session must
                    // still be live, as for the insert below.
                    session.still_live()?;
                    return Ok((
                        CreateOutcome::Existing(assemble(conn, record).await?),
                        deleted,
                    ));
                }
                // The family set the expiry when it admitted the request, and
                // a create can wait for the account lock or be attempted again
                // after the handler removed inactive proposals, which reads
                // the chain and takes time. A lifetime that has ended by now
                // is refused, judged as the cleanup above judges stored rows
                // (by the clock read after the locks, or by the admission's
                // observed ledger, which the handler raises to the latest
                // ledger its cleanup observed), so no proposal is stored
                // already expired. Without an observed ledger nothing is
                // judged by ledger.
                let ended = match (&admission.expiry, admission.observed_ledger) {
                    (Expiry::UnixMs(ms), _) => *ms <= now_ms,
                    (Expiry::Ledger(ledger), Some(latest)) => i64::from(*ledger) <= latest,
                    (Expiry::Ledger(_), None) => false,
                };
                if ended {
                    return Err(TxError(lifetime_ended()));
                }
                let unexpired = || {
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
                    counted
                };
                // The rows the cap and the share count: unexpired ones,
                // except those the family reports absent because their
                // creation ledger is more than its reset margin above the
                // ledger this create is judged by (a network reset; DESIGN.md,
                // Deletion evidence). No request can see, approve or cancel
                // them, so they do not refuse new proposals; they are kept
                // all the same. A row without a creation ledger counts, and
                // without an observed ledger every unexpired row counts.
                let counted = || {
                    let rows = unexpired();
                    match (reset_margin_ledgers, admission.observed_ledger) {
                        (Some(margin), Some(latest)) => rows.filter(
                            proposals::created_at_ledger
                                .is_null()
                                .or(proposals::created_at_ledger.le(latest.saturating_add(margin))),
                        ),
                        _ => rows,
                    }
                };
                if let (Some(limit), Some(share)) = (limit, share) {
                    let active: i64 = counted().count().get_result(conn).await?;
                    if active >= limit {
                        return Err(TxError(CommonError::PendingProposalsLimit));
                    }
                    // The proposer's share, under the same lock, so concurrent
                    // creates of one signer cannot pass it either.
                    let own: i64 = counted()
                        .filter(proposals::proposer.eq(&admission.first_signature.signer_id))
                        .count()
                        .get_result(conn)
                        .await?;
                    if own >= share {
                        return Err(TxError(CommonError::PendingProposalsLimit));
                    }
                }
                // The family's limits on distinct observation keys, under the
                // same lock and expiry rule, with or without a cap. One
                // proposer's active proposals may span at most half the
                // limit (at least one), and the account's at most the limit.
                // A create in a key the proposer already holds is never
                // refused by them. Any other key needs the proposer to span
                // fewer than its share, whether or not another proposer
                // opened that key: the proposer chooses the key and only it
                // can cancel, so otherwise one signer could hold every key
                // and keep the others from opening theirs for as long as it
                // replaces its proposals. Two signers together can still
                // fill them. A key new to the account also needs the account
                // to hold fewer than the limit. Both refusals are the same
                // answer, so their order is not visible; the proposer's keys
                // come first because they alone settle the common case.
                // Rows without a key (created before the column existed, or
                // by a replica on the previous release) are not counted;
                // they expire within a proposal's longest lifetime. Rows
                // hidden after a network reset are counted here, unlike for
                // the cap: `observe` still reads the chain for them.
                if let (Some(max_keys), Some(key)) =
                    (max_observation_keys, &admission.observation_key)
                {
                    let own_keys: Vec<Option<Vec<u8>>> = unexpired()
                        .filter(proposals::proposer.eq(&admission.first_signature.signer_id))
                        .filter(proposals::observation_key.is_not_null())
                        .select(proposals::observation_key)
                        .distinct()
                        .load(conn)
                        .await?;
                    if !own_keys.iter().flatten().any(|held| held == key) {
                        if own_keys.len() >= (max_keys / 2).max(1) {
                            return Err(TxError(CommonError::PendingProposalsLimit));
                        }
                        let keys: Vec<Option<Vec<u8>>> = unexpired()
                            .filter(proposals::observation_key.is_not_null())
                            .select(proposals::observation_key)
                            .distinct()
                            .load(conn)
                            .await?;
                        if !keys.iter().flatten().any(|held| held == key) && keys.len() >= max_keys
                        {
                            return Err(TxError(CommonError::PendingProposalsLimit));
                        }
                    }
                }
                let (expires_at_ledger, expires_at_ms) = match admission.expiry {
                    Expiry::Ledger(ledger) => (Some(i64::from(ledger)), None),
                    Expiry::UnixMs(ms) => (None, Some(ms)),
                };
                session.still_live()?;
                // A clock expiry is checked once more against the clock right
                // before the insert, as the session is: the statements since
                // the check above take time too. A ledger expiry needs no
                // second check: the ledger judged by does not move within the
                // transaction.
                if let Expiry::UnixMs(ms) = admission.expiry
                    && ms <= Utc::now().timestamp_millis()
                {
                    return Err(TxError(lifetime_ended()));
                }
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
                        proposals::observation_key.eq(&admission.observation_key),
                    ))
                    .returning(proposals::instance_id)
                    .get_result(conn)
                    .await?;
                insert_signature(conn, instance_id, &admission.first_signature, now).await?;
                let created = load_instance(conn, instance_id)
                    .await?
                    .ok_or(TxError(CommonError::ProposalNotFound))?;
                let outcome = if replaced {
                    CreateOutcome::Replaced(created)
                } else {
                    CreateOutcome::Created(created)
                };
                Ok((outcome, deleted))
            }
            .scope_boxed()
        })
        .await
        .map_err(|TxError(error)| error)
        .and_then(|(outcome, deleted)| {
            let outcome = match outcome {
                CreateOutcome::Created(proposal) => CreateOutcome::Created(self.open(proposal)?),
                CreateOutcome::Replaced(proposal) => CreateOutcome::Replaced(self.open(proposal)?),
                CreateOutcome::Existing(proposal) => CreateOutcome::Existing(self.open(proposal)?),
            };
            Ok((outcome, deleted))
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

    /// One page of the account's proposals that `visible` accepts, in
    /// creation order after `after`: up to `limit` of them, and the position
    /// to continue from (`PageScan::finish`). `visible` sees only a row's
    /// proposal id and opened snapshot; a row it refuses is never returned,
    /// and its facts, payload and signatures are not read or opened, so the
    /// page and its cursor depend only on the rows the caller can see. At
    /// most `LIST_SCAN_BOUND` rows are read.
    pub async fn list_visible(
        &self,
        account_id: &str,
        after: Option<&Position>,
        limit: i64,
        visible: impl Fn(&str, &Value) -> bool + Send + Sync,
    ) -> Result<(Vec<RawProposal>, Option<Position>), CommonError> {
        let after = cursor_after(after)?;
        let limit = usize::try_from(limit).map_err(|_| CommonError::InvalidInput {
            detail: "limit out of range".into(),
        })?;
        let visible = &visible;
        let (mut conn, _timer) = self.conn("list").await?;
        // One snapshot for the scan, the facts and payloads and the
        // signatures, as in `load`. What runs inside it besides queries is
        // opening snapshots and the membership check, both quick and local.
        let (heads, next, mut bodies, mut signatures) = conn
            .build_transaction()
            .read_only()
            .repeatable_read()
            .run(|conn| {
                async move {
                    let mut scan = PageScan::new(limit);
                    let mut from = after;
                    let rows_left = loop {
                        let take = LIST_SCAN_CHUNK.min(LIST_SCAN_BOUND - scan.scanned);
                        let mut rows =
                            list_page(conn, account_id, from.take(), take as i64).await?;
                        let more = rows.len() > take;
                        rows.truncate(take);
                        let mut decided = false;
                        for mut head in rows {
                            self.open_snapshot(&mut head).map_err(TxError)?;
                            let position = head.position();
                            let key = (head.created_at, head.proposal_id.clone());
                            let shown = visible(&head.proposal_id, &head.snapshot).then_some(head);
                            if !scan.row(position, shown) {
                                decided = true;
                                break;
                            }
                            from = Some(key);
                        }
                        if decided || !more {
                            break false;
                        }
                        if scan.scanned >= LIST_SCAN_BOUND {
                            break true;
                        }
                    };
                    let (heads, next) = scan.finish(rows_left);
                    let ids: Vec<i64> = heads.iter().map(|head| head.instance_id).collect();
                    let bodies = load_bodies_of(conn, &ids).await?;
                    let signatures = load_signatures_of(conn, &ids).await?;
                    Ok::<_, TxError>((heads, next, bodies, signatures))
                }
                .scope_boxed()
            })
            .await
            .map_err(|TxError(error)| error)?;
        let mut out = Vec::with_capacity(heads.len());
        for head in heads {
            let (facts, payload) = bodies.remove(&head.instance_id).unwrap_or_default();
            let own = signatures.remove(&head.instance_id).unwrap_or_default();
            let proposal = stored(head.with_body(facts, payload), own);
            out.push(
                self.open_columns(proposal, &[ProposalColumn::Facts, ProposalColumn::Payload])?,
            );
        }
        Ok((out, next))
    }

    /// One page of the account's stored proposals, every row whatever its
    /// snapshot, in creation order after `after`, and the position to
    /// continue from when more remain. For deciding which rows are inactive:
    /// the proposals come without their payload (empty) and signatures.
    pub async fn list_for_observation(
        &self,
        account_id: &str,
        after: Option<&Position>,
        limit: i64,
    ) -> Result<(Vec<RawProposal>, Option<Position>), CommonError> {
        let after = cursor_after(after)?;
        let (mut conn, _timer) = self.conn("list_for_observation").await?;
        // Facts with every row: each family's `observe` reads them.
        let mut heads: Vec<(HeadRecord, Value)> = page_query(account_id, after, limit)
            .select((HEAD_COLUMNS, proposals::facts))
            .load(&mut conn)
            .await
            .map_err(storage)?;
        let next = if heads.len() as i64 > limit {
            heads.truncate(limit as usize);
            heads.last().map(|(head, _)| head.position())
        } else {
            None
        };
        heads
            .into_iter()
            .map(|(head, facts)| {
                let proposal = stored(head.with_body(facts, String::new()), Vec::new());
                self.open_columns(proposal, &[ProposalColumn::Facts, ProposalColumn::Snapshot])
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|page| (page, next))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn at(n: i64) -> Position {
        Position {
            created_at_micros: n,
            id: format!("p{n}"),
        }
    }

    /// Scans rows 0.. in order, `visible` deciding which the caller sees,
    /// until the page is decided or the rows run out.
    fn scan(limit: usize, rows: i64, visible: impl Fn(i64) -> bool) -> (PageScan<i64>, bool) {
        let mut scan = PageScan::new(limit);
        for n in 0..rows {
            if !scan.row(at(n), visible(n).then_some(n)) {
                return (scan, true);
            }
        }
        (scan, false)
    }

    #[test]
    fn a_full_page_continues_after_its_last_item_only_when_a_visible_row_follows() {
        let (page, decided) = scan(2, 10, |n| n % 3 == 0);
        assert!(decided, "the third visible row decides the page");
        assert_eq!(page.finish(true), (vec![0, 3], Some(at(3))));

        let (page, decided) = scan(2, 10, |n| n == 1 || n == 4);
        assert!(!decided);
        assert_eq!(
            page.finish(false),
            (vec![1, 4], None),
            "rows the caller cannot see after a full page add no cursor"
        );
    }

    #[test]
    fn a_caller_who_sees_nothing_gets_an_empty_last_page() {
        let (page, _) = scan(1, 50, |_| false);
        assert_eq!(page.finish(false), (vec![], None));
    }

    #[test]
    fn a_scan_stopped_at_the_bound_continues_after_the_last_row_read() {
        let (page, decided) = scan(5, 8, |n| n == 2);
        assert!(!decided);
        assert_eq!(page.scanned, 8);
        assert_eq!(page.finish(true), (vec![2], Some(at(7))));

        let (page, _) = scan(5, 8, |_| false);
        assert_eq!(page.finish(true), (vec![], Some(at(7))));
    }

    #[test]
    fn the_scan_bound_covers_twice_the_default_cap_and_one_chunk() {
        // The default cap, and as many expired rows not yet deleted.
        const _: () = assert!(LIST_SCAN_BOUND >= 2 * 100);
        const _: () = assert!(LIST_SCAN_BOUND >= LIST_SCAN_CHUNK);
    }
}
