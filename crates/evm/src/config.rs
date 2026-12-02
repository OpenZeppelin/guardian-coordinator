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
    rpc_timeout_ms: Option<u64>,
}

/// Each RPC request's timeout when a chain does not set `rpc_timeout_ms`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// An RPC URL the client can call: http or https with a host.
fn is_rpc_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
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
            if chain.chain_id == 0 {
                return Err("chain_id must be positive".to_string());
            }
            // A URL may carry an API key, so it is not quoted.
            if chain.rpc_urls.is_empty() || !chain.rpc_urls.iter().all(|u| is_rpc_url(u)) {
                return Err(format!(
                    "chain {}: rpc_urls must be http or https URLs with a host",
                    chain.chain_id
                ));
            }
            let timeout = match chain.rpc_timeout_ms {
                None => DEFAULT_TIMEOUT,
                Some(ms @ 100..=60_000) => Duration::from_millis(ms),
                Some(_) => {
                    return Err(format!(
                        "chain {}: rpc_timeout_ms must be from 100 to 60000",
                        chain.chain_id
                    ));
                }
            };
            let entrypoint = parse_address(&chain.entrypoint)
                .filter(|address| *address != [0u8; 20])
                .ok_or_else(|| format!("chain {}: invalid entrypoint", chain.chain_id))?;
            let config = ChainConfig {
                chain_id: chain.chain_id,
                rpc_urls: chain.rpc_urls.into_iter().map(CredentialUrl::new).collect(),
                entrypoint,
                timeout,
            };
            if chains.insert(chain.chain_id.to_string(), config).is_some() {
                return Err(format!("duplicate chain {}", chain.chain_id));
            }
        }
        Ok(Self { chains })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRYPOINT: &str = "0x0000000071727de22e5e9d8baf0edac6f37da032";

    fn config(chain_id: u64, url: &str, extra: &str) -> Result<EvmConfig, String> {
        EvmConfig::from_json(&format!(
            r#"{{"chains":[{{"chain_id":{chain_id},"rpc_urls":["{url}"],"entrypoint":"{ENTRYPOINT}"{extra}}}]}}"#
        ))
    }

    /// Every example stack's copy of the file parses, and the copies are
    /// identical, so editing one without the others fails here.
    #[test]
    fn the_example_files_parse_and_agree() {
        let examples = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
        let mut copies = Vec::new();
        for dir in std::fs::read_dir(examples).unwrap() {
            let path = dir.unwrap().path().join("evm.config.json");
            if path.exists() {
                let json = std::fs::read_to_string(&path).unwrap();
                let config = EvmConfig::from_json(&json)
                    .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(config.chains.contains_key("11155111"));
                copies.push((path, json));
            }
        }
        assert!(copies.len() >= 2, "the examples carry evm.config.json");
        for (path, json) in &copies[1..] {
            assert_eq!(
                json,
                &copies[0].1,
                "{} differs from {}",
                path.display(),
                copies[0].0.display()
            );
        }
    }

    #[test]
    fn a_zero_entrypoint_is_refused() {
        let zero = format!("0x{}", "0".repeat(40));
        let json = format!(
            r#"{{"chains":[{{"chain_id":1,"rpc_urls":["https://rpc.example"],"entrypoint":"{zero}"}}]}}"#
        );
        assert!(EvmConfig::from_json(&json).is_err());
    }

    #[test]
    fn the_rpc_timeout_defaults_and_overrides() {
        let timeout =
            |extra: &str| config(1, "https://rpc.example", extra).unwrap().chains["1"].timeout;
        assert_eq!(timeout(""), DEFAULT_TIMEOUT);
        assert_eq!(
            timeout(r#","rpc_timeout_ms":2500"#),
            Duration::from_millis(2500)
        );
        for bad in [r#","rpc_timeout_ms":99"#, r#","rpc_timeout_ms":60001"#] {
            assert!(config(1, "https://rpc.example", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_zero_chain_id_and_unusable_rpc_urls_are_refused() {
        assert!(config(0, "https://rpc.example", "").is_err());
        assert!(config(1, "https://rpc.example/v2/key", "").is_ok());
        for bad in [
            "https://",
            "https://user@",
            "ws://rpc.example",
            "rpc.example",
        ] {
            let error = config(1, bad, "").unwrap_err();
            assert!(!error.contains(bad), "{error} quotes the URL");
        }
    }
}
