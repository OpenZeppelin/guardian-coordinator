use stellar_xdr::{
    ContractDataEntry, ContractExecutable, Hash, LedgerEntryData, Limits, ScVal, WriteXdr,
};

use crate::error::StellarError;
use crate::ids::{SignerId, VerifierInstance, address_strkey};

pub const MAX_RULE_SIGNERS: usize = 15;
pub const MAX_RULE_POLICIES: usize = 5;
pub const MAX_RULE_NAME_BYTES: usize = 20;
pub const MAX_KEY_DATA_BYTES: usize = 256;
pub const RULE_NOT_FOUND_MARKER: &str = "Error(Contract, #3000)";

pub fn classic_account(data: &LedgerEntryData) -> Result<[u8; 4], StellarError> {
    match data {
        LedgerEntryData::Account(account) => Ok(account.thresholds.0),
        _ => Err(StellarError::rpc_validation_failed()),
    }
}

pub fn instance_executable(data: &LedgerEntryData) -> Result<VerifierInstance, StellarError> {
    let LedgerEntryData::ContractData(ContractDataEntry {
        val: ScVal::ContractInstance(instance),
        ..
    }) = data
    else {
        return Err(StellarError::rpc_validation_failed());
    };
    Ok(match &instance.executable {
        ContractExecutable::Wasm(Hash(hash)) => VerifierInstance::Wasm(*hash),
        ContractExecutable::StellarAsset | ContractExecutable::ExternalRef(_) => {
            VerifierInstance::NotWasm
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextType {
    Default,
    CallContract(String),
    CreateContract([u8; 32]),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSigner {
    pub id: SignerId,
    pub xdr: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRule {
    pub id: u32,
    pub name: String,
    pub context_type: ContextType,
    pub policy_count: usize,
    pub signers: Vec<RuleSigner>,
    pub valid_until: Option<u32>,
}

const RULE_KEYS: [&str; 8] = [
    "context_type",
    "id",
    "name",
    "policies",
    "policy_ids",
    "signer_ids",
    "signers",
    "valid_until",
];

fn invalid() -> StellarError {
    StellarError::rpc_validation_failed()
}

fn present_vec(value: &ScVal) -> Result<&[ScVal], StellarError> {
    match value {
        ScVal::Vec(Some(items)) => Ok(items.as_slice()),
        _ => Err(invalid()),
    }
}

pub fn parse_context_rule(value: &ScVal) -> Result<ContextRule, StellarError> {
    let ScVal::Map(Some(map)) = value else {
        return Err(invalid());
    };
    if map.len() != RULE_KEYS.len() {
        return Err(invalid());
    }
    let mut fields = Vec::with_capacity(RULE_KEYS.len());
    for (entry, expected) in map.iter().zip(RULE_KEYS) {
        match &entry.key {
            ScVal::Symbol(symbol) if symbol.as_slice() == expected.as_bytes() => {
                fields.push(&entry.val)
            }
            _ => return Err(invalid()),
        }
    }
    let context_type = match present_vec(fields[0])? {
        [ScVal::Symbol(tag)] if tag.as_slice() == b"Default" => ContextType::Default,
        [ScVal::Symbol(tag), ScVal::Address(address)] if tag.as_slice() == b"CallContract" => {
            ContextType::CallContract(address_strkey(address))
        }
        [ScVal::Symbol(tag), ScVal::Bytes(hash)] if tag.as_slice() == b"CreateContract" => {
            ContextType::CreateContract(hash.as_slice().try_into().map_err(|_| invalid())?)
        }
        _ => return Err(invalid()),
    };
    let ScVal::U32(id) = fields[1] else {
        return Err(invalid());
    };
    let ScVal::String(name) = fields[2] else {
        return Err(invalid());
    };
    if name.len() > MAX_RULE_NAME_BYTES {
        return Err(invalid());
    }
    let name = String::from_utf8(name.to_vec()).map_err(|_| invalid())?;
    let policies = present_vec(fields[3])?;
    if policies.len() > MAX_RULE_POLICIES
        || !policies.iter().all(|p| matches!(p, ScVal::Address(_)))
    {
        return Err(invalid());
    }
    present_vec(fields[4])?;
    present_vec(fields[5])?;
    let raw_signers = present_vec(fields[6])?;
    if raw_signers.len() > MAX_RULE_SIGNERS {
        return Err(invalid());
    }
    let mut signers = Vec::with_capacity(raw_signers.len());
    for raw in raw_signers {
        let id = SignerId::from_scval(raw)?;
        if let SignerId::External { key_data, .. } = &id
            && key_data.len() > MAX_KEY_DATA_BYTES
        {
            return Err(invalid());
        }
        signers.push(RuleSigner {
            id,
            xdr: raw.to_xdr(Limits::none()).map_err(|_| invalid())?,
        });
    }
    let valid_until = match fields[7] {
        ScVal::Void => None,
        ScVal::U32(ledger) => Some(*ledger),
        _ => return Err(invalid()),
    };
    Ok(ContextRule {
        id: *id,
        name,
        context_type,
        policy_count: policies.len(),
        signers,
        valid_until,
    })
}

#[cfg(test)]
mod classic_account_tests {
    use stellar_xdr::{
        AccountEntry, AccountEntryExt, AccountId, PublicKey, SequenceNumber, String32, Thresholds,
        Uint256,
    };

    use super::*;

    #[test]
    fn classic_account_reads_thresholds_and_refuses_other_entries() {
        let account = LedgerEntryData::Account(AccountEntry {
            account_id: AccountId(PublicKey::PublicKeyTypeEd25519(Uint256([7; 32]))),
            balance: 10,
            seq_num: SequenceNumber(1),
            num_sub_entries: 0,
            inflation_dest: None,
            flags: 0,
            home_domain: String32::default(),
            thresholds: Thresholds([1, 0, 2, 0]),
            signers: Default::default(),
            ext: AccountEntryExt::V0,
        });
        assert_eq!(classic_account(&account), Ok([1, 0, 2, 0]));
        let instance_like = LedgerEntryData::Ttl(stellar_xdr::TtlEntry {
            key_hash: Hash([0; 32]),
            live_until_ledger_seq: 1,
        });
        assert_eq!(
            classic_account(&instance_like),
            Err(StellarError::rpc_validation_failed())
        );
    }
}
