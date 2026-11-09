use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use sha2::{Digest, Sha256};
use stellar_xdr::ScVal;

use crate::encoding::decode_xdr;

pub const DEFAULT_MAX_SIG_DATA_BYTES: usize = 4096;
pub const MAX_CLIENT_DATA_BYTES: usize = 1024;
const P256_KEY_BYTES: usize = 65;
const MIN_AUTHENTICATOR_DATA_BYTES: usize = 37;
const FLAGS_OFFSET: usize = 32;
const FLAG_UP: u8 = 0x01;
const FLAG_UV: u8 = 0x04;
const FLAG_BE: u8 = 0x08;
const FLAG_BS: u8 = 0x10;
const GET_TYPE: &str = "webauthn.get";
const KEYS: [&[u8]; 3] = [b"authenticator_data", b"client_data", b"signature"];
const ORDER: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];
const HALF_ORDER: [u8; 32] = [
    0x7f, 0xff, 0xff, 0xff, 0x80, 0x00, 0x00, 0x00, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xde, 0x73, 0x7d, 0x56, 0xd3, 0x8b, 0xcf, 0x42, 0x79, 0xdc, 0xe5, 0x61, 0x7e, 0x31, 0x92, 0xa8,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidStructure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationFailed;

#[derive(Clone, PartialEq, Eq)]
pub struct WebauthnValue {
    pub authenticator_data: Vec<u8>,
    pub client_data: Vec<u8>,
    pub signature: [u8; 64],
}

impl fmt::Debug for WebauthnValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebauthnValue")
            .field("authenticator_data_bytes", &self.authenticator_data.len())
            .field("client_data_bytes", &self.client_data.len())
            .finish_non_exhaustive()
    }
}

impl WebauthnValue {
    pub fn decode(bytes: &[u8], max_bytes: usize) -> Result<Self, InvalidStructure> {
        if bytes.len() > max_bytes {
            return Err(InvalidStructure);
        }
        let ScVal::Map(Some(map)) = decode_xdr::<ScVal>(bytes).map_err(|_| InvalidStructure)?
        else {
            return Err(InvalidStructure);
        };
        let [authenticator_data, client_data, signature] = <[_; 3]>::try_from(map.0.to_vec())
            .map_err(|_| InvalidStructure)?
            .into_iter()
            .zip(KEYS)
            .map(|(entry, name)| match (entry.key, entry.val) {
                (ScVal::Symbol(key), ScVal::Bytes(value)) if key.0.as_slice() == name => {
                    Ok(value.0.to_vec())
                }
                _ => Err(InvalidStructure),
            })
            .collect::<Result<Vec<_>, _>>()?
            .try_into()
            .map_err(|_| InvalidStructure)?;
        Ok(Self {
            authenticator_data,
            client_data,
            signature: signature.try_into().map_err(|_| InvalidStructure)?,
        })
    }

    pub fn verify(&self, challenge: &[u8], key_data: &[u8]) -> Result<(), VerificationFailed> {
        let fail = VerificationFailed;
        if self.client_data.len() > MAX_CLIENT_DATA_BYTES || self.client_data.contains(&b'\\') {
            return Err(fail);
        }
        let text = std::str::from_utf8(&self.client_data).map_err(|_| fail)?;
        let client = ClientData::parse(text).ok_or(fail)?;
        if client.kind != GET_TYPE || client.challenge != URL_SAFE_NO_PAD.encode(challenge) {
            return Err(fail);
        }
        let flags = *self
            .authenticator_data
            .get(FLAGS_OFFSET)
            .filter(|_| self.authenticator_data.len() >= MIN_AUTHENTICATOR_DATA_BYTES)
            .ok_or(fail)?;
        let backup_consistent = flags & FLAG_BS == 0 || flags & FLAG_BE != 0;
        if flags & FLAG_UP == 0 || flags & FLAG_UV == 0 || !backup_consistent {
            return Err(fail);
        }
        let (r, s) = self.signature.split_at(32);
        let in_range = |v: &[u8], max: &[u8; 32], inclusive: bool| {
            v.iter().any(|b| *b != 0)
                && if inclusive {
                    v <= max.as_slice()
                } else {
                    v < max.as_slice()
                }
        };
        if !in_range(r, &ORDER, false) || !in_range(s, &HALF_ORDER, true) {
            return Err(fail);
        }
        let key = key_data
            .get(..P256_KEY_BYTES)
            .filter(|key| key[0] == 0x04)
            .and_then(|key| VerifyingKey::from_sec1_bytes(key).ok())
            .ok_or(fail)?;
        let signature = Signature::from_slice(&self.signature).map_err(|_| fail)?;
        let mut hasher = Sha256::new();
        hasher.update(&self.authenticator_data);
        hasher.update(Sha256::digest(&self.client_data));
        key.verify_prehash(&hasher.finalize(), &signature)
            .map_err(|_| fail)
    }
}

struct ClientData {
    kind: String,
    challenge: String,
}

impl ClientData {
    fn parse(text: &str) -> Option<Self> {
        let mut deserializer = serde_json::Deserializer::from_str(text);
        let fields = deserializer.deserialize_map(ClientDataVisitor).ok()?;
        deserializer.end().ok()?;
        fields
    }
}

struct ClientDataVisitor;

impl<'de> Visitor<'de> for ClientDataVisitor {
    type Value = Option<ClientData>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a client data JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut kinds = Vec::new();
        let mut challenges = Vec::new();
        while let Some(name) = map.next_key::<String>()? {
            match name.as_str() {
                "type" => kinds.push(map.next_value::<serde_json::Value>()?),
                "challenge" => challenges.push(map.next_value::<serde_json::Value>()?),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let single_string = |values: Vec<serde_json::Value>| match values.as_slice() {
            [serde_json::Value::String(value)] => Some(value.clone()),
            _ => None,
        };
        Ok(single_string(kinds)
            .zip(single_string(challenges))
            .map(|(kind, challenge)| ClientData { kind, challenge }))
    }
}

#[cfg(test)]
mod tests {
    use p256::ecdsa::SigningKey;
    use p256::ecdsa::signature::hazmat::PrehashSigner;
    use stellar_xdr::{Limits, ScBytes, ScMap, ScMapEntry, ScSymbol, WriteXdr};

    use super::*;

    const CHALLENGE: [u8; 32] = [7; 32];
    const VALID_FLAGS: u8 = FLAG_UP | FLAG_UV;

    fn signing_key() -> SigningKey {
        SigningKey::from_slice(&[1; 32]).unwrap()
    }

    fn key_data() -> Vec<u8> {
        let mut key = signing_key()
            .verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec();
        key.extend([0xcc; 16]);
        key
    }

    fn authenticator_data(flags: u8, len: usize) -> Vec<u8> {
        let mut data = vec![0u8; len.max(FLAGS_OFFSET + 1)];
        data[FLAGS_OFFSET] = flags;
        data.truncate(len);
        data
    }

    fn client_data(challenge: &str) -> Vec<u8> {
        format!(
            r#"{{"type":"webauthn.get","challenge":"{challenge}","origin":"https://coordinator.test"}}"#
        )
        .into_bytes()
    }

    fn signed(authenticator_data: Vec<u8>, client_data: Vec<u8>) -> WebauthnValue {
        let mut hasher = Sha256::new();
        hasher.update(&authenticator_data);
        hasher.update(Sha256::digest(&client_data));
        let signature: Signature = signing_key().sign_prehash(&hasher.finalize()).unwrap();
        let signature = signature.normalize_s().unwrap_or(signature);
        WebauthnValue {
            authenticator_data,
            client_data,
            signature: signature.to_bytes().into(),
        }
    }

    fn valid() -> WebauthnValue {
        signed(
            authenticator_data(VALID_FLAGS, 37),
            client_data(&URL_SAFE_NO_PAD.encode(CHALLENGE)),
        )
    }

    fn verify(value: &WebauthnValue) -> Result<(), VerificationFailed> {
        value.verify(&CHALLENGE, &key_data())
    }

    fn entry(key: &str, value: ScVal) -> ScMapEntry {
        ScMapEntry {
            key: ScVal::Symbol(ScSymbol(key.try_into().unwrap())),
            val: value,
        }
    }

    fn bytes(value: &[u8]) -> ScVal {
        ScVal::Bytes(ScBytes(value.to_vec().try_into().unwrap()))
    }

    fn encode(entries: Vec<ScMapEntry>) -> Vec<u8> {
        ScVal::Map(Some(ScMap(entries.try_into().unwrap())))
            .to_xdr(Limits::none())
            .unwrap()
    }

    fn entries(value: &WebauthnValue) -> Vec<ScMapEntry> {
        vec![
            entry("authenticator_data", bytes(&value.authenticator_data)),
            entry("client_data", bytes(&value.client_data)),
            entry("signature", bytes(&value.signature)),
        ]
    }

    fn with_signature(value: &WebauthnValue, r: [u8; 32], s: [u8; 32]) -> WebauthnValue {
        let mut signature = [0u8; 64];
        signature[..32].copy_from_slice(&r);
        signature[32..].copy_from_slice(&s);
        WebauthnValue {
            signature,
            ..value.clone()
        }
    }

    #[test]
    fn a_valid_assertion_decodes_and_verifies() {
        let value = valid();
        let decoded =
            WebauthnValue::decode(&encode(entries(&value)), DEFAULT_MAX_SIG_DATA_BYTES).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(verify(&decoded), Ok(()));
    }

    #[test]
    fn structure_failures() {
        let value = valid();
        let mut swapped = entries(&value);
        swapped.swap(0, 1);
        let mut extra = entries(&value);
        extra.push(entry("extra", bytes(b"")));
        let mut short = entries(&value);
        short[2] = entry("signature", bytes(&[1; 63]));
        let mut trailing = encode(entries(&value));
        trailing.extend([0, 0, 0, 0]);
        let absent = ScVal::Map(None).to_xdr(Limits::none()).unwrap();
        let bare = bytes(&value.signature).to_xdr(Limits::none()).unwrap();
        let mut not_bytes = entries(&value);
        not_bytes[1] = entry("client_data", ScVal::U32(1));
        for encoded in [
            encode(swapped),
            encode(extra),
            encode(short),
            encode(not_bytes),
            trailing,
            absent,
            bare,
        ] {
            assert_eq!(
                WebauthnValue::decode(&encoded, DEFAULT_MAX_SIG_DATA_BYTES),
                Err(InvalidStructure)
            );
        }
        let encoded = encode(entries(&value));
        assert_eq!(
            WebauthnValue::decode(&encoded, encoded.len() - 1),
            Err(InvalidStructure)
        );
    }

    #[test]
    fn client_data_failures() {
        let challenge = URL_SAFE_NO_PAD.encode(CHALLENGE);
        let mut oversized = client_data(&challenge);
        oversized.truncate(oversized.len() - 1);
        oversized
            .extend(format!(r#","pad":"{}"}}"#, "x".repeat(MAX_CLIENT_DATA_BYTES)).into_bytes());
        let cases: Vec<Vec<u8>> = vec![
            oversized,
            format!(r#"{{"type":"webauthn.get","challenge":"{challenge}","o":"a\/b"}}"#)
                .into_bytes(),
            vec![0x7b, 0xff, 0x7d],
            format!(r#"["webauthn.get","{challenge}"]"#).into_bytes(),
            format!(r#"{{"type":"webauthn.get","type":"webauthn.get","challenge":"{challenge}"}}"#)
                .into_bytes(),
            format!(
                r#"{{"type":"webauthn.get","challenge":"{challenge}","challenge":"{challenge}"}}"#
            )
            .into_bytes(),
            format!(r#"{{"type":1,"challenge":"{challenge}"}}"#).into_bytes(),
            format!(r#"{{"type":"webauthn.create","challenge":"{challenge}"}}"#).into_bytes(),
            format!(r#"{{"challenge":"{challenge}"}}"#).into_bytes(),
            format!(r#"{{"type":"webauthn.get","challenge":"{challenge}"}} x"#).into_bytes(),
        ];
        for data in cases {
            let value = signed(authenticator_data(VALID_FLAGS, 37), data);
            assert_eq!(verify(&value), Err(VerificationFailed));
        }
    }

    #[test]
    fn nested_and_extra_members_are_ignored() {
        let challenge = URL_SAFE_NO_PAD.encode(CHALLENGE);
        let data = format!(
            r#"{{"origin":"x","challenge":"{challenge}","nested":{{"type":1,"challenge":2}},"type":"webauthn.get","crossOrigin":false}}"#
        );
        let value = signed(authenticator_data(VALID_FLAGS, 37), data.into_bytes());
        assert_eq!(verify(&value), Ok(()));
    }

    #[test]
    fn deeply_nested_other_members_are_accepted() {
        let challenge = URL_SAFE_NO_PAD.encode(CHALLENGE);
        let nested = format!("{}1{}", "[".repeat(300), "]".repeat(300));
        let data =
            format!(r#"{{"type":"webauthn.get","challenge":"{challenge}","extra":{nested}}}"#);
        let value = signed(authenticator_data(VALID_FLAGS, 37), data.into_bytes());
        assert!(value.client_data.len() <= MAX_CLIENT_DATA_BYTES);
        assert_eq!(verify(&value), Ok(()));
    }

    #[test]
    fn challenge_must_be_the_exact_encoding() {
        let standard = base64::engine::general_purpose::STANDARD.encode(CHALLENGE);
        let padded = format!("{}=", URL_SAFE_NO_PAD.encode(CHALLENGE));
        let other = URL_SAFE_NO_PAD.encode([8u8; 32]);
        for challenge in [standard, padded, other] {
            let value = signed(authenticator_data(VALID_FLAGS, 37), client_data(&challenge));
            assert_eq!(verify(&value), Err(VerificationFailed));
        }
    }

    #[test]
    fn authenticator_data_failures() {
        let challenge = URL_SAFE_NO_PAD.encode(CHALLENGE);
        for (flags, len) in [
            (VALID_FLAGS, 36),
            (FLAG_UV, 37),
            (FLAG_UP, 37),
            (VALID_FLAGS | FLAG_BS, 37),
        ] {
            let value = signed(authenticator_data(flags, len), client_data(&challenge));
            assert_eq!(verify(&value), Err(VerificationFailed));
        }
        let backed_up = signed(
            authenticator_data(VALID_FLAGS | FLAG_BS | FLAG_BE, 37),
            client_data(&challenge),
        );
        assert_eq!(verify(&backed_up), Ok(()));
    }

    #[test]
    fn signature_range_failures() {
        let value = valid();
        let (r, s): ([u8; 32], [u8; 32]) = (
            value.signature[..32].try_into().unwrap(),
            value.signature[32..].try_into().unwrap(),
        );
        let mut high = ORDER;
        let mut borrow = 0i16;
        for i in (0..32).rev() {
            let d = high[i] as i16 - s[i] as i16 - borrow;
            borrow = i16::from(d < 0);
            high[i] = (d + 256 * borrow) as u8;
        }
        for (r, s) in [([0; 32], s), (r, [0; 32]), (ORDER, s), (r, high)] {
            assert_eq!(
                verify(&with_signature(&value, r, s)),
                Err(VerificationFailed)
            );
        }
    }

    #[test]
    fn key_failures() {
        let value = valid();
        let other = {
            let mut key = SigningKey::from_slice(&[2; 32])
                .unwrap()
                .verifying_key()
                .to_encoded_point(false)
                .as_bytes()
                .to_vec();
            key.extend([0xcc; 16]);
            key
        };
        let compressed = signing_key()
            .verifying_key()
            .to_encoded_point(true)
            .as_bytes()
            .to_vec();
        for key in [other, compressed, key_data()[..64].to_vec()] {
            assert_eq!(value.verify(&CHALLENGE, &key), Err(VerificationFailed));
        }
    }

    #[test]
    fn debug_hides_the_bytes() {
        let printed = format!("{:?}", valid());
        assert!(!printed.contains("webauthn.get"));
        assert!(printed.contains("client_data_bytes"));
    }
}
