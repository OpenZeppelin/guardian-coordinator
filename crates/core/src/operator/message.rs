pub const OPERATOR_LOGIN_TAG: &str = "Guardian Coordinator Operator Login v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorChallenge {
    pub deployment_id: String,
    pub public_key: String,
    pub nonce: [u8; 32],
    pub issued_at: i64,
    pub expires_at: i64,
}

impl OperatorChallenge {
    pub fn message(&self) -> String {
        format!(
            "{OPERATOR_LOGIN_TAG}\n\
             Purpose: operator session\n\
             Coordinator: {}\n\
             Key: {}\n\
             Nonce: {}\n\
             Issued At: {}\n\
             Expires At: {}",
            self.deployment_id,
            self.public_key,
            hex::encode(self.nonce),
            self.issued_at,
            self.expires_at,
        )
    }
}

pub fn verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    ed25519_dalek::VerifyingKey::from_bytes(public_key)
        .map(|key| {
            key.verify_strict(message, &ed25519_dalek::Signature::from_bytes(signature))
                .is_ok()
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    fn challenge(key: &SigningKey) -> OperatorChallenge {
        OperatorChallenge {
            deployment_id: "coordinator.example.org".into(),
            public_key: hex::encode(key.verifying_key().as_bytes()),
            nonce: [7; 32],
            issued_at: 1_791_936_000,
            expires_at: 1_791_936_300,
        }
    }

    #[test]
    fn the_message_names_its_purpose_and_never_uses_a_signer_tag() {
        let key = SigningKey::from_bytes(&[1; 32]);
        let message = challenge(&key).message();
        assert!(
            message
                .starts_with("Guardian Coordinator Operator Login v1\nPurpose: operator session\n")
        );
        assert!(!message.contains("Guardian Stellar Session"));
        assert!(message.contains("Coordinator: coordinator.example.org"));
        assert!(message.contains(&format!("Nonce: {}", "07".repeat(32))));
    }

    #[test]
    fn a_signature_over_another_message_fails() {
        let key = SigningKey::from_bytes(&[1; 32]);
        let c = challenge(&key);
        let public = key.verifying_key().to_bytes();
        let good = key.sign(c.message().as_bytes()).to_bytes();
        assert!(verify(&public, c.message().as_bytes(), &good));
        let mut other = c.clone();
        other.deployment_id = "elsewhere.example.org".into();
        assert!(!verify(&public, other.message().as_bytes(), &good));
    }
}
