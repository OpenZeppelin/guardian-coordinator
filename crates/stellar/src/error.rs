use std::fmt;

use coordinator_network_api::{CommonError, WireError};
use http::StatusCode;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignerUnsupportedReason {
    DelegatedAddressUnsupported,
    KeyDataInvalid,
    VerifierNotDeployed,
    VerifierNotAllowlisted,
    ClassicAccountNotFound,
    ClassicAccountMultikey,
}

impl SignerUnsupportedReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SignerUnsupportedReason::DelegatedAddressUnsupported => "delegated_address_unsupported",
            SignerUnsupportedReason::KeyDataInvalid => "key_data_invalid",
            SignerUnsupportedReason::VerifierNotDeployed => "verifier_not_deployed",
            SignerUnsupportedReason::VerifierNotAllowlisted => "verifier_not_allowlisted",
            SignerUnsupportedReason::ClassicAccountNotFound => "classic_account_not_found",
            SignerUnsupportedReason::ClassicAccountMultikey => "classic_account_multikey",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidProposalReason {
    EntryTooLarge,
    SignatureKindMismatch,
    Ed25519SignatureLength,
    WebauthnSigDataInvalid,
    DelegatedEntryInvalid,
    DelegatedExpirationOutOfRange,
}

impl InvalidProposalReason {
    pub fn as_str(self) -> &'static str {
        match self {
            InvalidProposalReason::EntryTooLarge => "entry_too_large",
            InvalidProposalReason::SignatureKindMismatch => "signature_kind_mismatch",
            InvalidProposalReason::Ed25519SignatureLength => "ed25519_signature_length",
            InvalidProposalReason::WebauthnSigDataInvalid => "webauthn_sig_data_invalid",
            InvalidProposalReason::DelegatedEntryInvalid => "delegated_entry_invalid",
            InvalidProposalReason::DelegatedExpirationOutOfRange => {
                "delegated_expiration_out_of_range"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountCodeReason {
    NotDeployed,
    NotWasm,
    /// Rule ids beyond `MAX_RULE_IDS`, which registration does not read, so
    /// the signer's rules may be among them.
    TooManyRules,
}

impl AccountCodeReason {
    pub fn as_str(self) -> &'static str {
        match self {
            AccountCodeReason::NotDeployed => "not_deployed",
            AccountCodeReason::NotWasm => "not_wasm",
            AccountCodeReason::TooManyRules => "too_many_rules",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialsType {
    SourceAccount,
    AddressWithDelegates,
}

impl CredentialsType {
    pub fn as_str(self) -> &'static str {
        match self {
            CredentialsType::SourceAccount => "source_account",
            CredentialsType::AddressWithDelegates => "address_with_delegates",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StellarError {
    Common(CommonError),
    UnsupportedNetwork {
        network: String,
    },
    InvalidProposal {
        reason: InvalidProposalReason,
    },
    CredentialsUnsupported {
        credentials_type: CredentialsType,
    },
    PayloadTooLarge {
        limit_bytes: usize,
    },
    AccountCodeUnsupported {
        reason: AccountCodeReason,
    },
    RuleNotFound {
        context_rule_id: u32,
    },
    RuleExpired {
        context_rule_id: u32,
        valid_until: u32,
        latest_ledger: u32,
    },
    EntryExpired {
        signature_expiration_ledger: u32,
        latest_ledger: u32,
    },
    ExpirationTooFar {
        signature_expiration_ledger: u32,
        latest_ledger: u32,
        max_proposal_lifetime_ledgers: u32,
    },
    NonceConsumed {
        address: String,
        nonce: i64,
    },
    SignerUnsupported {
        signer_id: String,
        reason: SignerUnsupportedReason,
    },
    SessionNetworkMismatch {
        session_network: String,
        account_network: String,
    },
    SessionSignerLimit {
        limit: usize,
    },
}

pub const STELLAR_ERROR_CODES: &[&str] = &[
    "unsupported_stellar_network",
    "invalid_stellar_proposal",
    "stellar_credentials_unsupported",
    "stellar_payload_too_large",
    "stellar_account_code_unsupported",
    "stellar_rule_not_found",
    "stellar_rule_expired",
    "stellar_entry_expired",
    "stellar_expiration_too_far",
    "stellar_nonce_consumed",
    "stellar_signer_unsupported",
    "stellar_session_network_mismatch",
    "stellar_session_signer_limit",
];

impl StellarError {
    pub fn invalid_input(detail: impl Into<String>) -> Self {
        StellarError::Common(CommonError::InvalidInput {
            detail: detail.into(),
        })
    }

    pub fn rpc_validation_failed() -> Self {
        StellarError::Common(CommonError::RpcValidationFailed)
    }

    pub fn authentication_failed() -> Self {
        StellarError::Common(CommonError::AuthenticationFailed)
    }
}

impl From<CommonError> for StellarError {
    fn from(error: CommonError) -> Self {
        StellarError::Common(error)
    }
}

impl fmt::Display for StellarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StellarError::Common(error) => error.fmt(f),
            other => f.write_str(other.code()),
        }
    }
}

impl std::error::Error for StellarError {}

impl WireError for StellarError {
    fn status(&self) -> StatusCode {
        match self {
            StellarError::Common(error) => error.status(),
            StellarError::UnsupportedNetwork { .. }
            | StellarError::InvalidProposal { .. }
            | StellarError::CredentialsUnsupported { .. }
            | StellarError::AccountCodeUnsupported { .. }
            | StellarError::RuleNotFound { .. }
            | StellarError::RuleExpired { .. }
            | StellarError::EntryExpired { .. }
            | StellarError::ExpirationTooFar { .. }
            | StellarError::SignerUnsupported { .. } => StatusCode::BAD_REQUEST,
            StellarError::PayloadTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            StellarError::NonceConsumed { .. } | StellarError::SessionSignerLimit { .. } => {
                StatusCode::CONFLICT
            }
            StellarError::SessionNetworkMismatch { .. } => StatusCode::FORBIDDEN,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            StellarError::Common(error) => error.code(),
            StellarError::UnsupportedNetwork { .. } => "unsupported_stellar_network",
            StellarError::InvalidProposal { .. } => "invalid_stellar_proposal",
            StellarError::CredentialsUnsupported { .. } => "stellar_credentials_unsupported",
            StellarError::PayloadTooLarge { .. } => "stellar_payload_too_large",
            StellarError::AccountCodeUnsupported { .. } => "stellar_account_code_unsupported",
            StellarError::RuleNotFound { .. } => "stellar_rule_not_found",
            StellarError::RuleExpired { .. } => "stellar_rule_expired",
            StellarError::EntryExpired { .. } => "stellar_entry_expired",
            StellarError::ExpirationTooFar { .. } => "stellar_expiration_too_far",
            StellarError::NonceConsumed { .. } => "stellar_nonce_consumed",
            StellarError::SignerUnsupported { .. } => "stellar_signer_unsupported",
            StellarError::SessionNetworkMismatch { .. } => "stellar_session_network_mismatch",
            StellarError::SessionSignerLimit { .. } => "stellar_session_signer_limit",
        }
    }

    fn message(&self) -> &'static str {
        match self {
            StellarError::Common(error) => error.message(),
            StellarError::UnsupportedNetwork { .. } => "This Stellar network is not served here.",
            StellarError::InvalidProposal { .. } => "The proposal or signature is not acceptable.",
            StellarError::CredentialsUnsupported { .. } => {
                "The authorization entry uses unsupported credentials."
            }
            StellarError::PayloadTooLarge { .. } => "The proposal payload is too large.",
            StellarError::AccountCodeUnsupported {
                reason: AccountCodeReason::TooManyRules,
            } => "The account has more rule ids than registration reads.",
            StellarError::AccountCodeUnsupported { .. } => {
                "The account is not a deployed Wasm contract."
            }
            StellarError::RuleNotFound { .. } => "The context rule does not exist.",
            StellarError::RuleExpired { .. } => "The context rule is no longer valid.",
            StellarError::EntryExpired { .. } => "The authorization entry has expired.",
            StellarError::ExpirationTooFar { .. } => {
                "The authorization entry expires too far in the future."
            }
            StellarError::NonceConsumed { .. } => "The authorization entry has already been used.",
            StellarError::SignerUnsupported { .. } => "This signer is not supported.",
            StellarError::SessionNetworkMismatch { .. } => {
                "The session belongs to another network."
            }
            StellarError::SessionSignerLimit { .. } => {
                "The session holds the maximum number of signers."
            }
        }
    }

    fn retryable(&self) -> bool {
        match self {
            StellarError::Common(error) => error.retryable(),
            _ => false,
        }
    }

    fn meta(&self) -> Map<String, Value> {
        let mut meta = Map::new();
        let mut put = |key: &str, value: Value| {
            meta.insert(key.to_owned(), value);
        };
        match self {
            StellarError::Common(error) => return error.meta(),
            StellarError::UnsupportedNetwork { network } => put("network", network.clone().into()),
            StellarError::InvalidProposal { reason } => put("reason", reason.as_str().into()),
            StellarError::CredentialsUnsupported { credentials_type } => {
                put("credentials_type", credentials_type.as_str().into())
            }
            StellarError::PayloadTooLarge { limit_bytes } => {
                put("limit_bytes", (*limit_bytes).into())
            }
            StellarError::AccountCodeUnsupported { reason } => {
                put("reason", reason.as_str().into())
            }
            StellarError::RuleNotFound { context_rule_id } => {
                put("context_rule_id", (*context_rule_id).into())
            }
            StellarError::RuleExpired {
                context_rule_id,
                valid_until,
                latest_ledger,
            } => {
                put("context_rule_id", (*context_rule_id).into());
                put("valid_until", (*valid_until).into());
                put("latest_ledger", (*latest_ledger).into());
            }
            StellarError::EntryExpired {
                signature_expiration_ledger,
                latest_ledger,
            } => {
                put(
                    "signature_expiration_ledger",
                    (*signature_expiration_ledger).into(),
                );
                put("latest_ledger", (*latest_ledger).into());
            }
            StellarError::ExpirationTooFar {
                signature_expiration_ledger,
                latest_ledger,
                max_proposal_lifetime_ledgers,
            } => {
                put(
                    "signature_expiration_ledger",
                    (*signature_expiration_ledger).into(),
                );
                put("latest_ledger", (*latest_ledger).into());
                put(
                    "max_proposal_lifetime_ledgers",
                    (*max_proposal_lifetime_ledgers).into(),
                );
            }
            StellarError::NonceConsumed { address, nonce } => {
                put("address", address.clone().into());
                put("nonce", nonce.to_string().into());
            }
            StellarError::SignerUnsupported { signer_id, reason } => {
                put("signer_id", signer_id.clone().into());
                put("reason", reason.as_str().into());
            }
            StellarError::SessionNetworkMismatch {
                session_network,
                account_network,
            } => {
                put("session_network", session_network.clone().into());
                put("account_network", account_network.clone().into());
            }
            StellarError::SessionSignerLimit { limit } => put("limit", (*limit).into()),
        }
        meta
    }

    fn retry_after_secs(&self) -> Option<u32> {
        match self {
            StellarError::Common(error) => error.retry_after_secs(),
            _ => None,
        }
    }
}
