use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use coordinator_network_api::secret::CredentialUrl;
use serde::Deserialize;

use crate::delegated::DEFAULT_MAX_ENTRY_BYTES;
use crate::encoding::decode_lower_hex_32;
use crate::flows::{DEFAULT_MAX_AUTH_ENTRY_BYTES, DEFAULT_MAX_PAYLOAD_BYTES};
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
    #[serde(default)]
    account_wasm_hashes: Vec<String>,
    ed25519_verifier_wasm_hashes: Vec<String>,
    webauthn_verifier_wasm_hashes: Vec<String>,
    max_proposal_lifetime_ledgers: Option<u32>,
    webauthn_sig_data_max_bytes: Option<usize>,
    delegated_entry_max_bytes: Option<usize>,
    payload_max_bytes: Option<usize>,
    auth_entry_max_bytes: Option<usize>,
    rpc_timeout_ms: Option<u64>,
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
    /// Account code whose rules registration reads from storage: the
    /// OpenZeppelin smart account versions whose storage layout
    /// `account_storage` knows. Other Wasm is read through its views.
    pub account_wasm_hashes: BTreeSet<[u8; 32]>,
    pub max_proposal_lifetime_ledgers: u32,
    pub webauthn_sig_data_max_bytes: usize,
    pub delegated_entry_max_bytes: usize,
    /// LIM-1: the largest `payload`, in UTF-8 bytes.
    pub payload_max_bytes: usize,
    /// LIM-2: the largest decoded `auth_entry_xdr`, in bytes.
    pub auth_entry_max_bytes: usize,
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
                if !is_rpc_url(url) {
                    // The URL may carry an API key, so it is not quoted.
                    return Err(format!(
                        "network {name}: an RPC URL is not an http or https URL with a host"
                    ));
                }
            }
            if network.max_proposal_lifetime_ledgers == Some(0) {
                return Err(format!(
                    "network {name}: max_proposal_lifetime_ledgers must be positive"
                ));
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
            // Optional: without it every account is read through its views.
            let account_wasm_hashes =
                hashes(name.as_str(), "account", &network.account_wasm_hashes)?;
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
            let payload_max_bytes = network
                .payload_max_bytes
                .unwrap_or(DEFAULT_MAX_PAYLOAD_BYTES);
            let auth_entry_max_bytes = network
                .auth_entry_max_bytes
                .unwrap_or(DEFAULT_MAX_AUTH_ENTRY_BYTES);
            if payload_max_bytes == 0 || auth_entry_max_bytes == 0 {
                return Err(format!(
                    "network {name}: payload_max_bytes and auth_entry_max_bytes must be positive"
                ));
            }
            let rpc_timeout = match network.rpc_timeout_ms {
                None => DEFAULT_TIMEOUT,
                Some(ms @ 100..=60_000) => Duration::from_millis(ms),
                Some(_) => {
                    return Err(format!(
                        "network {name}: rpc_timeout_ms must be from 100 to 60000"
                    ));
                }
            };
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
                    timeout: rpc_timeout,
                },
                passphrase: network.network_passphrase,
                allowlists,
                account_wasm_hashes,
                max_proposal_lifetime_ledgers: network
                    .max_proposal_lifetime_ledgers
                    .unwrap_or(DEFAULT_MAX_PROPOSAL_LIFETIME_LEDGERS),
                webauthn_sig_data_max_bytes,
                delegated_entry_max_bytes,
                payload_max_bytes,
                auth_entry_max_bytes,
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

/// An RPC URL the client can call: http or https with a host.
fn is_rpc_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_wasm_hashes_are_optional_and_checked() {
        let base = r#""name":"stellar-local","network_passphrase":"p","rpc_urls":["http://localhost:8000/rpc"],"ed25519_verifier_wasm_hashes":[],"webauthn_verifier_wasm_hashes":[]"#;
        let parse = |extra: &str| {
            StellarConfig::from_json(&format!(r#"{{"networks":[{{{base}{extra}}}]}}"#))
        };
        assert!(
            parse("").unwrap().networks["stellar-local"]
                .account_wasm_hashes
                .is_empty()
        );
        let upper = format!(r#","account_wasm_hashes":["{}"]"#, "AB".repeat(32));
        assert!(parse(&upper).is_err());
        let short = r#","account_wasm_hashes":["abcd"]"#;
        assert!(parse(short).is_err());
    }

    /// Every example stack's copy of the file parses, and the copies are
    /// identical, so editing one without the others fails here.
    #[test]
    fn the_example_files_parse_and_agree() {
        let examples = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
        let mut copies = Vec::new();
        for dir in std::fs::read_dir(examples).unwrap() {
            let path = dir.unwrap().path().join("stellar.config.json");
            if path.exists() {
                let json = std::fs::read_to_string(&path).unwrap();
                let config = StellarConfig::from_json(&json)
                    .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(config.networks.contains_key("stellar-testnet"));
                copies.push((path, json));
            }
        }
        assert!(copies.len() >= 2, "the examples carry stellar.config.json");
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
    fn create_and_rpc_limits_default_and_override() {
        let network = |extra: &str| config(extra).unwrap().networks["stellar-local"].clone();
        let defaults = network("");
        assert_eq!(defaults.payload_max_bytes, DEFAULT_MAX_PAYLOAD_BYTES);
        assert_eq!(defaults.auth_entry_max_bytes, DEFAULT_MAX_AUTH_ENTRY_BYTES);
        assert_eq!(defaults.rpc.timeout, DEFAULT_TIMEOUT);
        let set = network(
            r#","payload_max_bytes":1000,"auth_entry_max_bytes":2000,"rpc_timeout_ms":2500"#,
        );
        assert_eq!(set.payload_max_bytes, 1000);
        assert_eq!(set.auth_entry_max_bytes, 2000);
        assert_eq!(set.rpc.timeout, Duration::from_millis(2500));
        for bad in [
            r#","payload_max_bytes":0"#,
            r#","auth_entry_max_bytes":0"#,
            r#","rpc_timeout_ms":99"#,
            r#","rpc_timeout_ms":60001"#,
        ] {
            assert!(config(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn unusable_rpc_urls_and_a_zero_lifetime_are_refused() {
        let with_url = |url: &str| {
            StellarConfig::from_json(&format!(
                r#"{{"networks":[{{"name":"stellar-local","network_passphrase":"p","rpc_urls":["{url}"],"account_wasm_hashes":["1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a"],"ed25519_verifier_wasm_hashes":[],"webauthn_verifier_wasm_hashes":[]}}]}}"#
            ))
        };
        assert!(with_url("https://rpc.example/soroban?key=1").is_ok());
        for bad in [
            "https://",
            "https://user@",
            "ftp://rpc.example",
            "rpc.example",
        ] {
            let error = with_url(bad).unwrap_err();
            assert!(!error.contains(bad), "{error} quotes the URL");
        }
        assert!(config(r#","max_proposal_lifetime_ledgers":0"#).is_err());
        assert!(config(r#","max_proposal_lifetime_ledgers":1"#).is_ok());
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
