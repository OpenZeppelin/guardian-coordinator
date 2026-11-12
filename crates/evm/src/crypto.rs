use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use serde_json::{Value, json};
use sha3::{Digest, Keccak256};

pub const DOMAIN_NAME: &str = "Guardian Coordinator EVM Session";
pub const DOMAIN_VERSION: &str = "1";
const DOMAIN_TYPE: &str = "EIP712Domain(string name,string version,uint256 chainId)";
const SESSION_TYPE: &str = "GuardianEvmSession(address wallet,string deployment,bytes32 nonce,uint64 issuedAt,uint64 expiresAt)";

pub fn keccak(data: &[u8]) -> [u8; 32] {
    Keccak256::digest(data).into()
}

pub fn word_u64(value: u64) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[24..].copy_from_slice(&value.to_be_bytes());
    word
}

pub fn word_u128(value: u128) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[16..].copy_from_slice(&value.to_be_bytes());
    word
}

pub fn word_address(address: &[u8; 20]) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[12..].copy_from_slice(address);
    word
}

pub fn address_of(key: &VerifyingKey) -> [u8; 20] {
    let point = key.to_encoded_point(false);
    let hash = keccak(&point.as_bytes()[1..]);
    hash[12..].try_into().expect("20 bytes")
}

pub fn recover(prehash: &[u8; 32], signature: &[u8; 65]) -> Option<[u8; 20]> {
    let v = match signature[64] {
        27 | 28 => signature[64] - 27,
        0 | 1 => signature[64],
        _ => return None,
    };
    let parsed = Signature::from_slice(&signature[..64]).ok()?;
    if parsed.normalize_s().is_some() {
        return None;
    }
    let key =
        VerifyingKey::recover_from_prehash(prehash, &parsed, RecoveryId::from_byte(v)?).ok()?;
    Some(address_of(&key))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMessage {
    pub chain_id: u64,
    pub wallet: [u8; 20],
    pub deployment: String,
    pub nonce: [u8; 32],
    pub issued_at: u64,
    pub expires_at: u64,
}

impl SessionMessage {
    fn domain_separator(&self) -> [u8; 32] {
        let mut data = keccak(DOMAIN_TYPE.as_bytes()).to_vec();
        data.extend(keccak(DOMAIN_NAME.as_bytes()));
        data.extend(keccak(DOMAIN_VERSION.as_bytes()));
        data.extend(word_u64(self.chain_id));
        keccak(&data)
    }

    fn struct_hash(&self) -> [u8; 32] {
        let mut data = keccak(SESSION_TYPE.as_bytes()).to_vec();
        data.extend(word_address(&self.wallet));
        data.extend(keccak(self.deployment.as_bytes()));
        data.extend(self.nonce);
        data.extend(word_u64(self.issued_at));
        data.extend(word_u64(self.expires_at));
        keccak(&data)
    }

    pub fn digest(&self) -> [u8; 32] {
        let mut data = vec![0x19, 0x01];
        data.extend(self.domain_separator());
        data.extend(self.struct_hash());
        keccak(&data)
    }

    pub fn typed_data(&self) -> Value {
        json!({
            "domain": {"name": DOMAIN_NAME, "version": DOMAIN_VERSION, "chainId": self.chain_id},
            "primaryType": "GuardianEvmSession",
            "types": {
                "EIP712Domain": [
                    {"name": "name", "type": "string"},
                    {"name": "version", "type": "string"},
                    {"name": "chainId", "type": "uint256"}
                ],
                "GuardianEvmSession": [
                    {"name": "wallet", "type": "address"},
                    {"name": "deployment", "type": "string"},
                    {"name": "nonce", "type": "bytes32"},
                    {"name": "issuedAt", "type": "uint64"},
                    {"name": "expiresAt", "type": "uint64"}
                ]
            },
            "message": {
                "wallet": format!("0x{}", hex::encode(self.wallet)),
                "deployment": self.deployment,
                "nonce": format!("0x{}", hex::encode(self.nonce)),
                "issuedAt": self.issued_at,
                "expiresAt": self.expires_at
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use k256::ecdsa::SigningKey;

    use super::*;

    #[test]
    fn recovers_the_signer_of_a_session_digest() {
        let key = SigningKey::from_slice(&[0x44; 32]).unwrap();
        let wallet = address_of(key.verifying_key());
        let message = SessionMessage {
            chain_id: 31337,
            wallet,
            deployment: "coordinator.local".into(),
            nonce: [7; 32],
            issued_at: 1,
            expires_at: 301,
        };
        let (signature, recovery) = key.sign_prehash_recoverable(&message.digest()).unwrap();
        let mut bytes = [0u8; 65];
        bytes[..64].copy_from_slice(&signature.to_bytes());
        bytes[64] = recovery.to_byte() + 27;
        assert_eq!(recover(&message.digest(), &bytes), Some(wallet));

        let other = SessionMessage {
            deployment: "other.example".into(),
            ..message
        };
        assert_ne!(recover(&other.digest(), &bytes), Some(wallet));
    }

    #[test]
    fn malleable_and_malformed_signatures_recover_nothing() {
        let key = SigningKey::from_slice(&[0x44; 32]).unwrap();
        let wallet = address_of(key.verifying_key());
        let prehash = [9u8; 32];
        let (signature, recovery) = key.sign_prehash_recoverable(&prehash).unwrap();
        let mut low = [0u8; 65];
        low[..64].copy_from_slice(&signature.to_bytes());
        low[64] = recovery.to_byte();
        assert_eq!(recover(&prehash, &low), Some(wallet));

        let (r, s) = signature.split_scalars();
        let high_s = Signature::from_scalars(r, -*s).unwrap();
        for v in [0u8, 1, 27, 28] {
            let mut high = [0u8; 65];
            high[..64].copy_from_slice(&high_s.to_bytes());
            high[64] = v;
            assert_eq!(recover(&prehash, &high), None, "high S with v {v}");
        }
        for v in [2u8, 26, 29, 35, 255] {
            let mut odd = low;
            odd[64] = v;
            assert_eq!(recover(&prehash, &odd), None, "v {v}");
        }
        let mut zero_r = low;
        zero_r[..32].fill(0);
        assert_eq!(recover(&prehash, &zero_r), None);
        let mut flipped = low;
        flipped[64] ^= 1;
        assert_ne!(recover(&prehash, &flipped), Some(wallet));
    }

    #[test]
    fn address_matches_foundry_for_seed_0x44() {
        let key = SigningKey::from_slice(&[0x44; 32]).unwrap();
        assert_eq!(
            hex::encode(address_of(key.verifying_key())),
            "7564105e977516c53be337314c7e53838967bdac"
        );
    }
}
