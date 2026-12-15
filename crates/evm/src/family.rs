use std::time::Duration;

use coordinator_network_api::{ExpiredBefore, ProbeReport, SweepCutoff};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use coordinator_network_api::{
    AcceptedSignature, AccountTarget, Actor, Admission, Challenge, CommonError, Expiry, Liveness,
    Member, Network, Observation, Proposals, Registration, SnapshotView, Stored,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::abi;
use crate::config::{ChainConfig, EvmConfig};
use crate::crypto::{SessionMessage, keccak, recover, word_address, word_u64};
use crate::error::EvmError;
use crate::rpc::{BlockTag, EvmRpc};
use crate::u256::{U256, nonce_key, parse_decimal};

pub const ACCOUNT_ID_PREFIX: &str = "evm:";
pub const MAX_TTL_SECONDS: u64 = 608_400;
pub const MAX_PAYLOAD_BYTES: usize = 262_144;
pub const MAX_SIGNERS: usize = 1024;
/// The longest signer entry read from a validator. ERC-7913 signers are a
/// verifier address and a key; anything up to this is read and refused as
/// unsupported, anything longer as malformed.
const MAX_SIGNER_BYTES: usize = 1024;
pub const SIGNER_KIND: &str = "ecdsa";

pub fn parse_address(raw: &str) -> Option<[u8; 20]> {
    let hex_part = raw.strip_prefix("0x")?;
    let canonical = hex_part.len() == 40
        && hex_part
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    canonical
        .then(|| hex::decode(hex_part).ok()?.try_into().ok())
        .flatten()
}

fn format_address(address: &[u8; 20]) -> String {
    format!("0x{}", hex::encode(address))
}

fn parse_hash(raw: &str) -> Option<[u8; 32]> {
    let hex_part = raw.strip_prefix("0x")?;
    let canonical = hex_part.len() == 64
        && hex_part
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    canonical
        .then(|| hex::decode(hex_part).ok()?.try_into().ok())
        .flatten()
}

fn parse_signature(raw: &str) -> Option<[u8; 65]> {
    let hex_part = raw.strip_prefix("0x")?;
    (hex_part.len() == 130 && hex_part.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hex::decode(hex_part).ok()?.try_into().ok())
        .flatten()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

pub struct EvmChain {
    pub config: ChainConfig,
    pub rpc: EvmRpc,
}

pub struct EvmFamily {
    chains: BTreeMap<String, EvmChain>,
}

impl EvmFamily {
    pub fn new(config: EvmConfig) -> Result<Self, String> {
        let mut chains = BTreeMap::new();
        for (name, chain) in config.chains {
            let rpc = EvmRpc::new(chain.chain_id, chain.rpc_urls.clone(), chain.timeout)?;
            chains.insert(name, EvmChain { config: chain, rpc });
        }
        Ok(Self { chains })
    }

    fn chain(&self, name: &str) -> Result<&EvmChain, EvmError> {
        self.chains
            .get(name)
            .ok_or_else(|| EvmError::UnsupportedChain {
                chain_id: name.to_owned(),
            })
    }

    pub fn status_block(&self, deployment_id: &str, session_ttl_seconds: u64) -> Value {
        let mut chains: Vec<(&String, u64)> = self
            .chains
            .iter()
            .map(|(name, chain)| (name, chain.config.chain_id))
            .collect();
        chains.sort_by_key(|(_, chain_id)| *chain_id);
        json!({
            "deployment_id": deployment_id,
            "session_ttl_seconds": session_ttl_seconds,
            "networks": chains
                .into_iter()
                .map(|(name, chain_id)| json!({"name": name, "chain_id": chain_id}))
                .collect::<Vec<_>>()
        })
    }

    fn target(&self, chain: &str, address: &[u8; 20]) -> AccountTarget {
        AccountTarget {
            account_id: format!("{ACCOUNT_ID_PREFIX}{chain}:{}", format_address(address)),
            network: chain.to_owned(),
            address: format_address(address),
        }
    }

    async fn read_snapshot(
        &self,
        chain: &EvmChain,
        validator: &[u8; 20],
        account: &[u8; 20],
    ) -> Result<SignerSnapshot, EvmError> {
        let block = chain.rpc.block_number().await?;
        self.read_snapshot_at(chain, validator, account, block)
            .await
    }

    /// `read_snapshot` at the given block.
    async fn read_snapshot_at(
        &self,
        chain: &EvmChain,
        validator: &[u8; 20],
        account: &[u8; 20],
        block: u64,
    ) -> Result<SignerSnapshot, EvmError> {
        let block = BlockTag::Number(block);
        // An address with no code (an EOA, or an account not deployed yet)
        // answers any call with empty data, and a contract without the
        // function reverts: either way no validator is installed there.
        if self
            .validator_installed(chain, validator, account, block)
            .await?
            != Some(true)
        {
            return Err(EvmError::ValidatorNotInstalled);
        }
        // The validator address is the client's choice, or at creation the
        // one the account was registered with. A signer read that fails while
        // executing (most often a module installed on the account that is not
        // the multisig validator) fails the same way on every retry until the
        // contract or the account changes, so it is the request's error, not
        // the RPC's.
        let read = |data: Vec<u8>| async move {
            chain
                .rpc
                .call_at_or_revert(validator, &data, block)
                .await?
                .ok_or(EvmError::ValidatorUnsupported)
        };
        let count = abi::decode_u64(&read(abi::get_signer_count(account)).await?)
            .ok_or_else(EvmError::rpc_validation_failed)?;
        let count_usize = usize::try_from(count).map_err(|_| EvmError::rpc_validation_failed())?;
        if count == 0 || count_usize > MAX_SIGNERS {
            return Err(EvmError::rpc_validation_failed());
        }
        let raw = read(abi::get_signers(account, 0, count)).await?;
        let entries = abi::decode_bytes_array(&raw, count_usize, MAX_SIGNER_BYTES)
            .ok_or_else(EvmError::rpc_validation_failed)?;
        let mut signers = Vec::with_capacity(entries.len());
        let mut seen = std::collections::HashSet::with_capacity(entries.len());
        for bytes in entries {
            // An ERC-7913 signer longer than an address (a key with its
            // verifier) is a valid signer this coordinator cannot verify:
            // the account is not supported, which is not the RPC's fault.
            let address = <[u8; 20]>::try_from(bytes.as_slice()).map_err(|_| {
                EvmError::invalid_input(
                    "the validator has a signer that is not an address; only ECDSA signers are supported",
                )
            })?;
            // The same signer twice would make the threshold unreachable.
            if !seen.insert(address) {
                return Err(EvmError::rpc_validation_failed());
            }
            signers.push(format_address(&address));
        }
        let threshold = abi::decode_u64(&read(abi::threshold(account)).await?)
            .ok_or_else(EvmError::rpc_validation_failed)?;
        if signers.len() as u64 != count || threshold == 0 || threshold > count {
            return Err(EvmError::rpc_validation_failed());
        }
        Ok(SignerSnapshot { signers, threshold })
    }

    /// What `account` answers at `block` when asked whether `validator` is
    /// installed: none when it gives no answer (it reverts, or answers with
    /// empty data). An answer that is not a bool is `rpc_validation_failed`.
    async fn validator_installed(
        &self,
        chain: &EvmChain,
        validator: &[u8; 20],
        account: &[u8; 20],
        block: BlockTag,
    ) -> Result<Option<bool>, EvmError> {
        match chain
            .rpc
            .call_at_or_revert(account, &abi::is_validator_installed(validator), block)
            .await?
        {
            None => Ok(None),
            Some(answer) if answer.is_empty() => Ok(None),
            Some(answer) => abi::decode_bool(&answer)
                .map(Some)
                .ok_or_else(EvmError::rpc_validation_failed),
        }
    }

    async fn consumed(
        &self,
        chain: &EvmChain,
        account: &[u8; 20],
        nonce: &U256,
        block: BlockTag,
    ) -> Result<bool, EvmError> {
        let current = self
            .current_nonce(chain, account, nonce_key(nonce), block)
            .await?;
        Ok(current > *nonce)
    }

    /// The EntryPoint's next nonce for one account and nonce key.
    async fn current_nonce(
        &self,
        chain: &EvmChain,
        account: &[u8; 20],
        key: U256,
        block: BlockTag,
    ) -> Result<U256, EvmError> {
        let current = abi::decode_word(
            &chain
                .rpc
                .call_at(
                    &chain.config.entrypoint,
                    &abi::get_nonce(account, key),
                    block,
                )
                .await?,
        )
        .ok_or_else(EvmError::rpc_validation_failed)?;
        // ERC-4337 returns `key << 64 | sequence`: another key means the
        // configured EntryPoint is not one.
        if current[..24] != key[8..] {
            return Err(EvmError::rpc_validation_failed());
        }
        Ok(current)
    }
}

/// Nonce reads one list may have in flight at once.
const OBSERVE_CONCURRENCY: usize = 8;

/// What `observe` reads once per account and nonce key: the key, the high
/// 192 bits of the nonce, as 24 bytes. The proposer chooses the nonce, so
/// without a limit on distinct keys one member could make every list of the
/// account cost a read per proposal.
fn observation_key(nonce: &U256) -> Vec<u8> {
    nonce_key(nonce)[8..].to_vec()
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProofInput {
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = EvmChallenge)]
pub struct ChallengeView {
    pub deployment_id: String,
    pub network: String,
    pub signer_id: String,
    pub nonce: String,
    pub issued_at: i64,
    pub expires_at: i64,
    #[schema(value_type = Object)]
    pub typed_data: Value,
}

fn session_message(challenge: &Challenge, wallet: [u8; 20]) -> Result<SessionMessage, EvmError> {
    Ok(SessionMessage {
        chain_id: challenge
            .network
            .parse()
            .map_err(|_| EvmError::invalid_input("chain id"))?,
        wallet,
        deployment: challenge.deployment_id.clone(),
        nonce: challenge.nonce,
        issued_at: u64::try_from(challenge.issued_at).map_err(|_| stored_time())?,
        expires_at: u64::try_from(challenge.expires_at).map_err(|_| stored_time())?,
    })
}

/// A stored challenge time below zero: the row is corrupt, not the request.
fn stored_time() -> EvmError {
    EvmError::Common(CommonError::StorageError {
        detail: "stored challenge time is negative".into(),
    })
}

fn decode_ecdsa(proof: &ProofInput, kind: &str) -> Result<[u8; 65], EvmError> {
    if proof.kind != kind {
        return Err(EvmError::invalid_input("proof kind"));
    }
    parse_signature(&proof.value)
        .ok_or_else(|| EvmError::invalid_input("signature is not 65 bytes of hex"))
}

impl Network for EvmFamily {
    const FAMILY: &'static str = "evm";
    const ERROR_CODES: &'static [&'static str] = crate::EVM_ERROR_CODES;

    type Error = EvmError;
    type Signer = [u8; 20];
    type ChallengeView = ChallengeView;
    type LoginProof = ProofInput;
    type DecodedProof = [u8; 65];

    fn check_network(&self, network: &str) -> Result<(), EvmError> {
        self.chain(network).map(|_| ())
    }

    fn parse_login_signer(&self, raw: &str) -> Result<[u8; 20], EvmError> {
        parse_address(raw)
            .ok_or_else(|| EvmError::invalid_input("signer id is not a lowercase address"))
    }

    fn signer_id(&self, signer: &[u8; 20]) -> String {
        format_address(signer)
    }

    fn challenge_view(&self, challenge: &Challenge) -> Result<ChallengeView, EvmError> {
        let wallet = self.parse_login_signer(&challenge.signer_id)?;
        Ok(ChallengeView {
            deployment_id: challenge.deployment_id.clone(),
            network: challenge.network.clone(),
            signer_id: challenge.signer_id.clone(),
            nonce: hex::encode(challenge.nonce),
            issued_at: challenge.issued_at,
            expires_at: challenge.expires_at,
            typed_data: session_message(challenge, wallet)?.typed_data(),
        })
    }

    /// A sign-in proof and an approval are both ECDSA over a 32-byte digest,
    /// and a create states its `user_op_hash`; without this a proposer could
    /// state a co-signer's session digest and log in with their approval.
    fn sign_in_digest(&self, challenge: &Challenge) -> Result<Option<[u8; 32]>, EvmError> {
        let wallet = self.parse_login_signer(&challenge.signer_id)?;
        Ok(Some(session_message(challenge, wallet)?.digest()))
    }

    fn decode_login_proof(
        &self,
        _network: &str,
        _signer: &[u8; 20],
        proof: ProofInput,
    ) -> Result<[u8; 65], EvmError> {
        decode_ecdsa(&proof, "eip712")
    }

    fn verify_login_proof(
        &self,
        challenge: &Challenge,
        signer: &[u8; 20],
        proof: &[u8; 65],
    ) -> Result<(), EvmError> {
        let digest = session_message(challenge, *signer)?.digest();
        match recover(&digest, proof) {
            Some(address) if &address == signer => Ok(()),
            _ => Err(EvmError::Common(CommonError::AuthenticationFailed)),
        }
    }

    async fn check_login_signer(
        &self,
        _network: &str,
        _signer: &[u8; 20],
        _proof: &[u8; 65],
    ) -> Result<&'static str, EvmError> {
        Ok(SIGNER_KIND)
    }

    fn session_signer_limit(&self, limit: usize) -> EvmError {
        EvmError::Common(CommonError::SessionSignerLimit { limit })
    }

    fn session_network_mismatch(&self, _session_network: &str, _account_network: &str) -> EvmError {
        EvmError::Common(CommonError::AuthenticationFailed)
    }

    fn networks(&self) -> Vec<String> {
        self.chains.keys().cloned().collect()
    }

    async fn expiry_cutoff(&self, network: &str) -> Result<SweepCutoff, EvmError> {
        let chain = self.chain(network)?;
        Ok(SweepCutoff {
            network_identity: chain.config.chain_id.to_string(),
            expired: ExpiredBefore::UnixMsAtOrBelow(now_ms()),
        })
    }

    fn rpc_url_count(&self, network: &str) -> u32 {
        self.chain(network).map_or(0, |n| n.rpc.url_count())
    }

    async fn probe(&self, network: &str, budget: Duration, recheck: Duration) -> ProbeReport {
        match self.chain(network) {
            Ok(n) => n.rpc.probe_urls(budget, recheck).await,
            Err(_) => ProbeReport {
                usable: 0,
                total: 0,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSettings {
    pub validator: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterRequest {
    pub network: String,
    pub account_address: String,
    pub multisig_validator_address: String,
    pub signer_id: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    pub account_id: String,
    pub signer_id: String,
    pub user_op_hash: String,
    pub nonce: String,
    pub ttl_seconds: u64,
    pub payload: String,
    pub signature: ProofInput,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Facts {
    pub validator: String,
    pub user_op_hash: String,
    pub nonce: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignerSnapshot {
    pub signers: Vec<String>,
    pub threshold: u64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RegistrationDetails {
    pub multisig_validator_address: String,
    pub signers: Vec<String>,
    pub threshold: u64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ProposalSignature {
    pub signer_id: String,
    pub kind: String,
    pub value: String,
    pub signed_at: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SnapshotSignerView {
    pub signer_id: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SignerSnapshotView {
    pub multisig_validator_address: String,
    pub threshold: u64,
    pub signers: Vec<SnapshotSignerView>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = EvmProposal)]
pub struct ProposalView {
    pub proposal_id: String,
    pub account_id: String,
    pub network: String,
    pub account_address: String,
    pub user_op_hash: String,
    pub nonce: String,
    pub expires_at: i64,
    pub payload: String,
    pub proposer: String,
    pub signer_snapshot: SignerSnapshotView,
    pub signatures: Vec<ProposalSignature>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BundleSignature {
    pub signer_id: String,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = EvmBundle)]
pub struct Bundle {
    pub proposal_id: String,
    pub account_id: String,
    pub network: String,
    pub account_address: String,
    pub user_op_hash: String,
    pub nonce: String,
    pub payload: String,
    pub signatures: Vec<BundleSignature>,
}

impl SnapshotView for SignerSnapshot {
    fn members(&self) -> Vec<Member> {
        self.signers
            .iter()
            .map(|signer_id| Member {
                signer_id: signer_id.clone(),
                kind: SIGNER_KIND.into(),
            })
            .collect()
    }
}

fn approval(
    actor: &Actor,
    user_op_hash: &[u8; 32],
    signature: &ProofInput,
) -> Result<AcceptedSignature, EvmError> {
    let mut bytes = decode_ecdsa(signature, SIGNER_KIND)?;
    match recover(user_op_hash, &bytes) {
        Some(address) if format_address(&address) == actor.signer_id => Ok(AcceptedSignature {
            signer_id: actor.signer_id.clone(),
            kind: SIGNER_KIND.into(),
            value: {
                if bytes[64] < 27 {
                    bytes[64] += 27;
                }
                bytes.to_vec()
            },
            details: json!({}),
        }),
        _ => Err(EvmError::Common(CommonError::InvalidProposalSignature)),
    }
}

impl Proposals for EvmFamily {
    type AccountSettings = AccountSettings;
    type RegisterRequest = RegisterRequest;
    type RegistrationDetails = RegistrationDetails;
    type ProposalView = ProposalView;
    type Bundle = Bundle;
    type CreateRequest = CreateRequest;
    type SignatureInput = ProofInput;
    type Facts = Facts;
    type Snapshot = SignerSnapshot;

    /// One wave of concurrent nonce reads covers any page of the account's
    /// proposals that `observe` is given (a list request, or one page of a
    /// create's cleanup).
    const MAX_OBSERVATION_KEYS_PER_ACCOUNT: Option<usize> = Some(OBSERVE_CONCURRENCY);

    fn parse_account_id(&self, raw: &str) -> Result<AccountTarget, EvmError> {
        let rest = raw
            .strip_prefix(ACCOUNT_ID_PREFIX)
            .ok_or(EvmError::Common(CommonError::UnsupportedForNetwork))?;
        let (chain, address) = rest
            .split_once(':')
            .ok_or_else(|| EvmError::invalid_input("account id"))?;
        let address =
            parse_address(address).ok_or_else(|| EvmError::invalid_input("account address"))?;
        self.chain(chain)?;
        Ok(self.target(chain, &address))
    }

    fn parse_acting_signer(&self, raw: &str) -> Result<String, EvmError> {
        self.parse_login_signer(raw).map(|a| format_address(&a))
    }

    fn parse_proposal_id(&self, raw: &str) -> Result<String, EvmError> {
        parse_hash(raw)
            .map(|_| raw.to_owned())
            .ok_or_else(|| EvmError::invalid_input("proposal id"))
    }

    fn register_target(
        &self,
        request: &RegisterRequest,
    ) -> Result<(AccountTarget, String), EvmError> {
        let address = parse_address(&request.account_address)
            .ok_or_else(|| EvmError::invalid_input("account address"))?;
        parse_address(&request.multisig_validator_address)
            .ok_or_else(|| EvmError::invalid_input("validator address"))?;
        self.chain(&request.network)?;
        Ok((
            self.target(&request.network, &address),
            request.signer_id.clone(),
        ))
    }

    async fn register(
        &self,
        account: &AccountTarget,
        actor: &Actor,
        request: RegisterRequest,
    ) -> Result<Registration<AccountSettings, RegistrationDetails>, EvmError> {
        let chain = self.chain(&account.network)?;
        // The target was parsed from the request's account id; this cannot fail.
        let address = parse_address(&account.address)
            .ok_or_else(|| EvmError::invalid_input("account address"))?;
        let validator = parse_address(&request.multisig_validator_address)
            .ok_or_else(|| EvmError::invalid_input("validator address"))?;
        let block = chain.rpc.block_number().await?;
        let snapshot = self
            .read_snapshot_at(chain, &validator, &address, block)
            .await?;
        if !snapshot.signers.contains(&actor.signer_id) {
            return Err(EvmError::Common(CommonError::SignerNotAuthorized));
        }
        Ok(Registration {
            settings: AccountSettings {
                validator: format_address(&validator),
            },
            read_at: Some(block),
            details: RegistrationDetails {
                multisig_validator_address: format_address(&validator),
                signers: snapshot.signers,
                threshold: snapshot.threshold,
            },
        })
    }

    /// The stored validator is superseded only when the account answers
    /// `false` to `isModuleInstalled` for it, read at `read_at`: the block
    /// number registration read the new validator at, the latest one then,
    /// not a finalized one (two reads at one block number, which a reorg
    /// can still change between them). A revert or an empty answer is not such an answer and
    /// keeps the registration, unlike registration's own check of the new
    /// validator, where either means not installed. An answer that is not a
    /// bool is `rpc_validation_failed`, and a failed read is an error.
    /// Without `read_at` nothing is read and the registration stays. An
    /// account can have several validators installed, so one that is still
    /// installed keeps the registration whatever other validators the
    /// account has.
    async fn settings_superseded(
        &self,
        account: &AccountTarget,
        stored: &AccountSettings,
        read_at: Option<u64>,
    ) -> Result<bool, EvmError> {
        let Some(block) = read_at else {
            return Ok(false);
        };
        let chain = self.chain(&account.network)?;
        // The target was parsed from the request's account id; this cannot fail.
        let address = parse_address(&account.address)
            .ok_or_else(|| EvmError::invalid_input("account address"))?;
        let validator =
            parse_address(&stored.validator).ok_or_else(|| CommonError::StorageError {
                detail: "stored validator address is invalid".into(),
            })?;
        let answer = self
            .validator_installed(chain, &validator, &address, BlockTag::Number(block))
            .await?;
        Ok(answer == Some(false))
    }

    fn create_target(&self, request: &CreateRequest) -> Result<(AccountTarget, String), EvmError> {
        Ok((
            self.parse_account_id(&request.account_id)?,
            request.signer_id.clone(),
        ))
    }

    async fn admit(
        &self,
        account: &AccountTarget,
        settings: &AccountSettings,
        actor: &Actor,
        request: CreateRequest,
    ) -> Result<Admission<Facts, SignerSnapshot>, EvmError> {
        let chain = self.chain(&account.network)?;
        // The target was parsed from the request's account id; this cannot fail.
        let address = parse_address(&account.address)
            .ok_or_else(|| EvmError::invalid_input("account address"))?;
        let validator =
            parse_address(&settings.validator).ok_or_else(|| CommonError::StorageError {
                detail: "stored validator address is invalid".into(),
            })?;
        let hash = parse_hash(&request.user_op_hash)
            .ok_or_else(|| EvmError::invalid_input("user_op_hash"))?;
        let nonce = parse_decimal(&request.nonce)
            .ok_or_else(|| EvmError::invalid_input("nonce is not a canonical uint256 decimal"))?;
        if request.ttl_seconds == 0 || request.ttl_seconds > MAX_TTL_SECONDS {
            return Err(EvmError::InvalidProposal {
                reason: "ttl_seconds",
            });
        }
        if request.payload.len() > MAX_PAYLOAD_BYTES {
            return Err(EvmError::InvalidProposal {
                reason: "payload_too_large",
            });
        }
        // The signature's form before any chain read; it is recovered after
        // the membership check, so a non-member hears signer_not_authorized.
        decode_ecdsa(&request.signature, SIGNER_KIND)?;
        let snapshot = self.read_snapshot(chain, &validator, &address).await?;
        if !snapshot.signers.contains(&actor.signer_id) {
            return Err(EvmError::Common(CommonError::SignerNotAuthorized));
        }
        if self
            .consumed(chain, &address, &nonce, BlockTag::Latest)
            .await?
        {
            return Err(EvmError::InvalidProposal {
                reason: "nonce_consumed",
            });
        }
        let first_signature = approval(actor, &hash, &request.signature)?;
        let mut preimage = word_u64(chain.config.chain_id).to_vec();
        preimage.extend(word_address(&address));
        preimage.extend(word_address(&validator));
        preimage.extend(hash);
        preimage.extend(nonce);
        let expires_at_ms = now_ms() + (request.ttl_seconds as i64) * 1000;
        Ok(Admission {
            proposal_id: format!("0x{}", hex::encode(keccak(&preimage))),
            network_identity: chain.config.chain_id.to_string(),
            facts: Facts {
                validator: settings.validator.clone(),
                user_op_hash: request.user_op_hash,
                nonce: request.nonce,
                expires_at_ms,
            },
            snapshot,
            payload: request.payload,
            expiry: Expiry::UnixMs(expires_at_ms),
            created_at_ledger: None,
            first_signature,
            observed_ledger: None,
            observation_key: Some(observation_key(&nonce)),
        })
    }

    fn approval_digest(&self, facts: &Facts) -> Option<[u8; 32]> {
        parse_hash(&facts.user_op_hash)
    }

    fn approval_digest_is_sign_in(&self) -> EvmError {
        EvmError::InvalidProposal {
            reason: "user_op_hash_is_sign_in",
        }
    }

    /// As for a `ttl_seconds` of zero: the lifetime asked for ran out before
    /// the proposal was stored.
    fn proposal_lifetime_ended(&self, _expiry: Expiry, _observed_ledger: Option<i64>) -> EvmError {
        EvmError::InvalidProposal {
            reason: "ttl_seconds",
        }
    }

    async fn verify_approval(
        &self,
        proposal: &Stored<Self>,
        actor: &Actor,
        signature: ProofInput,
    ) -> Result<AcceptedSignature, EvmError> {
        let hash =
            parse_hash(&proposal.facts.user_op_hash).ok_or_else(|| CommonError::StorageError {
                detail: "stored user operation hash is invalid".into(),
            })?;
        approval(actor, &hash, &signature)
    }

    /// One finalized nonce read per distinct (account, nonce key), at most
    /// `OBSERVE_CONCURRENCY` at a time: a page of proposals from one account
    /// usually shares one key, so it costs one read, not one per proposal.
    async fn observe(
        &self,
        network: &str,
        proposals: &[&Stored<Self>],
    ) -> Result<Observation, EvmError> {
        use futures_util::{StreamExt, TryStreamExt};

        let chain = self.chain(network)?;
        let now = now_ms();
        enum Pending {
            Done(Liveness),
            Check { slot: ([u8; 20], U256), nonce: U256 },
        }
        let corrupt = |what: &str| {
            EvmError::Common(CommonError::StorageError {
                detail: format!("stored {what} is invalid"),
            })
        };
        let mut pending = Vec::with_capacity(proposals.len());
        let mut slots = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for proposal in proposals {
            let item = if proposal.network_identity != chain.config.chain_id.to_string() {
                Pending::Done(Liveness::Absent)
            } else if now >= proposal.facts.expires_at_ms {
                Pending::Done(Liveness::Expired)
            } else {
                let address = parse_address(&proposal.account.address)
                    .ok_or_else(|| corrupt("account address"))?;
                let nonce = parse_decimal(&proposal.facts.nonce).ok_or_else(|| corrupt("nonce"))?;
                let slot = (address, nonce_key(&nonce));
                if seen.insert(slot) {
                    slots.push(slot);
                }
                Pending::Check { slot, nonce }
            };
            pending.push(item);
        }
        let currents: std::collections::HashMap<([u8; 20], U256), U256> =
            futures_util::stream::iter(slots)
                .map(|slot| async move {
                    let current = self
                        .current_nonce(chain, &slot.0, slot.1, BlockTag::Finalized)
                        .await?;
                    Ok::<_, EvmError>((slot, current))
                })
                .buffered(OBSERVE_CONCURRENCY)
                .try_collect()
                .await?;
        let states = pending
            .into_iter()
            .map(|item| match item {
                Pending::Done(state) => state,
                Pending::Check { slot, nonce } => {
                    let current = currents[&slot];
                    if current > nonce {
                        Liveness::Consumed
                    } else {
                        Liveness::Active
                    }
                }
            })
            .collect();
        Ok(Observation {
            observed_ledger: None,
            states,
        })
    }

    fn proposal_view(
        &self,
        proposal: &Stored<Self>,
        _observed_ledger: Option<i64>,
    ) -> ProposalView {
        ProposalView {
            proposal_id: proposal.proposal_id.clone(),
            account_id: proposal.account.account_id.clone(),
            network: proposal.account.network.clone(),
            account_address: proposal.account.address.clone(),
            user_op_hash: proposal.facts.user_op_hash.clone(),
            nonce: proposal.facts.nonce.clone(),
            expires_at: proposal.facts.expires_at_ms,
            payload: proposal.payload.clone(),
            proposer: proposal.proposer.clone(),
            signer_snapshot: SignerSnapshotView {
                multisig_validator_address: proposal.facts.validator.clone(),
                threshold: proposal.snapshot.threshold,
                signers: proposal
                    .snapshot
                    .signers
                    .iter()
                    .map(|signer_id| SnapshotSignerView {
                        signer_id: signer_id.clone(),
                        kind: SIGNER_KIND.into(),
                    })
                    .collect(),
            },
            signatures: proposal
                .signatures
                .iter()
                .map(|s| ProposalSignature {
                    signer_id: s.signer_id.clone(),
                    kind: s.kind.clone(),
                    value: format!("0x{}", hex::encode(&s.value)),
                    signed_at: s.signed_at_ms,
                })
                .collect(),
            created_at: proposal.created_at_ms,
        }
    }

    fn bundle(&self, proposal: &Stored<Self>) -> Bundle {
        Bundle {
            proposal_id: proposal.proposal_id.clone(),
            account_id: proposal.account.account_id.clone(),
            network: proposal.account.network.clone(),
            account_address: proposal.account.address.clone(),
            user_op_hash: proposal.facts.user_op_hash.clone(),
            nonce: proposal.facts.nonce.clone(),
            payload: proposal.payload.clone(),
            signatures: proposal
                .signatures
                .iter()
                .map(|s| BundleSignature {
                    signer_id: s.signer_id.clone(),
                    kind: s.kind.clone(),
                    value: format!("0x{}", hex::encode(&s.value)),
                })
                .collect(),
        }
    }
}

impl coordinator_network_api::Family for EvmFamily {
    const CONFIG_VAR: &'static str = "GUARDIAN_EVM_CONFIG";

    type Config = EvmConfig;

    fn parse_config(json: &str) -> Result<EvmConfig, String> {
        EvmConfig::from_json(json)
    }

    fn network_count(config: &EvmConfig) -> usize {
        config.chains.len()
    }

    fn from_config(config: EvmConfig) -> Result<Self, String> {
        Self::new(config)
    }

    fn status_json(&self, deployment_id: &str, session_ttl_seconds: u64) -> Result<Value, String> {
        Ok(self.status_block(deployment_id, session_ttl_seconds))
    }
}

#[cfg(test)]
mod tests {
    use k256::ecdsa::SigningKey;

    use super::*;
    use crate::crypto::address_of;

    #[test]
    fn status_lists_chains_by_ascending_chain_id() {
        let chain = |chain_id: u64| {
            json!({
                "chain_id": chain_id,
                "rpc_urls": ["http://localhost:8545"],
                "entrypoint": "0x433709009b8330fda32311df1c2afa402ed8d009",
            })
        };
        let config = EvmConfig::from_json(
            &json!({"chains": [chain(11_155_111), chain(84_532), chain(1)]}).to_string(),
        )
        .unwrap();
        let block = EvmFamily::new(config)
            .unwrap()
            .status_block("coordinator.local", 28_800);
        let ids: Vec<u64> = block["networks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|network| network["chain_id"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, [1, 84_532, 11_155_111]);
        assert_eq!(block["networks"][1]["name"], "84532");
    }

    #[test]
    fn a_session_of_another_chain_is_an_authentication_failure() {
        use coordinator_network_api::WireError;

        let family = EvmFamily::new(EvmConfig::default()).unwrap();
        let error = family.session_network_mismatch("1", "31337");
        assert_eq!(error.code(), "authentication_failed");
        assert_eq!(error.status().as_u16(), 401);
        assert!(error.meta().get("session_network").is_none());
    }

    #[test]
    fn the_reported_sign_in_digest_is_what_a_login_proof_signs() {
        use coordinator_network_api::WireError;

        let family = EvmFamily::new(EvmConfig::default()).unwrap();
        let key = SigningKey::from_slice(&[0x44; 32]).unwrap();
        let wallet = address_of(key.verifying_key());
        let challenge = Challenge {
            deployment_id: "coordinator.local".into(),
            network: "31337".into(),
            signer_id: format_address(&wallet),
            nonce: [7; 32],
            issued_at: 1_700_000_000,
            expires_at: 1_700_000_300,
        };
        let digest = family.sign_in_digest(&challenge).unwrap().unwrap();
        let (signature, recovery) = key.sign_prehash_recoverable(&digest).unwrap();
        let mut proof = [0u8; 65];
        proof[..64].copy_from_slice(&signature.to_bytes());
        proof[64] = recovery.to_byte() + 27;
        family
            .verify_login_proof(&challenge, &wallet, &proof)
            .unwrap();

        // The same signature is a valid approval of a proposal stating this
        // digest as its hash, which is why create looks the digest up.
        let user_op_hash = format!("0x{}", hex::encode(digest));
        let actor = Actor {
            signer_id: challenge.signer_id.clone(),
            signer_kind: SIGNER_KIND.into(),
        };
        approval(
            &actor,
            &digest,
            &ProofInput {
                kind: SIGNER_KIND.into(),
                value: format!("0x{}", hex::encode(proof)),
            },
        )
        .unwrap();
        let facts = Facts {
            validator: format_address(&[1; 20]),
            user_op_hash,
            nonce: "0".into(),
            expires_at_ms: 0,
        };
        assert_eq!(family.approval_digest(&facts), Some(digest));

        let refused = family.approval_digest_is_sign_in();
        assert_eq!(refused.code(), "invalid_evm_proposal");
        assert_eq!(refused.meta()["reason"], "user_op_hash_is_sign_in");

        let other = Challenge {
            nonce: [8; 32],
            ..challenge
        };
        assert_ne!(family.sign_in_digest(&other).unwrap(), Some(digest));
    }

    #[test]
    fn the_observation_key_is_the_nonce_key_a_list_reads() {
        let nonce = |key: u128, sequence: u64| {
            let mut word = [0u8; 32];
            word[8..24].copy_from_slice(&key.to_be_bytes());
            word[24..].copy_from_slice(&sequence.to_be_bytes());
            word
        };
        let key = observation_key(&nonce(5, 0));
        assert_eq!(key.len(), 24);
        assert_eq!(key, nonce_key(&nonce(5, 0))[8..]);
        // Another operation in the same lane shares the read.
        assert_eq!(observation_key(&nonce(5, 9)), key);
        assert_ne!(observation_key(&nonce(6, 0)), key);
        // Keys that differ only above 64 bits are different reads.
        assert_ne!(observation_key(&nonce(5 | (1 << 100), 0)), key);
        let mut top = nonce(5, 0);
        top[0] = 1;
        assert_ne!(observation_key(&top), key);
        // A list's nonce reads fit in one wave.
        assert_eq!(
            <EvmFamily as Proposals>::MAX_OBSERVATION_KEYS_PER_ACCOUNT,
            Some(OBSERVE_CONCURRENCY)
        );
    }

    #[test]
    fn an_accepted_signature_is_stored_with_v_27_or_28() {
        let key = SigningKey::from_slice(&[0x44; 32]).unwrap();
        let actor = Actor {
            signer_id: format_address(&address_of(key.verifying_key())),
            signer_kind: SIGNER_KIND.into(),
        };
        let hash = [9u8; 32];
        let (signature, recovery) = key.sign_prehash_recoverable(&hash).unwrap();
        for offset in [0u8, 27] {
            let mut sent = [0u8; 65];
            sent[..64].copy_from_slice(&signature.to_bytes());
            sent[64] = recovery.to_byte() + offset;
            let accepted = approval(
                &actor,
                &hash,
                &ProofInput {
                    kind: SIGNER_KIND.into(),
                    value: format!("0x{}", hex::encode(sent)),
                },
            )
            .unwrap();
            assert_eq!(accepted.value[..64], sent[..64]);
            assert_eq!(
                accepted.value[64],
                recovery.to_byte() + 27,
                "sent v {}",
                sent[64]
            );
        }
    }
}
