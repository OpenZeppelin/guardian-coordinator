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

use super::store::{CreateOutcome, RawProposal};
use crate::auth::cookie::{cookie_name, read_cookie};
use crate::auth::guard::SessionGuard;
use crate::auth::handlers::{FamilyState, no_store};
use crate::auth::store::SessionRecord;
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
    let registration = state.network.register(&account, &actor, body).await?;
    let settings =
        serde_json::to_value(&registration.settings).map_err(|e| CommonError::StorageError {
            detail: e.to_string(),
        })?;
    let created_at = state.proposals.register(&guard, &account, settings).await?;
    Ok(typed(RegisterResponse {
        account_id: account.account_id,
        network: account.network,
        account_address: account.address,
        details: registration.details,
        created_at: created_at.timestamp_millis(),
    }))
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
    let observed = admission.observed_ledger;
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
    };
    let requested_payload = raw_admission.payload.clone();
    let (outcome, expired) = match state
        .proposals
        .create(&guard, &account, &actor.signer_kind, raw_admission.clone())
        .await
    {
        // The cap counts every stored proposal not yet expired, including
        // ones executed on chain that no list has observed. Remove those, as
        // a list would, and try once more.
        Err(CommonError::PendingProposalsLimit) => {
            prune_inactive(&state, &account).await;
            state
                .proposals
                .create(&guard, &account, &actor.signer_kind, raw_admission)
                .await?
        }
        other => other?,
    };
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

/// Deletes the account's stored proposals the chain shows as expired or
/// consumed, page by page, and stops at the first page that frees a slot.
/// Best effort: a failed read leaves rows in place, and the caller's retry
/// then reports the limit as before. A fruitless scan of more than one page
/// pauses the account's next prune (`RateLimits::prune_allowed`), so creates
/// at a large cap of active proposals cannot drive repeated full-account RPC
/// reads. A one-page account (the default cap) is never paused: its prune
/// costs what a list costs, and a create right after an execution must see it.
async fn prune_inactive<N: Proposals>(state: &FamilyState<N>, account: &AccountTarget) {
    if !state.limits.prune_allowed(&account.account_id) {
        return;
    }
    let mut after = None;
    let mut pages = 0;
    loop {
        pages += 1;
        let Ok((page, next)) = state
            .proposals
            .list_for_observation(&account.account_id, after.as_ref(), MAX_PROPOSAL_PAGE)
            .await
        else {
            return;
        };
        let stored: Vec<Stored<N>> = page
            .into_iter()
            .filter_map(|raw| decode::<N>(raw).ok())
            .collect();
        if !stored.is_empty() {
            let refs: Vec<&Stored<N>> = stored.iter().collect();
            let Ok(observation) = state.network.observe(&account.network, &refs).await else {
                return;
            };
            if observation.states.len() != stored.len() {
                return;
            }
            let mut ids = Vec::new();
            let mut reasons = Vec::new();
            for (proposal, liveness) in stored.iter().zip(&observation.states) {
                if matches!(liveness, Liveness::Expired | Liveness::Consumed) {
                    ids.push(proposal.instance_id);
                    reasons.push(deletion_reason(liveness));
                }
            }
            if state.proposals.delete_instances(&ids).await.is_err() {
                return;
            }
            for reason in reasons {
                telemetry::proposals_deleted(N::FAMILY, reason, 1);
            }
            if !ids.is_empty() {
                return;
            }
        }
        match next {
            Some(position) => after = Some(position),
            None => {
                if pages > 1 {
                    state.limits.prune_found_nothing(&account.account_id);
                }
                return;
            }
        }
    }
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
