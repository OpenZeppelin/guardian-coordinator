use std::fmt;

use coordinator_network_api::{CommonError, WireError};
use http::StatusCode;
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvmError {
    Common(CommonError),
    UnsupportedChain { chain_id: String },
    InvalidProposal { reason: &'static str },
    ValidatorNotInstalled,
    ValidatorUnsupported,
}

pub const EVM_ERROR_CODES: &[&str] = &[
    "unsupported_evm_chain",
    "invalid_evm_proposal",
    "evm_validator_not_installed",
    "evm_validator_unsupported",
];

impl EvmError {
    pub fn invalid_input(detail: impl Into<String>) -> Self {
        EvmError::Common(CommonError::InvalidInput {
            detail: detail.into(),
        })
    }

    pub fn rpc_validation_failed() -> Self {
        EvmError::Common(CommonError::RpcValidationFailed)
    }
}

impl From<CommonError> for EvmError {
    fn from(error: CommonError) -> Self {
        EvmError::Common(error)
    }
}

impl fmt::Display for EvmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvmError::Common(error) => error.fmt(f),
            other => f.write_str(other.code()),
        }
    }
}

impl std::error::Error for EvmError {}

impl WireError for EvmError {
    fn status(&self) -> StatusCode {
        match self {
            EvmError::Common(error) => error.status(),
            EvmError::UnsupportedChain { .. } | EvmError::InvalidProposal { .. } => {
                StatusCode::BAD_REQUEST
            }
            EvmError::ValidatorNotInstalled | EvmError::ValidatorUnsupported => {
                StatusCode::BAD_REQUEST
            }
        }
    }

    fn code(&self) -> &'static str {
        match self {
            EvmError::Common(error) => error.code(),
            EvmError::UnsupportedChain { .. } => "unsupported_evm_chain",
            EvmError::InvalidProposal { .. } => "invalid_evm_proposal",
            EvmError::ValidatorNotInstalled => "evm_validator_not_installed",
            EvmError::ValidatorUnsupported => "evm_validator_unsupported",
        }
    }

    fn message(&self) -> &'static str {
        match self {
            EvmError::Common(error) => error.message(),
            EvmError::UnsupportedChain { .. } => "This EVM chain is not served here.",
            EvmError::InvalidProposal { .. } => "The proposal is not acceptable.",
            EvmError::ValidatorNotInstalled => {
                "The multisig validator is not installed on the account."
            }
            EvmError::ValidatorUnsupported => {
                "The multisig validator does not answer the signer reads for this account."
            }
        }
    }

    fn retryable(&self) -> bool {
        match self {
            EvmError::Common(error) => error.retryable(),
            _ => false,
        }
    }

    fn meta(&self) -> Map<String, Value> {
        let mut meta = Map::new();
        match self {
            EvmError::Common(error) => return error.meta(),
            EvmError::UnsupportedChain { chain_id } => {
                meta.insert("chain_id".into(), chain_id.clone().into());
            }
            EvmError::InvalidProposal { reason } => {
                meta.insert("reason".into(), (*reason).into());
            }
            EvmError::ValidatorNotInstalled | EvmError::ValidatorUnsupported => {}
        }
        meta
    }

    fn retry_after_secs(&self) -> Option<u32> {
        match self {
            EvmError::Common(error) => error.retry_after_secs(),
            _ => None,
        }
    }
}
