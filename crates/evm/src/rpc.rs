use std::time::Duration;

use coordinator_network_api::CommonError;
use coordinator_network_api::secret::CredentialUrl;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::error::EvmError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockTag {
    Latest,
    Finalized,
}

impl BlockTag {
    fn as_str(self) -> &'static str {
        match self {
            BlockTag::Latest => "latest",
            BlockTag::Finalized => "finalized",
        }
    }
}

#[derive(Debug)]
pub struct EvmRpc {
    chain_id: u64,
    urls: Vec<(CredentialUrl, Mutex<Option<bool>>)>,
    client: reqwest::Client,
}

#[derive(Debug)]
struct Failed;

impl EvmRpc {
    pub fn new(chain_id: u64, urls: Vec<CredentialUrl>, timeout: Duration) -> Result<Self, String> {
        Ok(Self {
            chain_id,
            urls: urls.into_iter().map(|u| (u, Mutex::new(None))).collect(),
            client: reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .map_err(|e| e.to_string())?,
        })
    }

    async fn post(
        &self,
        url: &CredentialUrl,
        method: &str,
        params: Value,
    ) -> Result<Value, Failed> {
        let response = self
            .client
            .post(url.expose_secret())
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .await
            .map_err(|_| Failed)?;
        if response.status().as_u16() == 429 || response.status().is_server_error() {
            return Err(Failed);
        }
        let mut payload: Value = response.json().await.map_err(|_| Failed)?;
        if payload.get("error").is_some() {
            return Err(Failed);
        }
        payload.get_mut("result").map(Value::take).ok_or(Failed)
    }

    async fn identity_ok(&self, url: &CredentialUrl, state: &Mutex<Option<bool>>) -> bool {
        let mut state = state.lock().await;
        if let Some(ok) = *state {
            return ok;
        }
        let Ok(result) = self.post(url, "eth_chainId", json!([])).await else {
            return false;
        };
        let ok = result.as_str() == Some(format!("0x{:x}", self.chain_id).as_str());
        if !ok {
            tracing::error!(
                chain_id = self.chain_id,
                "RPC endpoint serves another chain"
            );
        }
        *state = Some(ok);
        ok
    }

    pub async fn block_number(&self) -> Result<u64, EvmError> {
        for (url, identity) in &self.urls {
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
            block.as_str()
        ]);
        for (url, identity) in &self.urls {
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
