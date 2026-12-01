use std::time::{Duration, Instant};

use coordinator_network_api::pool::{self, EndpointPool, Failure, PoolPolicy, Refusal, Stop};
use coordinator_network_api::secret::CredentialUrl;
use coordinator_network_api::telemetry::{self, RpcOutcome};
use coordinator_network_api::{CommonError, EndpointIdentity, ProbeReport, Transition, Usable};
use serde_json::{Value, json};

use crate::error::EvmError;

/// How far past its budget a probe round runs before it is dropped.
const PROBE_CUSHION: Duration = Duration::from_millis(50);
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
    pool: EndpointPool,
    client: reqwest::Client,
    timeout: Duration,
}

impl EvmRpc {
    pub fn new(chain_id: u64, urls: Vec<CredentialUrl>, timeout: Duration) -> Result<Self, String> {
        Ok(Self {
            chain_id,
            pool: EndpointPool::new(
                "evm",
                &chain_id.to_string(),
                urls.len(),
                PoolPolicy::default(),
            ),
            urls: urls
                .into_iter()
                .map(|u| (u, EndpointIdentity::default()))
                .collect(),
            client: reqwest::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| e.to_string())?,
            timeout,
        })
    }

    /// One JSON-RPC call to one URL, within `limit` when the request has a
    /// deadline (the smaller of it and the configured timeout). `parse`
    /// validates the result before the call is recorded, so a malformed
    /// result is reported as `invalid_body`, not `ok`.
    async fn post<T>(
        &self,
        url: &CredentialUrl,
        method: &'static str,
        params: Value,
        limit: Option<Duration>,
        parse: impl FnOnce(Value) -> Option<T>,
    ) -> Result<T, Failure> {
        let started = std::time::Instant::now();
        let result = self
            .post_raw(url, method, params, limit)
            .await
            .and_then(|value| parse(value).ok_or(Failure::BadResult));
        let outcome = match &result {
            Ok(_) => RpcOutcome::Ok,
            Err(failure) => failure.outcome(),
        };
        telemetry::rpc_call(
            "evm",
            &self.chain_id.to_string(),
            method,
            outcome,
            started.elapsed(),
        );
        result
    }

    async fn post_raw(
        &self,
        url: &CredentialUrl,
        method: &'static str,
        params: Value,
        limit: Option<Duration>,
    ) -> Result<Value, Failure> {
        let timeout = limit.map_or(self.timeout, |limit| limit.min(self.timeout));
        if timeout.is_zero() {
            return Err(Failure::Timeout { fair: false });
        }
        let response = self
            .client
            .post(url.expose_secret())
            .timeout(timeout)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    Failure::Timeout {
                        fair: timeout >= self.timeout / 2,
                    }
                } else {
                    Failure::Transport
                }
            })?;
        // Any non-2xx status is the endpoint's refusal (429, 5xx, but also an
        // expired API key's 401 or 403), not a malformed answer.
        let status = response.status();
        if !status.is_success() {
            return Err(Failure::Status {
                code: status.as_u16(),
                retry_after: pool::retry_after(response.headers()),
            });
        }
        // eth_call returns what the called contract returns, and the caller
        // may choose the contract: a revert is its answer, which every URL
        // would give. An oversized response may be the contract's large
        // return or a bloated envelope from this provider: inconclusive, so
        // another URL is asked but this one is not blamed.
        let answers_for_a_contract = method == "eth_call";
        let mut payload = match read_json(response).await {
            Ok(payload) => payload,
            Err(Body::TooLarge) if answers_for_a_contract => {
                return Err(Failure::Inconclusive);
            }
            Err(Body::Timeout) => {
                return Err(Failure::Timeout {
                    fair: timeout >= self.timeout / 2,
                });
            }
            Err(Body::Transport) => return Err(Failure::Transport),
            Err(_) => return Err(Failure::InvalidBody),
        };
        // Some proxies send `"error": null` with a result.
        if let Some(error) = payload.get("error").filter(|e| !e.is_null()) {
            if answers_for_a_contract {
                match call_error(error) {
                    CallError::Execution => return Err(Failure::Refused(Refusal::Execution)),
                    CallError::Gas => return Err(Failure::Inconclusive),
                    CallError::Node => {}
                }
            }
            return Err(Failure::RpcError);
        }
        payload
            .get_mut("result")
            .map(Value::take)
            .ok_or(Failure::InvalidBody)
    }

    async fn check_identity(
        &self,
        url: &CredentialUrl,
        identity: &EndpointIdentity,
        limit: Option<Duration>,
    ) -> Result<(), Failure> {
        let started = Instant::now();
        // A quantity: compare the number, not the spelling (case, leading
        // zeros). An answer that is not a chain id is a bad result, which
        // fails over; only a chain id that differs is a wrong network.
        let served = self
            .post(url, "eth_chainId", json!([]), limit, |result| {
                result
                    .as_str()
                    .and_then(|s| s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")))
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            })
            .await?;
        let ok = served == self.chain_id;
        match identity.record(ok, started) {
            Transition::BecameMismatch => {
                telemetry::rpc_identity_mismatch("evm", &self.chain_id.to_string());
                tracing::error!(
                    chain_id = self.chain_id,
                    served_chain_id = served,
                    "RPC endpoint serves another chain; it is not used until it serves the configured one"
                );
            }
            Transition::Recovered => tracing::info!(
                chain_id = self.chain_id,
                "RPC endpoint serves the configured chain again"
            ),
            Transition::Unchanged => {}
        }
        if ok {
            Ok(())
        } else {
            Err(Failure::WrongNetwork)
        }
    }

    async fn ensure_identity(
        &self,
        url: &CredentialUrl,
        identity: &EndpointIdentity,
        limit: Option<Duration>,
    ) -> Result<(), Failure> {
        match identity.usable_now() {
            Usable::Yes => Ok(()),
            Usable::No => Err(Failure::WrongNetwork),
            Usable::CheckFirst => self.check_identity(url, identity, limit).await,
        }
    }

    pub fn url_count(&self) -> u32 {
        u32::try_from(self.urls.len()).unwrap_or(u32::MAX)
    }

    pub async fn probe_urls(&self, budget: Duration, recheck: Duration) -> ProbeReport {
        let rounds = self
            .urls
            .iter()
            .enumerate()
            .map(|(index, (url, identity))| async move {
                // None: the URL serves another chain, which the identity check
                // handles; the breaker hears only whether the URL answers.
                // Each call gets the probe's remaining time, so a hung call
                // is recorded as a timeout before the round is dropped.
                let deadline = Instant::now() + budget;
                let left = || Some(deadline.saturating_duration_since(Instant::now()));
                let round = async {
                    if identity.due(Instant::now(), recheck) {
                        match self.check_identity(url, identity, left()).await {
                            Ok(()) | Err(Failure::WrongNetwork) => {}
                            // No answer at all: the URL is down, which the breaker
                            // should hear even before the URL's first identity match.
                            Err(_) => return Some(false),
                        }
                    }
                    if identity.usable_now() != Usable::Yes {
                        return None;
                    }
                    if Instant::now() >= deadline {
                        return Some(false);
                    }
                    Some(
                        self.post(url, "eth_blockNumber", json!([]), left(), |r| {
                            r.as_str()
                                .and_then(|s| s.strip_prefix("0x"))
                                .and_then(|s| u64::from_str_radix(s, 16).ok())
                        })
                        .await
                        .is_ok(),
                    )
                };
                // A backstop only: the calls' own timeouts end first, so a
                // hung call is recorded as a timeout.
                let answered = tokio::time::timeout(budget + PROBE_CUSHION, round)
                    .await
                    .unwrap_or(Some(false));
                if let Some(ok) = answered {
                    self.pool.record_probe(index, "eth_blockNumber", ok);
                }
                answered.unwrap_or(false)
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

    /// One read through the pool. `parse` validates the result inside the
    /// attempt, so a malformed result counts against that URL and moves on.
    async fn read<T>(
        &self,
        method: &'static str,
        params: Value,
        parse: impl Fn(&Value) -> Option<T>,
    ) -> Result<T, Stop> {
        let parse = &parse;
        self.pool
            .run(method, |index, limit| {
                let (url, identity) = &self.urls[index];
                let params = params.clone();
                async move {
                    let started = Instant::now();
                    self.ensure_identity(url, identity, limit).await?;
                    // An identity check used part of the attempt's time.
                    let limit = limit.map(|l| l.saturating_sub(started.elapsed()));
                    if limit.is_some_and(|l| l < self.pool.min_attempt()) {
                        // No time left for the read itself: no request.
                        return Err(Failure::Timeout { fair: false });
                    }
                    self.post(url, method, params, limit, |result| parse(&result))
                        .await
                }
            })
            .await
    }

    pub async fn block_number(&self) -> Result<u64, EvmError> {
        self.read("eth_blockNumber", json!([]), |result| {
            result
                .as_str()
                .and_then(|s| s.strip_prefix("0x"))
                .and_then(|s| u64::from_str_radix(s, 16).ok())
        })
        .await
        .map_err(unusable)
    }

    pub async fn call(&self, to: &[u8; 20], data: &[u8]) -> Result<Vec<u8>, EvmError> {
        self.call_at(to, data, BlockTag::Latest).await
    }

    /// `eth_call`; a revert is `rpc_validation_failed` (the chain's answer
    /// cannot be used). Out of gas or a response over 1 MiB is asked of the
    /// next URL, and is `rpc_unavailable` when none answers.
    pub async fn call_at(
        &self,
        to: &[u8; 20],
        data: &[u8],
        block: BlockTag,
    ) -> Result<Vec<u8>, EvmError> {
        self.eth_call(to, data, block).await.map_err(unusable)
    }

    /// `eth_call` where a revert is an answer the caller handles: None.
    pub async fn call_at_or_revert(
        &self,
        to: &[u8; 20],
        data: &[u8],
        block: BlockTag,
    ) -> Result<Option<Vec<u8>>, EvmError> {
        match self.eth_call(to, data, block).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(Stop::Refused(Refusal::Execution)) => Ok(None),
            Err(stop) => Err(unusable(stop)),
        }
    }

    async fn eth_call(&self, to: &[u8; 20], data: &[u8], block: BlockTag) -> Result<Vec<u8>, Stop> {
        let params = json!([
            {"to": format!("0x{}", hex::encode(to)), "data": format!("0x{}", hex::encode(data))},
            block.param()
        ]);
        self.read("eth_call", params, |result| {
            result
                .as_str()
                .and_then(|s| s.strip_prefix("0x"))
                .and_then(|s| hex::decode(s).ok())
        })
        .await
    }
}

fn unusable(stop: Stop) -> EvmError {
    match stop {
        Stop::Unavailable => EvmError::Common(CommonError::RpcUnavailable),
        Stop::Refused(_) => EvmError::rpc_validation_failed(),
    }
}

/// What an `eth_call` JSON-RPC error says about the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallError {
    /// The contract itself failed (a revert or an execution fault): every
    /// URL would answer the same.
    Execution,
    /// Out of gas. `eth_call` sends no `gas`, so the provider applies its own
    /// cap; another provider may run the call to the end.
    Gas,
    /// Anything else (an unknown block, an internal error): the node's.
    Node,
}

/// Reads the error's code, `message` and `data`: geth uses code 3 for a
/// revert with data and -32000 with a message for other failures;
/// Nethermind and OpenEthereum use -32015 ("VM execution error.") with the
/// cause in `data` ("Reverted 0x...", "OutOfGas").
fn call_error(error: &Value) -> CallError {
    const GAS: [&str; 4] = [
        "out of gas",
        "outofgas",
        "gas required exceeds",
        "exceeds block gas limit",
    ];
    const EXECUTION: [&str; 5] = [
        "revert",
        "invalid opcode",
        "invalid jump",
        "stack underflow",
        "stack overflow",
    ];
    if error["code"].as_i64() == Some(3) {
        return CallError::Execution;
    }
    // Some proxies put an object in `data`; its text is read as well.
    let text = ["message", "data"]
        .iter()
        .filter_map(|field| match &error[*field] {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        })
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if GAS.iter().any(|g| text.contains(g)) {
        CallError::Gas
    } else if EXECUTION.iter().any(|e| text.contains(e)) {
        CallError::Execution
    } else {
        CallError::Node
    }
}

enum Body {
    TooLarge,
    Malformed,
    /// The transport's timeout passed while the body streamed.
    Timeout,
    /// The connection failed while the body streamed.
    Transport,
}

async fn read_json(mut response: reqwest::Response) -> Result<Value, Body> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(Body::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| {
        if e.is_timeout() {
            Body::Timeout
        } else {
            Body::Transport
        }
    })? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(Body::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| Body::Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_errors_read_text_and_object_data() {
        let gas = json!({"code": -32000, "message": "gas required exceeds allowance (30000000)"});
        assert!(matches!(call_error(&gas), CallError::Gas));
        let block = json!({"code": -32000, "message": "transaction exceeds block gas limit"});
        assert!(matches!(call_error(&block), CallError::Gas));
        let object = json!({"code": -32603, "message": "internal", "data": {"message": "execution reverted"}});
        assert!(matches!(call_error(&object), CallError::Execution));
        let node = json!({"code": -32000, "message": "header not found"});
        assert!(matches!(call_error(&node), CallError::Node));
    }
}
