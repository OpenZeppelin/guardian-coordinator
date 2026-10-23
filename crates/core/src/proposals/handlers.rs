use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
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
use crate::extract::{ApiJson, ApiQuery};
use crate::secret::session_digest;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountQuery {
    pub account_id: String,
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
}

impl Authenticated {
    fn actor(&self, signer_id: &str) -> Result<Actor, ApiError> {
        self.session
            .signers
            .iter()
            .find(|s| s.signer_id == signer_id)
            .map(|signer| Actor {
                signer_id: signer.signer_id.clone(),
                signer_kind: signer.signer_kind.clone(),
            })
            .ok_or_else(|| CommonError::AuthenticationFailed.into())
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
        .session_by_token(N::FAMILY, network, &token_hash, Utc::now())
        .await?
        .ok_or(CommonError::AuthenticationFailed)?;
    Ok(Authenticated {
        session,
        token_hash,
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

fn is_member<N: Proposals>(proposal: &Stored<N>, signer_id: &str, kind: &str) -> bool {
    proposal
        .snapshot
        .members()
        .iter()
        .any(|m| m.signer_id == signer_id && m.kind == kind)
}

fn session_is_member<N: Proposals>(proposal: &Stored<N>, session: &SessionRecord) -> bool {
    session
        .signers
        .iter()
        .any(|s| is_member::<N>(proposal, &s.signer_id, &s.signer_kind))
}

async fn load_active<N: Proposals>(
    state: &FamilyState<N>,
    account: &AccountTarget,
    proposal_id: &str,
) -> Result<(Stored<N>, Option<i64>), ApiError> {
    let raw = state
        .proposals
        .load(&account.account_id, proposal_id)
        .await?
        .ok_or(CommonError::ProposalNotFound)?;
    let proposal = decode::<N>(raw)?;
    let observation = state
        .network
        .observe(&account.network, &[&proposal])
        .await?;
    match observation.states.first() {
        Some(Liveness::Active) => Ok((proposal, observation.observed_ledger)),
        Some(Liveness::Expired | Liveness::Consumed) => {
            state
                .proposals
                .delete_instances(&[proposal.instance_id])
                .await?;
            Err(CommonError::ProposalNotFound.into())
        }
        Some(Liveness::Absent) => Err(CommonError::ProposalNotFound.into()),
        None => Err(CommonError::RpcValidationFailed.into()),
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
    headers: HeaderMap,
    ApiJson(body): ApiJson<N::RegisterRequest>,
) -> Result<Response, ApiError> {
    let (account, signer_raw) = state.network.register_target(&body)?;
    let acting = state.network.parse_acting_signer(&signer_raw)?;
    let auth = authenticate(&state, &headers, &account.network).await?;
    let actor = auth.actor(&acting)?;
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
    headers: HeaderMap,
    ApiJson(body): ApiJson<N::CreateRequest>,
) -> Result<Response, ApiError> {
    let (account, signer_raw) = state.network.create_target(&body)?;
    let acting = state.network.parse_acting_signer(&signer_raw)?;
    let auth = authenticate(&state, &headers, &account.network).await?;
    let actor = auth.actor(&acting)?;
    let guard = auth.guard::<N>(&actor);
    let settings = require_registered(&state, &account).await?;
    let admission = state
        .network
        .admit(&account, &settings, &actor, body)
        .await?;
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
    let outcome = state
        .proposals
        .create(&guard, &account, &actor.signer_kind, raw_admission)
        .await?;
    let proposal = match outcome {
        CreateOutcome::Created(raw) => decode::<N>(raw)?,
        CreateOutcome::Existing(raw) => {
            let existing = decode::<N>(raw)?;
            if !is_member::<N>(&existing, &actor.signer_id, &actor.signer_kind) {
                return Err(CommonError::SignerNotAuthorized.into());
            }
            existing
        }
    };
    Ok(typed(state.network.proposal_view(&proposal, observed)))
}

async fn list<N: Proposals>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    ApiQuery(query): ApiQuery<AccountQuery>,
) -> Result<Response, ApiError> {
    let account = state.network.parse_account_id(&query.account_id)?;
    let session = authenticate(&state, &headers, &account.network)
        .await?
        .session;
    require_registered(&state, &account).await?;
    let stored: Vec<Stored<N>> = state
        .proposals
        .list(&account.account_id)
        .await?
        .into_iter()
        .filter_map(|raw| decode::<N>(raw).ok())
        .collect();
    let refs: Vec<&Stored<N>> = stored.iter().collect();
    let observation = if refs.is_empty() {
        coordinator_network_api::Observation {
            observed_ledger: None,
            states: Vec::new(),
        }
    } else {
        state.network.observe(&account.network, &refs).await?
    };
    if observation.states.len() != stored.len() {
        return Err(CommonError::RpcValidationFailed.into());
    }
    let mut inactive = Vec::new();
    let mut visible = Vec::new();
    for (proposal, liveness) in stored.iter().zip(&observation.states) {
        match liveness {
            Liveness::Active if session_is_member::<N>(proposal, &session) => visible.push(
                state
                    .network
                    .proposal_view(proposal, observation.observed_ledger),
            ),
            Liveness::Active | Liveness::Absent => {}
            Liveness::Expired | Liveness::Consumed => inactive.push(proposal.instance_id),
        }
    }
    state.proposals.delete_instances(&inactive).await?;
    Ok(json_response(json!({ "proposals": visible })))
}

async fn get_one<N: Proposals>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    Path(proposal_id): Path<String>,
    ApiQuery(query): ApiQuery<AccountQuery>,
) -> Result<Response, ApiError> {
    let account = state.network.parse_account_id(&query.account_id)?;
    let session = authenticate(&state, &headers, &account.network)
        .await?
        .session;
    require_registered(&state, &account).await?;
    let proposal_id = state.network.parse_proposal_id(&proposal_id)?;
    let (proposal, observed) = load_active(&state, &account, &proposal_id).await?;
    if !session_is_member::<N>(&proposal, &session) {
        return Err(CommonError::SignerNotAuthorized.into());
    }
    Ok(typed(state.network.proposal_view(&proposal, observed)))
}

async fn executable<N: Proposals>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    Path(proposal_id): Path<String>,
    ApiQuery(query): ApiQuery<AccountQuery>,
) -> Result<Response, ApiError> {
    let account = state.network.parse_account_id(&query.account_id)?;
    let session = authenticate(&state, &headers, &account.network)
        .await?
        .session;
    require_registered(&state, &account).await?;
    let proposal_id = state.network.parse_proposal_id(&proposal_id)?;
    let (proposal, _) = load_active(&state, &account, &proposal_id).await?;
    if !session_is_member::<N>(&proposal, &session) {
        return Err(CommonError::SignerNotAuthorized.into());
    }
    Ok(typed(state.network.bundle(&proposal)))
}

async fn approve<N: Proposals>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    Path(proposal_id): Path<String>,
    ApiJson(body): ApiJson<ApproveRequest<N::SignatureInput>>,
) -> Result<Response, ApiError> {
    let account = state.network.parse_account_id(&body.account_id)?;
    let acting = state.network.parse_acting_signer(&body.signer_id)?;
    let auth = authenticate(&state, &headers, &account.network).await?;
    let actor = auth.actor(&acting)?;
    let guard = auth.guard::<N>(&actor);
    require_registered(&state, &account).await?;
    let proposal_id = state.network.parse_proposal_id(&proposal_id)?;
    let (proposal, observed) = load_active(&state, &account, &proposal_id).await?;
    if !is_member::<N>(&proposal, &actor.signer_id, &actor.signer_kind) {
        return Err(CommonError::SignerNotAuthorized.into());
    }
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
    Path(proposal_id): Path<String>,
    ApiJson(body): ApiJson<CancelRequest>,
) -> Result<Response, ApiError> {
    let account = state.network.parse_account_id(&body.account_id)?;
    let acting = state.network.parse_acting_signer(&body.signer_id)?;
    let auth = authenticate(&state, &headers, &account.network).await?;
    let actor = auth.actor(&acting)?;
    let guard = auth.guard::<N>(&actor);
    require_registered(&state, &account).await?;
    let proposal_id = state.network.parse_proposal_id(&proposal_id)?;
    let (proposal, _) = load_active(&state, &account, &proposal_id).await?;
    if proposal.proposer != actor.signer_id {
        return Err(CommonError::AuthorizationFailed.into());
    }
    state
        .proposals
        .cancel(&guard, &account.account_id, proposal.instance_id)
        .await?;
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
