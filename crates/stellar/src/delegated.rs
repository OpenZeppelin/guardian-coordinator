use std::fmt;

use sha2::{Digest, Sha256};
use stellar_xdr::{
    AccountId, Hash, HashIdPreimage, HashIdPreimageSorobanAuthorization,
    HashIdPreimageSorobanAuthorizationWithAddress, LedgerEntryData, Limits, PublicKey, ScAddress,
    ScVal, SorobanAddressCredentials, SorobanAuthorizationEntry, SorobanAuthorizedFunction,
    SorobanCredentials, Uint256, WriteXdr,
};

use crate::auth::verify_ed25519_strict;
use crate::chain::classic_account;
use crate::encoding::decode_xdr;
use crate::error::{CredentialsType, InvalidProposalReason, SignerUnsupportedReason, StellarError};
use crate::ids::ContractAddress;

pub const DEFAULT_MAX_ENTRY_BYTES: usize = 2048;
const CHECK_AUTH: &[u8] = b"__check_auth";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialsVersion {
    V1,
    V2,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DelegatedEntry {
    entry: SorobanAuthorizationEntry,
    credentials: SorobanAddressCredentials,
    version: CredentialsVersion,
}

impl fmt::Debug for DelegatedEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DelegatedEntry")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

fn invalid() -> StellarError {
    StellarError::InvalidProposal {
        reason: InvalidProposalReason::DelegatedEntryInvalid,
    }
}

fn account_address(key: [u8; 32]) -> ScAddress {
    ScAddress::Account(AccountId(PublicKey::PublicKeyTypeEd25519(Uint256(key))))
}

impl DelegatedEntry {
    pub fn decode(bytes: &[u8], max_bytes: usize) -> Result<Self, StellarError> {
        if bytes.len() > max_bytes {
            return Err(invalid());
        }
        let entry: SorobanAuthorizationEntry = decode_xdr(bytes).map_err(|_| invalid())?;
        let (credentials, version) = match &entry.credentials {
            SorobanCredentials::Address(credentials) => {
                (credentials.clone(), CredentialsVersion::V1)
            }
            SorobanCredentials::AddressV2(credentials) => {
                (credentials.clone(), CredentialsVersion::V2)
            }
            SorobanCredentials::SourceAccount => {
                return Err(StellarError::CredentialsUnsupported {
                    credentials_type: CredentialsType::SourceAccount,
                });
            }
            SorobanCredentials::AddressWithDelegates(_) => {
                return Err(StellarError::CredentialsUnsupported {
                    credentials_type: CredentialsType::AddressWithDelegates,
                });
            }
        };
        Ok(Self {
            entry,
            credentials,
            version,
        })
    }

    pub fn nonce(&self) -> i64 {
        self.credentials.nonce
    }

    pub fn expiration(&self) -> u32 {
        self.credentials.signature_expiration_ledger
    }

    pub fn check_shape(
        &self,
        signer_key: [u8; 32],
        account: &ContractAddress,
        digest: &[u8; 32],
    ) -> Result<[u8; 64], StellarError> {
        if self.credentials.address != account_address(signer_key) {
            return Err(invalid());
        }
        let signature = self.single_signature(signer_key).ok_or_else(invalid)?;
        let invocation = &self.entry.root_invocation;
        let SorobanAuthorizedFunction::ContractFn(call) = &invocation.function else {
            return Err(invalid());
        };
        let digest_arg = match call.args.as_slice() {
            [ScVal::Bytes(bytes)] => bytes.as_slice() == digest,
            _ => false,
        };
        let shaped = call.contract_address == account.to_sc_address()
            && call.function_name.0.as_slice() == CHECK_AUTH
            && digest_arg
            && invocation.sub_invocations.is_empty();
        if shaped {
            Ok(signature)
        } else {
            Err(invalid())
        }
    }

    fn single_signature(&self, signer_key: [u8; 32]) -> Option<[u8; 64]> {
        let ScVal::Vec(Some(elements)) = &self.credentials.signature else {
            return None;
        };
        let [ScVal::Map(Some(map))] = elements.as_slice() else {
            return None;
        };
        let [public_key, signature] = map.as_slice() else {
            return None;
        };
        let bytes_of = |entry: &stellar_xdr::ScMapEntry, name: &[u8]| match (&entry.key, &entry.val)
        {
            (ScVal::Symbol(key), ScVal::Bytes(value)) if key.0.as_slice() == name => {
                Some(value.as_slice().to_vec())
            }
            _ => None,
        };
        let key = bytes_of(public_key, b"public_key")?;
        let signature = bytes_of(signature, b"signature")?;
        (key == signer_key).then_some(())?;
        signature.try_into().ok()
    }

    pub fn signed_hash(&self, network_id: [u8; 32]) -> [u8; 32] {
        let preimage = match self.version {
            CredentialsVersion::V1 => {
                HashIdPreimage::SorobanAuthorization(HashIdPreimageSorobanAuthorization {
                    network_id: Hash(network_id),
                    nonce: self.credentials.nonce,
                    signature_expiration_ledger: self.credentials.signature_expiration_ledger,
                    invocation: self.entry.root_invocation.clone(),
                })
            }
            CredentialsVersion::V2 => HashIdPreimage::SorobanAuthorizationWithAddress(
                HashIdPreimageSorobanAuthorizationWithAddress {
                    network_id: Hash(network_id),
                    nonce: self.credentials.nonce,
                    signature_expiration_ledger: self.credentials.signature_expiration_ledger,
                    address: self.credentials.address.clone(),
                    invocation: self.entry.root_invocation.clone(),
                },
            ),
        };
        Sha256::digest(
            preimage
                .to_xdr(Limits::none())
                .expect("a decoded entry re-encodes"),
        )
        .into()
    }

    pub fn verify(&self, network_id: [u8; 32], signer_key: [u8; 32], signature: &[u8; 64]) -> bool {
        verify_ed25519_strict(&signer_key, &self.signed_hash(network_id), signature)
    }
}

pub fn classic_account_check(
    thresholds: Option<[u8; 4]>,
    signer_id: &str,
) -> Result<(), StellarError> {
    let unsupported = |reason| StellarError::SignerUnsupported {
        signer_id: signer_id.to_owned(),
        reason,
    };
    let [master, _, medium, _] =
        thresholds.ok_or_else(|| unsupported(SignerUnsupportedReason::ClassicAccountNotFound))?;
    if master > 0 && master >= medium {
        Ok(())
    } else {
        Err(unsupported(SignerUnsupportedReason::ClassicAccountMultikey))
    }
}

pub struct ChainState {
    pub thresholds: Option<[u8; 4]>,
    pub nonce_exists: bool,
    pub latest_ledger: u32,
}

impl ChainState {
    pub fn from_reads(
        account: Option<&LedgerEntryData>,
        nonce: Option<&LedgerEntryData>,
        latest_ledger: u32,
    ) -> Result<Self, StellarError> {
        Ok(Self {
            thresholds: account.map(classic_account).transpose()?,
            nonce_exists: nonce.is_some(),
            latest_ledger,
        })
    }
}

pub struct DelegatedSigner<'a> {
    pub signer_id: &'a str,
    pub g_address: &'a str,
}

pub fn chain_check(
    signer: &DelegatedSigner,
    entry: &DelegatedEntry,
    state: &ChainState,
    proposal_expiration: u32,
    max_lifetime: u32,
) -> Result<(), StellarError> {
    classic_account_check(state.thresholds, signer.signer_id)?;
    if state.nonce_exists {
        return Err(StellarError::NonceConsumed {
            address: signer.g_address.to_owned(),
            nonce: entry.nonce(),
        });
    }
    let expiration = u64::from(entry.expiration());
    let latest_bound = u64::from(state.latest_ledger) + u64::from(max_lifetime);
    if expiration < u64::from(proposal_expiration) || expiration > latest_bound {
        return Err(StellarError::InvalidProposal {
            reason: InvalidProposalReason::DelegatedExpirationOutOfRange,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use ed25519_dalek::{Signer, SigningKey};
    use stellar_xdr::{
        ContractId, InvokeContractArgs, ScMap, ScMapEntry, ScSymbol, ScVec,
        SorobanAddressCredentialsWithDelegates, SorobanAuthorizedInvocation,
    };

    use super::*;
    use crate::ids::network_id;

    const V1_ENTRY: &str = "AAAAAQAAAAAAAAAA0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAAAAAAKgBQ3yAAAAAQAAAAAQAAAAEAAAARAAAAAQAAAAIAAAAPAAAACnB1YmxpY19rZXkAAAAAAA0AAAAg0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAPAAAACXNpZ25hdHVyZQAAAAAAAA0AAABAxXuHGBiJwdgk0Jnq7ZWWUtvKeIrBOpumEL4eMCkzcfDC2tO7ekPuLr7dgY3DxuHNYw2IV4Ev0/aBBmrkCjreBwAAAAAAAAABAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEAAAAMX19jaGVja19hdXRoAAAAAQAAAA0AAAAg/Gjp8bJyV7sgRmUW7Gav0PrjLuIifSWFVLwDgR+MyF4AAAAA";
    const V2_ENTRY: &str = "AAAAAgAAAAAAAAAA0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAAAAAAKgBQ3yAAAAAQAAAAAQAAAAEAAAARAAAAAQAAAAIAAAAPAAAACnB1YmxpY19rZXkAAAAAAA0AAAAg0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzcAAAAPAAAACXNpZ25hdHVyZQAAAAAAAA0AAABAKCXzbqYqzAJ+UWwcYAUy2/N6p8sDpGgfn35xXYNY7ZQfSvrMS8sqtP9KCXxSb/+8P11QnJaYYCtCr59pcFqVDQAAAAAAAAABAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEAAAAMX19jaGVja19hdXRoAAAAAQAAAA0AAAAg/Gjp8bJyV7sgRmUW7Gav0PrjLuIifSWFVLwDgR+MyF4AAAAA";
    const DIGEST: &str = "fc68e9f1b27257bb20466516ec66afd0fae32ee2227d258554bc03811f8cc85e";
    const TESTNET: &str = "Test SDF Network ; September 2015";

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[0x11; 32])
    }

    fn signer_key() -> [u8; 32] {
        key().verifying_key().to_bytes()
    }

    fn account() -> ContractAddress {
        ContractAddress([1; 32])
    }

    fn digest() -> [u8; 32] {
        hex::decode(DIGEST).unwrap().try_into().unwrap()
    }

    fn decoded(base64: &str) -> DelegatedEntry {
        DelegatedEntry::decode(&STANDARD.decode(base64).unwrap(), DEFAULT_MAX_ENTRY_BYTES).unwrap()
    }

    fn raw(base64: &str) -> SorobanAuthorizationEntry {
        decode_xdr(&STANDARD.decode(base64).unwrap()).unwrap()
    }

    fn encode(entry: &SorobanAuthorizationEntry) -> Vec<u8> {
        entry.to_xdr(Limits::none()).unwrap()
    }

    fn credentials_mut(entry: &mut SorobanAuthorizationEntry) -> &mut SorobanAddressCredentials {
        match &mut entry.credentials {
            SorobanCredentials::Address(c) | SorobanCredentials::AddressV2(c) => c,
            _ => unreachable!(),
        }
    }

    fn call_mut(entry: &mut SorobanAuthorizationEntry) -> &mut InvokeContractArgs {
        match &mut entry.root_invocation.function {
            SorobanAuthorizedFunction::ContractFn(call) => call,
            _ => unreachable!(),
        }
    }

    fn shape(entry: &SorobanAuthorizationEntry) -> Result<[u8; 64], StellarError> {
        DelegatedEntry::decode(&encode(entry), DEFAULT_MAX_ENTRY_BYTES)?.check_shape(
            signer_key(),
            &account(),
            &digest(),
        )
    }

    type Mutation<'a> = Box<dyn Fn(&mut SorobanAuthorizationEntry) + 'a>;

    fn entry_invalid() -> StellarError {
        invalid()
    }

    #[test]
    fn worked_examples_verify() {
        let network = network_id(TESTNET);
        for (entry, hash, version) in [
            (
                V1_ENTRY,
                "730347f9101c7ed6b3ebcedca0223183c47b00a8082a4db0572ccacfc38074cb",
                CredentialsVersion::V1,
            ),
            (
                V2_ENTRY,
                "147318ee6068dd8566d6944f5394aa9ab8cce422f0ced40b055cb740572753c7",
                CredentialsVersion::V2,
            ),
        ] {
            let entry = decoded(entry);
            assert_eq!(entry.version, version);
            assert_eq!(hex::encode(entry.signed_hash(network)), hash);
            let signature = entry
                .check_shape(signer_key(), &account(), &digest())
                .unwrap();
            assert!(entry.verify(network, signer_key(), &signature));
            assert_eq!(entry.nonce(), 42);
            assert_eq!(entry.expiration(), 5_300_000);
        }
    }

    #[test]
    fn the_preimage_must_match_the_credentials_version() {
        let network = network_id(TESTNET);
        let mut swapped = raw(V2_ENTRY);
        swapped.credentials =
            SorobanCredentials::Address(credentials_mut(&mut swapped.clone()).clone());
        let entry = DelegatedEntry::decode(&encode(&swapped), DEFAULT_MAX_ENTRY_BYTES).unwrap();
        let signature = entry
            .check_shape(signer_key(), &account(), &digest())
            .unwrap();
        assert!(!entry.verify(network, signer_key(), &signature));
        let other_network = network_id("Public Global Stellar Network ; September 2015");
        let v1 = decoded(V1_ENTRY);
        let signature = v1.check_shape(signer_key(), &account(), &digest()).unwrap();
        assert!(!v1.verify(other_network, signer_key(), &signature));
    }

    #[test]
    fn decode_failures() {
        let bytes = STANDARD.decode(V1_ENTRY).unwrap();
        assert_eq!(
            DelegatedEntry::decode(&bytes, bytes.len() - 1),
            Err(entry_invalid())
        );
        let mut trailing = bytes.clone();
        trailing.extend([0; 4]);
        assert_eq!(
            DelegatedEntry::decode(&trailing, DEFAULT_MAX_ENTRY_BYTES),
            Err(entry_invalid())
        );
        assert_eq!(
            DelegatedEntry::decode(&[1, 2, 3], DEFAULT_MAX_ENTRY_BYTES),
            Err(entry_invalid())
        );
        let mut source = raw(V1_ENTRY);
        source.credentials = SorobanCredentials::SourceAccount;
        assert_eq!(
            DelegatedEntry::decode(&encode(&source), DEFAULT_MAX_ENTRY_BYTES),
            Err(StellarError::CredentialsUnsupported {
                credentials_type: CredentialsType::SourceAccount
            })
        );
        let mut delegates = raw(V1_ENTRY);
        delegates.credentials =
            SorobanCredentials::AddressWithDelegates(SorobanAddressCredentialsWithDelegates {
                address_credentials: credentials_mut(&mut raw(V1_ENTRY)).clone(),
                delegates: Default::default(),
            });
        assert_eq!(
            DelegatedEntry::decode(&encode(&delegates), DEFAULT_MAX_ENTRY_BYTES),
            Err(StellarError::CredentialsUnsupported {
                credentials_type: CredentialsType::AddressWithDelegates
            })
        );
    }

    #[test]
    fn shape_failures() {
        let symbol = |name: &str| ScVal::Symbol(ScSymbol(name.try_into().unwrap()));
        let bytes = |value: &[u8]| ScVal::Bytes(value.to_vec().try_into().unwrap());
        let signature_map = |entries: Vec<ScMapEntry>| {
            ScVal::Vec(Some(ScVec(
                vec![ScVal::Map(Some(ScMap(entries.try_into().unwrap())))]
                    .try_into()
                    .unwrap(),
            )))
        };
        let pair = |k: &str, v: &[u8]| ScMapEntry {
            key: symbol(k),
            val: bytes(v),
        };
        let mutations: Vec<Mutation<'_>> = vec![
            Box::new(|e| credentials_mut(e).address = account_address([2; 32])),
            Box::new(|e| {
                credentials_mut(e).address = ScAddress::Contract(ContractId(Hash(signer_key())))
            }),
            Box::new(move |e| {
                let ScVal::Vec(Some(v)) = credentials_mut(e).signature.clone() else {
                    unreachable!()
                };
                let mut items = v.to_vec();
                items.push(items[0].clone());
                credentials_mut(e).signature = ScVal::Vec(Some(ScVec(items.try_into().unwrap())));
            }),
            Box::new(move |e| {
                credentials_mut(e).signature = signature_map(vec![
                    pair("signature", &[1; 64]),
                    pair("public_key", &signer_key()),
                ])
            }),
            Box::new(move |e| {
                credentials_mut(e).signature = signature_map(vec![
                    pair("public_key", &[3; 32]),
                    pair("signature", &[1; 64]),
                ])
            }),
            Box::new(move |e| {
                credentials_mut(e).signature = signature_map(vec![
                    pair("public_key", &signer_key()),
                    pair("signature", &[1; 63]),
                ])
            }),
            Box::new(|e| credentials_mut(e).signature = ScVal::Vec(None)),
            Box::new(|e| credentials_mut(e).signature = ScVal::Vec(Some(ScVec::default()))),
            Box::new(|e| call_mut(e).contract_address = ContractAddress([2; 32]).to_sc_address()),
            Box::new(|e| call_mut(e).function_name = ScSymbol("check_auth".try_into().unwrap())),
            Box::new(move |e| {
                let mut args = call_mut(e).args.to_vec();
                args.push(args[0].clone());
                call_mut(e).args = args.try_into().unwrap();
            }),
            Box::new(move |e| call_mut(e).args = vec![bytes(&digest()[..31])].try_into().unwrap()),
            Box::new(move |e| call_mut(e).args = vec![bytes(&[9; 32])].try_into().unwrap()),
            Box::new(|e| {
                let child = SorobanAuthorizedInvocation {
                    function: e.root_invocation.function.clone(),
                    sub_invocations: Default::default(),
                };
                e.root_invocation.sub_invocations = vec![child].try_into().unwrap();
            }),
        ];
        assert!(shape(&raw(V1_ENTRY)).is_ok());
        for (index, mutate) in mutations.iter().enumerate() {
            let mut entry = raw(V1_ENTRY);
            mutate(&mut entry);
            assert_eq!(shape(&entry), Err(entry_invalid()), "mutation {index}");
        }
    }

    #[test]
    fn classic_accounts() {
        let id = "delegated:G";
        assert_eq!(classic_account_check(Some([1, 0, 0, 0]), id), Ok(()));
        assert_eq!(classic_account_check(Some([2, 255, 2, 255]), id), Ok(()));
        for (thresholds, reason) in [
            (None, SignerUnsupportedReason::ClassicAccountNotFound),
            (
                Some([0, 0, 0, 0]),
                SignerUnsupportedReason::ClassicAccountMultikey,
            ),
            (
                Some([1, 0, 2, 0]),
                SignerUnsupportedReason::ClassicAccountMultikey,
            ),
        ] {
            assert_eq!(
                classic_account_check(thresholds, id),
                Err(StellarError::SignerUnsupported {
                    signer_id: id.into(),
                    reason
                })
            );
        }
    }

    #[test]
    fn chain_check_order_and_bounds() {
        let entry = decoded(V1_ENTRY);
        let signer = DelegatedSigner {
            signer_id: "delegated:GDIEVM",
            g_address: "GDIEVM",
        };
        let state = |thresholds, nonce_exists, latest_ledger| ChainState {
            thresholds,
            nonce_exists,
            latest_ledger,
        };
        let ok = Some([1, 0, 0, 0]);
        let check = |s: &ChainState, e: u32| chain_check(&signer, &entry, s, e, 121_680);
        assert_eq!(
            check(&state(None, true, 0), 5_300_000).unwrap_err(),
            StellarError::SignerUnsupported {
                signer_id: "delegated:GDIEVM".into(),
                reason: SignerUnsupportedReason::ClassicAccountNotFound
            }
        );
        assert_eq!(
            check(&state(ok, true, 0), 6_000_000).unwrap_err(),
            StellarError::NonceConsumed {
                address: "GDIEVM".into(),
                nonce: 42
            }
        );
        let out_of_range = StellarError::InvalidProposal {
            reason: InvalidProposalReason::DelegatedExpirationOutOfRange,
        };
        assert_eq!(check(&state(ok, false, 5_178_320), 5_300_000), Ok(()));
        assert_eq!(
            check(&state(ok, false, 5_178_319), 5_300_000),
            Err(out_of_range.clone())
        );
        assert_eq!(
            check(&state(ok, false, 5_200_000), 5_300_001),
            Err(out_of_range)
        );
        assert_eq!(check(&state(ok, false, 5_200_000), 5_300_000), Ok(()));
    }

    #[test]
    fn debug_hides_the_entry() {
        let printed = format!("{:?}", decoded(V1_ENTRY));
        assert!(!printed.contains("public_key"));
        assert!(printed.contains("V1"));
    }

    #[test]
    fn signing_matches_the_worked_example() {
        let entry = decoded(V1_ENTRY);
        let expected = entry
            .check_shape(signer_key(), &account(), &digest())
            .unwrap();
        let signed = key().sign(&entry.signed_hash(network_id(TESTNET)));
        assert_eq!(signed.to_bytes(), expected);
    }
}
