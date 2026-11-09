use crate::auth::verify_ed25519_strict;
use crate::delegated::DelegatedEntry;
use crate::encoding::{decode_canonical_base64, encode_base64};
use crate::error::{InvalidProposalReason, StellarError};
use crate::ids::{ContractAddress, DelegatedAddress, SignerId, SignerKind};
use crate::webauthn::WebauthnValue;
use coordinator_network_api::CommonError;

#[derive(Clone, PartialEq, Eq)]
pub struct VerifiedApproval {
    pub kind: SignerKind,
    pub value: Vec<u8>,
    pub delegated: Option<DelegatedEntry>,
}

pub fn bundle_values(kind: SignerKind, stored: &[u8]) -> (String, Option<String>) {
    match kind {
        SignerKind::Ed25519 | SignerKind::Webauthn | SignerKind::Unsupported => {
            (encode_base64(stored), None)
        }
        SignerKind::Delegated => (String::new(), Some(encode_base64(stored))),
    }
}

impl std::fmt::Debug for VerifiedApproval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifiedApproval")
            .field("kind", &self.kind)
            .field("value_bytes", &self.value.len())
            .finish_non_exhaustive()
    }
}

pub struct ApprovalContext<'a> {
    pub signer: &'a SignerId,
    pub snapshot_kind: SignerKind,
    pub account: &'a ContractAddress,
    pub network_id: [u8; 32],
    pub auth_digest: &'a [u8; 32],
    pub max_webauthn_bytes: usize,
    pub max_delegated_bytes: usize,
}

fn invalid_signature() -> StellarError {
    StellarError::Common(CommonError::InvalidProposalSignature)
}

pub fn verify_approval(
    context: &ApprovalContext,
    kind: &str,
    value: &str,
) -> Result<VerifiedApproval, StellarError> {
    let bytes = decode_canonical_base64(value)
        .ok_or_else(|| StellarError::invalid_input("signature value is not canonical base64"))?;
    let kind = SignerKind::parse_supported(kind)
        .ok_or_else(|| StellarError::invalid_input("unknown signature kind"))?;
    if kind != context.snapshot_kind {
        return Err(StellarError::InvalidProposal {
            reason: InvalidProposalReason::SignatureKindMismatch,
        });
    }
    let simple = |bytes: Vec<u8>| VerifiedApproval {
        kind,
        value: bytes,
        delegated: None,
    };
    match (kind, context.signer) {
        (SignerKind::Ed25519, SignerId::External { key_data, .. }) => {
            let signature: [u8; 64] =
                bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| StellarError::InvalidProposal {
                        reason: InvalidProposalReason::Ed25519SignatureLength,
                    })?;
            let key: [u8; 32] = key_data
                .as_slice()
                .try_into()
                .map_err(|_| invalid_signature())?;
            if !verify_ed25519_strict(&key, context.auth_digest, &signature) {
                return Err(invalid_signature());
            }
            Ok(simple(bytes))
        }
        (SignerKind::Webauthn, SignerId::External { key_data, .. }) => {
            let webauthn =
                WebauthnValue::decode(&bytes, context.max_webauthn_bytes).map_err(|_| {
                    StellarError::InvalidProposal {
                        reason: InvalidProposalReason::WebauthnSigDataInvalid,
                    }
                })?;
            webauthn
                .verify(context.auth_digest, key_data)
                .map_err(|_| invalid_signature())?;
            Ok(simple(bytes))
        }
        (SignerKind::Delegated, SignerId::Delegated(DelegatedAddress::Account(key))) => {
            let entry = DelegatedEntry::decode(&bytes, context.max_delegated_bytes)?;
            let signature = entry.check_shape(*key, context.account, context.auth_digest)?;
            if !entry.verify(context.network_id, *key, &signature) {
                return Err(invalid_signature());
            }
            Ok(VerifiedApproval {
                kind,
                value: bytes,
                delegated: Some(entry),
            })
        }
        (SignerKind::Ed25519 | SignerKind::Webauthn, SignerId::Delegated(_))
        | (SignerKind::Delegated, SignerId::External { .. })
        | (SignerKind::Delegated, SignerId::Delegated(DelegatedAddress::Other(_)))
        | (SignerKind::Unsupported, _) => Err(invalid_signature()),
    }
}
