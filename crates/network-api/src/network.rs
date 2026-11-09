use std::future::Future;

use serde::Serialize;
use serde::de::DeserializeOwned;
use utoipa::ToSchema;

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

    fn challenge_view(&self, challenge: &Challenge) -> Result<Self::ChallengeView, Self::Error>;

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

    fn networks(&self) -> Vec<String>;

    fn probe(&self, network: &str) -> impl Future<Output = Result<(), Self::Error>> + Send;
}
