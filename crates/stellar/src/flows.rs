use std::collections::{BTreeMap, BTreeSet};

use coordinator_network_api::{
    AcceptedSignature, AccountTarget, Actor, Admission, CommonError, Expiry, Member, Observation,
    Proposals, Registration, SnapshotView, Stored,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stellar_xdr::ScVal;
use utoipa::ToSchema;

use crate::account_storage;
use crate::chain::{
    ContextRule, ContextType, RULE_NOT_FOUND_MARKER, instance_executable, parse_context_rule,
};
use crate::config::NetworkConfig;
use crate::delegated::{ChainState, DelegatedEntry, DelegatedSigner, chain_check};
use crate::encoding::{decode_canonical_base64, decode_lower_hex_32, encode_base64};
use crate::error::{AccountCodeReason, InvalidProposalReason, StellarError};
use crate::expiry::{
    NETWORK_RESET_MARGIN_LEDGERS, check_create_window, check_rule_valid, liveness,
};
use crate::family::{ProofInput, StellarFamily, StellarNetwork};
use crate::ids::{
    AccountId, ContractAddress, DelegatedAddress, NetworkName, SignerId, VerifierAllowlists,
    VerifierInstance, classify,
};
use crate::ledger;
use crate::proposal::proposal_id;
use crate::rpc::{MAX_KEYS_PER_CALL, Simulation};
use crate::signature::{ApprovalContext, bundle_values, verify_approval};

/// LIM-1 and LIM-2 defaults; a network's config can change them.
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 262_144;
pub const DEFAULT_MAX_AUTH_ENTRY_BYTES: usize = 65_536;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterRequest {
    pub network: String,
    pub account_address: String,
    pub signer_id: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    pub account_id: String,
    pub signer_id: String,
    pub context_rule_id: u32,
    pub nonce: String,
    pub signature_expiration_ledger: u32,
    pub auth_digest: String,
    pub auth_entry_xdr: String,
    pub payload: String,
    pub signature: ProofInput,
}

pub struct CheckedCreate {
    pub nonce: i64,
    pub digest: [u8; 32],
    pub entry: Vec<u8>,
}

impl CreateRequest {
    pub fn check(&self, network: &NetworkConfig) -> Result<CheckedCreate, StellarError> {
        let nonce = parse_entry_nonce(&self.nonce)
            .ok_or_else(|| StellarError::invalid_input("nonce is not a canonical int64"))?;
        let digest = decode_lower_hex_32(&self.auth_digest).ok_or_else(|| {
            StellarError::invalid_input("auth_digest is not 32 bytes of lowercase hex")
        })?;
        let entry = decode_canonical_base64(&self.auth_entry_xdr)
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| StellarError::invalid_input("auth_entry_xdr is not canonical base64"))?;
        decode_canonical_base64(&self.signature.value).ok_or_else(|| {
            StellarError::invalid_input("signature value is not canonical base64")
        })?;
        if self.payload.len() > network.payload_max_bytes {
            return Err(StellarError::PayloadTooLarge {
                limit_bytes: network.payload_max_bytes,
            });
        }
        if entry.len() > network.auth_entry_max_bytes {
            return Err(StellarError::InvalidProposal {
                reason: InvalidProposalReason::EntryTooLarge,
            });
        }
        Ok(CheckedCreate {
            nonce,
            digest,
            entry,
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountSettings {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Facts {
    pub context_rule_id: u32,
    pub nonce: String,
    pub signature_expiration_ledger: u32,
    pub auth_digest: String,
    pub auth_entry_xdr: String,
    pub account_wasm_hash: String,
    pub network_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SnapshotSigner {
    pub signer_id: String,
    pub kind: String,
    pub signer_xdr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RuleSnapshot {
    pub rule_id: u32,
    pub name: String,
    #[schema(value_type = Object)]
    pub context_type: Value,
    pub valid_until: Option<u32>,
    pub read_at_ledger: u32,
    pub signers: Vec<SnapshotSigner>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RegistrationDetails {
    pub account_wasm_hash: String,
    pub signer_rule_ids: Vec<u32>,
    pub rule_set: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProposalSignature {
    pub signer_id: String,
    pub kind: String,
    pub value: String,
    pub signed_at: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = StellarProposal)]
pub struct ProposalView {
    pub proposal_id: String,
    pub account_id: String,
    pub network: String,
    pub account_address: String,
    pub context_rule_id: u32,
    pub nonce: String,
    pub signature_expiration_ledger: u32,
    pub auth_digest: String,
    pub auth_entry_xdr: String,
    pub payload: String,
    pub proposer: String,
    pub account_wasm_hash: String,
    pub rule_snapshot: RuleSnapshot,
    pub signatures: Vec<ProposalSignature>,
    pub created_at: i64,
    pub checked_at_ledger: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BundleSignature {
    pub signer_id: String,
    pub kind: String,
    pub signer_xdr: String,
    pub auth_payload_value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub delegated_auth_entry_xdr: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = StellarBundle)]
pub struct Bundle {
    pub proposal_id: String,
    pub account_id: String,
    pub network: String,
    pub network_passphrase: String,
    pub account_address: String,
    pub context_rule_id: u32,
    pub nonce: String,
    pub signature_expiration_ledger: u32,
    pub auth_digest: String,
    pub auth_entry_xdr: String,
    pub payload: String,
    pub signatures: Vec<BundleSignature>,
}

impl SnapshotView for RuleSnapshot {
    fn members(&self) -> Vec<Member> {
        self.signers
            .iter()
            .map(|s| Member {
                signer_id: s.signer_id.clone(),
                kind: s.kind.clone(),
            })
            .collect()
    }
}

fn context_type_json(context: &ContextType) -> Value {
    match context {
        ContextType::Default => json!({"kind": "default"}),
        ContextType::CallContract(contract) => {
            json!({"kind": "call_contract", "contract": contract})
        }
        ContextType::CreateContract(hash) => {
            json!({"kind": "create_contract", "wasm_hash": hex::encode(hash)})
        }
    }
}

fn parse_entry_nonce(raw: &str) -> Option<i64> {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && raw != "-0";
    canonical.then(|| raw.parse().ok()).flatten()
}

fn wasm_instance(
    entries: &crate::rpc::LedgerEntries,
    key: &stellar_xdr::LedgerKey,
) -> Result<[u8; 32], StellarError> {
    account_code(entries.get(key))
}

pub fn account_code(data: Option<&stellar_xdr::LedgerEntryData>) -> Result<[u8; 32], StellarError> {
    match data.map(instance_executable).transpose()? {
        None => Err(StellarError::AccountCodeUnsupported {
            reason: AccountCodeReason::NotDeployed,
        }),
        Some(VerifierInstance::NotWasm) => Err(StellarError::AccountCodeUnsupported {
            reason: AccountCodeReason::NotWasm,
        }),
        Some(VerifierInstance::Wasm(hash)) => Ok(hash),
    }
}

pub fn rule_from_simulation(
    rule_id: u32,
    simulation: Simulation,
) -> Result<Option<(ContextRule, u32)>, StellarError> {
    match simulation {
        Simulation::Returned {
            value,
            latest_ledger,
        } => {
            let rule = parse_context_rule(&value)?;
            if rule.id != rule_id {
                return Err(StellarError::rpc_validation_failed());
            }
            Ok(Some((rule, latest_ledger)))
        }
        Simulation::Failed { error, .. } if error.contains(RULE_NOT_FOUND_MARKER) => Ok(None),
        Simulation::Failed { .. } => Err(StellarError::rpc_validation_failed()),
    }
}

async fn read_rule(
    network: &StellarNetwork,
    account: &ContractAddress,
    rule_id: u32,
) -> Result<Option<(ContextRule, u32)>, StellarError> {
    let simulation = network
        .rpc
        .simulate_view(account, "get_context_rule", vec![ScVal::U32(rule_id)])
        .await?;
    rule_from_simulation(rule_id, simulation)
}

pub fn snapshot_signers(
    rule: &ContextRule,
    instances: &BTreeMap<ContractAddress, VerifierInstance>,
    allowlists: &VerifierAllowlists,
) -> Vec<SnapshotSigner> {
    rule.signers
        .iter()
        .map(|signer| {
            let instance = match &signer.id {
                SignerId::External { verifier, .. } => instances.get(verifier).copied(),
                SignerId::Delegated(_) => None,
            };
            SnapshotSigner {
                signer_id: signer.id.to_string(),
                kind: classify(&signer.id, instance, allowlists)
                    .as_str()
                    .to_owned(),
                signer_xdr: encode_base64(&signer.xdr),
            }
        })
        .collect()
}

pub fn rule_snapshot(
    rule: &ContextRule,
    read_at_ledger: u32,
    signers: Vec<SnapshotSigner>,
) -> RuleSnapshot {
    RuleSnapshot {
        rule_id: rule.id,
        name: rule.name.clone(),
        context_type: context_type_json(&rule.context_type),
        valid_until: rule.valid_until,
        read_at_ledger,
        signers,
    }
}

async fn classify_rule(
    network: &StellarNetwork,
    rule: &ContextRule,
) -> Result<Vec<SnapshotSigner>, StellarError> {
    let verifiers: Vec<ContractAddress> = rule
        .signers
        .iter()
        .filter_map(|s| match &s.id {
            SignerId::External { verifier, .. } => Some(*verifier),
            SignerId::Delegated(_) => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut instances = BTreeMap::new();
    for chunk in verifiers.chunks(MAX_KEYS_PER_CALL) {
        let keys: Vec<_> = chunk.iter().map(ledger::contract_instance).collect();
        let entries = network.rpc.ledger_entries(&keys).await?;
        for (address, key) in chunk.iter().zip(&keys) {
            if let Some(data) = entries.get(key) {
                instances.insert(*address, instance_executable(data)?);
            }
        }
    }
    Ok(snapshot_signers(
        rule,
        &instances,
        &network.config.allowlists,
    ))
}

impl StellarFamily {
    fn target(&self, raw: &str) -> Result<(AccountTarget, AccountId), StellarError> {
        let id = AccountId::parse(raw, |name| self.network(name).is_ok())?;
        Ok((
            AccountTarget {
                account_id: id.to_string(),
                network: id.network.as_str().to_owned(),
                address: id.address.to_strkey(),
            },
            id,
        ))
    }
}

impl Proposals for StellarFamily {
    type AccountSettings = AccountSettings;
    type RegisterRequest = RegisterRequest;
    type RegistrationDetails = RegistrationDetails;
    type ProposalView = ProposalView;
    type Bundle = Bundle;
    type CreateRequest = CreateRequest;
    type SignatureInput = ProofInput;
    type Facts = Facts;
    type Snapshot = RuleSnapshot;

    /// The margin `liveness` hides a proposal by.
    const RESET_MARGIN_LEDGERS: Option<i64> = Some(NETWORK_RESET_MARGIN_LEDGERS);

    fn parse_account_id(&self, raw: &str) -> Result<AccountTarget, StellarError> {
        self.target(raw).map(|(target, _)| target)
    }

    fn parse_acting_signer(&self, raw: &str) -> Result<String, StellarError> {
        SignerId::parse(raw).map(|signer| signer.to_string())
    }

    fn parse_proposal_id(&self, raw: &str) -> Result<String, StellarError> {
        decode_lower_hex_32(raw)
            .map(|_| raw.to_owned())
            .ok_or_else(|| StellarError::invalid_input("proposal id is not 64 lowercase hex"))
    }

    fn register_target(
        &self,
        request: &RegisterRequest,
    ) -> Result<(AccountTarget, String), StellarError> {
        let network = NetworkName::parse(&request.network)
            .ok_or_else(|| StellarError::invalid_input("network name is invalid"))?;
        let address = ContractAddress::parse(&request.account_address).ok_or_else(|| {
            StellarError::invalid_input("account address is not a canonical contract strkey")
        })?;
        // Request syntax, the acting signer's form included, before the
        // network check (AUTHZ-8 steps 1 and 2).
        SignerId::parse(&request.signer_id)?;
        self.network(network.as_str())?;
        let id = AccountId::derive(network, address);
        Ok((
            AccountTarget {
                account_id: id.to_string(),
                network: id.network.as_str().to_owned(),
                address: id.address.to_strkey(),
            },
            request.signer_id.clone(),
        ))
    }

    async fn register(
        &self,
        account: &AccountTarget,
        actor: &Actor,
        _request: RegisterRequest,
    ) -> Result<Registration<AccountSettings, RegistrationDetails>, StellarError> {
        let network = self.network(&account.network)?;
        let address = ContractAddress::parse(&account.address)
            .ok_or_else(StellarError::rpc_validation_failed)?;
        let signer = SignerId::parse(&actor.signer_id)?;
        let account_key = ledger::contract_instance(&address);
        let mut keys = vec![account_key.clone()];
        let verifier_key = match &signer {
            SignerId::External { verifier, .. } => Some(ledger::contract_instance(verifier)),
            SignerId::Delegated(_) => None,
        };
        keys.extend(verifier_key.clone());
        // The signer's global id in the account (SignerLookup), read in the
        // same call; absent means the account has never held this signer.
        let lookup_key = account_storage::signer_scval(&signer)
            .and_then(|value| account_storage::signer_lookup_key(&address, &value));
        keys.extend(lookup_key.clone());
        let entries = network.rpc.ledger_entries(&keys).await?;
        let wasm_hash = wasm_instance(&entries, &account_key)?;
        let verifier_instance = match &verifier_key {
            Some(key) => entries.get(key).map(instance_executable).transpose()?,
            None => None,
        };
        let actor_kind = classify(&signer, verifier_instance, &network.config.allowlists);
        // A signer of a kind that cannot act is refused before any rule is read.
        if actor_kind.as_str() != actor.signer_kind {
            return Err(StellarError::Common(CommonError::SignerNotAuthorized));
        }
        // Account code whose storage layout is known has its rules read from
        // storage: every rule id, in batched calls at one ledger. Any other
        // Wasm is read through its own views, as REG-4 describes.
        let (signer_rule_ids, rule_set) = if network.config.account_wasm_hashes.contains(&wasm_hash)
        {
            let lookup = lookup_key.as_ref().and_then(|key| entries.get(key));
            rules_from_storage(network, &address, &account_key, lookup, &entries).await?
        } else {
            rules_from_views(network, &address, &signer).await?
        };
        Ok(Registration {
            settings: AccountSettings {},
            read_at: None,
            details: RegistrationDetails {
                account_wasm_hash: hex::encode(wasm_hash),
                signer_rule_ids,
                rule_set: rule_set.to_owned(),
            },
        })
    }

    fn create_target(
        &self,
        request: &CreateRequest,
    ) -> Result<(AccountTarget, String), StellarError> {
        // The acting signer's form before the network check (AUTHZ-8).
        SignerId::parse(&request.signer_id)?;
        self.target(&request.account_id)
            .map(|(target, _)| (target, request.signer_id.clone()))
    }

    async fn admit(
        &self,
        account: &AccountTarget,
        _settings: &AccountSettings,
        actor: &Actor,
        request: CreateRequest,
    ) -> Result<Admission<Facts, RuleSnapshot>, StellarError> {
        let network = self.network(&account.network)?;
        let address = ContractAddress::parse(&account.address)
            .ok_or_else(StellarError::rpc_validation_failed)?;
        let CheckedCreate { nonce, digest, .. } = request.check(&network.config)?;

        let instance_key = ledger::contract_instance(&address);
        let nonce_key = ledger::entry_nonce(address.to_sc_address(), nonce);
        let entries = network
            .rpc
            .ledger_entries(&[instance_key.clone(), nonce_key.clone()])
            .await?;
        let latest = entries.latest_ledger;
        // Any Wasm: the rule is read through the account's own view (PROP-10),
        // so this needs no known storage layout.
        let wasm_hash = wasm_instance(&entries, &instance_key)?;
        if entries.get(&nonce_key).is_some() {
            return Err(StellarError::NonceConsumed {
                address: account.address.clone(),
                nonce,
            });
        }
        check_create_window(
            latest,
            request.signature_expiration_ledger,
            network.config.max_proposal_lifetime_ledgers,
        )?;

        let (rule, read_at) = read_rule(network, &address, request.context_rule_id)
            .await?
            .ok_or(StellarError::RuleNotFound {
                context_rule_id: request.context_rule_id,
            })?;
        check_rule_valid(rule.id, rule.valid_until, latest)?;
        if !rule
            .signers
            .iter()
            .any(|s| s.id.to_string() == actor.signer_id)
        {
            return Err(StellarError::Common(CommonError::SignerNotAuthorized));
        }
        let signers = classify_rule(network, &rule).await?;
        let snapshot_kind = signers
            .iter()
            .find(|s| s.signer_id == actor.signer_id)
            .map(|s| s.kind.clone())
            .unwrap_or_default();
        if snapshot_kind != actor.signer_kind {
            return Err(StellarError::Common(CommonError::SignerNotAuthorized));
        }
        let first_signature = approval(
            network,
            &address,
            &actor.signer_id,
            &snapshot_kind,
            &digest,
            request.signature_expiration_ledger,
            &request.signature,
        )
        .await?;

        Ok(Admission {
            proposal_id: hex::encode(proposal_id(
                &NetworkName::parse(&account.network).expect("configured networks are valid"),
                &address,
                &digest,
            )),
            network_identity: hex::encode(network.config.network_id),
            facts: Facts {
                context_rule_id: request.context_rule_id,
                nonce: nonce.to_string(),
                signature_expiration_ledger: request.signature_expiration_ledger,
                auth_digest: request.auth_digest,
                auth_entry_xdr: request.auth_entry_xdr,
                account_wasm_hash: hex::encode(wasm_hash),
                network_id: hex::encode(network.config.network_id),
            },
            snapshot: rule_snapshot(&rule, read_at, signers),
            payload: request.payload,
            expiry: Expiry::Ledger(request.signature_expiration_ledger),
            created_at_ledger: Some(i64::from(latest)),
            first_signature,
            observed_ledger: Some(i64::from(latest)),
            observation_key: None,
        })
    }

    /// The answer `admit` gives for the same condition: a create attempted
    /// again after its cleanup observed a later ledger is judged by that
    /// ledger, and its entry has expired by it.
    fn proposal_lifetime_ended(
        &self,
        expiry: Expiry,
        observed_ledger: Option<i64>,
    ) -> StellarError {
        match (expiry, observed_ledger.and_then(|l| u32::try_from(l).ok())) {
            (Expiry::Ledger(signature_expiration_ledger), Some(latest_ledger)) => {
                StellarError::EntryExpired {
                    signature_expiration_ledger,
                    latest_ledger,
                }
            }
            // Not reached: the store judges a ledger expiry only by an
            // observed ledger, and Stellar admits no other expiry.
            _ => StellarError::Common(CommonError::InvalidInput {
                detail: "the proposal's lifetime ended before it was stored".into(),
            }),
        }
    }

    async fn verify_approval(
        &self,
        proposal: &Stored<Self>,
        actor: &Actor,
        signature: ProofInput,
    ) -> Result<AcceptedSignature, StellarError> {
        let digest = decode_lower_hex_32(&proposal.facts.auth_digest).ok_or_else(|| {
            CommonError::StorageError {
                detail: "stored auth digest is invalid".into(),
            }
        })?;
        let network = self.network(&proposal.account.network)?;
        let address = ContractAddress::parse(&proposal.account.address).ok_or_else(|| {
            CommonError::StorageError {
                detail: "stored account address is invalid".into(),
            }
        })?;
        approval(
            network,
            &address,
            &actor.signer_id,
            &actor.signer_kind,
            &digest,
            proposal.facts.signature_expiration_ledger,
            &signature,
        )
        .await
    }

    async fn observe(
        &self,
        network: &str,
        proposals: &[&Stored<Self>],
    ) -> Result<Observation, StellarError> {
        let network = self.network(network)?;
        if proposals.is_empty() {
            return Ok(Observation {
                observed_ledger: None,
                states: Vec::new(),
            });
        }
        let configured_id = hex::encode(network.config.network_id);
        let mut keys = Vec::with_capacity(proposals.len());
        for proposal in proposals {
            let address = ContractAddress::parse(&proposal.account.address)
                .ok_or_else(StellarError::rpc_validation_failed)?;
            let nonce: i64 = proposal
                .facts
                .nonce
                .parse()
                .map_err(|_| StellarError::rpc_validation_failed())?;
            keys.push(ledger::entry_nonce(address.to_sc_address(), nonce));
        }
        let mut consumed = vec![false; keys.len()];
        let mut latest: Option<u32> = None;
        for (index, chunk) in keys.chunks(MAX_KEYS_PER_CALL).enumerate() {
            let entries = network.rpc.ledger_entries(chunk).await?;
            latest = Some(latest.map_or(entries.latest_ledger, |l| l.min(entries.latest_ledger)));
            for (offset, key) in chunk.iter().enumerate() {
                consumed[index * MAX_KEYS_PER_CALL + offset] = entries.get(key).is_some();
            }
        }
        let latest = latest.ok_or_else(StellarError::rpc_validation_failed)?;
        let states = proposals
            .iter()
            .zip(consumed)
            .map(|(proposal, consumed)| {
                liveness(
                    latest,
                    proposal.facts.signature_expiration_ledger,
                    proposal.created_at_ledger,
                    proposal.network_identity == configured_id,
                    consumed,
                )
            })
            .collect();
        Ok(Observation {
            observed_ledger: Some(i64::from(latest)),
            states,
        })
    }

    fn proposal_view(&self, proposal: &Stored<Self>, observed_ledger: Option<i64>) -> ProposalView {
        ProposalView {
            proposal_id: proposal.proposal_id.clone(),
            account_id: proposal.account.account_id.clone(),
            network: proposal.account.network.clone(),
            account_address: proposal.account.address.clone(),
            context_rule_id: proposal.facts.context_rule_id,
            nonce: proposal.facts.nonce.clone(),
            signature_expiration_ledger: proposal.facts.signature_expiration_ledger,
            auth_digest: proposal.facts.auth_digest.clone(),
            auth_entry_xdr: proposal.facts.auth_entry_xdr.clone(),
            payload: proposal.payload.clone(),
            proposer: proposal.proposer.clone(),
            account_wasm_hash: proposal.facts.account_wasm_hash.clone(),
            rule_snapshot: proposal.snapshot.clone(),
            signatures: proposal
                .signatures
                .iter()
                .map(|s| ProposalSignature {
                    signer_id: s.signer_id.clone(),
                    kind: s.kind.clone(),
                    value: encode_base64(&s.value),
                    signed_at: s.signed_at_ms,
                })
                .collect(),
            created_at: proposal.created_at_ms,
            // Every Stellar observation and admission reads the latest
            // ledger; only an empty list has none, and it builds no view.
            checked_at_ledger: observed_ledger.unwrap_or_default(),
        }
    }

    fn bundle(&self, proposal: &Stored<Self>) -> Bundle {
        Bundle {
            proposal_id: proposal.proposal_id.clone(),
            account_id: proposal.account.account_id.clone(),
            network: proposal.account.network.clone(),
            network_passphrase: self
                .network(&proposal.account.network)
                .map(|n| n.config.passphrase.clone())
                .unwrap_or_default(),
            account_address: proposal.account.address.clone(),
            context_rule_id: proposal.facts.context_rule_id,
            nonce: proposal.facts.nonce.clone(),
            signature_expiration_ledger: proposal.facts.signature_expiration_ledger,
            auth_digest: proposal.facts.auth_digest.clone(),
            auth_entry_xdr: proposal.facts.auth_entry_xdr.clone(),
            payload: proposal.payload.clone(),
            signatures: proposal
                .signatures
                .iter()
                .map(|s| {
                    (
                        s,
                        bundle_values(
                            crate::ids::SignerKind::parse_supported(&s.kind)
                                .unwrap_or(crate::ids::SignerKind::Unsupported),
                            &s.value,
                        ),
                    )
                })
                .map(|(s, values)| BundleSignature {
                    signer_id: s.signer_id.clone(),
                    kind: s.kind.clone(),
                    signer_xdr: proposal
                        .snapshot
                        .signers
                        .iter()
                        .find(|m| m.signer_id == s.signer_id)
                        .map(|m| m.signer_xdr.clone())
                        .unwrap_or_default(),
                    auth_payload_value: values.0,
                    delegated_auth_entry_xdr: values.1,
                })
                .collect(),
        }
    }
}

async fn approval(
    network: &StellarNetwork,
    account: &ContractAddress,
    signer_id: &str,
    snapshot_kind: &str,
    digest: &[u8; 32],
    proposal_expiration: u32,
    signature: &ProofInput,
) -> Result<AcceptedSignature, StellarError> {
    let signer = SignerId::parse(signer_id)?;
    let kind = crate::ids::SignerKind::parse_supported(snapshot_kind)
        .ok_or(StellarError::Common(CommonError::SignerNotAuthorized))?;
    let verified = verify_approval(
        &ApprovalContext {
            signer: &signer,
            snapshot_kind: kind,
            account,
            network_id: network.config.network_id,
            auth_digest: digest,
            max_webauthn_bytes: network.config.webauthn_sig_data_max_bytes,
            max_delegated_bytes: network.config.delegated_entry_max_bytes,
        },
        &signature.kind,
        &signature.value,
    )?;
    if let (Some(entry), SignerId::Delegated(DelegatedAddress::Account(key))) =
        (&verified.delegated, &signer)
    {
        delegated_chain_check(network, signer_id, *key, entry, proposal_expiration).await?;
    }
    Ok(AcceptedSignature {
        signer_id: signer_id.to_owned(),
        kind: kind.as_str().to_owned(),
        value: verified.value,
        details: json!({}),
    })
}

async fn delegated_chain_check(
    network: &StellarNetwork,
    signer_id: &str,
    key: [u8; 32],
    entry: &DelegatedEntry,
    proposal_expiration: u32,
) -> Result<(), StellarError> {
    let account_key = ledger::classic_account(key);
    let nonce_key = ledger::entry_nonce(ledger::classic_account_address(key), entry.nonce());
    let entries = network
        .rpc
        .ledger_entries(&[account_key.clone(), nonce_key.clone()])
        .await?;
    let state = ChainState::from_reads(
        entries.get(&account_key),
        entries.get(&nonce_key),
        entries.latest_ledger,
    )?;
    let g_address = stellar_strkey::ed25519::PublicKey(key).to_string();
    chain_check(
        &DelegatedSigner {
            signer_id,
            g_address: &g_address,
        },
        entry,
        &state,
        proposal_expiration,
        network.config.max_proposal_lifetime_ledgers,
    )
}

/// LIM-9: the rule ids registration probes through the views.
pub const MAX_PROBED_RULE_IDS: u32 = 32;

/// The rules a register reading found for the acting signer, and whether the
/// reading was complete.
type RuleRead = (Vec<u32>, &'static str);

/// Rules from the storage of known account code: every id below NextId, up
/// to MAX_RULE_IDS. `lookup` is the signer's SignerLookup entry, read with
/// the instance.
async fn rules_from_storage(
    network: &StellarNetwork,
    address: &ContractAddress,
    account_key: &stellar_xdr::LedgerKey,
    lookup: Option<&stellar_xdr::LedgerEntryData>,
    entries: &crate::rpc::LedgerEntries,
) -> Result<RuleRead, StellarError> {
    let (next_id, count) = account_storage::rule_counters(
        entries
            .get(account_key)
            .ok_or_else(StellarError::rpc_validation_failed)?,
    )?;
    // A signer the account never held is refused before any rule is read.
    let signer_global_id = match lookup {
        Some(entry) => account_storage::signer_id(entry)?,
        None => return Err(StellarError::Common(CommonError::SignerNotAuthorized)),
    };
    // Every rule id ever issued lies below NextId; removed ids leave gaps
    // and are never reused, so all of them are read, up to MAX_RULE_IDS,
    // stopping once Count rules are found.
    let read_ids = next_id.min(account_storage::MAX_RULE_IDS);
    let mut found = 0u32;
    let mut latest_ledger = entries.latest_ledger;
    let mut signer_rule_ids = Vec::new();
    let ids: Vec<u32> = (0..read_ids).collect();
    for chunk in ids.chunks(MAX_KEYS_PER_CALL) {
        if found >= count {
            break;
        }
        let rule_keys: Vec<_> = chunk
            .iter()
            .map(|id| account_storage::rule_key(address, *id))
            .collect();
        let rules = network.rpc.ledger_entries(&rule_keys).await?;
        latest_ledger = latest_ledger.max(rules.latest_ledger);
        for (id, key) in chunk.iter().zip(&rule_keys) {
            let Some(entry) = rules.get(key) else {
                continue;
            };
            let rule = account_storage::stored_rule(entry)?;
            found += 1;
            if rule.signer_ids.contains(&signer_global_id)
                && rule.valid_until.is_none_or(|until| until > latest_ledger)
            {
                signer_rule_ids.push(*id);
            }
        }
    }
    // Truncated only when ids were left unread: NextId beyond MAX_RULE_IDS
    // and fewer rules found than Count. When every id was read, a rule added
    // or removed between the two reads makes `found` differ from Count
    // without hiding anything. (stellar-rpc's getLedgerEntries also returns
    // archived entries, so archival does not hide a rule or the signer
    // lookup; this reader relies on that.)
    let truncated = rules_left_unread(next_id, found, count);
    if signer_rule_ids.is_empty() {
        // When rule ids reach past MAX_RULE_IDS the signer's rules may lie
        // beyond them, so say that instead of claiming the signer has none.
        if truncated {
            return Err(StellarError::AccountCodeUnsupported {
                reason: AccountCodeReason::TooManyRules,
            });
        }
        return Err(StellarError::Common(CommonError::SignerNotAuthorized));
    }
    Ok((
        signer_rule_ids,
        if truncated { "truncated" } else { "complete" },
    ))
}

/// Rules through the account's own views (REG-4): `get_context_rules_count`,
/// then `get_context_rule` for ascending ids until Count rules are found or
/// MAX_PROBED_RULE_IDS ids were probed.
async fn rules_from_views(
    network: &StellarNetwork,
    address: &ContractAddress,
    signer: &SignerId,
) -> Result<RuleRead, StellarError> {
    let (count, latest_ledger) = match network
        .rpc
        .simulate_view(address, "get_context_rules_count", vec![])
        .await?
    {
        Simulation::Returned {
            value: ScVal::U32(count),
            latest_ledger,
        } => (count, latest_ledger),
        _ => return Err(StellarError::rpc_validation_failed()),
    };
    let mut found = 0u32;
    let mut signer_rule_ids = Vec::new();
    let mut probe = 0;
    while found < count && probe < MAX_PROBED_RULE_IDS {
        if let Some((rule, _)) = read_rule(network, address, probe).await? {
            found += 1;
            if rule.valid_until.is_none_or(|until| until > latest_ledger)
                && rule.signers.iter().any(|s| &s.id == signer)
            {
                signer_rule_ids.push(rule.id);
            }
        }
        probe += 1;
    }
    if signer_rule_ids.is_empty() {
        return Err(StellarError::Common(CommonError::SignerNotAuthorized));
    }
    Ok((
        signer_rule_ids,
        if found < count {
            "truncated"
        } else {
            "complete"
        },
    ))
}

/// Whether a register scan left rules unread: ids past MAX_RULE_IDS exist and
/// fewer rules than Count were found. With every id read, a count that
/// differs only means a rule was added or removed between the reads.
fn rules_left_unread(next_id: u32, found: u32, count: u32) -> bool {
    next_id > account_storage::MAX_RULE_IDS && found < count
}

#[cfg(test)]
mod rule_scan_tests {
    use super::*;

    #[test]
    fn only_unread_ids_make_a_scan_truncated() {
        let max = account_storage::MAX_RULE_IDS;
        assert!(
            !rules_left_unread(5, 3, 4),
            "a rule removed between the reads"
        );
        assert!(
            !rules_left_unread(5, 5, 4),
            "a rule added between the reads"
        );
        assert!(
            !rules_left_unread(max, 3, 4),
            "every id below NextId was read"
        );
        assert!(rules_left_unread(max + 1, 3, 4));
        assert!(!rules_left_unread(max + 1, 4, 4));
    }
}

#[cfg(test)]
mod lifetime_tests {
    use coordinator_network_api::WireError;

    use super::*;
    use crate::config::StellarConfig;

    #[test]
    fn a_lifetime_ended_by_a_later_ledger_is_the_expired_entry_error() {
        let family = StellarFamily::new(StellarConfig {
            networks: BTreeMap::new(),
        })
        .unwrap();
        // Admitted at ledger 100 with expiration 101; the cleanup observed 101.
        let refused = family.proposal_lifetime_ended(Expiry::Ledger(101), Some(101));
        assert_eq!(
            refused,
            StellarError::EntryExpired {
                signature_expiration_ledger: 101,
                latest_ledger: 101,
            }
        );
        assert_eq!(refused.code(), "stellar_entry_expired");
        // What admit answers for the same condition.
        assert_eq!(Err(refused), check_create_window(101, 101, 1_000));
    }

    #[test]
    fn a_create_stops_counting_a_proposal_exactly_when_liveness_hides_it() {
        // The store counts a row against the cap while its creation ledger
        // is at most the latest ledger plus `RESET_MARGIN_LEDGERS`.
        let margin = <StellarFamily as Proposals>::RESET_MARGIN_LEDGERS.unwrap();
        assert_eq!(margin, NETWORK_RESET_MARGIN_LEDGERS);
        let latest = 1_000u32;
        for created in [
            i64::from(latest),
            i64::from(latest) + margin,
            i64::from(latest) + margin + 1,
            i64::from(latest) + 50_000,
        ] {
            let counted = created <= i64::from(latest) + margin;
            let hidden = liveness(latest, 5_000, Some(created), true, false)
                == coordinator_network_api::Liveness::Absent;
            assert_eq!(counted, !hidden, "created at ledger {created}");
        }
    }
}
