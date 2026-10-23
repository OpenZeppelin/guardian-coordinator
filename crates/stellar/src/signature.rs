use crate::auth::verify_ed25519_strict;
use crate::encoding::decode_canonical_base64;
use crate::error::{InvalidProposalReason, StellarError};
use crate::ids::SignerKind;
use coordinator_network_api::CommonError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedApproval {
    pub kind: SignerKind,
    pub value: Vec<u8>,
    pub auth_payload_value: Vec<u8>,
}

pub fn verify_approval(
    snapshot_kind: SignerKind,
    key_data: &[u8],
    auth_digest: &[u8; 32],
    kind: &str,
    value: &str,
) -> Result<VerifiedApproval, StellarError> {
    let bytes = decode_canonical_base64(value)
        .ok_or_else(|| StellarError::invalid_input("signature value is not canonical base64"))?;
    let kind = SignerKind::parse_supported(kind)
        .ok_or_else(|| StellarError::invalid_input("unknown signature kind"))?;
    if kind != snapshot_kind {
        return Err(StellarError::InvalidProposal {
            reason: InvalidProposalReason::SignatureKindMismatch,
        });
    }
    match kind {
        SignerKind::Ed25519 => {
            let signature: [u8; 64] =
                bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| StellarError::InvalidProposal {
                        reason: InvalidProposalReason::Ed25519SignatureLength,
                    })?;
            let key: [u8; 32] = key_data
                .try_into()
                .map_err(|_| StellarError::Common(CommonError::InvalidProposalSignature))?;
            if !verify_ed25519_strict(&key, auth_digest, &signature) {
                return Err(StellarError::Common(CommonError::InvalidProposalSignature));
            }
            Ok(VerifiedApproval {
                kind,
                auth_payload_value: bytes.clone(),
                value: bytes,
            })
        }
        SignerKind::Webauthn | SignerKind::Delegated | SignerKind::Unsupported => Err(
            StellarError::invalid_input("this signature kind is not implemented in Gate 0"),
        ),
    }
}
