use coordinator_stellar::auth::sep53_hash;
use coordinator_stellar::encoding::encode_base64;
use ed25519_dalek::{Signer, SigningKey};

use super::env;

pub struct Wallet {
    pub signing: SigningKey,
    pub address: String,
}

impl Wallet {
    pub fn from_env(secret: &str) -> Self {
        let key = stellar_strkey::ed25519::PrivateKey::from_string(&env(secret)).unwrap();
        Self::from_seed(key.0)
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(&seed);
        let address = stellar_strkey::ed25519::PublicKey(signing.verifying_key().to_bytes())
            .to_string()
            .as_str()
            .to_owned();
        Self { signing, address }
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    pub fn signer_id(&self) -> String {
        format!("delegated:{}", self.address)
    }

    pub fn sep53_proof(&self, message: &[u8]) -> String {
        encode_base64(&self.signing.sign(&sep53_hash(message)).to_bytes())
    }

    pub fn sign(&self, bytes: &[u8]) -> [u8; 64] {
        self.signing.sign(bytes).to_bytes()
    }
}
