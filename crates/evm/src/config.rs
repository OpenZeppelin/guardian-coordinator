use std::collections::BTreeMap;
use std::time::Duration;

use coordinator_network_api::secret::CredentialUrl;
use serde::Deserialize;

use crate::family::parse_address;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChain {
    chain_id: u64,
    rpc_urls: Vec<String>,
    entrypoint: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    chains: Vec<RawChain>,
}

#[derive(Debug, Clone)]
pub struct ChainConfig {
    pub chain_id: u64,
    pub rpc_urls: Vec<CredentialUrl>,
    pub entrypoint: [u8; 20],
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct EvmConfig {
    pub chains: BTreeMap<String, ChainConfig>,
}

impl EvmConfig {
    pub fn from_json(json: &str) -> Result<Self, String> {
        let raw: RawConfig =
            serde_json::from_str(json).map_err(|e| format!("invalid EVM config: {e}"))?;
        let mut chains = BTreeMap::new();
        for chain in raw.chains {
            if chain.rpc_urls.is_empty()
                || chain
                    .rpc_urls
                    .iter()
                    .any(|u| !(u.starts_with("http://") || u.starts_with("https://")))
            {
                return Err(format!("chain {}: invalid RPC URLs", chain.chain_id));
            }
            let entrypoint = parse_address(&chain.entrypoint)
                .ok_or_else(|| format!("chain {}: invalid entrypoint", chain.chain_id))?;
            let config = ChainConfig {
                chain_id: chain.chain_id,
                rpc_urls: chain.rpc_urls.into_iter().map(CredentialUrl::new).collect(),
                entrypoint,
                timeout: Duration::from_secs(10),
            };
            if chains.insert(chain.chain_id.to_string(), config).is_some() {
                return Err(format!("duplicate chain {}", chain.chain_id));
            }
        }
        Ok(Self { chains })
    }
}
