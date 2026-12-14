use std::future::Future;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use utoipa::ToSchema;

use crate::endpoints::ProbeReport;
use crate::error::{CommonError, WireError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub deployment_id: String,
    pub network: String,
    pub signer_id: String,
    pub nonce: [u8; 32],
    pub issued_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpiredBefore {
    LedgerAtOrBelow(i64),
    UnixMsAtOrBelow(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepCutoff {
    pub network_identity: String,
    pub expired: ExpiredBefore,
}

pub trait Network: Send + Sync + 'static {
    const FAMILY: &'static str;
    const ERROR_CODES: &'static [&'static str];

    type Error: WireError + From<CommonError>;
    type Signer: Clone + Send + Sync;
    type ChallengeView: Serialize + ToSchema + Send;
    type LoginProof: DeserializeOwned + ToSchema + Send;
    type DecodedProof: Send + Sync;

    fn check_network(&self, network: &str) -> Result<(), Self::Error>;

    fn parse_login_signer(&self, raw: &str) -> Result<Self::Signer, Self::Error>;

    fn signer_id(&self, signer: &Self::Signer) -> String;

    /// The signer id a logout names, in canonical form. Any well-formed id is
    /// accepted, including forms that cannot log in: removing a signer the
    /// session does not hold changes nothing (Stellar SESS-11).
    fn parse_logout_signer(&self, raw: &str) -> Result<String, Self::Error> {
        self.parse_login_signer(raw)
            .map(|signer| self.signer_id(&signer))
    }

    fn challenge_view(&self, challenge: &Challenge) -> Result<Self::ChallengeView, Self::Error>;

    /// The digest a sign-in proof for this challenge signs, for a family whose
    /// approvals sign the same kind of digest. Core stores it with the
    /// challenge and refuses a create whose `Proposals::approval_digest`
    /// matches an open one, so an approval cannot double as a sign-in proof.
    /// A family whose sign-in and approval formats cannot collide returns
    /// none.
    fn sign_in_digest(&self, _challenge: &Challenge) -> Result<Option<[u8; 32]>, Self::Error> {
        Ok(None)
    }

    fn decode_login_proof(
        &self,
        network: &str,
        signer: &Self::Signer,
        proof: Self::LoginProof,
    ) -> Result<Self::DecodedProof, Self::Error>;

    fn verify_login_proof(
        &self,
        challenge: &Challenge,
        signer: &Self::Signer,
        proof: &Self::DecodedProof,
    ) -> Result<(), Self::Error>;

    fn check_login_signer(
        &self,
        network: &str,
        signer: &Self::Signer,
        proof: &Self::DecodedProof,
    ) -> impl Future<Output = Result<&'static str, Self::Error>> + Send;

    fn session_signer_limit(&self, limit: usize) -> Self::Error;

    fn session_network_mismatch(&self, session_network: &str, account_network: &str)
    -> Self::Error;

    fn networks(&self) -> Vec<String>;

    fn rpc_url_count(&self, network: &str) -> u32;

    fn expiry_cutoff(
        &self,
        network: &str,
    ) -> impl Future<Output = Result<SweepCutoff, Self::Error>> + Send;

    fn probe(
        &self,
        network: &str,
        budget: Duration,
        recheck: Duration,
    ) -> impl Future<Output = ProbeReport> + Send;
}
