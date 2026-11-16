use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use coordinator_network_api::secret::CredentialUrl;
use serde::Deserialize;

use crate::delegated::DEFAULT_MAX_ENTRY_BYTES;
use crate::encoding::decode_lower_hex_32;
use crate::ids::{NetworkName, VerifierAllowlists, network_id};
use crate::rpc::{DEFAULT_TIMEOUT, RpcConfig};
use crate::webauthn::DEFAULT_MAX_SIG_DATA_BYTES;

pub const DEFAULT_MAX_PROPOSAL_LIFETIME_LEDGERS: u32 = 121_680;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNetwork {
    name: String,
    network_passphrase: String,
    rpc_urls: Vec<String>,
    account_wasm_hashes: Vec<String>,
    ed25519_verifier_wasm_hashes: Vec<String>,
    webauthn_verifier_wasm_hashes: Vec<String>,
    max_proposal_lifetime_ledgers: Option<u32>,
    webauthn_sig_data_max_bytes: Option<usize>,
    delegated_entry_max_bytes: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    networks: Vec<RawNetwork>,
}

#[derive(Debug, Clone)]
pub struct NetworkConfig {
    pub name: NetworkName,
    pub passphrase: String,
    pub network_id: [u8; 32],
    pub rpc: RpcConfig,
    pub allowlists: VerifierAllowlists,
    /// Account contract code registration reads rules from: the OpenZeppelin
    /// smart account versions whose storage layout `account_storage` knows.
    pub account_wasm_hashes: BTreeSet<[u8; 32]>,
    pub max_proposal_lifetime_ledgers: u32,
    pub webauthn_sig_data_max_bytes: usize,
    pub delegated_entry_max_bytes: usize,
}

#[derive(Debug, Clone, Default)]
pub struct StellarConfig {
    pub networks: BTreeMap<String, NetworkConfig>,
}

fn hashes(network: &str, kind: &str, raw: &[String]) -> Result<BTreeSet<[u8; 32]>, String> {
    raw.iter()
        .map(|h| {
            decode_lower_hex_32(h).ok_or_else(|| {
                format!("network {network}: {kind} wasm hash {h:?} is not 64 lowercase hex")
            })
        })
        .collect()
}

impl StellarConfig {
    pub fn from_json(json: &str) -> Result<Self, String> {
        let raw: RawConfig =
            serde_json::from_str(json).map_err(|e| format!("invalid Stellar config: {e}"))?;
        let mut networks = BTreeMap::new();
        for network in raw.networks {
            let name = NetworkName::parse(&network.name)
                .ok_or_else(|| format!("invalid network name {:?}", network.name))?;
            if network.network_passphrase.is_empty() {
                return Err(format!("network {name}: missing passphrase"));
            }
            if network.rpc_urls.is_empty() {
                return Err(format!("network {name}: no RPC URLs"));
            }
            for url in &network.rpc_urls {
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err(format!(
                        "network {name}: an RPC URL has an unsupported scheme"
                    ));
                }
            }
            let allowlists = VerifierAllowlists {
                ed25519: hashes(
                    name.as_str(),
                    "Ed25519 verifier",
                    &network.ed25519_verifier_wasm_hashes,
                )?,
                webauthn: hashes(
                    name.as_str(),
                    "WebAuthn verifier",
                    &network.webauthn_verifier_wasm_hashes,
                )?,
            };
            let account_wasm_hashes =
                hashes(name.as_str(), "account", &network.account_wasm_hashes)?;
            if account_wasm_hashes.is_empty() {
                return Err(format!(
                    "network {name}: account_wasm_hashes must list the supported account contract code"
                ));
            }
            if !allowlists.ed25519.is_disjoint(&allowlists.webauthn) {
                return Err(format!("network {name}: verifier allowlists overlap"));
            }
            let webauthn_sig_data_max_bytes = network
                .webauthn_sig_data_max_bytes
                .unwrap_or(DEFAULT_MAX_SIG_DATA_BYTES);
            let delegated_entry_max_bytes = network
                .delegated_entry_max_bytes
                .unwrap_or(DEFAULT_MAX_ENTRY_BYTES);
            if delegated_entry_max_bytes == 0 {
                return Err(format!(
                    "network {name}: delegated_entry_max_bytes must be positive"
                ));
            }
            if webauthn_sig_data_max_bytes == 0 {
                return Err(format!(
                    "network {name}: webauthn_sig_data_max_bytes must be positive"
                ));
            }
            let config = NetworkConfig {
                network_id: network_id(&network.network_passphrase),
                rpc: RpcConfig {
                    network: name.as_str().to_owned(),
                    passphrase: network.network_passphrase.clone(),
                    urls: network
                        .rpc_urls
                        .into_iter()
                        .map(CredentialUrl::new)
                        .collect(),
                    timeout: DEFAULT_TIMEOUT,
                },
                passphrase: network.network_passphrase,
                allowlists,
                account_wasm_hashes,
                max_proposal_lifetime_ledgers: network
                    .max_proposal_lifetime_ledgers
                    .unwrap_or(DEFAULT_MAX_PROPOSAL_LIFETIME_LEDGERS),
                webauthn_sig_data_max_bytes,
                delegated_entry_max_bytes,
                name: name.clone(),
            };
            if networks.insert(name.as_str().to_owned(), config).is_some() {
                return Err(format!("duplicate network name {name}"));
            }
        }
        let mut seen = BTreeSet::new();
        for network in networks.values() {
            if !seen.insert(network.passphrase.clone()) {
                tracing::warn!(network = %network.name, "two configured networks share a passphrase");
            }
        }
        Ok(Self { networks })
    }

    pub fn with_rpc_timeout(mut self, timeout: Duration) -> Self {
        for network in self.networks.values_mut() {
            network.rpc.timeout = timeout;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(extra: &str) -> Result<StellarConfig, String> {
        StellarConfig::from_json(&format!(
            r#"{{"networks":[{{"name":"stellar-local","network_passphrase":"Standalone Network ; February 2017","rpc_urls":["http://localhost:8000/rpc"],"account_wasm_hashes":["1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a"],"ed25519_verifier_wasm_hashes":[],"webauthn_verifier_wasm_hashes":[]{extra}}}]}}"#
        ))
    }

    fn sig_data_limit(extra: &str) -> usize {
        config(extra).unwrap().networks["stellar-local"].webauthn_sig_data_max_bytes
    }

    #[test]
    fn webauthn_sig_data_limit_defaults_and_overrides() {
        assert_eq!(sig_data_limit(""), DEFAULT_MAX_SIG_DATA_BYTES);
        assert_eq!(
            sig_data_limit(r#","webauthn_sig_data_max_bytes":2048"#),
            2048
        );
        assert!(config(r#","webauthn_sig_data_max_bytes":0"#).is_err());
    }

    #[test]
    fn delegated_entry_limit_defaults_and_overrides() {
        let limit = |extra: &str| {
            config(extra).unwrap().networks["stellar-local"].delegated_entry_max_bytes
        };
        assert_eq!(limit(""), DEFAULT_MAX_ENTRY_BYTES);
        assert_eq!(limit(r#","delegated_entry_max_bytes":1024"#), 1024);
        assert!(config(r#","delegated_entry_max_bytes":0"#).is_err());
    }
}
