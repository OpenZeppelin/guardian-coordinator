//! Reading an OpenZeppelin smart account's context rules straight from its
//! contract storage (stellar-contracts `packages/accounts/src/smart_account/
//! storage.rs`), instead of one `get_context_rule` simulation per rule id.
//!
//! Rule ids come from `NextId`, which only ever grows, and removed ids are
//! never reused, so the ids in use can lie anywhere below `NextId`. Reading
//! `ContextRuleData(id)` for every id below it covers all of them in a few
//! batched `getLedgerEntries` calls. The layout belongs to that contract, so
//! each network lists the account wasm hashes this reader may be used on.

use sha2::{Digest, Sha256};
use stellar_xdr::{
    ContractDataDurability, ContractDataEntry, LedgerEntryData, LedgerKey, LedgerKeyContractData,
    Limits, ScBytes, ScMap, ScSymbol, ScVal, ScVec, WriteXdr,
};

use crate::error::StellarError;
use crate::ids::{ContractAddress, DelegatedAddress, SignerId};

/// Rule ids read at most: five `getLedgerEntries` calls of 200 keys.
pub const MAX_RULE_IDS: u32 = 1000;

fn invalid() -> StellarError {
    StellarError::rpc_validation_failed()
}

fn symbol(name: &str) -> ScVal {
    ScVal::Symbol(ScSymbol(name.try_into().expect("a short ASCII symbol")))
}

/// A `#[contracttype]` enum variant: `Vec[Symbol(name), fields...]`.
fn variant(name: &str, fields: Vec<ScVal>) -> ScVal {
    let mut items = vec![symbol(name)];
    items.extend(fields);
    ScVal::Vec(Some(ScVec(items.try_into().expect("a short vector"))))
}

fn persistent(contract: &ContractAddress, key: ScVal) -> LedgerKey {
    LedgerKey::ContractData(LedgerKeyContractData {
        contract: contract.to_sc_address(),
        key,
        durability: ContractDataDurability::Persistent,
    })
}

/// The contract's `Signer` value for a signer this service can authenticate;
/// `None` for a delegated signer that is not a classic account.
pub fn signer_scval(signer: &SignerId) -> Option<ScVal> {
    match signer {
        SignerId::Delegated(DelegatedAddress::Account(key)) => Some(variant(
            "Delegated",
            vec![ScVal::Address(crate::ledger::classic_account_address(*key))],
        )),
        SignerId::Delegated(DelegatedAddress::Other(_)) => None,
        SignerId::External { verifier, key_data } => Some(variant(
            "External",
            vec![
                ScVal::Address(verifier.to_sc_address()),
                ScVal::Bytes(ScBytes(key_data.clone().try_into().ok()?)),
            ],
        )),
    }
}

/// `SignerLookup(sha256(XDR(signer)))`, which maps a signer to its global id.
pub fn signer_lookup_key(account: &ContractAddress, signer: &ScVal) -> Option<LedgerKey> {
    let xdr = signer.to_xdr(Limits::none()).ok()?;
    let hash: [u8; 32] = Sha256::digest(xdr).into();
    Some(persistent(
        account,
        variant(
            "SignerLookup",
            vec![ScVal::Bytes(ScBytes(hash.to_vec().try_into().ok()?))],
        ),
    ))
}

pub fn rule_key(account: &ContractAddress, id: u32) -> LedgerKey {
    persistent(account, variant("ContextRuleData", vec![ScVal::U32(id)]))
}

/// `NextId` and `Count` from the account's instance storage.
pub fn rule_counters(instance: &LedgerEntryData) -> Result<(u32, u32), StellarError> {
    let LedgerEntryData::ContractData(ContractDataEntry {
        val: ScVal::ContractInstance(instance),
        ..
    }) = instance
    else {
        return Err(invalid());
    };
    let empty = ScMap::default();
    let storage = instance.storage.as_ref().unwrap_or(&empty);
    let read = |name: &str| -> Result<u32, StellarError> {
        let key = variant(name, vec![]);
        match storage
            .iter()
            .find(|entry| entry.key == key)
            .map(|e| &e.val)
        {
            None => Ok(0),
            Some(ScVal::U32(value)) => Ok(*value),
            Some(_) => Err(invalid()),
        }
    };
    Ok((read("NextId")?, read("Count")?))
}

/// The global signer id stored in a `SignerLookup` entry.
pub fn signer_id(entry: &LedgerEntryData) -> Result<u32, StellarError> {
    match entry {
        LedgerEntryData::ContractData(ContractDataEntry {
            val: ScVal::U32(id),
            ..
        }) => Ok(*id),
        _ => Err(invalid()),
    }
}

/// What registration needs from a `ContextRuleEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRule {
    pub signer_ids: Vec<u32>,
    pub valid_until: Option<u32>,
}

/// A `ContextRuleEntry` (fields in the contract's sorted order: context_type,
/// name, policy_ids, signer_ids, valid_until).
pub fn stored_rule(entry: &LedgerEntryData) -> Result<StoredRule, StellarError> {
    let LedgerEntryData::ContractData(ContractDataEntry {
        val: ScVal::Map(Some(map)),
        ..
    }) = entry
    else {
        return Err(invalid());
    };
    const FIELDS: [&str; 5] = [
        "context_type",
        "name",
        "policy_ids",
        "signer_ids",
        "valid_until",
    ];
    if map.len() != FIELDS.len() {
        return Err(invalid());
    }
    let mut values = Vec::with_capacity(FIELDS.len());
    for (entry, expected) in map.iter().zip(FIELDS) {
        match &entry.key {
            ScVal::Symbol(name) if name.as_slice() == expected.as_bytes() => {
                values.push(&entry.val)
            }
            _ => return Err(invalid()),
        }
    }
    let ScVal::Vec(Some(ids)) = values[3] else {
        return Err(invalid());
    };
    if ids.len() > crate::chain::MAX_RULE_SIGNERS {
        return Err(invalid());
    }
    let signer_ids = ids
        .iter()
        .map(|id| match id {
            ScVal::U32(id) => Ok(*id),
            _ => Err(invalid()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let valid_until = match values[4] {
        ScVal::Void => None,
        ScVal::U32(ledger) => Some(*ledger),
        _ => return Err(invalid()),
    };
    Ok(StoredRule {
        signer_ids,
        valid_until,
    })
}

#[cfg(test)]
mod tests {
    use stellar_xdr::{ContractExecutable, ExtensionPoint, Hash, ScContractInstance, ScMapEntry};

    use super::*;

    fn data(val: ScVal) -> LedgerEntryData {
        LedgerEntryData::ContractData(ContractDataEntry {
            ext: ExtensionPoint::V0,
            contract: ContractAddress([7; 32]).to_sc_address(),
            key: ScVal::Void,
            durability: ContractDataDurability::Persistent,
            val,
        })
    }

    fn map(entries: Vec<(ScVal, ScVal)>) -> ScVal {
        ScVal::Map(Some(ScMap(
            entries
                .into_iter()
                .map(|(key, val)| ScMapEntry { key, val })
                .collect::<Vec<_>>()
                .try_into()
                .unwrap(),
        )))
    }

    fn rule(signers: Vec<u32>, valid_until: Option<u32>) -> LedgerEntryData {
        data(map(vec![
            (symbol("context_type"), variant("Default", vec![])),
            (
                symbol("name"),
                ScVal::String(stellar_xdr::ScString(b"r".to_vec().try_into().unwrap())),
            ),
            (
                symbol("policy_ids"),
                ScVal::Vec(Some(ScVec(vec![].try_into().unwrap()))),
            ),
            (
                symbol("signer_ids"),
                ScVal::Vec(Some(ScVec(
                    signers
                        .into_iter()
                        .map(ScVal::U32)
                        .collect::<Vec<_>>()
                        .try_into()
                        .unwrap(),
                ))),
            ),
            (
                symbol("valid_until"),
                valid_until.map_or(ScVal::Void, ScVal::U32),
            ),
        ]))
    }

    #[test]
    fn a_stored_rule_yields_its_signer_ids_and_expiry() {
        assert_eq!(
            stored_rule(&rule(vec![3, 9], Some(500))).unwrap(),
            StoredRule {
                signer_ids: vec![3, 9],
                valid_until: Some(500)
            }
        );
        assert_eq!(stored_rule(&rule(vec![], None)).unwrap().valid_until, None);
    }

    #[test]
    fn a_rule_in_another_shape_is_refused() {
        let wrong = data(map(vec![(symbol("signer_ids"), ScVal::U32(1))]));
        assert!(stored_rule(&wrong).is_err());
        assert!(
            stored_rule(&rule((0..16).collect(), None)).is_err(),
            "more than 15 signers"
        );
    }

    #[test]
    fn counters_come_from_instance_storage() {
        let instance = |storage: Option<ScMap>| {
            data(ScVal::ContractInstance(ScContractInstance {
                executable: ContractExecutable::Wasm(Hash([1; 32])),
                storage,
            }))
        };
        let ScVal::Map(Some(storage)) = map(vec![
            (variant("NextId", vec![]), ScVal::U32(40)),
            (variant("Count", vec![]), ScVal::U32(2)),
        ]) else {
            unreachable!()
        };
        assert_eq!(rule_counters(&instance(Some(storage))).unwrap(), (40, 2));
        assert_eq!(rule_counters(&instance(None)).unwrap(), (0, 0));
    }

    #[test]
    fn signers_encode_as_the_contract_does() {
        let external = SignerId::External {
            verifier: ContractAddress([2; 32]),
            key_data: vec![1, 2, 3],
        };
        let ScVal::Vec(Some(items)) = signer_scval(&external).unwrap() else {
            panic!()
        };
        assert_eq!(items[0], symbol("External"));
        assert_eq!(
            SignerId::from_scval(&signer_scval(&external).unwrap()).unwrap(),
            external
        );
        let account = SignerId::Delegated(DelegatedAddress::Account([5; 32]));
        assert_eq!(
            SignerId::from_scval(&signer_scval(&account).unwrap()).unwrap(),
            account
        );
        assert!(signer_scval(&SignerId::Delegated(DelegatedAddress::Other("C".into()))).is_none());
    }
}
