use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::Utc;
use coordinator_network_api::CommonError;
use coordinator_network_api::secret::session_digest;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::cookie::{clear_cookie, read_cookie, set_cookie};
use crate::auth::handlers::{
    ClientKey, SuccessResponse, client_key_layer, no_store, no_store_layer,
};
use crate::cursor;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiPath, ApiQuery};
use crate::limits::{RateLimits, address_limit_layer};
use crate::operator::allowlist::{ACCOUNTS_PAUSE, Allowlist, DASHBOARD_READ, Operator};
use crate::operator::error::OperatorError;
use crate::operator::message::{OperatorChallenge, verify};
use crate::operator::store::{
    AccountFilter, OperatorAccount, OperatorSession, OperatorStore, PauseChange,
};

pub const CHALLENGE_TTL_SECS: i64 = 300;
pub const MAX_SESSION_TTL_SECS: i64 = 28_800;
pub const MAX_REASON_CHARS: usize = 512;
pub const MAX_ACCOUNT_ID_CHARS: usize = 128;
pub const DEFAULT_PAGE: i64 = 50;
pub const MAX_PAGE: i64 = 500;

#[derive(Debug, Clone)]
pub struct OperatorConfig {
    pub allowlist_path: PathBuf,
    pub origins: Vec<String>,
    pub session_ttl: chrono::Duration,
    pub secure_cookies: bool,
    pub deployment_id: String,
}

impl OperatorConfig {
    pub fn parse_origins(raw: &str) -> Result<Vec<String>, String> {
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|origin| {
                crate::middleware::cors::parse_origin(origin).map_err(|e| format!("operator {e}"))
            })
            .collect()
    }

    pub fn cookie_name(&self) -> &'static str {
        if self.secure_cookies {
            "__Host-guardian_coordinator_operator_session"
        } else {
            "guardian_coordinator_operator_session"
        }
    }
}

#[derive(Clone)]
pub struct OperatorState {
    pub store: OperatorStore,
    pub config: Arc<OperatorConfig>,
    pub limits: Arc<RateLimits>,
}

fn random_32() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("the OS random source is available");
    bytes
}

fn invalid(detail: &str) -> CommonError {
    CommonError::InvalidInput {
        detail: detail.into(),
    }
}

fn parse_key(raw: &str) -> Result<[u8; 32], CommonError> {
    if raw.len() != 64
        || !raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid("public_key must be 64 lowercase hex characters"));
    }
    let bytes: [u8; 32] = hex::decode(raw)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| invalid("public_key must be 64 lowercase hex characters"))?;
    Ok(bytes)
}

fn parse_hex<const N: usize>(raw: &str, field: &str) -> Result<[u8; N], CommonError> {
    if raw.len() != N * 2 || raw.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err(invalid(&format!(
            "{field} must be {} lowercase hex characters",
            N * 2
        )));
    }
    hex::decode(raw)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| {
            invalid(&format!(
                "{field} must be {} lowercase hex characters",
                N * 2
            ))
        })
}

async fn allowlist(state: &OperatorState) -> Result<Allowlist, ApiError> {
    Allowlist::load_cached(&state.config.allowlist_path)
        .await
        .map_err(|error| {
            tracing::error!(%error, "operator allowlist unavailable; refusing operator calls");
            ApiError::from(CommonError::AuthenticationFailed)
        })
}

pub struct Authenticated {
    pub session: OperatorSession,
    pub operator: Operator,
}

async fn authenticate(
    state: &OperatorState,
    headers: &HeaderMap,
) -> Result<Authenticated, ApiError> {
    let token = read_cookie(headers, state.config.cookie_name())
        .ok_or(CommonError::AuthenticationFailed)?;
    let session = state
        .store
        .session(&session_digest(&token))
        .await?
        .ok_or(CommonError::AuthenticationFailed)?;
    let list = allowlist(state).await?;
    let Some(operator) = list.get(&session.public_key).cloned() else {
        state.store.revoke_key(&session.public_key).await?;
        return Err(CommonError::AuthenticationFailed.into());
    };
    Ok(Authenticated { session, operator })
}

async fn require(
    state: &OperatorState,
    auth: &Authenticated,
    permission: &'static str,
    account_id: Option<&str>,
) -> Result<(), ApiError> {
    if auth.operator.permissions.contains(permission) {
        return Ok(());
    }
    state
        .store
        .record_denial(&auth.operator.public_key, permission, account_id)
        .await?;
    Err(OperatorError::MissingPermission(permission).into())
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    pub public_key: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ChallengeResponse {
    pub public_key: String,
    pub nonce: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub message: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyRequest {
    pub public_key: String,
    pub nonce: String,
    pub signature: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OperatorView {
    pub public_key: String,
    pub label: Option<String>,
    pub permissions: Vec<String>,
    pub expires_at: String,
}

fn view(operator: &Operator, session: &OperatorSession) -> OperatorView {
    OperatorView {
        public_key: operator.public_key.clone(),
        label: operator.label.clone(),
        permissions: operator
            .permissions
            .iter()
            .map(|p| (*p).to_owned())
            .collect(),
        expires_at: session.expires_at.to_rfc3339(),
    }
}

async fn challenge(
    State(state): State<OperatorState>,
    Extension(client): Extension<ClientKey>,
    ApiJson(body): ApiJson<ChallengeRequest>,
) -> Result<Response, ApiError> {
    parse_key(&body.public_key)?;
    // The same per-client budget for every key, before the allowlist is read:
    // only listed keys reach the store's per-client cap, so without this a
    // 429 would tell a caller which keys are operators.
    state.limits.check_operator_challenge(&client)?;
    let listed = allowlist(&state).await?.get(&body.public_key).is_some();
    let issued_at = Utc::now();
    let expires_at = issued_at + chrono::Duration::seconds(CHALLENGE_TTL_SECS);
    let nonce = random_32();
    if listed {
        state
            .store
            .issue_challenge(&body.public_key, &client.0, nonce, issued_at, expires_at)
            .await?;
    }
    let challenge = OperatorChallenge {
        deployment_id: state.config.deployment_id.clone(),
        public_key: body.public_key.clone(),
        nonce,
        issued_at: issued_at.timestamp(),
        expires_at: expires_at.timestamp(),
    };
    Ok(no_store(
        Json(ChallengeResponse {
            message: challenge.message(),
            public_key: body.public_key,
            nonce: hex::encode(nonce),
            issued_at: challenge.issued_at,
            expires_at: challenge.expires_at,
        })
        .into_response(),
    ))
}

async fn verify_login(
    State(state): State<OperatorState>,
    Extension(client): Extension<ClientKey>,
    ApiJson(body): ApiJson<VerifyRequest>,
) -> Result<Response, ApiError> {
    let key = parse_key(&body.public_key)?;
    // Before the challenge lookup, unlike family verify: only listed keys
    // have stored challenges, so a limit applied after it would answer 429
    // for listed keys alone and tell a caller which keys are operators. So
    // any well-formed key is counted, and the limiter is operator verify's
    // own: a flood of made-up keys cannot evict family verify windows.
    state
        .limits
        .check_operator_verify(&client, &body.public_key)?;
    let nonce: [u8; 32] = parse_hex(&body.nonce, "nonce")?;
    let signature: [u8; 64] = parse_hex(&body.signature, "signature")?;
    let (stored_key, issued_at, expires_at) = state
        .store
        .open_challenge(&nonce, Utc::now())
        .await?
        .ok_or(CommonError::AuthenticationFailed)?;
    if stored_key != body.public_key {
        return Err(CommonError::AuthenticationFailed.into());
    }
    let challenge = OperatorChallenge {
        deployment_id: state.config.deployment_id.clone(),
        public_key: body.public_key.clone(),
        nonce,
        issued_at: issued_at.timestamp(),
        expires_at: expires_at.timestamp(),
    };
    if !verify(&key, challenge.message().as_bytes(), &signature) {
        return Err(CommonError::AuthenticationFailed.into());
    }
    let list = allowlist(&state).await?;
    let Some(operator) = list.get(&body.public_key).cloned() else {
        tracing::info!("operator login refused: the key is not in the allowlist");
        return Err(CommonError::AuthenticationFailed.into());
    };
    let token = hex::encode(random_32());
    let session = state
        .store
        .login(
            &nonce,
            &body.public_key,
            session_digest(&token),
            state.config.session_ttl,
        )
        .await?
        .ok_or(CommonError::AuthenticationFailed)?;
    let mut response = no_store(Json(view(&operator, &session)).into_response());
    response.headers_mut().insert(
        header::SET_COOKIE,
        set_cookie(
            state.config.cookie_name(),
            &token,
            session.expires_at,
            Utc::now(),
            state.config.secure_cookies,
        ),
    );
    Ok(response)
}

async fn logout(
    State(state): State<OperatorState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(token) = read_cookie(&headers, state.config.cookie_name())
        && let Some(session) = state.store.session(&session_digest(&token)).await?
    {
        state.store.logout(&session).await?;
    }
    let mut response = no_store(Json(SuccessResponse { success: true }).into_response());
    response.headers_mut().insert(
        header::SET_COOKIE,
        clear_cookie(state.config.cookie_name(), state.config.secure_cookies),
    );
    Ok(response)
}

async fn session(
    State(state): State<OperatorState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let auth = authenticate(&state, &headers).await?;
    Ok(no_store(
        Json(view(&auth.operator, &auth.session)).into_response(),
    ))
}

#[derive(Debug, Deserialize, ToSchema, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    pub family: Option<String>,
    pub network: Option<String>,
    pub paused: Option<bool>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountList {
    pub accounts: Vec<OperatorAccount>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountDetail {
    #[serde(flatten)]
    pub account: OperatorAccount,
    pub stored_proposals: i64,
}

async fn list_accounts(
    State(state): State<OperatorState>,
    headers: HeaderMap,
    ApiQuery(query): ApiQuery<ListQuery>,
) -> Result<Response, ApiError> {
    let auth = authenticate(&state, &headers).await?;
    require(&state, &auth, DASHBOARD_READ, None).await?;
    let limit = query.limit.unwrap_or(DEFAULT_PAGE);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(invalid("limit must be between 1 and 500").into());
    }
    for (field, value) in [("family", &query.family), ("network", &query.network)] {
        if let Some(value) = value {
            no_nul(value, field)?;
        }
    }
    let paused = query.paused.map(|p| if p { "true" } else { "false" });
    let filters = cursor::filter_hash(&[query.family.as_deref(), query.network.as_deref(), paused]);
    let after = match &query.cursor {
        Some(raw) => Some(
            cursor::decode(raw, &filters)
                .ok_or_else(|| invalid("cursor does not match these filters"))?,
        ),
        None => None,
    };
    let filter = AccountFilter {
        family: query.family,
        network: query.network,
        paused: query.paused,
    };
    let (accounts, next) = state.store.accounts(&filter, after.as_ref(), limit).await?;
    Ok(no_store(
        Json(AccountList {
            accounts,
            next_cursor: next.map(|position| cursor::encode(&position, &filters)),
        })
        .into_response(),
    ))
}

/// Postgres text cannot hold a NUL; refused here as invalid input instead of
/// failing the query as a storage error.
fn no_nul(value: &str, field: &str) -> Result<(), CommonError> {
    if value.contains('\0') {
        return Err(invalid(&format!(
            "{field} must not contain a NUL character"
        )));
    }
    Ok(())
}

fn account_id_arg(raw: &str) -> Result<&str, CommonError> {
    if raw.is_empty() || raw.chars().count() > MAX_ACCOUNT_ID_CHARS {
        return Err(invalid("account_id must be 1 to 128 characters"));
    }
    no_nul(raw, "account_id")?;
    Ok(raw)
}

async fn get_account(
    State(state): State<OperatorState>,
    headers: HeaderMap,
    ApiPath(account_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let auth = authenticate(&state, &headers).await?;
    let account_id = account_id_arg(&account_id)?;
    require(&state, &auth, DASHBOARD_READ, Some(account_id)).await?;
    let (account, stored_proposals) = state
        .store
        .account(account_id)
        .await?
        .ok_or(CommonError::AccountNotFound)?;
    Ok(no_store(
        Json(AccountDetail {
            account,
            stored_proposals,
        })
        .into_response(),
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PauseRequest {
    pub reason: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UnpauseRequest {
    pub reason: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PauseResponse {
    #[serde(flatten)]
    pub account: OperatorAccount,
    pub changed: bool,
}

fn reason_arg(reason: Option<&str>, required: bool) -> Result<Option<&str>, CommonError> {
    match reason {
        None if required => Err(invalid("reason is required")),
        None => Ok(None),
        Some(r) if r.trim().is_empty() || r.chars().count() > MAX_REASON_CHARS => {
            Err(invalid("reason must be 1 to 512 characters"))
        }
        Some(r) => no_nul(r, "reason").map(|()| Some(r)),
    }
}

async fn change_pause(
    state: &OperatorState,
    headers: &HeaderMap,
    account_id: &str,
    change: PauseChange,
    reason: Option<&str>,
) -> Result<Response, ApiError> {
    let auth = authenticate(state, headers).await?;
    let account_id = account_id_arg(account_id)?;
    require(state, &auth, ACCOUNTS_PAUSE, Some(account_id)).await?;
    let reason = reason_arg(reason, change == PauseChange::Pause)?;
    let outcome = state
        .store
        .set_pause(account_id, change, reason, &auth.operator.public_key)
        .await?;
    Ok(no_store(
        Json(PauseResponse {
            account: outcome.account,
            changed: outcome.changed,
        })
        .into_response(),
    ))
}

async fn pause(
    State(state): State<OperatorState>,
    headers: HeaderMap,
    ApiPath(account_id): ApiPath<String>,
    ApiJson(body): ApiJson<PauseRequest>,
) -> Result<Response, ApiError> {
    change_pause(
        &state,
        &headers,
        &account_id,
        PauseChange::Pause,
        Some(&body.reason),
    )
    .await
}

async fn unpause(
    State(state): State<OperatorState>,
    headers: HeaderMap,
    ApiPath(account_id): ApiPath<String>,
    ApiJson(body): ApiJson<UnpauseRequest>,
) -> Result<Response, ApiError> {
    change_pause(
        &state,
        &headers,
        &account_id,
        PauseChange::Unpause,
        body.reason.as_deref(),
    )
    .await
}

async fn origin_layer(
    State(state): State<OperatorState>,
    request: Request,
    next: Next,
) -> Response {
    // More than one Origin is refused: a proxy that adds a second one must
    // not let an allowed first value vouch for it.
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    if let Some(origin) = origins.next() {
        let allowed = origins.next().is_none()
            && origin
                .to_str()
                .ok()
                .is_some_and(|o| state.config.origins.iter().any(|a| a == o));
        if !allowed {
            return ApiError::from(OperatorError::OriginNotAllowed).into_response();
        }
    }
    next.run(request).await
}

pub fn router(state: OperatorState) -> Router {
    Router::new()
        .route("/operator/auth/challenge", post(challenge))
        .route("/operator/auth/verify", post(verify_login))
        .route("/operator/auth/logout", post(logout))
        .route("/operator/session", get(session))
        .route("/operator/accounts", get(list_accounts))
        .route("/operator/accounts/{account_id}", get(get_account))
        .route("/operator/accounts/{account_id}/pause", post(pause))
        .route("/operator/accounts/{account_id}/unpause", post(unpause))
        // The address limit wraps the origin check, so refused origins count
        // against the caller's address too.
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            origin_layer,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            state.limits.clone(),
            address_limit_layer,
        ))
        .layer(axum::middleware::from_fn(no_store_layer))
        .layer(axum::middleware::from_fn(client_key_layer))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn errors_and_rate_limit_refusals_are_not_cached() {
        use axum::http::StatusCode;
        use tower::ServiceExt;
        let pool = crate::storage::build_pool(
            &crate::secret::CredentialUrl::new("postgres://u:p@127.0.0.1:9/none".into()),
            1,
        )
        .unwrap();
        let app = router(OperatorState {
            store: OperatorStore::new(pool),
            config: Arc::new(OperatorConfig {
                allowlist_path: PathBuf::from("/nonexistent"),
                origins: Vec::new(),
                session_ttl: chrono::Duration::hours(1),
                secure_cookies: false,
                deployment_id: "test".into(),
            }),
            limits: Arc::new(RateLimits::new(crate::limits::RateLimitConfig {
                burst_per_sec: 1,
                ..crate::limits::RateLimitConfig::default()
            })),
        });
        let get = || {
            axum::http::Request::get("/operator/session")
                .header("x-forwarded-for", "203.0.113.9")
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let unauthenticated = app.clone().oneshot(get()).await.unwrap();
        let limited = app.oneshot(get()).await.unwrap();
        assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        for response in [unauthenticated, limited] {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
    }

    #[test]
    fn origins_are_exact_and_never_wildcards() {
        assert_eq!(
            OperatorConfig::parse_origins("https://ops.example.org, http://localhost:5173/")
                .unwrap(),
            vec![
                "https://ops.example.org".to_owned(),
                "http://localhost:5173".to_owned()
            ]
        );
        for bad in [
            "null",
            "*",
            "https://*.example.org",
            "https://ops.example.org/path",
            "ops.example.org",
        ] {
            assert!(OperatorConfig::parse_origins(bad).is_err(), "{bad}");
        }
        assert!(OperatorConfig::parse_origins("").unwrap().is_empty());
    }

    #[test]
    fn reasons_and_ids_are_bounded() {
        assert!(reason_arg(None, true).is_err());
        assert_eq!(reason_arg(None, false).unwrap(), None);
        assert!(reason_arg(Some("  "), false).is_err());
        assert!(reason_arg(Some(&"x".repeat(513)), true).is_err());
        assert!(reason_arg(Some(&"x".repeat(512)), true).is_ok());
        assert!(account_id_arg(&"a".repeat(129)).is_err());
        assert!(account_id_arg("").is_err());
    }
}
