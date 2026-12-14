use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use chrono::Utc;
use coordinator_network_api::{Challenge, CommonError, Network};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::cookie::{clear_cookie, cookie_name, read_cookie, set_cookie};
use super::store::{AuthStore, IssueLimits, LoginCommit, LoginOutcome, LoginRefused};
use super::{CHALLENGE_TTL_SECS, SessionConfig};
use crate::error::ApiError;
use crate::extract::ApiJson;
use crate::middleware::extract_client_ip;
use crate::proposals::store::ProposalStore;
use crate::secret::session_digest;

pub struct FamilyState<N: Network> {
    pub network: Arc<N>,
    pub store: AuthStore,
    pub proposals: ProposalStore,
    pub config: Arc<SessionConfig>,
    pub limits: Arc<crate::limits::RateLimits>,
}

impl<N: Network> Clone for FamilyState<N> {
    fn clone(&self) -> Self {
        Self {
            network: self.network.clone(),
            store: self.store.clone(),
            proposals: self.proposals.clone(),
            config: self.config.clone(),
            limits: self.limits.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientKey(pub String);

pub fn client_key(ip: Option<IpAddr>) -> ClientKey {
    // An IPv4-mapped address (::ffff:a.b.c.d) is an IPv4 client; keyed by its
    // /64, every such client would share the key 0:0:0:0::/64.
    ClientKey(match ip.map(|ip| ip.to_canonical()) {
        Some(IpAddr::V6(v6)) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        Some(IpAddr::V4(v4)) => v4.to_string(),
        None => "unknown".into(),
    })
}

pub async fn client_key_layer(mut request: Request, next: Next) -> Response {
    let ip = extract_client_ip(&request).and_then(|ip| ip.parse().ok());
    request.extensions_mut().insert(client_key(ip));
    next.run(request).await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    pub network: String,
    pub signer_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyRequest<P> {
    pub network: String,
    pub signer_id: String,
    pub nonce: String,
    pub proof: P,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LogoutRequest {
    pub network: String,
    pub signer_id: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SignerView {
    pub signer_id: String,
    pub signer_kind: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct VerifyResponse {
    pub network: String,
    pub signer_id: String,
    pub signer_kind: String,
    pub signers: Vec<SignerView>,
    pub expires_at: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SuccessResponse {
    pub success: bool,
}

fn random_32() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("the OS random source is available");
    bytes
}

fn parse_nonce(raw: &str) -> Result<[u8; 32], CommonError> {
    let valid = raw.len() == 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    valid
        .then(|| hex::decode(raw).ok().and_then(|v| v.try_into().ok()))
        .flatten()
        .ok_or(CommonError::InvalidInput {
            detail: "nonce is not 64 lowercase hex characters".into(),
        })
}

pub fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Marks every response `no-store`, errors and rejections included: these
/// routes answer about one session or login, and no copy may be kept.
pub async fn no_store_layer(request: Request, next: Next) -> Response {
    no_store(next.run(request).await)
}

async fn challenge<N: Network>(
    State(state): State<FamilyState<N>>,
    Extension(client): Extension<ClientKey>,
    ApiJson(body): ApiJson<ChallengeRequest>,
) -> Result<Response, ApiError> {
    state.network.check_network(&body.network)?;
    let signer = state.network.parse_login_signer(&body.signer_id)?;
    // A client the store just refused at its per-client cap is refused here,
    // so its retries do not queue for the deployment-wide issue lock.
    state.limits.check_challenge_cooldown(&client)?;
    let issued_at = Utc::now().timestamp();
    let challenge = Challenge {
        deployment_id: state.config.deployment_id.clone(),
        network: body.network,
        signer_id: state.network.signer_id(&signer),
        nonce: random_32(),
        issued_at,
        expires_at: issued_at + CHALLENGE_TTL_SECS,
    };
    let view = state.network.challenge_view(&challenge)?;
    let payload = serde_json::to_value(&view).map_err(|e| CommonError::StorageError {
        detail: e.to_string(),
    })?;
    let sign_in_digest = state.network.sign_in_digest(&challenge)?;
    state
        .store
        .issue_challenge(
            N::FAMILY,
            &challenge,
            &client.0,
            payload,
            sign_in_digest,
            &IssueLimits {
                per_client: state.config.max_open_challenges_per_client,
                total: state.config.max_open_challenges_total,
            },
            // Checked again once the request holds its turn, and started
            // by a refusal at the per-client cap.
            &state.limits.challenge_cooldown(&client),
        )
        .await
        .map_err(CommonError::from)?;
    Ok(no_store(Json(view).into_response()))
}

async fn verify<N: Network>(
    State(state): State<FamilyState<N>>,
    Extension(client): Extension<ClientKey>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<VerifyRequest<N::LoginProof>>,
) -> Result<Response, ApiError> {
    state.network.check_network(&body.network)?;
    let signer = state.network.parse_login_signer(&body.signer_id)?;
    let nonce = parse_nonce(&body.nonce)?;
    let proof = state
        .network
        .decode_login_proof(&body.network, &signer, body.proof)?;

    let now = Utc::now();
    let signer_id = state.network.signer_id(&signer);
    let (network, stored_signer, issued_at, expires_at) = state
        .store
        .open_challenge(N::FAMILY, &nonce, now)
        .await?
        .ok_or(CommonError::AuthenticationFailed)?;
    if network != body.network || stored_signer != signer_id {
        return Err(CommonError::AuthenticationFailed.into());
    }
    // Limited only once an open challenge names this network and signer, so
    // a request cannot add a limiter key for a signer nobody asked to log in,
    // and still before the proof check and the chain read it bounds.
    state
        .limits
        .check_verify(&client, N::FAMILY, &network, &signer_id)?;
    let challenge = Challenge {
        deployment_id: state.config.deployment_id.clone(),
        network,
        signer_id,
        nonce,
        issued_at: issued_at.timestamp(),
        expires_at: expires_at.timestamp(),
    };
    state
        .network
        .verify_login_proof(&challenge, &signer, &proof)?;
    let signer_kind = state
        .network
        .check_login_signer(&challenge.network, &signer, &proof)
        .await?;

    let name = cookie_name(N::FAMILY, &challenge.network, state.config.secure_cookies);
    let presented = read_cookie(&headers, &name).map(|token| session_digest(&token));
    let token = hex::encode(random_32());
    let outcome = state
        .store
        .commit_login(LoginCommit {
            family: N::FAMILY,
            challenge: &challenge,
            signer_kind,
            presented_token_hash: presented,
            new_token_hash: session_digest(&token),
            session_ttl: chrono::Duration::from_std(state.config.session_ttl)
                .expect("session ttl fits"),
            max_signers: state.config.max_signers_per_session,
        })
        .await
        .map_err(|refused| -> ApiError {
            match refused {
                LoginRefused::ChallengeUnavailable => CommonError::AuthenticationFailed.into(),
                LoginRefused::SessionChanged => CommonError::SessionChanged.into(),
                LoginRefused::SignerLimit(limit) => {
                    state.network.session_signer_limit(limit).into()
                }
                LoginRefused::Storage(detail) => {
                    crate::storage::storage_error("auth", detail).into()
                }
            }
        })?;

    let (record, new_cookie) = match outcome {
        LoginOutcome::Created(record) | LoginOutcome::Joined(record) => (record, true),
        LoginOutcome::AlreadyHeld(record) => (record, false),
    };
    let body = VerifyResponse {
        network: challenge.network.clone(),
        signer_id: challenge.signer_id.clone(),
        signer_kind: signer_kind.to_owned(),
        signers: record
            .signers
            .iter()
            .map(|s| SignerView {
                signer_id: s.signer_id.clone(),
                signer_kind: s.signer_kind.clone(),
            })
            .collect(),
        expires_at: record.expires_at.timestamp_millis(),
    };
    let mut response = Json(body).into_response();
    if new_cookie {
        response.headers_mut().insert(
            header::SET_COOKIE,
            set_cookie(
                &name,
                &token,
                record.expires_at,
                Utc::now(),
                state.config.secure_cookies,
            ),
        );
    }
    Ok(no_store(response))
}

async fn logout<N: Network>(
    State(state): State<FamilyState<N>>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<LogoutRequest>,
) -> Result<Response, ApiError> {
    state.network.check_network(&body.network)?;
    let signer_id = body
        .signer_id
        .as_deref()
        .map(|raw| state.network.parse_logout_signer(raw))
        .transpose()?;
    let name = cookie_name(N::FAMILY, &body.network, state.config.secure_cookies);
    let clear = || clear_cookie(&name, state.config.secure_cookies);
    let Some(token) = read_cookie(&headers, &name) else {
        let mut response = Json(SuccessResponse { success: true }).into_response();
        response.headers_mut().insert(header::SET_COOKIE, clear());
        return Ok(no_store(response));
    };
    let outcome = state
        .store
        .logout(
            N::FAMILY,
            &body.network,
            &session_digest(&token),
            signer_id.as_deref(),
        )
        .await?;
    let mut response = Json(SuccessResponse { success: true }).into_response();
    if outcome.clears_cookie() {
        response.headers_mut().insert(header::SET_COOKIE, clear());
    }
    Ok(no_store(response))
}

pub fn routes<N: Network>() -> Router<FamilyState<N>> {
    let family = N::FAMILY;
    Router::new()
        .route(&format!("/{family}/auth/challenge"), post(challenge::<N>))
        .route(&format!("/{family}/auth/verify"), post(verify::<N>))
        .route(&format!("/{family}/auth/logout"), post(logout::<N>))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_of(ip: &str) -> String {
        client_key(Some(ip.parse().unwrap())).0
    }

    #[test]
    fn ipv6_clients_are_keyed_by_their_64_and_mapped_ipv4_by_the_address() {
        assert_eq!(key_of("203.0.113.9"), "203.0.113.9");
        assert_eq!(key_of("::ffff:203.0.113.9"), "203.0.113.9");
        assert_ne!(key_of("::ffff:203.0.113.9"), key_of("::ffff:203.0.113.10"));
        assert_eq!(key_of("2001:db8:1:2:3:4:5:6"), "2001:db8:1:2::/64");
        assert_eq!(key_of("2001:db8:1:2::9"), "2001:db8:1:2::/64");
        assert_eq!(client_key(None).0, "unknown");
    }
}
