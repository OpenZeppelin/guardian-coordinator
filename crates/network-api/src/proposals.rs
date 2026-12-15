use std::future::Future;

use serde::Serialize;
use serde::de::DeserializeOwned;
use utoipa::ToSchema;

use crate::error::CommonError;
use crate::network::Network;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub signer_id: String,
    pub signer_kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Member {
    pub signer_id: String,
    pub kind: String,
}

pub trait SnapshotView {
    fn members(&self) -> Vec<Member>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expiry {
    Ledger(u32),
    UnixMs(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTarget {
    pub account_id: String,
    pub network: String,
    pub address: String,
}

#[derive(Debug, Clone)]
pub struct Registration<S, D> {
    pub settings: S,
    pub details: D,
    /// The block number the family's registration reads were made at, when
    /// the family pins one (EVM: the latest block when registration read
    /// it, not a finalized one); passed to `Proposals::settings_superseded`.
    pub read_at: Option<u64>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct AcceptedSignature {
    pub signer_id: String,
    pub kind: String,
    pub value: Vec<u8>,
    pub details: serde_json::Value,
}

impl std::fmt::Debug for AcceptedSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcceptedSignature")
            .field("signer_id", &self.signer_id)
            .field("kind", &self.kind)
            .field("value_bytes", &self.value.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct Admission<F, S> {
    pub proposal_id: String,
    pub network_identity: String,
    pub facts: F,
    pub snapshot: S,
    pub payload: String,
    pub expiry: Expiry,
    pub created_at_ledger: Option<i64>,
    pub first_signature: AcceptedSignature,
    pub observed_ledger: Option<i64>,
    /// The key of the chain read `Proposals::observe` makes for this
    /// proposal, when proposals of one account that share it cost one read
    /// together. Stored in plaintext and counted at create against
    /// `Proposals::MAX_OBSERVATION_KEYS_PER_ACCOUNT`, for the account and
    /// for the proposer's own proposals; at most 32 bytes.
    pub observation_key: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct StoredSignature {
    pub signer_id: String,
    pub kind: String,
    pub value: Vec<u8>,
    pub details: serde_json::Value,
    pub signed_at_ms: i64,
}

impl std::fmt::Debug for StoredSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredSignature")
            .field("signer_id", &self.signer_id)
            .field("kind", &self.kind)
            .field("value_bytes", &self.value.len())
            .field("signed_at_ms", &self.signed_at_ms)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct StoredProposal<F, S> {
    pub instance_id: i64,
    pub proposal_id: String,
    pub account: AccountTarget,
    pub network_identity: String,
    pub proposer: String,
    pub facts: F,
    pub snapshot: S,
    pub payload: String,
    pub created_at_ms: i64,
    pub created_at_ledger: Option<i64>,
    pub signatures: Vec<StoredSignature>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    Active,
    Expired,
    Consumed,
    Absent,
}

#[derive(Debug, Clone)]
pub struct Observation {
    pub observed_ledger: Option<i64>,
    pub states: Vec<Liveness>,
}

pub type Stored<N> = StoredProposal<<N as Proposals>::Facts, <N as Proposals>::Snapshot>;

pub trait Proposals: Network {
    type AccountSettings: Serialize + DeserializeOwned + Send + Sync;
    type RegisterRequest: DeserializeOwned + ToSchema + Send;
    type RegistrationDetails: Serialize + ToSchema + Send;
    type CreateRequest: DeserializeOwned + ToSchema + Send;
    type SignatureInput: DeserializeOwned + ToSchema + Send;
    type ProposalView: Serialize + ToSchema + Send;
    type Bundle: Serialize + ToSchema + Send;
    type Facts: Serialize + DeserializeOwned + Clone + Send + Sync;
    type Snapshot: SnapshotView + Serialize + DeserializeOwned + Clone + Send + Sync;

    /// The most distinct `Admission::observation_key`s an account's active
    /// proposals may hold, so that `observe` makes a bounded number of chain
    /// reads for any set of them whatever the proposers chose. One
    /// proposer's active proposals may hold at most half of it (at least
    /// one), so one signer cannot hold every key and keep the others from
    /// opening theirs (two signers together still can). A create with a key
    /// its proposer already holds is never refused by either limit; one
    /// that would add a key past the proposer's half, or past this limit for
    /// the account, is `pending_proposals_limit`. None: no limit.
    const MAX_OBSERVATION_KEYS_PER_ACCOUNT: Option<usize> = None;

    /// How far, in ledgers, a stored proposal's `created_at_ledger` may be
    /// above the latest ledger before `observe` reports it `Absent` (the
    /// network was reset). A create does not count such a proposal against
    /// the per-account cap or the proposer's share, judged by the
    /// admission's `observed_ledger`, so proposals no request can see or
    /// cancel do not refuse new ones. None: every proposal not yet expired
    /// counts.
    const RESET_MARGIN_LEDGERS: Option<i64> = None;

    fn parse_account_id(&self, raw: &str) -> Result<AccountTarget, Self::Error>;

    fn parse_acting_signer(&self, raw: &str) -> Result<String, Self::Error>;

    fn parse_proposal_id(&self, raw: &str) -> Result<String, Self::Error>;

    fn register_target(
        &self,
        request: &Self::RegisterRequest,
    ) -> Result<(AccountTarget, String), Self::Error>;

    fn register(
        &self,
        account: &AccountTarget,
        actor: &Actor,
        request: Self::RegisterRequest,
    ) -> impl Future<
        Output = Result<
            Registration<Self::AccountSettings, Self::RegistrationDetails>,
            Self::Error,
        >,
    > + Send;

    /// Whether the settings an account is stored with no longer hold on
    /// chain, so that a registration with other settings, which `register`
    /// accepted, may replace them. Asked only when a registration's settings
    /// differ from the stored ones read before its chain checks, with that
    /// registration's `Registration::read_at`, so the stored settings are
    /// read at the block number the new ones were checked at. Only
    /// an explicit answer that the stored settings no longer hold is true;
    /// an answer that says neither is false, and a failed read is an error.
    /// Either way nothing is replaced. By default never: such a registration
    /// is `account_settings_conflict`.
    fn settings_superseded(
        &self,
        _account: &AccountTarget,
        _stored: &Self::AccountSettings,
        _read_at: Option<u64>,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send {
        std::future::ready(Ok(false))
    }

    fn create_target(
        &self,
        request: &Self::CreateRequest,
    ) -> Result<(AccountTarget, String), Self::Error>;

    fn admit(
        &self,
        account: &AccountTarget,
        settings: &Self::AccountSettings,
        actor: &Actor,
        request: Self::CreateRequest,
    ) -> impl Future<Output = Result<Admission<Self::Facts, Self::Snapshot>, Self::Error>> + Send;

    /// The digest every approval of an admitted proposal signs, when it can
    /// equal a `Network::sign_in_digest`; none otherwise. Approvals sign what
    /// create stored, so checking it at create covers them all.
    fn approval_digest(&self, _facts: &Self::Facts) -> Option<[u8; 32]> {
        None
    }

    /// The refusal of a create whose approval digest is the sign-in digest of
    /// an unconsumed challenge.
    fn approval_digest_is_sign_in(&self) -> Self::Error {
        CommonError::InvalidInput {
            detail: "the signed digest is a sign-in challenge".into(),
        }
        .into()
    }

    /// The refusal of a create whose admitted expiry passed before the
    /// proposal could be stored: the lifetime asked for was too short.
    /// `observed_ledger` is the ledger the expiry was judged by, when it is
    /// a ledger: the admission's, or a later one the create observed.
    fn proposal_lifetime_ended(
        &self,
        _expiry: Expiry,
        _observed_ledger: Option<i64>,
    ) -> Self::Error {
        CommonError::InvalidInput {
            detail: "the proposal's lifetime ended before it was stored".into(),
        }
        .into()
    }

    fn verify_approval(
        &self,
        proposal: &Stored<Self>,
        actor: &Actor,
        signature: Self::SignatureInput,
    ) -> impl Future<Output = Result<AcceptedSignature, Self::Error>> + Send;

    fn observe(
        &self,
        network: &str,
        proposals: &[&Stored<Self>],
    ) -> impl Future<Output = Result<Observation, Self::Error>> + Send;

    fn proposal_view(
        &self,
        proposal: &Stored<Self>,
        observed_ledger: Option<i64>,
    ) -> Self::ProposalView;

    fn bundle(&self, proposal: &Stored<Self>) -> Self::Bundle;
}
