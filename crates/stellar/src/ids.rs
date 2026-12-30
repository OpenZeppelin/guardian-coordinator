use std::collections::BTreeSet;
use std::fmt;

use coordinator_network_api::CommonError;
use sha2::{Digest, Sha256};
use stellar_strkey::{Contract, Strkey, ed25519};
use stellar_xdr::{
    AccountId as XdrAccountId, ClaimableBalanceId, ContractId, Hash, PoolId, PublicKey, ScAddress,
    ScVal, Uint256,
};

use crate::encoding::decode_lower_hex;
use crate::error::{SignerUnsupportedReason, StellarError};

pub const ACCOUNT_ID_PREFIX: &str = "stellar:";
pub const MAX_KEY_DATA_BYTES: usize = 256;
const P256_UNCOMPRESSED_LEN: usize = 65;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetworkName(String);

impl NetworkName {
    pub fn parse(raw: &str) -> Option<Self> {
        let bytes = raw.as_bytes();
        let valid = (1..=32).contains(&bytes.len())
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
        valid.then(|| Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NetworkName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn network_id(passphrase: &str) -> [u8; 32] {
    Sha256::digest(passphrase.as_bytes()).into()
}

/// `Strkey::to_string` returns a fixed-capacity string, not a `String`.
fn encode_strkey(key: Strkey) -> String {
    key.to_string().as_str().to_owned()
}

fn canonical_strkey(raw: &str) -> Option<Strkey> {
    let key = Strkey::from_string(raw).ok()?;
    (key.to_string().as_str() == raw).then_some(key)
}

pub fn account_key(raw: &str) -> Option<[u8; 32]> {
    match canonical_strkey(raw)? {
        Strkey::PublicKeyEd25519(ed25519::PublicKey(key)) => Some(key),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContractAddress(pub [u8; 32]);

impl ContractAddress {
    pub fn parse(raw: &str) -> Option<Self> {
        match canonical_strkey(raw)? {
            Strkey::Contract(Contract(id)) => Some(Self(id)),
            _ => None,
        }
    }

    pub fn to_strkey(&self) -> String {
        encode_strkey(Strkey::Contract(Contract(self.0)))
    }

    pub fn to_sc_address(&self) -> ScAddress {
        ScAddress::Contract(ContractId(Hash(self.0)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountId {
    pub network: NetworkName,
    pub address: ContractAddress,
}

impl AccountId {
    pub fn parse(raw: &str, is_configured: impl Fn(&str) -> bool) -> Result<Self, StellarError> {
        let rest = raw
            .strip_prefix(ACCOUNT_ID_PREFIX)
            .ok_or(StellarError::Common(CommonError::UnsupportedForNetwork))?;
        let (network, address) = rest
            .split_once(':')
            .ok_or_else(|| StellarError::invalid_input("account id has no address"))?;
        let network = NetworkName::parse(network)
            .ok_or_else(|| StellarError::invalid_input("account id network name is invalid"))?;
        let address = ContractAddress::parse(address).ok_or_else(|| {
            StellarError::invalid_input("account id address is not a canonical contract strkey")
        })?;
        if !is_configured(network.as_str()) {
            return Err(StellarError::UnsupportedNetwork {
                network: network.as_str().to_owned(),
            });
        }
        Ok(Self { network, address })
    }

    pub fn derive(network: NetworkName, address: ContractAddress) -> Self {
        Self { network, address }
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{ACCOUNT_ID_PREFIX}{}:{}",
            self.network,
            self.address.to_strkey()
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SignerKind {
    Ed25519,
    Webauthn,
    Delegated,
    Unsupported,
}

impl SignerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SignerKind::Ed25519 => "ed25519",
            SignerKind::Webauthn => "webauthn",
            SignerKind::Delegated => "delegated",
            SignerKind::Unsupported => "unsupported",
        }
    }

    pub fn parse_supported(raw: &str) -> Option<Self> {
        match raw {
            "ed25519" => Some(SignerKind::Ed25519),
            "webauthn" => Some(SignerKind::Webauthn),
            "delegated" => Some(SignerKind::Delegated),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DelegatedAddress {
    Account([u8; 32]),
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SignerId {
    Delegated(DelegatedAddress),
    External {
        verifier: ContractAddress,
        key_data: Vec<u8>,
    },
}

impl SignerId {
    pub fn parse(raw: &str) -> Result<Self, StellarError> {
        if let Some(address) = raw.strip_prefix("delegated:") {
            return match canonical_strkey(address) {
                Some(Strkey::PublicKeyEd25519(ed25519::PublicKey(key))) => {
                    Ok(SignerId::Delegated(DelegatedAddress::Account(key)))
                }
                Some(
                    Strkey::Contract(_)
                    | Strkey::MuxedAccountEd25519(_)
                    | Strkey::ClaimableBalance(_)
                    | Strkey::LiquidityPool(_)
                    | Strkey::MuxedContract(_),
                ) => Ok(SignerId::Delegated(DelegatedAddress::Other(
                    address.to_owned(),
                ))),
                _ => Err(StellarError::invalid_input(
                    "delegated signer id is not a canonical address strkey",
                )),
            };
        }
        if let Some(rest) = raw.strip_prefix("external:") {
            let (verifier, key_hex) = rest
                .split_once(':')
                .ok_or_else(|| StellarError::invalid_input("external signer id has no key data"))?;
            let verifier = ContractAddress::parse(verifier).ok_or_else(|| {
                StellarError::invalid_input("external signer verifier is not a contract strkey")
            })?;
            let key_data = decode_lower_hex(key_hex).ok_or_else(|| {
                StellarError::invalid_input("external signer key data is not lowercase hex")
            })?;
            return Ok(SignerId::External { verifier, key_data });
        }
        Err(StellarError::invalid_input(
            "signer id has an unknown prefix",
        ))
    }

    pub fn local_form(&self) -> Result<SignerKind, SignerUnsupportedReason> {
        match self {
            SignerId::Delegated(DelegatedAddress::Account(_)) => Ok(SignerKind::Delegated),
            SignerId::Delegated(DelegatedAddress::Other(_)) => {
                Err(SignerUnsupportedReason::DelegatedAddressUnsupported)
            }
            SignerId::External { key_data, .. } if key_data.len() == 32 => Ok(SignerKind::Ed25519),
            SignerId::External { key_data, .. } if is_webauthn_key_data(key_data) => {
                Ok(SignerKind::Webauthn)
            }
            SignerId::External { .. } => Err(SignerUnsupportedReason::KeyDataInvalid),
        }
    }

    pub fn require_supported_form(&self) -> Result<SignerKind, StellarError> {
        self.local_form()
            .map_err(|reason| StellarError::SignerUnsupported {
                signer_id: self.to_string(),
                reason,
            })
    }

    pub fn from_scval(value: &ScVal) -> Result<Self, StellarError> {
        let ScVal::Vec(Some(items)) = value else {
            return Err(StellarError::rpc_validation_failed());
        };
        match items.as_slice() {
            [ScVal::Symbol(tag), ScVal::Address(address)] if tag.as_slice() == b"Delegated" => {
                Ok(SignerId::Delegated(delegated_address(address)))
            }
            [
                ScVal::Symbol(tag),
                ScVal::Address(ScAddress::Contract(ContractId(Hash(verifier)))),
                ScVal::Bytes(key_data),
            ] if tag.as_slice() == b"External" => Ok(SignerId::External {
                verifier: ContractAddress(*verifier),
                key_data: key_data.to_vec(),
            }),
            _ => Err(StellarError::rpc_validation_failed()),
        }
    }
}

impl fmt::Display for SignerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignerId::Delegated(DelegatedAddress::Account(key)) => write!(
                f,
                "delegated:{}",
                Strkey::PublicKeyEd25519(ed25519::PublicKey(*key)).to_string()
            ),
            SignerId::Delegated(DelegatedAddress::Other(address)) => {
                write!(f, "delegated:{address}")
            }
            SignerId::External { verifier, key_data } => write!(
                f,
                "external:{}:{}",
                verifier.to_strkey(),
                hex::encode(key_data)
            ),
        }
    }
}

pub fn address_strkey(address: &ScAddress) -> String {
    match delegated_address(address) {
        DelegatedAddress::Account(key) => {
            encode_strkey(Strkey::PublicKeyEd25519(ed25519::PublicKey(key)))
        }
        DelegatedAddress::Other(strkey) => strkey,
    }
}

fn delegated_address(address: &ScAddress) -> DelegatedAddress {
    match address {
        ScAddress::Account(XdrAccountId(PublicKey::PublicKeyTypeEd25519(Uint256(key)))) => {
            DelegatedAddress::Account(*key)
        }
        ScAddress::Contract(ContractId(Hash(id))) => {
            DelegatedAddress::Other(encode_strkey(Strkey::Contract(Contract(*id))))
        }
        ScAddress::MuxedAccount(muxed) => DelegatedAddress::Other(encode_strkey(
            Strkey::MuxedAccountEd25519(ed25519::MuxedAccount {
                ed25519: muxed.ed25519.0,
                id: muxed.id,
            }),
        )),
        ScAddress::ClaimableBalance(ClaimableBalanceId::ClaimableBalanceIdTypeV0(Hash(id))) => {
            DelegatedAddress::Other(encode_strkey(Strkey::ClaimableBalance(
                stellar_strkey::ClaimableBalance::V0(*id),
            )))
        }
        ScAddress::LiquidityPool(PoolId(Hash(id))) => DelegatedAddress::Other(encode_strkey(
            Strkey::LiquidityPool(stellar_strkey::LiquidityPool(*id)),
        )),
        ScAddress::MuxedContract(muxed) => DelegatedAddress::Other(encode_strkey(
            Strkey::MuxedContract(stellar_strkey::MuxedContract {
                contract_id: muxed.contract_id.0.0,
                id: muxed.id,
            }),
        )),
    }
}

pub fn is_webauthn_key_data(key_data: &[u8]) -> bool {
    (P256_UNCOMPRESSED_LEN..=MAX_KEY_DATA_BYTES).contains(&key_data.len())
        && key_data[0] == 0x04
        && p256::PublicKey::from_sec1_bytes(&key_data[..P256_UNCOMPRESSED_LEN]).is_ok()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifierAllowlists {
    pub ed25519: BTreeSet<[u8; 32]>,
    pub webauthn: BTreeSet<[u8; 32]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifierInstance {
    Wasm([u8; 32]),
    NotWasm,
}

pub fn classify(
    signer: &SignerId,
    verifier: Option<VerifierInstance>,
    allowlists: &VerifierAllowlists,
) -> SignerKind {
    match signer {
        SignerId::Delegated(DelegatedAddress::Account(_)) => SignerKind::Delegated,
        SignerId::Delegated(DelegatedAddress::Other(_)) => SignerKind::Unsupported,
        SignerId::External { key_data, .. } => match verifier {
            Some(VerifierInstance::Wasm(hash))
                if allowlists.ed25519.contains(&hash) && key_data.len() == 32 =>
            {
                SignerKind::Ed25519
            }
            Some(VerifierInstance::Wasm(hash))
                if allowlists.webauthn.contains(&hash) && is_webauthn_key_data(key_data) =>
            {
                SignerKind::Webauthn
            }
            _ => SignerKind::Unsupported,
        },
    }
}

#[cfg(test)]
mod tests {
    use stellar_xdr::{MuxedContract, ScSymbol, ScVec};

    use super::*;

    /// Encoded by @stellar/stellar-sdk 17.4.0: contract id 32 x 0x07, id 9.
    const MUXED_CONTRACT: &str =
        "WADQOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOAAAAAAAAAAABEHN4";

    #[test]
    fn a_muxed_contract_address_is_read_and_unsupported_as_a_signer() {
        let address = ScAddress::MuxedContract(MuxedContract {
            id: 9,
            contract_id: ContractId(Hash([7; 32])),
        });
        assert_eq!(address_strkey(&address), MUXED_CONTRACT);

        let on_chain = SignerId::from_scval(&ScVal::Vec(Some(ScVec(
            vec![
                ScVal::Symbol(ScSymbol("Delegated".try_into().unwrap())),
                ScVal::Address(address),
            ]
            .try_into()
            .unwrap(),
        ))))
        .unwrap();
        let id = format!("delegated:{MUXED_CONTRACT}");
        assert_eq!(SignerId::parse(&id).unwrap(), on_chain);
        assert_eq!(on_chain.to_string(), id);
        assert_eq!(
            on_chain.local_form(),
            Err(SignerUnsupportedReason::DelegatedAddressUnsupported)
        );
        assert!(ContractAddress::parse(MUXED_CONTRACT).is_none());
    }
}
