use std::fmt;

use chrono::{DateTime, Utc};
use http::StatusCode;
use serde_json::{Map, Value};

pub trait WireError: fmt::Display + fmt::Debug + Send + Sync + 'static {
    fn status(&self) -> StatusCode;
    fn code(&self) -> &'static str;
    fn message(&self) -> &'static str;
    fn retryable(&self) -> bool;
    fn meta(&self) -> Map<String, Value>;
    fn retry_after_secs(&self) -> Option<u32>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommonError {
    InvalidInput {
        detail: String,
    },
    MethodNotAllowed,
    RouteNotFound,
    RequestTooLarge {
        limit_bytes: usize,
    },
    UnsupportedForNetwork,
    AuthenticationFailed,
    SignerNotAuthorized,
    AuthorizationFailed,
    AccountNotFound,
    ProposalNotFound,
    ProposalAlreadySigned,
    InvalidProposalSignature,
    PendingProposalsLimit,
    AccountPaused {
        paused_at: DateTime<Utc>,
        paused_reason: Option<String>,
    },
    RpcUnavailable,
    RpcValidationFailed,
    StorageError {
        detail: String,
    },
    RateLimitExceeded {
        retry_after_secs: u32,
    },
    RequestTimeout,
    InternalError,
    SessionChanged,
    AccountSettingsConflict,
    /// A create for an existing proposal id whose payload differs from the
    /// stored one: the id is not the proposal the caller described.
    ProposalPayloadConflict,
    /// A create for an id stored under another network identity: the network
    /// was configured with another identity when that proposal was created.
    /// Every read under the current identity treats that row as absent, and
    /// it keeps the id.
    ProposalNetworkConflict,
    SessionSignerLimit {
        limit: usize,
    },
}

pub const COMMON_ERROR_CODES: &[&str] = &[
    "invalid_input",
    "not_found",
    "request_too_large",
    "unsupported_for_network",
    "authentication_failed",
    "signer_not_authorized",
    "authorization_failed",
    "account_not_found",
    "proposal_not_found",
    "proposal_already_signed",
    "invalid_proposal_signature",
    "pending_proposals_limit",
    "GUARDIAN_ACCOUNT_PAUSED",
    "rpc_unavailable",
    "rpc_validation_failed",
    "storage_error",
    "rate_limit_exceeded",
    "request_timeout",
    "internal_error",
    "session_changed",
    "account_settings_conflict",
    "proposal_payload_conflict",
    "proposal_network_conflict",
    "session_signer_limit",
];

impl fmt::Display for CommonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommonError::InvalidInput { detail } => write!(f, "invalid input: {detail}"),
            CommonError::StorageError { detail } => write!(f, "storage error: {detail}"),
            CommonError::RequestTooLarge { limit_bytes } => {
                write!(f, "request body over {limit_bytes} bytes")
            }
            CommonError::RateLimitExceeded { retry_after_secs } => {
                write!(f, "rate limited, retry after {retry_after_secs}s")
            }
            other => f.write_str(other.code()),
        }
    }
}

impl std::error::Error for CommonError {}

impl WireError for CommonError {
    fn status(&self) -> StatusCode {
        match self {
            CommonError::InvalidInput { .. }
            | CommonError::UnsupportedForNetwork
            | CommonError::InvalidProposalSignature => StatusCode::BAD_REQUEST,
            CommonError::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            CommonError::RouteNotFound
            | CommonError::AccountNotFound
            | CommonError::ProposalNotFound => StatusCode::NOT_FOUND,
            CommonError::RequestTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            CommonError::AuthenticationFailed => StatusCode::UNAUTHORIZED,
            CommonError::SignerNotAuthorized | CommonError::AuthorizationFailed => {
                StatusCode::FORBIDDEN
            }
            CommonError::ProposalAlreadySigned
            | CommonError::PendingProposalsLimit
            | CommonError::AccountPaused { .. } => StatusCode::CONFLICT,
            CommonError::RpcUnavailable | CommonError::RpcValidationFailed => {
                StatusCode::BAD_GATEWAY
            }
            CommonError::StorageError { .. } | CommonError::InternalError => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
            CommonError::RateLimitExceeded { .. } => StatusCode::TOO_MANY_REQUESTS,
            CommonError::RequestTimeout => StatusCode::GATEWAY_TIMEOUT,
            CommonError::SessionChanged
            | CommonError::AccountSettingsConflict
            | CommonError::ProposalPayloadConflict
            | CommonError::ProposalNetworkConflict
            | CommonError::SessionSignerLimit { .. } => StatusCode::CONFLICT,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            CommonError::InvalidInput { .. } | CommonError::MethodNotAllowed => "invalid_input",
            CommonError::RouteNotFound => "not_found",
            CommonError::RequestTooLarge { .. } => "request_too_large",
            CommonError::UnsupportedForNetwork => "unsupported_for_network",
            CommonError::AuthenticationFailed => "authentication_failed",
            CommonError::SignerNotAuthorized => "signer_not_authorized",
            CommonError::AuthorizationFailed => "authorization_failed",
            CommonError::AccountNotFound => "account_not_found",
            CommonError::ProposalNotFound => "proposal_not_found",
            CommonError::ProposalAlreadySigned => "proposal_already_signed",
            CommonError::InvalidProposalSignature => "invalid_proposal_signature",
            CommonError::PendingProposalsLimit => "pending_proposals_limit",
            CommonError::AccountPaused { .. } => "GUARDIAN_ACCOUNT_PAUSED",
            CommonError::RpcUnavailable => "rpc_unavailable",
            CommonError::RpcValidationFailed => "rpc_validation_failed",
            CommonError::StorageError { .. } => "storage_error",
            CommonError::RateLimitExceeded { .. } => "rate_limit_exceeded",
            CommonError::RequestTimeout => "request_timeout",
            CommonError::InternalError => "internal_error",
            CommonError::SessionChanged => "session_changed",
            CommonError::AccountSettingsConflict => "account_settings_conflict",
            CommonError::ProposalPayloadConflict => "proposal_payload_conflict",
            CommonError::ProposalNetworkConflict => "proposal_network_conflict",
            CommonError::SessionSignerLimit { .. } => "session_signer_limit",
        }
    }

    fn message(&self) -> &'static str {
        match self {
            CommonError::InvalidInput { .. } => "The request is malformed.",
            CommonError::MethodNotAllowed => "This operation does not support that HTTP method.",
            CommonError::RouteNotFound => "No operation exists at this path.",
            CommonError::RequestTooLarge { .. } => "The request body is too large.",
            CommonError::UnsupportedForNetwork => {
                "The account id does not belong to this operation's network family."
            }
            CommonError::AuthenticationFailed => "Authentication failed.",
            CommonError::SignerNotAuthorized => "The signer is not authorized for this request.",
            CommonError::AuthorizationFailed => "You are not allowed to perform this action.",
            CommonError::AccountNotFound => "The account is not registered.",
            CommonError::ProposalNotFound => "The proposal was not found.",
            CommonError::ProposalAlreadySigned => "This signer has already signed the proposal.",
            CommonError::InvalidProposalSignature => "The signature did not verify.",
            CommonError::PendingProposalsLimit => {
                "The account's active proposals are at a limit: the account's cap, the proposer's share of it, or how many separate chain reads listing them may need (overall or for this proposer)."
            }
            CommonError::AccountPaused { .. } => "The account is paused.",
            CommonError::RpcUnavailable => "The network's RPC service is unavailable.",
            CommonError::RpcValidationFailed => {
                "The network's RPC service returned an invalid answer."
            }
            CommonError::StorageError { .. } => "A storage error occurred.",
            CommonError::RateLimitExceeded { .. } => "Too many requests. Retry later.",
            CommonError::RequestTimeout => {
                "The request took too long; its outcome is unknown. Retry it."
            }
            CommonError::InternalError => {
                "The server failed to handle the request; its outcome is unknown."
            }
            CommonError::SessionChanged => {
                "The session changed during this request. Retry with the current session."
            }
            CommonError::AccountSettingsConflict => {
                "The account is already registered with different settings."
            }
            CommonError::ProposalPayloadConflict => {
                "A proposal with this id exists with a different payload."
            }
            CommonError::ProposalNetworkConflict => {
                "A proposal with this id is stored for another configuration of this network."
            }
            CommonError::SessionSignerLimit { .. } => {
                "The session holds the maximum number of signers."
            }
        }
    }

    fn retryable(&self) -> bool {
        matches!(
            self,
            CommonError::RpcUnavailable
                | CommonError::RpcValidationFailed
                | CommonError::StorageError { .. }
                | CommonError::RateLimitExceeded { .. }
                | CommonError::RequestTimeout
                | CommonError::SessionChanged
        )
    }

    fn meta(&self) -> Map<String, Value> {
        let mut meta = Map::new();
        match self {
            CommonError::RequestTooLarge { limit_bytes } => {
                meta.insert("limit_bytes".into(), Value::from(*limit_bytes));
            }
            CommonError::SessionSignerLimit { limit } => {
                meta.insert("limit".into(), Value::from(*limit));
            }
            CommonError::AccountPaused {
                paused_at,
                paused_reason,
            } => {
                meta.insert("paused_at".into(), Value::from(paused_at.to_rfc3339()));
                if let Some(reason) = paused_reason {
                    meta.insert("paused_reason".into(), Value::from(reason.clone()));
                }
            }
            CommonError::InvalidInput { .. }
            | CommonError::MethodNotAllowed
            | CommonError::RouteNotFound
            | CommonError::UnsupportedForNetwork
            | CommonError::AuthenticationFailed
            | CommonError::SignerNotAuthorized
            | CommonError::AuthorizationFailed
            | CommonError::AccountNotFound
            | CommonError::ProposalNotFound
            | CommonError::ProposalAlreadySigned
            | CommonError::InvalidProposalSignature
            | CommonError::PendingProposalsLimit
            | CommonError::RpcUnavailable
            | CommonError::RpcValidationFailed
            | CommonError::StorageError { .. }
            | CommonError::RateLimitExceeded { .. }
            | CommonError::RequestTimeout
            | CommonError::InternalError
            | CommonError::SessionChanged
            | CommonError::AccountSettingsConflict
            | CommonError::ProposalPayloadConflict
            | CommonError::ProposalNetworkConflict => {}
        }
        meta
    }

    fn retry_after_secs(&self) -> Option<u32> {
        match self {
            CommonError::RateLimitExceeded { retry_after_secs } => Some(*retry_after_secs),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn every_variant() -> Vec<CommonError> {
        let variants = vec![
            CommonError::InvalidInput { detail: "x".into() },
            CommonError::MethodNotAllowed,
            CommonError::RouteNotFound,
            CommonError::RequestTooLarge { limit_bytes: 1 },
            CommonError::UnsupportedForNetwork,
            CommonError::AuthenticationFailed,
            CommonError::SignerNotAuthorized,
            CommonError::AuthorizationFailed,
            CommonError::AccountNotFound,
            CommonError::ProposalNotFound,
            CommonError::ProposalAlreadySigned,
            CommonError::InvalidProposalSignature,
            CommonError::PendingProposalsLimit,
            CommonError::AccountPaused {
                paused_at: DateTime::UNIX_EPOCH,
                paused_reason: None,
            },
            CommonError::RpcUnavailable,
            CommonError::RpcValidationFailed,
            CommonError::StorageError { detail: "x".into() },
            CommonError::RateLimitExceeded {
                retry_after_secs: 5,
            },
            CommonError::RequestTimeout,
            CommonError::InternalError,
            CommonError::SessionChanged,
            CommonError::AccountSettingsConflict,
            CommonError::ProposalPayloadConflict,
            CommonError::ProposalNetworkConflict,
            CommonError::SessionSignerLimit { limit: 16 },
        ];
        for variant in &variants {
            match variant {
                CommonError::InvalidInput { .. }
                | CommonError::MethodNotAllowed
                | CommonError::RouteNotFound
                | CommonError::RequestTooLarge { .. }
                | CommonError::UnsupportedForNetwork
                | CommonError::AuthenticationFailed
                | CommonError::SignerNotAuthorized
                | CommonError::AuthorizationFailed
                | CommonError::AccountNotFound
                | CommonError::ProposalNotFound
                | CommonError::ProposalAlreadySigned
                | CommonError::InvalidProposalSignature
                | CommonError::PendingProposalsLimit
                | CommonError::AccountPaused { .. }
                | CommonError::RpcUnavailable
                | CommonError::RpcValidationFailed
                | CommonError::StorageError { .. }
                | CommonError::RateLimitExceeded { .. }
                | CommonError::RequestTimeout
                | CommonError::InternalError
                | CommonError::SessionChanged
                | CommonError::AccountSettingsConflict
                | CommonError::ProposalPayloadConflict
                | CommonError::ProposalNetworkConflict
                | CommonError::SessionSignerLimit { .. } => {}
            }
        }
        variants
    }

    #[test]
    fn registry_lists_exactly_the_codes_in_use() {
        let used: BTreeSet<_> = every_variant().iter().map(|e| e.code()).collect();
        let registered: BTreeSet<_> = COMMON_ERROR_CODES.iter().copied().collect();
        assert_eq!(
            registered.len(),
            COMMON_ERROR_CODES.len(),
            "duplicate codes"
        );
        assert_eq!(used, registered);
    }
}
