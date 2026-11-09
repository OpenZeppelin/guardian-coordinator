use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::encoding::decode_canonical_base64;
use crate::error::{SignerUnsupportedReason, StellarError};
use crate::ids::{
    DelegatedAddress, SignerId, SignerKind, VerifierAllowlists, VerifierInstance, classify,
};
use crate::webauthn::WebauthnValue;

pub const SESSION_MESSAGE_TAG: &str = "Guardian Stellar Session v1";
const SEP53_PREFIX: &[u8] = b"Stellar Signed Message:\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionChallenge {
    pub deployment_id: String,
    pub network: String,
    pub network_id: [u8; 32],
    pub signer_id: String,
    pub nonce: [u8; 32],
    pub issued_at: u64,
    pub expires_at: u64,
}

impl SessionChallenge {
    pub fn message(&self) -> Vec<u8> {
        format!(
            "{SESSION_MESSAGE_TAG}\n\
             Authenticate with the Proposal Service. This signature does not authorize a transaction.\n\
             Guardian: {}\n\
             Network: {}\n\
             Network ID: {}\n\
             Signer: {}\n\
             Nonce: {}\n\
             Issued At: {}\n\
             Expires At: {}",
            self.deployment_id,
            self.network,
            hex::encode(self.network_id),
            self.signer_id,
            hex::encode(self.nonce),
            self.issued_at,
            self.expires_at,
        )
        .into_bytes()
    }
}

pub fn sep53_hash(message: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(SEP53_PREFIX);
    hasher.update(message);
    hasher.finalize().into()
}

pub fn session_webauthn_challenge(message: &[u8]) -> Vec<u8> {
    let tag_len = message
        .iter()
        .position(|b| *b == b'\n')
        .unwrap_or(message.len());
    let mut challenge = message[..tag_len].to_vec();
    challenge.extend_from_slice(&Sha256::digest(message));
    challenge
}

pub fn verify_ed25519_strict(key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    VerifyingKey::from_bytes(key)
        .map(|key| {
            key.verify_strict(message, &Signature::from_bytes(signature))
                .is_ok()
        })
        .unwrap_or(false)
}

#[derive(Clone, PartialEq, Eq)]
pub enum DecodedProof {
    Ed25519([u8; 64]),
    Webauthn(WebauthnValue),
    Delegated([u8; 64]),
}

impl std::fmt::Debug for DecodedProof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodedProof::Ed25519(_) => f.write_str("Ed25519(..)"),
            DecodedProof::Webauthn(value) => f.debug_tuple("Webauthn").field(value).finish(),
            DecodedProof::Delegated(_) => f.write_str("Delegated(..)"),
        }
    }
}

impl DecodedProof {
    pub fn kind(&self) -> SignerKind {
        match self {
            DecodedProof::Ed25519(_) => SignerKind::Ed25519,
            DecodedProof::Webauthn(_) => SignerKind::Webauthn,
            DecodedProof::Delegated(_) => SignerKind::Delegated,
        }
    }
}

pub fn decode_proof(
    signer: &SignerId,
    kind: &str,
    value: &str,
    max_webauthn_bytes: usize,
) -> Result<DecodedProof, StellarError> {
    let form = signer.require_supported_form()?;
    let kind = SignerKind::parse_supported(kind)
        .ok_or_else(|| StellarError::invalid_input("unknown proof kind"))?;
    if kind != form {
        return Err(StellarError::invalid_input(
            "proof kind does not match the signer id",
        ));
    }
    let bytes = decode_canonical_base64(value)
        .ok_or_else(|| StellarError::invalid_input("proof value is not canonical base64"))?;
    match kind {
        SignerKind::Ed25519 => bytes
            .try_into()
            .map(DecodedProof::Ed25519)
            .map_err(|_| StellarError::invalid_input("Ed25519 proof is not 64 bytes")),
        SignerKind::Webauthn => WebauthnValue::decode(&bytes, max_webauthn_bytes)
            .map(DecodedProof::Webauthn)
            .map_err(|_| StellarError::invalid_input("WebAuthn proof has an invalid structure")),
        SignerKind::Delegated => bytes
            .try_into()
            .map(DecodedProof::Delegated)
            .map_err(|_| StellarError::invalid_input("delegated proof is not 64 bytes")),
        SignerKind::Unsupported => Err(StellarError::invalid_input("unknown proof kind")),
    }
}

pub fn verify_proof(
    challenge: &SessionChallenge,
    signer: &SignerId,
    proof: &DecodedProof,
) -> Result<(), StellarError> {
    match (signer, proof) {
        (SignerId::External { key_data, .. }, DecodedProof::Ed25519(signature)) => {
            let key: [u8; 32] = key_data
                .as_slice()
                .try_into()
                .map_err(|_| StellarError::authentication_failed())?;
            if verify_ed25519_strict(&key, &challenge.message(), signature) {
                Ok(())
            } else {
                Err(StellarError::authentication_failed())
            }
        }
        (SignerId::External { key_data, .. }, DecodedProof::Webauthn(value)) => value
            .verify(&session_webauthn_challenge(&challenge.message()), key_data)
            .map_err(|_| StellarError::authentication_failed()),
        (
            SignerId::Delegated(DelegatedAddress::Account(key)),
            DecodedProof::Delegated(signature),
        ) => {
            if verify_ed25519_strict(key, &sep53_hash(&challenge.message()), signature) {
                Ok(())
            } else {
                Err(StellarError::authentication_failed())
            }
        }
        (SignerId::External { .. }, DecodedProof::Delegated(_))
        | (
            SignerId::Delegated(_),
            DecodedProof::Ed25519(_) | DecodedProof::Webauthn(_) | DecodedProof::Delegated(_),
        ) => Err(StellarError::authentication_failed()),
    }
}

pub fn check_verifier(
    signer: &SignerId,
    proof_kind: SignerKind,
    verifier: Option<VerifierInstance>,
    allowlists: &VerifierAllowlists,
) -> Result<SignerKind, StellarError> {
    let unsupported = |reason| StellarError::SignerUnsupported {
        signer_id: signer.to_string(),
        reason,
    };
    match verifier {
        None => Err(unsupported(SignerUnsupportedReason::VerifierNotDeployed)),
        Some(instance) => {
            let kind = classify(signer, Some(instance), allowlists);
            if kind == proof_kind {
                Ok(kind)
            } else {
                Err(unsupported(SignerUnsupportedReason::VerifierNotAllowlisted))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webauthn::WebauthnValue;

    #[test]
    fn debug_output_carries_no_proof_bytes() {
        let value = WebauthnValue {
            authenticator_data: vec![0xab; 37],
            client_data: br#"{"type":"webauthn.get","challenge":"secret-challenge"}"#.to_vec(),
            signature: [0xcd; 64],
        };
        for printed in [
            format!("{:?}", DecodedProof::Webauthn(value)),
            format!("{:?}", DecodedProof::Ed25519([0xef; 64])),
            format!("{:?}", DecodedProof::Delegated([0xef; 64])),
        ] {
            for leaked in [
                "secret-challenge",
                "171",
                "205",
                "239",
                "abab",
                "cdcd",
                "efef",
            ] {
                assert!(!printed.contains(leaked), "{printed} contains {leaked}");
            }
        }
    }
}
