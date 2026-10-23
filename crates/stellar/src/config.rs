use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use coordinator_network_api::secret::CredentialUrl;
use serde::Deserialize;

use crate::encoding::decode_lower_hex_32;
use crate::ids::{NetworkName, VerifierAllowlists, network_id};
use crate::rpc::{DEFAULT_TIMEOUT, RpcConfig};

pub const DEFAULT_MAX_PROPOSAL_LIFETIME_LEDGERS: u32 = 121_680;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNetwork {
    name: String,
    network_passphrase: String,
    rpc_urls: Vec<String>,
    ed25519_verifier_wasm_hashes: Vec<String>,
    webauthn_verifier_wasm_hashes: Vec<String>,
    max_proposal_lifetime_ledgers: Option<u32>,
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
    pub max_proposal_lifetime_ledgers: u32,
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
            if !allowlists.ed25519.is_disjoint(&allowlists.webauthn) {
                return Err(format!("network {name}: verifier allowlists overlap"));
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
                max_proposal_lifetime_ledgers: network
                    .max_proposal_lifetime_ledgers
                    .unwrap_or(DEFAULT_MAX_PROPOSAL_LIFETIME_LEDGERS),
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
