use std::time::Duration;

use coordinator_network_api::{ExpiredBefore, ProbeReport, SweepCutoff};
use std::collections::BTreeMap;

use coordinator_network_api::{Challenge, Network};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::{DecodedProof, SessionChallenge, check_verifier, decode_proof, verify_proof};
use crate::chain::{classic_account, instance_executable};
use crate::config::{NetworkConfig, StellarConfig};
use crate::delegated::classic_account_check;
use crate::error::{SignerUnsupportedReason, StellarError};
use crate::ids::{DelegatedAddress, SignerId, SignerKind};
use crate::ledger;
use crate::rpc::SorobanRpc;

pub struct StellarNetwork {
    pub config: NetworkConfig,
    pub rpc: SorobanRpc,
}

pub struct StellarFamily {
    networks: BTreeMap<String, StellarNetwork>,
    entry_ttl_checked: std::sync::Mutex<BTreeMap<String, std::time::Instant>>,
}

pub const ENTRY_TTL_READ_TIMEOUT: Duration = Duration::from_secs(30);

struct EntryTtlAttempt<'a> {
    checked: &'a std::sync::Mutex<BTreeMap<String, std::time::Instant>>,
    network: &'a str,
    read: bool,
}

impl Drop for EntryTtlAttempt<'_> {
    fn drop(&mut self) {
        if !self.read {
            self.checked
                .lock()
                .expect("entry ttl lock")
                .remove(self.network);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryTtlCheck {
    Fits {
        network: String,
    },
    TooLong {
        network: String,
        lifetime: u32,
        max_entry_ttl: u32,
    },
    NotRead {
        network: String,
    },
}

impl EntryTtlCheck {
    pub fn describe(&self) -> String {
        match self {
            EntryTtlCheck::Fits { network } => {
                format!("network {network}: maximum proposal lifetime fits maxEntryTTL")
            }
            EntryTtlCheck::TooLong {
                network,
                lifetime,
                max_entry_ttl,
            } => format!(
                "network {network}: maximum proposal lifetime {lifetime} ledgers exceeds the network's maxEntryTTL {max_entry_ttl} (NET-14)"
            ),
            EntryTtlCheck::NotRead { network } => format!(
                "network {network}: the state archival settings could not be read, so the NET-14 lifetime check did not run"
            ),
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(
    description = "A login proof or a signature. `kind` is `ed25519` (value: standard base64 of the 64-byte signature), `delegated` (login: standard base64 of the 64-byte SEP-53 signature by the classic account's key; signature: standard base64 of the XDR SorobanAuthorizationEntry of the classic account, at most delegated_entry_max_bytes, default 2048) or `webauthn` (value: standard base64 of the XDR WebAuthnSigData map; at most webauthn_sig_data_max_bytes, default 4096). The kind must match the signer: its key data for a proof, its rule snapshot kind for a signature. Delegated login proofs: a value that is not 64 bytes is `invalid_input`, and a failed SEP-53 check is `authentication_failed`. Delegated errors: a missing classic account or one whose master key alone cannot approve is `stellar_signer_unsupported` (`classic_account_not_found`, `classic_account_multikey`); an over-limit, undecodable or wrongly shaped entry is `invalid_stellar_proposal` (`delegated_entry_invalid`); source-account or with-delegates credentials are `stellar_credentials_unsupported`; a used delegated nonce is `stellar_nonce_consumed`; an entry expiration outside the proposal's bounds is `invalid_stellar_proposal` (`delegated_expiration_out_of_range`). WebAuthn errors: an over-limit or malformed value is `invalid_input` for a login proof and `invalid_stellar_proposal` with reason `webauthn_sig_data_invalid` for a signature; a value that fails verification is `authentication_failed` for a login proof and `invalid_proposal_signature` for a signature; a signature kind other than the snapshot kind is `invalid_stellar_proposal` with reason `signature_kind_mismatch`."
)]
pub struct ProofInput {
    pub kind: String,
    pub value: String,
}

impl std::fmt::Debug for ProofInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProofInput")
            .field("kind", &self.kind)
            .field("value_chars", &self.value.len())
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = StellarChallenge)]
pub struct ChallengeView {
    pub deployment_id: String,
    pub network: String,
    pub network_passphrase: String,
    pub network_id: String,
    pub signer_id: String,
    pub nonce: String,
    pub issued_at: i64,
    pub expires_at: i64,
}

impl StellarFamily {
    pub fn new(config: StellarConfig) -> Result<Self, String> {
        let mut networks = BTreeMap::new();
        for (name, network) in config.networks {
            let rpc = SorobanRpc::new(network.rpc.clone())?;
            networks.insert(
                name,
                StellarNetwork {
                    config: network,
                    rpc,
                },
            );
        }
        Ok(Self {
            networks,
            entry_ttl_checked: std::sync::Mutex::new(BTreeMap::new()),
        })
    }

    async fn check_entry_ttl_of(&self, name: &str, network: &StellarNetwork) -> EntryTtlCheck {
        let key = ledger::state_archival_settings();
        let read = tokio::time::timeout(
            ENTRY_TTL_READ_TIMEOUT,
            network.rpc.ledger_entries(std::slice::from_ref(&key)),
        )
        .await;
        let settings = match read {
            Ok(Ok(entries)) => entries.get(&key).and_then(ledger::state_archival),
            _ => None,
        };
        let lifetime = network.config.max_proposal_lifetime_ledgers;
        match settings {
            None => EntryTtlCheck::NotRead {
                network: name.to_owned(),
            },
            Some(s) if lifetime > s.max_entry_ttl => EntryTtlCheck::TooLong {
                network: name.to_owned(),
                lifetime,
                max_entry_ttl: s.max_entry_ttl,
            },
            Some(_) => EntryTtlCheck::Fits {
                network: name.to_owned(),
            },
        }
    }

    pub async fn check_entry_ttl(&self) -> Vec<EntryTtlCheck> {
        let checks = self
            .networks
            .iter()
            .map(|(name, network)| self.check_entry_ttl_of(name, network));
        let results = futures_util::future::join_all(checks).await;
        let now = std::time::Instant::now();
        let mut checked = self.entry_ttl_checked.lock().expect("entry ttl lock");
        for result in &results {
            if let EntryTtlCheck::Fits { network } | EntryTtlCheck::TooLong { network, .. } = result
            {
                checked.insert(network.clone(), now);
            }
        }
        results
    }

    async fn recheck_entry_ttl(&self, name: &str, network: &StellarNetwork, every: Duration) {
        let now = std::time::Instant::now();
        {
            let mut checked = self.entry_ttl_checked.lock().expect("entry ttl lock");
            if checked
                .get(name)
                .is_some_and(|at| now.saturating_duration_since(*at) < every)
            {
                return;
            }
            checked.insert(name.to_owned(), now);
        }
        let mut attempt = EntryTtlAttempt {
            checked: &self.entry_ttl_checked,
            network: name,
            read: false,
        };
        match self.check_entry_ttl_of(name, network).await {
            check @ EntryTtlCheck::TooLong { .. } => {
                attempt.read = true;
                tracing::error!(network = name, "{}", check.describe());
            }
            EntryTtlCheck::Fits { .. } => attempt.read = true,
            EntryTtlCheck::NotRead { .. } => {}
        }
    }

    pub fn network(&self, name: &str) -> Result<&StellarNetwork, StellarError> {
        self.networks
            .get(name)
            .ok_or_else(|| StellarError::UnsupportedNetwork {
                network: name.to_owned(),
            })
    }

    pub fn networks(&self) -> impl Iterator<Item = &StellarNetwork> {
        self.networks.values()
    }

    fn session_challenge(&self, challenge: &Challenge) -> Result<SessionChallenge, StellarError> {
        Ok(SessionChallenge {
            deployment_id: challenge.deployment_id.clone(),
            network: challenge.network.clone(),
            network_id: self.network(&challenge.network)?.config.network_id,
            signer_id: challenge.signer_id.clone(),
            nonce: challenge.nonce,
            issued_at: u64::try_from(challenge.issued_at).map_err(|_| negative_time())?,
            expires_at: u64::try_from(challenge.expires_at).map_err(|_| negative_time())?,
        })
    }
}

/// A stored challenge time below zero: the row is corrupt, not the request.
fn negative_time() -> StellarError {
    StellarError::Common(coordinator_network_api::CommonError::StorageError {
        detail: "stored challenge time is negative".into(),
    })
}

impl Network for StellarFamily {
    const FAMILY: &'static str = "stellar";
    const ERROR_CODES: &'static [&'static str] = crate::STELLAR_ERROR_CODES;

    type Error = StellarError;
    type Signer = SignerId;
    type ChallengeView = ChallengeView;
    type LoginProof = ProofInput;
    type DecodedProof = DecodedProof;

    fn check_network(&self, network: &str) -> Result<(), StellarError> {
        self.network(network).map(|_| ())
    }

    fn parse_login_signer(&self, raw: &str) -> Result<SignerId, StellarError> {
        let signer = SignerId::parse(raw)?;
        signer.require_supported_form()?;
        Ok(signer)
    }

    fn signer_id(&self, signer: &SignerId) -> String {
        signer.to_string()
    }

    fn parse_logout_signer(&self, raw: &str) -> Result<String, StellarError> {
        SignerId::parse(raw).map(|signer| signer.to_string())
    }

    fn challenge_view(&self, challenge: &Challenge) -> Result<ChallengeView, StellarError> {
        let network = self.network(&challenge.network)?;
        Ok(ChallengeView {
            deployment_id: challenge.deployment_id.clone(),
            network: challenge.network.clone(),
            network_passphrase: network.config.passphrase.clone(),
            network_id: hex::encode(network.config.network_id),
            signer_id: challenge.signer_id.clone(),
            nonce: hex::encode(challenge.nonce),
            issued_at: challenge.issued_at,
            expires_at: challenge.expires_at,
        })
    }

    fn decode_login_proof(
        &self,
        network: &str,
        signer: &SignerId,
        proof: ProofInput,
    ) -> Result<DecodedProof, StellarError> {
        let max_webauthn_bytes = self.network(network)?.config.webauthn_sig_data_max_bytes;
        decode_proof(signer, &proof.kind, &proof.value, max_webauthn_bytes)
    }

    fn verify_login_proof(
        &self,
        challenge: &Challenge,
        signer: &SignerId,
        proof: &DecodedProof,
    ) -> Result<(), StellarError> {
        verify_proof(&self.session_challenge(challenge)?, signer, proof)
    }

    async fn check_login_signer(
        &self,
        network: &str,
        signer: &SignerId,
        proof: &DecodedProof,
    ) -> Result<&'static str, StellarError> {
        let network = self.network(network)?;
        let proof_kind = proof.kind();
        let verifier = match signer {
            SignerId::External { verifier, .. } => verifier,
            SignerId::Delegated(DelegatedAddress::Account(account_key)) => {
                let key = ledger::classic_account(*account_key);
                let entries = network
                    .rpc
                    .ledger_entries(std::slice::from_ref(&key))
                    .await?;
                let thresholds = entries.get(&key).map(classic_account).transpose()?;
                return classic_account_check(thresholds, &signer.to_string())
                    .map(|()| SignerKind::Delegated.as_str());
            }
            SignerId::Delegated(DelegatedAddress::Other(_)) => {
                return Err(StellarError::SignerUnsupported {
                    signer_id: signer.to_string(),
                    reason: SignerUnsupportedReason::DelegatedAddressUnsupported,
                });
            }
        };
        let key = ledger::contract_instance(verifier);
        let entries = network
            .rpc
            .ledger_entries(std::slice::from_ref(&key))
            .await?;
        let instance = entries.get(&key).map(instance_executable).transpose()?;
        check_verifier(signer, proof_kind, instance, &network.config.allowlists)
            .map(SignerKind::as_str)
    }

    fn session_signer_limit(&self, limit: usize) -> StellarError {
        StellarError::SessionSignerLimit { limit }
    }

    fn session_network_mismatch(
        &self,
        session_network: &str,
        account_network: &str,
    ) -> StellarError {
        StellarError::SessionNetworkMismatch {
            session_network: session_network.to_owned(),
            account_network: account_network.to_owned(),
        }
    }

    fn networks(&self) -> Vec<String> {
        self.networks.keys().cloned().collect()
    }

    async fn expiry_cutoff(&self, network: &str) -> Result<SweepCutoff, StellarError> {
        let n = self.network(network)?;
        let latest = n.rpc.latest_ledger().await?;
        Ok(SweepCutoff {
            network_identity: hex::encode(n.config.network_id),
            expired: ExpiredBefore::LedgerAtOrBelow(i64::from(latest)),
        })
    }

    fn rpc_url_count(&self, network: &str) -> u32 {
        self.network(network).map_or(0, |n| n.rpc.url_count())
    }

    async fn probe(&self, network: &str, budget: Duration, recheck: Duration) -> ProbeReport {
        match self.network(network) {
            Ok(n) => {
                let (report, _) = tokio::join!(
                    n.rpc.probe_urls(budget, recheck),
                    tokio::time::timeout(budget, self.recheck_entry_ttl(network, n, recheck)),
                );
                report
            }
            Err(_) => ProbeReport {
                usable: 0,
                total: 0,
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub struct StatusNetwork {
    pub name: String,
    pub network_passphrase: String,
    pub network_id: String,
    pub max_proposal_lifetime_ledgers: u32,
    pub verifier_wasm_hashes: StatusHashes,
    /// Account code whose rules registration reads in full from storage.
    /// Other Wasm also registers, read through its views (REG-4).
    pub account_wasm_hashes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct StatusHashes {
    pub ed25519: Vec<String>,
    pub webauthn: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct StatusBlock {
    pub deployment_id: String,
    pub session_ttl_seconds: u64,
    pub networks: Vec<StatusNetwork>,
}

impl StellarFamily {
    pub fn status_block(&self, deployment_id: &str, session_ttl_seconds: u64) -> StatusBlock {
        StatusBlock {
            deployment_id: deployment_id.to_owned(),
            session_ttl_seconds,
            networks: self
                .networks
                .values()
                .map(|network| StatusNetwork {
                    name: network.config.name.as_str().to_owned(),
                    network_passphrase: network.config.passphrase.clone(),
                    network_id: hex::encode(network.config.network_id),
                    max_proposal_lifetime_ledgers: network.config.max_proposal_lifetime_ledgers,
                    account_wasm_hashes: network
                        .config
                        .account_wasm_hashes
                        .iter()
                        .map(hex::encode)
                        .collect(),
                    verifier_wasm_hashes: StatusHashes {
                        ed25519: network
                            .config
                            .allowlists
                            .ed25519
                            .iter()
                            .map(hex::encode)
                            .collect(),
                        webauthn: network
                            .config
                            .allowlists
                            .webauthn
                            .iter()
                            .map(hex::encode)
                            .collect(),
                    },
                })
                .collect(),
        }
    }
}

impl coordinator_network_api::Family for StellarFamily {
    const CONFIG_VAR: &'static str = "GUARDIAN_STELLAR_CONFIG";

    type Config = StellarConfig;

    fn parse_config(json: &str) -> Result<StellarConfig, String> {
        StellarConfig::from_json(json)
    }

    fn network_count(config: &StellarConfig) -> usize {
        config.networks.len()
    }

    fn from_config(config: StellarConfig) -> Result<Self, String> {
        Self::new(config)
    }

    /// NET-14: a maximum proposal lifetime above the network's maxEntryTTL
    /// stops startup; a network that could not be read is rechecked later.
    async fn startup_check(&self) -> Result<(), String> {
        for check in self.check_entry_ttl().await {
            match check {
                EntryTtlCheck::Fits { .. } => {}
                EntryTtlCheck::TooLong { .. } => return Err(check.describe()),
                EntryTtlCheck::NotRead { .. } => tracing::warn!("{}", check.describe()),
            }
        }
        Ok(())
    }

    fn status_json(
        &self,
        deployment_id: &str,
        session_ttl_seconds: u64,
    ) -> Result<serde_json::Value, String> {
        serde_json::to_value(self.status_block(deployment_id, session_ttl_seconds))
            .map_err(|e| e.to_string())
    }
}
