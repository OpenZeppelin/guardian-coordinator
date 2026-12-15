use crate::auth::handlers::ClientKey;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::Utc;
use coordinator_network_api::access::{
    acting_signer, require_member, require_proposer, require_session_member,
};
use coordinator_network_api::telemetry;
use coordinator_network_api::{
    AccountTarget, Actor, CommonError, Liveness, Proposals, SnapshotView, Stored, StoredProposal,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::store::{self, CreateOutcome, RawProposal, ReplaceOutcome};
use crate::auth::cookie::{cookie_name, read_cookie};
use crate::auth::guard::SessionGuard;
use crate::auth::handlers::{FamilyState, no_store};
use crate::auth::store::SessionRecord;
use crate::cursor::Position;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::secret::session_digest;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountQuery {
    pub account_id: String,
}

/// Proposals per list page by default, equal to the default per-account cap
/// (`GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT`). Pages count proposals the
/// session can see, expired ones not yet removed included (they are then
/// left out of the response), so a page can be short while more follow:
/// clients read until `next_cursor` is null.
pub const DEFAULT_PROPOSAL_PAGE: i64 = 100;
pub const MAX_PROPOSAL_PAGE: i64 = 500;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    pub account_id: String,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApproveRequest<S> {
    pub account_id: String,
    pub signer_id: String,
    pub signature: S,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelRequest {
    pub account_id: String,
    pub signer_id: String,
}

#[derive(Debug, Serialize)]
pub struct RegisterResponse<D> {
    pub account_id: String,
    pub network: String,
    pub account_address: String,
    #[serde(flatten)]
    pub details: D,
    pub created_at: i64,
}

struct Authenticated {
    session: SessionRecord,
    token_hash: [u8; 32],
    account_network: String,
}

impl Authenticated {
    fn actor<N: Proposals>(
        &self,
        state: &FamilyState<N>,
        signer_id: &str,
    ) -> Result<Actor, ApiError> {
        let actor = acting_signer(Some(&self.session.signers), signer_id)?;
        self.on_account_network(state)?;
        Ok(actor)
    }

    fn reader<N: Proposals>(self, state: &FamilyState<N>) -> Result<SessionRecord, ApiError> {
        self.on_account_network(state)?;
        Ok(self.session)
    }

    fn on_account_network<N: Proposals>(&self, state: &FamilyState<N>) -> Result<(), ApiError> {
        if self.session.network == self.account_network {
            return Ok(());
        }
        Err(state
            .network
            .session_network_mismatch(&self.session.network, &self.account_network)
            .into())
    }

    fn guard<N: Proposals>(&self, actor: &Actor) -> SessionGuard {
        SessionGuard {
            family: N::FAMILY,
            network: self.session.network.clone(),
            token_hash: self.token_hash,
            signer_id: actor.signer_id.clone(),
        }
    }
}

async fn authenticate<N: Proposals>(
    state: &FamilyState<N>,
    headers: &HeaderMap,
    network: &str,
) -> Result<Authenticated, ApiError> {
    let name = cookie_name(N::FAMILY, network, state.config.secure_cookies);
    let token = read_cookie(headers, &name).ok_or(CommonError::AuthenticationFailed)?;
    let token_hash = session_digest(&token);
    let session = state
        .store
        .session_by_token(N::FAMILY, &token_hash, Utc::now())
        .await?
        .ok_or(CommonError::AuthenticationFailed)?;
    Ok(Authenticated {
        session,
        token_hash,
        account_network: network.to_owned(),
    })
}

async fn require_registered<N: Proposals>(
    state: &FamilyState<N>,
    account: &AccountTarget,
) -> Result<N::AccountSettings, ApiError> {
    let row = state
        .proposals
        .account(&account.account_id)
        .await?
        .ok_or(CommonError::AccountNotFound)?;
    serde_json::from_value(row.settings).map_err(|e| {
        CommonError::StorageError {
            detail: format!("stored account settings cannot be decoded: {e}"),
        }
        .into()
    })
}

fn decode<N: Proposals>(raw: RawProposal) -> Result<Stored<N>, CommonError> {
    let corrupt = |e: serde_json::Error| CommonError::StorageError {
        detail: format!("stored proposal cannot be decoded: {e}"),
    };
    Ok(StoredProposal {
        facts: serde_json::from_value(raw.facts).map_err(corrupt)?,
        snapshot: serde_json::from_value(raw.snapshot).map_err(corrupt)?,
        instance_id: raw.instance_id,
        proposal_id: raw.proposal_id,
        account: raw.account,
        network_identity: raw.network_identity,
        proposer: raw.proposer,
        payload: raw.payload,
        created_at_ms: raw.created_at_ms,
        created_at_ledger: raw.created_at_ledger,
        signatures: raw.signatures,
    })
}

fn require_actor_member<N: Proposals>(proposal: &Stored<N>, actor: &Actor) -> Result<(), ApiError> {
    Ok(require_member(&proposal.snapshot.members(), actor)?)
}

fn require_session_member_of<N: Proposals>(
    proposal: &Stored<N>,
    session: &SessionRecord,
) -> Result<(), ApiError> {
    require_session_member(&proposal.snapshot.members(), &session.signers)?;
    Ok(())
}

/// To a caller who is not a member, a proposal is indistinguishable from one
/// that does not exist: `404 proposal_not_found`, never `403`, so proposal ids
/// cannot be probed by accounts that do not hold them.
fn hidden_from_non_members(membership: Result<(), ApiError>) -> Result<(), ApiError> {
    membership.map_err(|_| CommonError::ProposalNotFound.into())
}

/// Loads a stored proposal, runs `authorize` on it as stored, and only then
/// asks the chain whether it is still active, deleting it when it expired or
/// was consumed. A caller who may not act on the proposal therefore causes no
/// RPC call and no deletion.
async fn load_active<N: Proposals>(
    state: &FamilyState<N>,
    account: &AccountTarget,
    proposal_id: &str,
    authorize: impl FnOnce(&Stored<N>) -> Result<(), ApiError>,
) -> Result<(Stored<N>, Option<i64>), ApiError> {
    let raw = state
        .proposals
        .load(&account.account_id, proposal_id)
        .await?
        .ok_or(CommonError::ProposalNotFound)?;
    let proposal = decode::<N>(raw)?;
    authorize(&proposal)?;
    let observation = state
        .network
        .observe(&account.network, &[&proposal])
        .await
        .inspect_err(|_| telemetry::lifecycle_read_refused(N::FAMILY))?;
    match observation.states.first() {
        Some(Liveness::Active) => Ok((proposal, observation.observed_ledger)),
        Some(liveness @ (Liveness::Expired | Liveness::Consumed)) => {
            state
                .proposals
                .delete_instances(&[proposal.instance_id])
                .await?;
            telemetry::proposals_deleted(N::FAMILY, deletion_reason(liveness), 1);
            Err(CommonError::ProposalNotFound.into())
        }
        Some(Liveness::Absent) => Err(CommonError::ProposalNotFound.into()),
        None => Err(CommonError::RpcValidationFailed.into()),
    }
}

fn deletion_reason(liveness: &Liveness) -> telemetry::DeletionReason {
    match liveness {
        Liveness::Consumed => telemetry::DeletionReason::Consumed,
        Liveness::Expired | Liveness::Active | Liveness::Absent => {
            telemetry::DeletionReason::Expired
        }
    }
}

fn json_response(value: Value) -> Response {
    no_store(Json(value).into_response())
}

fn typed<T: Serialize>(value: T) -> Response {
    no_store(Json(value).into_response())
}

async fn register<N: Proposals>(
    State(state): State<FamilyState<N>>,
    Extension(client): Extension<ClientKey>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<N::RegisterRequest>,
) -> Result<Response, ApiError> {
    let (account, signer_raw) = state.network.register_target(&body)?;
    let acting = state.network.parse_acting_signer(&signer_raw)?;
    let auth = authenticate(&state, &headers, &account.network).await?;
    state
        .limits
        .check_register(&client, auth.session.session_id, &account.account_id)?;
    let actor = auth.actor(&state, &acting)?;
    let guard = auth.guard::<N>(&actor);
    // The stored settings are read before the chain checks, so a replacement
    // judges and replaces only the settings this request saw: a row another
    // registration changed after this read is not replaced by it.
    let stored = state.proposals.account(&account.account_id).await?;
    let registration = state.network.register(&account, &actor, body).await?;
    let settings =
        serde_json::to_value(&registration.settings).map_err(|e| CommonError::StorageError {
            detail: e.to_string(),
        })?;
    let created_at = match stored {
        Some(row) if row.settings != settings => {
            replace_superseded(
                &state,
                &guard,
                &account,
                row,
                settings,
                registration.read_at,
            )
            .await?
        }
        // A new account, or the stored settings: an ordinary registration,
        // whose `account_settings_conflict` (the settings changed since they
        // were read) is the answer.
        _ => state.proposals.register(&guard, &account, settings).await?,
    };
    Ok(typed(RegisterResponse {
        account_id: account.account_id,
        network: account.network,
        account_address: account.address,
        details: registration.details,
        created_at: created_at.timestamp_millis(),
    }))
}

/// A registration whose settings differ from `row`, the stored ones read
/// before the family's chain checks, which accepted these settings for the
/// account: the stored settings are replaced when the family judges them
/// superseded on chain, at the block number the registration read
/// (`read_at`), and the settings revision is still the one read with them;
/// otherwise it is `account_settings_conflict`. Settings another
/// registration stored meanwhile that equal these are an ordinary
/// registration. The chain is read outside the store's transaction.
/// Proposals stored under the previous settings are not deleted or
/// changed: their recorded signers still see, approve and cancel them, they
/// count against the account's limits until they expire, are cancelled or
/// their nonce is used, and (EVM) they cannot execute while their validator
/// is not installed.
async fn replace_superseded<N: Proposals>(
    state: &FamilyState<N>,
    guard: &SessionGuard,
    account: &AccountTarget,
    row: store::AccountRow,
    settings: Value,
    read_at: Option<u64>,
) -> Result<chrono::DateTime<Utc>, ApiError> {
    let stored: N::AccountSettings =
        serde_json::from_value(row.settings).map_err(|e| CommonError::StorageError {
            detail: format!("stored account settings cannot be decoded: {e}"),
        })?;
    if !state
        .network
        .settings_superseded(account, &stored, read_at)
        .await?
    {
        return Err(CommonError::AccountSettingsConflict.into());
    }
    match state
        .proposals
        .replace_settings(guard, account, row.settings_revision, settings)
        .await?
    {
        ReplaceOutcome::Replaced(created_at) => {
            tracing::info!(
                account_id = %account.account_id,
                "account settings replaced: the stored ones no longer hold on chain"
            );
            Ok(created_at)
        }
        ReplaceOutcome::AlreadyStored(created_at) => Ok(created_at),
    }
}

async fn create<N: Proposals>(
    State(state): State<FamilyState<N>>,
    Extension(client): Extension<ClientKey>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<N::CreateRequest>,
) -> Result<Response, ApiError> {
    let (account, signer_raw) = state.network.create_target(&body)?;
    let acting = state.network.parse_acting_signer(&signer_raw)?;
    let auth = authenticate(&state, &headers, &account.network).await?;
    state
        .limits
        .check_proposal_write(&client, auth.session.session_id)?;
    let actor = auth.actor(&state, &acting)?;
    let guard = auth.guard::<N>(&actor);
    let settings = require_registered(&state, &account).await?;
    let admission = state
        .network
        .admit(&account, &settings, &actor, body)
        .await?;
    // A digest the server derives at challenge issue from a random nonce can
    // be named here only after its challenge exists, and approvals sign what
    // create stores, so this one check keeps any approval from being a
    // sign-in proof. It runs after admission, which authorized the caller.
    if let Some(digest) = state.network.approval_digest(&admission.facts)
        && state
            .store
            .sign_in_digest_unconsumed(N::FAMILY, &digest)
            .await?
    {
        return Err(state.network.approval_digest_is_sign_in().into());
    }
    let encode = |value: Result<Value, serde_json::Error>| {
        value.map_err(|e| CommonError::StorageError {
            detail: e.to_string(),
        })
    };
    let raw_admission = coordinator_network_api::Admission {
        facts: encode(serde_json::to_value(&admission.facts))?,
        snapshot: encode(serde_json::to_value(&admission.snapshot))?,
        proposal_id: admission.proposal_id,
        network_identity: admission.network_identity,
        payload: admission.payload,
        expiry: admission.expiry,
        created_at_ledger: admission.created_at_ledger,
        first_signature: admission.first_signature,
        observed_ledger: admission.observed_ledger,
        observation_key: admission.observation_key,
    };
    let requested_payload = raw_admission.payload.clone();
    let (expiry, admitted) = (raw_admission.expiry, raw_admission.observed_ledger);
    // Judged by `observed_ledger`: the admitted one, or a later one a cleanup
    // page observed.
    let attempt = |observed_ledger: Option<i64>| {
        let admission = coordinator_network_api::Admission {
            observed_ledger,
            ..raw_admission.clone()
        };
        state.proposals.create(
            &guard,
            &account,
            &actor.signer_kind,
            admission,
            N::MAX_OBSERVATION_KEYS_PER_ACCOUNT,
            N::RESET_MARGIN_LEDGERS,
        )
    };
    let (created, observed) = match attempt(admitted).await {
        // The cap, the proposer's share and the family's limit on distinct
        // observation keys count stored proposals not yet expired, including
        // ones executed on chain that no list has observed. Remove
        // those, as a list would, trying again until the create fits or no
        // page is left.
        Err(CommonError::PendingProposalsLimit) => {
            prune_inactive(&state, &account, admitted, attempt).await
        }
        other => (other, admitted),
    };
    let (outcome, expired) = created.map_err(|error| -> ApiError {
        if error == store::lifetime_ended() {
            state
                .network
                .proposal_lifetime_ended(expiry, observed)
                .into()
        } else {
            error.into()
        }
    })?;
    // The account's expired rows the create deleted, a replaced one included.
    telemetry::proposals_deleted(N::FAMILY, telemetry::DeletionReason::Expired, expired);
    let proposal = match outcome {
        CreateOutcome::Created(raw) | CreateOutcome::Replaced(raw) => decode::<N>(raw)?,
        CreateOutcome::Existing(raw) => {
            let existing = decode::<N>(raw)?;
            require_actor_member::<N>(&existing, &actor)?;
            // The id commits to what is signed, not to the payload a client
            // shows. A create that describes the same id differently is
            // refused instead of answered with the stored proposal, so a
            // caller never takes another payload for its own. (Its signature
            // is not added: approve adds a signature to an existing proposal.)
            if existing.payload != requested_payload {
                return Err(CommonError::ProposalPayloadConflict.into());
            }
            existing
        }
    };
    Ok(typed(state.network.proposal_view(&proposal, observed)))
}

/// Removes the account's stored proposals the chain shows as expired or
/// consumed, one page at a time in creation order, for a create the cap, the
/// proposer's share or the family's limit on distinct observation keys
/// refused, and tries the create again
/// (`retry_after_pages`). Answers the last attempt's result, or the refusal,
/// with the ledger the create was last judged by (`admitted` unless a page
/// observed a later one).
///
/// Unless the create succeeded, a cleanup that read more than one page
/// pauses the account's next one (`RateLimits::prune_allowed`), whether or
/// not it removed anything, and also when a failed read or another answer
/// ended it early. After a cleanup that read every page, one right after would
/// find at most what the chain did in between. Creates at a large cap of
/// active proposals thus cannot drive repeated full-account RPC reads. A
/// one-page account (the default cap) is never paused: its cleanup costs what
/// a list costs, and a create right after an execution must see it.
async fn prune_inactive<N, F, Fut>(
    state: &FamilyState<N>,
    account: &AccountTarget,
    admitted: Option<i64>,
    attempt: F,
) -> (Result<(CreateOutcome, u64), CommonError>, Option<i64>)
where
    N: Proposals,
    F: Fn(Option<i64>) -> Fut,
    Fut: Future<Output = Result<(CreateOutcome, u64), CommonError>>,
{
    if !state.limits.prune_allowed(&account.account_id) {
        return (Err(CommonError::PendingProposalsLimit), admitted);
    }
    let page_size = state
        .proposals
        .observation_page()
        .unwrap_or(MAX_PROPOSAL_PAGE);
    let retried = retry_after_pages(
        admitted,
        |after: Option<Position>| async move {
            prune_page(state, account, after.as_ref(), page_size).await
        },
        attempt,
    )
    .await;
    if retried.pages > 1 && retried.answer.is_err() {
        state.limits.prune_left_create_refused(&account.account_id);
    }
    (retried.answer, retried.ledger)
}

/// What one cleanup page did.
struct Pruned<P> {
    /// Whether it deleted any proposal.
    removed: bool,
    /// The ledger its observation read; none when the family has no ledgers
    /// or the page observed nothing.
    observed_ledger: Option<i64>,
    /// Where the next page starts; none after the last page.
    next: Option<P>,
}

struct Retried<T> {
    answer: Result<T, CommonError>,
    /// The latest ledger seen: the one the answering attempt was judged by.
    ledger: Option<i64>,
    /// Pages read.
    pages: u32,
}

/// Reads cleanup pages (`page`, from the start and then from each page's
/// `next`) and tries the create again (`attempt`) after each page that
/// removed any proposal, and once after the last page if it removed none:
/// another request (a list, a cancel) may have removed what held the create
/// back after the first refusal, so this cleanup found nothing left to
/// remove although the create now fits. It stops at the first
/// attempt that is not refused by a limit and answers it, so a create that
/// fits after one page reads no further, while a page that frees only other
/// proposers' slots, or removes proposals whose observation key other active
/// proposals still hold, does not end it. When no page is left, the refusal
/// is answered. Best effort: a failed read or delete (`page` answers `None`) ends
/// the cleanup with the refusal and no further attempt.
///
/// Each attempt is judged by the latest ledger seen so far: the admitted one,
/// raised to any later ledger a page observed, so a lifetime that ended
/// during the cleanup is refused as the cleanup would judge a stored
/// proposal. A family without ledgers (`admitted` is none) passes none.
async fn retry_after_pages<P, T, Page, PageFut, Attempt, AttemptFut>(
    admitted: Option<i64>,
    mut page: Page,
    attempt: Attempt,
) -> Retried<T>
where
    Page: FnMut(Option<P>) -> PageFut,
    PageFut: Future<Output = Option<Pruned<P>>>,
    Attempt: Fn(Option<i64>) -> AttemptFut,
    AttemptFut: Future<Output = Result<T, CommonError>>,
{
    let mut after = None;
    let mut ledger = admitted;
    let mut pages = 0;
    let answer = loop {
        let Some(pruned) = page(after.take()).await else {
            break Err(CommonError::PendingProposalsLimit);
        };
        pages += 1;
        if let (Some(judged), Some(seen)) = (ledger, pruned.observed_ledger) {
            ledger = Some(judged.max(seen));
        }
        if pruned.removed || pruned.next.is_none() {
            match attempt(ledger).await {
                Err(CommonError::PendingProposalsLimit) => {}
                other => break other,
            }
        }
        match pruned.next {
            Some(position) => after = Some(position),
            None => break Err(CommonError::PendingProposalsLimit),
        }
    };
    Retried {
        answer,
        ledger,
        pages,
    }
}

/// Observes one page of the account's stored proposals after `after` and
/// deletes those the chain shows as expired or consumed. Says whether any
/// was deleted, the ledger the observation read and where the next page
/// starts; `None` when a read or the delete failed.
async fn prune_page<N: Proposals>(
    state: &FamilyState<N>,
    account: &AccountTarget,
    after: Option<&Position>,
    page_size: i64,
) -> Option<Pruned<Position>> {
    let (page, next) = state
        .proposals
        .list_for_observation(&account.account_id, after, page_size)
        .await
        .ok()?;
    let stored: Vec<Stored<N>> = page
        .into_iter()
        .filter_map(|raw| decode::<N>(raw).ok())
        .collect();
    if stored.is_empty() {
        return Some(Pruned {
            removed: false,
            observed_ledger: None,
            next,
        });
    }
    let refs: Vec<&Stored<N>> = stored.iter().collect();
    let observation = state.network.observe(&account.network, &refs).await.ok()?;
    if observation.states.len() != stored.len() {
        return None;
    }
    let mut ids = Vec::new();
    let mut reasons = Vec::new();
    for (proposal, liveness) in stored.iter().zip(&observation.states) {
        if matches!(liveness, Liveness::Expired | Liveness::Consumed) {
            ids.push(proposal.instance_id);
            reasons.push(deletion_reason(liveness));
        }
    }
    state.proposals.delete_instances(&ids).await.ok()?;
    for reason in reasons {
        telemetry::proposals_deleted(N::FAMILY, reason, 1);
    }
    Some(Pruned {
        removed: !ids.is_empty(),
        observed_ledger: observation.observed_ledger,
        next,
    })
}

async fn list<N: Proposals>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    ApiQuery(query): ApiQuery<ListQuery>,
) -> Result<Response, ApiError> {
    let account = state.network.parse_account_id(&query.account_id)?;
    let limit = query.limit.unwrap_or(DEFAULT_PROPOSAL_PAGE);
    if !(1..=MAX_PROPOSAL_PAGE).contains(&limit) {
        return Err(CommonError::InvalidInput {
            detail: format!("limit must be between 1 and {MAX_PROPOSAL_PAGE}"),
        }
        .into());
    }
    // Sealed: opaque to the caller and valid only for the account it was
    // issued for.
    let after = match &query.cursor {
        Some(raw) => Some(
            state
                .proposals
                .open_cursor(&account.account_id, raw)
                .ok_or_else(|| CommonError::InvalidInput {
                    detail: "cursor was not issued for this account".into(),
                })?,
        ),
        None => None,
    };
    let session = authenticate(&state, &headers, &account.network)
        .await?
        .reader(&state)?;
    require_registered(&state, &account).await?;
    // Only proposals the session's signers belong to are read in full,
    // observed and (when inactive) deleted, and pages and the cursor count
    // only those: a session of another account's signer causes no payload
    // read, no RPC call and no deletion here, and cannot count the rows it
    // cannot see. Others' rows are left to their members' reads, to creates
    // (which delete expired rows) and to the sweeper.
    let member = |proposal_id: &str, snapshot: &Value| match N::Snapshot::deserialize(snapshot) {
        Ok(snapshot) => require_session_member(&snapshot.members(), &session.signers).is_ok(),
        Err(_) => {
            tracing::error!(
                family = N::FAMILY,
                %proposal_id,
                "a stored proposal snapshot cannot be decoded and is left out of the list"
            );
            false
        }
    };
    let (page, next) = state
        .proposals
        .list_visible(&account.account_id, after.as_ref(), limit, member)
        .await?;
    let next_cursor =
        next.map(|position| state.proposals.seal_cursor(&account.account_id, &position));
    let stored: Vec<Stored<N>> = page
        .into_iter()
        .filter_map(|raw| {
            let proposal_id = raw.proposal_id.clone();
            decode::<N>(raw)
                .inspect_err(|_| {
                    tracing::error!(
                        family = N::FAMILY,
                        %proposal_id,
                        "a stored proposal cannot be decoded and is left out of the list"
                    );
                })
                .ok()
        })
        .collect();
    let refs: Vec<&Stored<N>> = stored.iter().collect();
    let observation = if refs.is_empty() {
        coordinator_network_api::Observation {
            observed_ledger: None,
            states: Vec::new(),
        }
    } else {
        state
            .network
            .observe(&account.network, &refs)
            .await
            .inspect_err(|_| telemetry::lifecycle_read_refused(N::FAMILY))?
    };
    if observation.states.len() != stored.len() {
        return Err(CommonError::RpcValidationFailed.into());
    }
    let mut inactive = Vec::new();
    let mut visible = Vec::new();
    for (proposal, liveness) in stored.iter().zip(&observation.states) {
        match liveness {
            Liveness::Active => visible.push(
                state
                    .network
                    .proposal_view(proposal, observation.observed_ledger),
            ),
            Liveness::Absent => {}
            Liveness::Expired | Liveness::Consumed => {
                inactive.push((proposal.instance_id, *liveness))
            }
        }
    }
    let ids: Vec<i64> = inactive.iter().map(|(id, _)| *id).collect();
    state.proposals.delete_instances(&ids).await?;
    for (_, liveness) in &inactive {
        telemetry::proposals_deleted(N::FAMILY, deletion_reason(liveness), 1);
    }
    Ok(json_response(
        json!({ "proposals": visible, "next_cursor": next_cursor }),
    ))
}

async fn get_one<N: Proposals>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    ApiPath(proposal_id): ApiPath<String>,
    ApiQuery(query): ApiQuery<AccountQuery>,
) -> Result<Response, ApiError> {
    let account = state.network.parse_account_id(&query.account_id)?;
    let session = authenticate(&state, &headers, &account.network)
        .await?
        .reader(&state)?;
    require_registered(&state, &account).await?;
    let proposal_id = state.network.parse_proposal_id(&proposal_id)?;
    let (proposal, observed) = load_active(&state, &account, &proposal_id, |p| {
        hidden_from_non_members(require_session_member_of::<N>(p, &session))
    })
    .await?;
    Ok(typed(state.network.proposal_view(&proposal, observed)))
}

async fn executable<N: Proposals>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    ApiPath(proposal_id): ApiPath<String>,
    ApiQuery(query): ApiQuery<AccountQuery>,
) -> Result<Response, ApiError> {
    let account = state.network.parse_account_id(&query.account_id)?;
    let session = authenticate(&state, &headers, &account.network)
        .await?
        .reader(&state)?;
    require_registered(&state, &account).await?;
    let proposal_id = state.network.parse_proposal_id(&proposal_id)?;
    let (proposal, _) = load_active(&state, &account, &proposal_id, |p| {
        hidden_from_non_members(require_session_member_of::<N>(p, &session))
    })
    .await?;
    Ok(typed(state.network.bundle(&proposal)))
}

async fn approve<N: Proposals>(
    State(state): State<FamilyState<N>>,
    Extension(client): Extension<ClientKey>,
    headers: HeaderMap,
    ApiPath(proposal_id): ApiPath<String>,
    ApiJson(body): ApiJson<ApproveRequest<N::SignatureInput>>,
) -> Result<Response, ApiError> {
    // Request syntax before the network check (Stellar AUTHZ-8).
    let acting = state.network.parse_acting_signer(&body.signer_id)?;
    let account = state.network.parse_account_id(&body.account_id)?;
    let auth = authenticate(&state, &headers, &account.network).await?;
    state
        .limits
        .check_proposal_write(&client, auth.session.session_id)?;
    let actor = auth.actor(&state, &acting)?;
    let guard = auth.guard::<N>(&actor);
    require_registered(&state, &account).await?;
    let proposal_id = state.network.parse_proposal_id(&proposal_id)?;
    let (proposal, observed) = load_active(&state, &account, &proposal_id, |p| {
        hidden_from_non_members(require_actor_member::<N>(p, &actor))
    })
    .await?;
    if proposal
        .signatures
        .iter()
        .any(|s| s.signer_id == actor.signer_id)
    {
        return Err(CommonError::ProposalAlreadySigned.into());
    }
    let accepted = state
        .network
        .verify_approval(&proposal, &actor, body.signature)
        .await?;
    let updated = state
        .proposals
        .append_signature(&guard, &account.account_id, proposal.instance_id, &accepted)
        .await?;
    Ok(typed(
        state
            .network
            .proposal_view(&decode::<N>(updated)?, observed),
    ))
}

async fn cancel<N: Proposals>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    ApiPath(proposal_id): ApiPath<String>,
    ApiJson(body): ApiJson<CancelRequest>,
) -> Result<Response, ApiError> {
    // Request syntax before the network check (Stellar AUTHZ-8).
    let acting = state.network.parse_acting_signer(&body.signer_id)?;
    let account = state.network.parse_account_id(&body.account_id)?;
    let auth = authenticate(&state, &headers, &account.network).await?;
    let actor = auth.actor(&state, &acting)?;
    let guard = auth.guard::<N>(&actor);
    require_registered(&state, &account).await?;
    let proposal_id = state.network.parse_proposal_id(&proposal_id)?;
    let (proposal, _) = load_active(&state, &account, &proposal_id, |p| {
        hidden_from_non_members(require_actor_member::<N>(p, &actor))?;
        Ok(require_proposer(&p.proposer, &actor)?)
    })
    .await?;
    state
        .proposals
        .cancel(&guard, &account.account_id, proposal.instance_id)
        .await?;
    telemetry::proposals_deleted(N::FAMILY, telemetry::DeletionReason::Cancelled, 1);
    Ok(json_response(json!({ "success": true })))
}

pub fn routes<N: Proposals>() -> Router<FamilyState<N>> {
    let family = N::FAMILY;
    Router::new()
        .route(&format!("/{family}/accounts"), post(register::<N>))
        .route(
            &format!("/{family}/proposals"),
            post(create::<N>).get(list::<N>),
        )
        .route(
            &format!("/{family}/proposals/{{proposal_id}}"),
            get(get_one::<N>),
        )
        .route(
            &format!("/{family}/proposals/{{proposal_id}}/approve"),
            post(approve::<N>),
        )
        .route(
            &format!("/{family}/proposals/{{proposal_id}}/executable"),
            get(executable::<N>),
        )
        .route(
            &format!("/{family}/proposals/{{proposal_id}}/cancel"),
            post(cancel::<N>),
        )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    /// A page that removed `removed` proposals, observed `ledger` and is
    /// followed by page `next`.
    fn pruned(removed: bool, ledger: Option<i64>, next: Option<u32>) -> Option<Pruned<u32>> {
        Some(Pruned {
            removed,
            observed_ledger: ledger,
            next,
        })
    }

    /// Runs the cleanup over `pages` (each read once, in order, from the
    /// cursor the one before gave) with a create that answers `answers` in
    /// turn and is refused by a limit once they run out. Gives the result and
    /// the ledger each attempt was judged by.
    async fn run(
        admitted: Option<i64>,
        pages: Vec<Option<Pruned<u32>>>,
        answers: Vec<Result<&'static str, CommonError>>,
    ) -> (Retried<&'static str>, Vec<Option<i64>>) {
        let pages = RefCell::new(VecDeque::from(pages));
        let expected_after = RefCell::new(None);
        let answers = RefCell::new(VecDeque::from(answers));
        let judged = RefCell::new(Vec::new());
        let retried = retry_after_pages(
            admitted,
            |after: Option<u32>| {
                assert_eq!(after, *expected_after.borrow(), "pages are read in order");
                let page = pages
                    .borrow_mut()
                    .pop_front()
                    .expect("no page is read twice");
                if let Some(Some(next)) = page.as_ref().map(|p| p.next) {
                    *expected_after.borrow_mut() = Some(next);
                }
                std::future::ready(page)
            },
            |ledger: Option<i64>| {
                judged.borrow_mut().push(ledger);
                let answer = answers
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or(Err(CommonError::PendingProposalsLimit));
                std::future::ready(answer)
            },
        )
        .await;
        (retried, judged.into_inner())
    }

    #[tokio::test]
    async fn a_create_freed_by_another_request_is_tried_after_the_last_page() {
        // The first refusal counted a proposal that another request removed
        // before the cleanup read it: no page removes anything, yet the
        // create now fits.
        let (one_page, judged) =
            run(None, vec![pruned(false, None, None)], vec![Ok("stored")]).await;
        assert_eq!(one_page.answer, Ok("stored"));
        assert_eq!(judged.len(), 1, "one attempt, after the last page");

        let (two_pages, judged) = run(
            None,
            vec![pruned(false, None, Some(1)), pruned(false, None, None)],
            vec![Ok("stored")],
        )
        .await;
        assert_eq!(two_pages.answer, Ok("stored"));
        assert_eq!(two_pages.pages, 2);
        assert_eq!(judged.len(), 1, "not after a page that removed nothing");
    }

    #[tokio::test]
    async fn a_last_page_that_removed_some_is_tried_once() {
        let (retried, judged) = run(None, vec![pruned(true, None, None)], vec![]).await;
        assert_eq!(retried.answer, Err(CommonError::PendingProposalsLimit));
        assert_eq!(judged.len(), 1);
    }

    #[tokio::test]
    async fn the_cleanup_ends_at_the_first_attempt_not_refused_by_a_limit() {
        let (stored, judged) = run(
            None,
            vec![pruned(true, None, Some(1)), pruned(true, None, None)],
            vec![Ok("stored")],
        )
        .await;
        assert_eq!(stored.answer, Ok("stored"));
        assert_eq!((stored.pages, judged.len()), (1, 1), "no second page read");

        let ended = CommonError::InvalidInput {
            detail: "ended".into(),
        };
        let (refused, _) = run(
            None,
            vec![pruned(true, None, Some(1)), pruned(true, None, None)],
            vec![Err(ended.clone())],
        )
        .await;
        assert_eq!(refused.answer, Err(ended));
        assert_eq!(refused.pages, 1);
    }

    #[tokio::test]
    async fn a_failed_read_ends_the_cleanup_without_another_attempt() {
        let (first, judged) = run(None, vec![None], vec![Ok("stored")]).await;
        assert_eq!(first.answer, Err(CommonError::PendingProposalsLimit));
        assert_eq!((first.pages, judged.len()), (0, 0));

        let (later, judged) = run(
            None,
            vec![pruned(false, None, Some(1)), None],
            vec![Ok("stored")],
        )
        .await;
        assert_eq!(later.answer, Err(CommonError::PendingProposalsLimit));
        assert_eq!((later.pages, judged.len()), (1, 0));
    }

    #[tokio::test]
    async fn each_attempt_is_judged_by_the_latest_ledger_observed() {
        // Admitted at ledger 100; the first page observed 101. A later page
        // that reports an older ledger does not lower it.
        let (retried, judged) = run(
            Some(100),
            vec![
                pruned(true, Some(101), Some(1)),
                pruned(true, Some(99), Some(2)),
                pruned(false, None, None),
            ],
            vec![],
        )
        .await;
        assert_eq!(judged, vec![Some(101), Some(101), Some(101)]);
        assert_eq!(
            retried.ledger,
            Some(101),
            "answered with the ledger judged by"
        );

        // A page that observed no later ledger leaves the admitted one.
        let (retried, judged) = run(Some(100), vec![pruned(true, Some(90), None)], vec![]).await;
        assert_eq!(judged, vec![Some(100)]);
        assert_eq!(retried.ledger, Some(100));
    }

    #[tokio::test]
    async fn a_family_without_ledgers_is_judged_by_none() {
        let (retried, judged) = run(
            None,
            vec![pruned(true, Some(7), Some(1)), pruned(true, None, None)],
            vec![],
        )
        .await;
        assert_eq!(judged, vec![None, None]);
        assert_eq!(retried.ledger, None);
    }
}
