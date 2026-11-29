use std::time::{Duration, Instant};

use coordinator_network_api::secret::CredentialUrl;
use coordinator_network_api::telemetry::{self, RpcOutcome};
use coordinator_network_api::{CommonError, EndpointIdentity, ProbeReport, Transition, Usable};
use serde_json::{Value, json};

use crate::error::EvmError;

pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockTag {
    Latest,
    Finalized,
    Number(u64),
}

impl BlockTag {
    fn param(self) -> String {
        match self {
            BlockTag::Latest => "latest".to_owned(),
            BlockTag::Finalized => "finalized".to_owned(),
            BlockTag::Number(number) => format!("0x{number:x}"),
        }
    }
}

#[derive(Debug)]
pub struct EvmRpc {
    chain_id: u64,
    urls: Vec<(CredentialUrl, EndpointIdentity)>,
    client: reqwest::Client,
}

#[derive(Debug)]
struct Failed;

impl EvmRpc {
    pub fn new(chain_id: u64, urls: Vec<CredentialUrl>, timeout: Duration) -> Result<Self, String> {
        Ok(Self {
            chain_id,
            urls: urls
                .into_iter()
                .map(|u| (u, EndpointIdentity::default()))
                .collect(),
            client: reqwest::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| e.to_string())?,
        })
    }

    async fn post(
        &self,
        url: &CredentialUrl,
        method: &'static str,
        params: Value,
    ) -> Result<Value, Failed> {
        let started = std::time::Instant::now();
        let result = self.post_raw(url, method, params).await;
        let outcome = match &result {
            Ok(_) => RpcOutcome::Ok,
            Err(outcome) => *outcome,
        };
        telemetry::rpc_call(
            "evm",
            &self.chain_id.to_string(),
            method,
            outcome,
            started.elapsed(),
        );
        result.map_err(|_| Failed)
    }

    async fn post_raw(
        &self,
        url: &CredentialUrl,
        method: &'static str,
        params: Value,
    ) -> Result<Value, RpcOutcome> {
        let response = self
            .client
            .post(url.expose_secret())
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .await
            .map_err(|_| RpcOutcome::Transport)?;
        // Any non-2xx status is the endpoint's refusal (429, 5xx, but also an
        // expired API key's 401 or 403), not a malformed answer.
        if !response.status().is_success() {
            return Err(RpcOutcome::HttpStatus);
        }
        let mut payload = read_json(response).await.ok_or(RpcOutcome::InvalidBody)?;
        if payload.get("error").is_some() {
            return Err(RpcOutcome::RpcError);
        }
        payload
            .get_mut("result")
            .map(Value::take)
            .ok_or(RpcOutcome::InvalidBody)
    }

    async fn check_identity(&self, url: &CredentialUrl, identity: &EndpointIdentity) -> bool {
        let started = Instant::now();
        let Ok(result) = self.post(url, "eth_chainId", json!([])).await else {
            return false;
        };
        let served = result.as_str();
        // A quantity: compare the number, not the spelling (case, leading zeros).
        let ok = served
            .and_then(|s| s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")))
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            == Some(self.chain_id);
        match identity.record(ok, started) {
            Transition::BecameMismatch => {
                telemetry::rpc_identity_mismatch("evm", &self.chain_id.to_string());
                tracing::error!(
                    chain_id = self.chain_id,
                    served_chain_id = served.unwrap_or("<none>"),
                    "RPC endpoint serves another chain; it is not used until it serves the configured one"
                );
            }
            Transition::Recovered => tracing::info!(
                chain_id = self.chain_id,
                "RPC endpoint serves the configured chain again"
            ),
            Transition::Unchanged => {}
        }
        ok
    }

    async fn identity_ok(&self, url: &CredentialUrl, identity: &EndpointIdentity) -> bool {
        match identity.usable_now() {
            Usable::Yes => true,
            Usable::No => false,
            Usable::CheckFirst => self.check_identity(url, identity).await,
        }
    }

    pub fn url_count(&self) -> u32 {
        u32::try_from(self.urls.len()).unwrap_or(u32::MAX)
    }

    pub async fn probe_urls(&self, budget: Duration, recheck: Duration) -> ProbeReport {
        let rounds = self.urls.iter().map(|(url, identity)| async move {
            let round = async {
                if identity.due(Instant::now(), recheck) {
                    self.check_identity(url, identity).await;
                }
                if identity.usable_now() != Usable::Yes {
                    return false;
                }
                self.post(url, "eth_blockNumber", json!([]))
                    .await
                    .is_ok_and(|r| {
                        r.as_str()
                            .and_then(|s| s.strip_prefix("0x"))
                            .is_some_and(|s| u64::from_str_radix(s, 16).is_ok())
                    })
            };
            tokio::time::timeout(budget, round).await.unwrap_or(false)
        });
        let usable = futures_util::future::join_all(rounds)
            .await
            .into_iter()
            .filter(|ok| *ok)
            .count();
        ProbeReport {
            usable: u32::try_from(usable).unwrap_or(u32::MAX),
            total: self.url_count(),
        }
    }

    pub async fn block_number(&self) -> Result<u64, EvmError> {
        for (index, (url, identity)) in self.urls.iter().enumerate() {
            if index > 0 {
                telemetry::rpc_fallback("evm", &self.chain_id.to_string());
            }
            if !self.identity_ok(url, identity).await {
                continue;
            }
            if let Ok(result) = self.post(url, "eth_blockNumber", json!([])).await {
                return result
                    .as_str()
                    .and_then(|s| s.strip_prefix("0x"))
                    .and_then(|s| u64::from_str_radix(s, 16).ok())
                    .ok_or_else(EvmError::rpc_validation_failed);
            }
        }
        Err(EvmError::Common(CommonError::RpcUnavailable))
    }

    pub async fn call(&self, to: &[u8; 20], data: &[u8]) -> Result<Vec<u8>, EvmError> {
        self.call_at(to, data, BlockTag::Latest).await
    }

    pub async fn call_at(
        &self,
        to: &[u8; 20],
        data: &[u8],
        block: BlockTag,
    ) -> Result<Vec<u8>, EvmError> {
        let params = json!([
            {"to": format!("0x{}", hex::encode(to)), "data": format!("0x{}", hex::encode(data))},
            block.param()
        ]);
        for (index, (url, identity)) in self.urls.iter().enumerate() {
            if index > 0 {
                telemetry::rpc_fallback("evm", &self.chain_id.to_string());
            }
            if !self.identity_ok(url, identity).await {
                continue;
            }
            if let Ok(result) = self.post(url, "eth_call", params.clone()).await {
                return result
                    .as_str()
                    .and_then(|s| s.strip_prefix("0x"))
                    .and_then(|s| hex::decode(s).ok())
                    .ok_or_else(EvmError::rpc_validation_failed);
            }
        }
        Err(EvmError::Common(CommonError::RpcUnavailable))
    }
}

async fn read_json(mut response: reqwest::Response) -> Option<Value> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}
