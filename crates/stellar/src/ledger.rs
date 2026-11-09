use stellar_xdr::{
    AccountId, ConfigSettingId, ContractDataDurability, Hash, LedgerKey, LedgerKeyAccount,
    LedgerKeyConfigSetting, LedgerKeyContractCode, LedgerKeyContractData, Limits, PublicKey,
    ScAddress, ScNonceKey, ScVal, Uint256, WriteXdr,
};

use crate::encoding::encode_base64;
use crate::ids::ContractAddress;

pub fn contract_instance(contract: &ContractAddress) -> LedgerKey {
    LedgerKey::ContractData(LedgerKeyContractData {
        contract: contract.to_sc_address(),
        key: ScVal::LedgerKeyContractInstance,
        durability: ContractDataDurability::Persistent,
    })
}

pub fn entry_nonce(address: ScAddress, nonce: i64) -> LedgerKey {
    LedgerKey::ContractData(LedgerKeyContractData {
        contract: address,
        key: ScVal::LedgerKeyNonce(ScNonceKey { nonce }),
        durability: ContractDataDurability::Temporary,
    })
}

pub fn classic_account(key: [u8; 32]) -> LedgerKey {
    LedgerKey::Account(LedgerKeyAccount {
        account_id: AccountId(PublicKey::PublicKeyTypeEd25519(Uint256(key))),
    })
}

pub fn classic_account_address(key: [u8; 32]) -> ScAddress {
    ScAddress::Account(AccountId(PublicKey::PublicKeyTypeEd25519(Uint256(key))))
}

pub fn state_archival_settings() -> LedgerKey {
    LedgerKey::ConfigSetting(LedgerKeyConfigSetting {
        config_setting_id: ConfigSettingId::StateArchival,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateArchival {
    pub max_entry_ttl: u32,
    pub min_temporary_ttl: u32,
}

pub fn state_archival(data: &stellar_xdr::LedgerEntryData) -> Option<StateArchival> {
    match data {
        stellar_xdr::LedgerEntryData::ConfigSetting(
            stellar_xdr::ConfigSettingEntry::StateArchival(settings),
        ) => Some(StateArchival {
            max_entry_ttl: settings.max_entry_ttl,
            min_temporary_ttl: settings.min_temporary_ttl,
        }),
        _ => None,
    }
}

pub fn contract_code(wasm_hash: [u8; 32]) -> LedgerKey {
    LedgerKey::ContractCode(LedgerKeyContractCode {
        hash: Hash(wasm_hash),
    })
}

pub fn to_base64(key: &LedgerKey) -> String {
    encode_base64(
        &key.to_xdr(Limits::none())
            .expect("ledger keys always encode"),
    )
}
