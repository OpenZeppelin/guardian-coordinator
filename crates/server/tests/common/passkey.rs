use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use coordinator_stellar::encoding::encode_base64;
use p256::ecdsa::signature::hazmat::PrehashSigner;
use p256::ecdsa::{Signature, SigningKey};
use sha2::{Digest, Sha256};
use stellar_xdr::{Limits, ScBytes, ScMap, ScMapEntry, ScSymbol, ScVal, WriteXdr};

pub const FLAG_UP: u8 = 0x01;
pub const FLAG_UV: u8 = 0x04;
pub const VALID_FLAGS: u8 = FLAG_UP | FLAG_UV;
const CREDENTIAL_ID: [u8; 16] = [0xcc; 16];

pub struct Passkey {
    signing: SigningKey,
    pub signer_id: String,
}

pub enum Form {
    LowS,
    HighS,
}

impl Passkey {
    pub fn p256_a(verifier: &str) -> Self {
        Self::from_scalar(1, verifier)
    }

    pub fn p256_b(verifier: &str) -> Self {
        Self::from_scalar(2, verifier)
    }

    fn from_scalar(byte: u8, verifier: &str) -> Self {
        let signing = SigningKey::from_slice(&[byte; 32]).unwrap();
        let mut key_data = signing
            .verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec();
        key_data.extend(CREDENTIAL_ID);
        Self {
            signer_id: format!("external:{verifier}:{}", hex::encode(key_data)),
            signing,
        }
    }

    pub fn assert(&self, challenge: &[u8]) -> String {
        self.assert_with(challenge, VALID_FLAGS, Form::LowS)
    }

    pub fn assert_with(&self, challenge: &[u8], flags: u8, form: Form) -> String {
        let mut authenticator_data = vec![0u8; 37];
        authenticator_data[32] = flags;
        let client_data = format!(
            r#"{{"type":"webauthn.get","challenge":"{}","origin":"https://coordinator.test"}}"#,
            URL_SAFE_NO_PAD.encode(challenge)
        )
        .into_bytes();
        let mut hasher = Sha256::new();
        hasher.update(&authenticator_data);
        hasher.update(Sha256::digest(&client_data));
        let signature: Signature = self.signing.sign_prehash(&hasher.finalize()).unwrap();
        let low = signature.normalize_s().unwrap_or(signature);
        let signature = match form {
            Form::LowS => low,
            Form::HighS => {
                let (r, s) = low.split_scalars();
                Signature::from_scalars(r, -*s).unwrap()
            }
        };
        encode_base64(&sig_data(
            &authenticator_data,
            &client_data,
            &signature.to_bytes(),
        ))
    }
}

pub fn sig_data(authenticator_data: &[u8], client_data: &[u8], signature: &[u8]) -> Vec<u8> {
    let entry = |key: &str, value: &[u8]| ScMapEntry {
        key: ScVal::Symbol(ScSymbol(key.try_into().unwrap())),
        val: ScVal::Bytes(ScBytes(value.to_vec().try_into().unwrap())),
    };
    ScVal::Map(Some(ScMap(
        vec![
            entry("authenticator_data", authenticator_data),
            entry("client_data", client_data),
            entry("signature", signature),
        ]
        .try_into()
        .unwrap(),
    )))
    .to_xdr(Limits::none())
    .unwrap()
}
