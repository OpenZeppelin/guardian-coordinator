use std::collections::HashMap;
use std::time::{Duration, Instant};

use coordinator_network_api::pool::{self, EndpointPool, Failure, PoolPolicy, Stop};
use coordinator_network_api::secret::CredentialUrl;
use coordinator_network_api::telemetry::{self, RpcOutcome};
use coordinator_network_api::{CommonError, EndpointIdentity, ProbeReport, Transition, Usable};
use serde_json::{Value, json};
use stellar_xdr::{
    HostFunction, InvokeContractArgs, InvokeHostFunctionOp, LedgerEntryData, LedgerKey, Limits,
    Memo, MuxedAccount, Operation, OperationBody, Preconditions, ScSymbol, ScVal, SequenceNumber,
    Transaction, TransactionEnvelope, TransactionExt, TransactionV1Envelope, Uint256, VecM,
    WriteXdr,
};

use crate::encoding::{decode_canonical_base64, decode_xdr, encode_base64};
use crate::error::StellarError;
use crate::ids::ContractAddress;
use crate::ledger;

/// How far past its budget a probe round runs before it is dropped.
const PROBE_CUSHION: Duration = Duration::from_millis(50);
pub const MAX_KEYS_PER_CALL: usize = 200;
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct RpcConfig {
    pub network: String,
    pub passphrase: String,
    pub urls: Vec<CredentialUrl>,
    pub timeout: Duration,
}

#[derive(Debug)]
struct Endpoint {
    url: CredentialUrl,
    identity: EndpointIdentity,
}

#[derive(Debug)]
pub struct SorobanRpc {
    network: String,
    passphrase: String,
    endpoints: Vec<Endpoint>,
    pool: EndpointPool,
    client: reqwest::Client,
    timeout: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LedgerEntries {
    pub latest_ledger: u32,
    entries: HashMap<String, LedgerEntryData>,
}

impl LedgerEntries {
    pub fn get(&self, key: &LedgerKey) -> Option<&LedgerEntryData> {
        self.entries.get(&ledger::to_base64(key))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Simulation {
    Returned { value: ScVal, latest_ledger: u32 },
    Failed { error: String, latest_ledger: u32 },
}

pub fn passphrase_matches(configured: &str, served: &str) -> bool {
    configured == served
}

impl SorobanRpc {
    pub fn new(config: RpcConfig) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("failed to build the RPC client: {e}"))?;
        Ok(Self {
            pool: EndpointPool::new(
                "stellar",
                &config.network,
                config.urls.len(),
                PoolPolicy::default(),
            ),
            timeout: config.timeout,
            network: config.network,
            passphrase: config.passphrase,
            endpoints: config
                .urls
                .into_iter()
                .map(|url| Endpoint {
                    url,
                    identity: EndpointIdentity::default(),
                })
                .collect(),
            client,
        })
    }

    /// One JSON-RPC call to one URL, within `limit` when the request has a
    /// deadline (the smaller of it and the configured timeout). `parse`
    /// validates the result before the call is recorded, so a malformed
    /// result is reported as `invalid_body`, not `ok`.
    async fn post<T>(
        &self,
        endpoint: &Endpoint,
        method: &'static str,
        params: Value,
        limit: Option<Duration>,
        parse: impl FnOnce(Value) -> Option<T>,
    ) -> Result<T, Failure> {
        let started = std::time::Instant::now();
        let result = self
            .post_raw(endpoint, method, params, limit)
            .await
            .and_then(|value| parse(value).ok_or(Failure::BadResult));
        let outcome = match &result {
            Ok(_) => RpcOutcome::Ok,
            Err(failure) => failure.outcome(),
        };
        telemetry::rpc_call("stellar", &self.network, method, outcome, started.elapsed());
        result
    }

    async fn post_raw(
        &self,
        endpoint: &Endpoint,
        method: &'static str,
        params: Value,
        limit: Option<Duration>,
    ) -> Result<Value, Failure> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let timeout = limit.map_or(self.timeout, |limit| limit.min(self.timeout));
        if timeout.is_zero() {
            return Err(Failure::Timeout { fair: false });
        }
        let response = self
            .client
            .post(endpoint.url.expose_secret())
            .timeout(timeout)
            .json(&body)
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
        let status = response.status();
        // Any non-2xx status is the endpoint's refusal (429, 5xx, but also an
        // expired API key's 401 or 403), not a malformed answer.
        if !status.is_success() {
            return Err(Failure::Status {
                code: status.as_u16(),
                retry_after: pool::retry_after(response.headers()),
            });
        }
        // A ledger entry or a simulated return can be as large as the
        // contract (which the caller may choose) makes it: an oversized
        // answer is inconclusive, so another URL is asked but this one is not
        // blamed.
        let answers_for_a_contract = matches!(method, "getLedgerEntries" | "simulateTransaction");
        let mut payload = match read_json(response).await {
            Ok(payload) => payload,
            Err(Body::TooLarge) if answers_for_a_contract => return Err(Failure::Inconclusive),
            Err(Body::Timeout) => {
                return Err(Failure::Timeout {
                    fair: timeout >= self.timeout / 2,
                });
            }
            Err(Body::Transport) => return Err(Failure::Transport),
            Err(Body::TooLarge | Body::Malformed) => return Err(Failure::InvalidBody),
        };
        // Some proxies send `"error": null` with a result.
        if payload.get("error").is_some_and(|e| !e.is_null()) {
            return Err(Failure::RpcError);
        }
        payload
            .get_mut("result")
            .map(Value::take)
            .ok_or(Failure::InvalidBody)
    }

    async fn check_identity(
        &self,
        endpoint: &Endpoint,
        limit: Option<Duration>,
    ) -> Result<(), Failure> {
        let started = Instant::now();
        // An answer without a passphrase is a bad result, which fails over;
        // only a passphrase that differs is a wrong network.
        let served = self
            .post(endpoint, "getNetwork", json!({}), limit, |result| {
                result["passphrase"].as_str().map(str::to_owned)
            })
            .await?;
        let matches = passphrase_matches(&self.passphrase, &served);
        match endpoint.identity.record(matches, started) {
            Transition::BecameMismatch => {
                telemetry::rpc_identity_mismatch("stellar", &self.network);
                tracing::error!(
                network = %self.network,
                served_passphrase = %served,
                "RPC endpoint serves another network passphrase; it is not used until it serves the configured one"
                );
            }
            Transition::Recovered => tracing::info!(
                network = %self.network,
                "RPC endpoint serves the configured network passphrase again"
            ),
            Transition::Unchanged => {}
        }
        if matches {
            Ok(())
        } else {
            Err(Failure::WrongNetwork)
        }
    }

    async fn ensure_identity(
        &self,
        endpoint: &Endpoint,
        limit: Option<Duration>,
    ) -> Result<(), Failure> {
        match endpoint.identity.usable_now() {
            Usable::Yes => Ok(()),
            Usable::No => Err(Failure::WrongNetwork),
            Usable::CheckFirst => self.check_identity(endpoint, limit).await,
        }
    }

    pub fn url_count(&self) -> u32 {
        u32::try_from(self.endpoints.len()).unwrap_or(u32::MAX)
    }

    pub async fn probe_urls(&self, budget: Duration, recheck: Duration) -> ProbeReport {
        let rounds = self
            .endpoints
            .iter()
            .enumerate()
            .map(|(index, endpoint)| async move {
                // None: the URL serves another network, which the identity check
                // handles; the breaker hears only whether the URL answers.
                // Each call gets the probe's remaining time, so a hung call
                // is recorded as a timeout before the round is dropped.
                let deadline = Instant::now() + budget;
                let left = || Some(deadline.saturating_duration_since(Instant::now()));
                let round = async {
                    if endpoint.identity.due(Instant::now(), recheck) {
                        match self.check_identity(endpoint, left()).await {
                            Ok(()) | Err(Failure::WrongNetwork) => {}
                            // No answer at all: the URL is down, which the breaker
                            // should hear even before the URL's first identity match.
                            Err(_) => return Some(false),
                        }
                    }
                    if endpoint.identity.usable_now() != Usable::Yes {
                        return None;
                    }
                    if Instant::now() >= deadline {
                        return Some(false);
                    }
                    Some(
                        self.post(endpoint, "getLatestLedger", json!({}), left(), |result| {
                            ledger_number(&result["sequence"]).ok()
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
                    self.pool.record_probe(index, "getLatestLedger", ok);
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
    /// (A contract failing in a simulation is a well-formed result: it comes
    /// back in the result's `error` field.)
    async fn call<T>(
        &self,
        method: &'static str,
        params: Value,
        parse: impl Fn(Value) -> Option<T>,
    ) -> Result<T, StellarError> {
        let parse = &parse;
        self.pool
            .run(method, |index, limit| {
                let endpoint = &self.endpoints[index];
                let params = params.clone();
                async move {
                    let started = Instant::now();
                    self.ensure_identity(endpoint, limit).await?;
                    // An identity check used part of the attempt's time.
                    let limit = limit.map(|l| l.saturating_sub(started.elapsed()));
                    if limit.is_some_and(|l| l < self.pool.min_attempt()) {
                        // No time left for the read itself: no request.
                        return Err(Failure::Timeout { fair: false });
                    }
                    self.post(endpoint, method, params, limit, parse).await
                }
            })
            .await
            .map_err(|stop| match stop {
                Stop::Unavailable => StellarError::Common(CommonError::RpcUnavailable),
                Stop::Refused(_) => StellarError::rpc_validation_failed(),
            })
    }

    pub async fn latest_ledger(&self) -> Result<u32, StellarError> {
        self.call("getLatestLedger", json!({}), |result| {
            ledger_number(&result["sequence"]).ok()
        })
        .await
    }

    pub async fn ledger_entries(&self, keys: &[LedgerKey]) -> Result<LedgerEntries, StellarError> {
        if keys.is_empty() || keys.len() > MAX_KEYS_PER_CALL {
            return Err(StellarError::invalid_input(
                "ledger entry batch size out of range",
            ));
        }
        let mut seen = std::collections::HashSet::with_capacity(keys.len());
        let encoded: Vec<String> = keys
            .iter()
            .map(ledger::to_base64)
            .filter(|key| seen.insert(key.clone()))
            .collect();
        let requested = &seen;
        self.call("getLedgerEntries", json!({"keys": encoded}), |result| {
            parse_entries(&result, requested)
        })
        .await
    }

    pub async fn simulate_view(
        &self,
        contract: &ContractAddress,
        function: &str,
        args: Vec<ScVal>,
    ) -> Result<Simulation, StellarError> {
        let envelope = view_envelope(contract, function, args)?;
        self.call(
            "simulateTransaction",
            json!({"transaction": envelope}),
            |result| parse_simulation(&result),
        )
        .await
    }
}

/// None (a malformed answer) for a key not requested or returned twice.
fn parse_entries(
    result: &Value,
    requested: &std::collections::HashSet<String>,
) -> Option<LedgerEntries> {
    let latest_ledger = ledger_number(&result["latestLedger"]).ok()?;
    let mut entries = HashMap::new();
    if let Some(items) = result.get("entries").filter(|v| !v.is_null()) {
        for item in items.as_array()? {
            let key = item["key"].as_str()?;
            if !requested.contains(key) {
                return None;
            }
            let data = item["xdr"]
                .as_str()
                .and_then(decode_canonical_base64)
                .and_then(|bytes| decode_xdr::<LedgerEntryData>(&bytes).ok())?;
            if entries.insert(key.to_owned(), data).is_some() {
                return None;
            }
        }
    }
    Some(LedgerEntries {
        latest_ledger,
        entries,
    })
}

fn parse_simulation(result: &Value) -> Option<Simulation> {
    let latest_ledger = ledger_number(&result["latestLedger"]).ok()?;
    if let Some(error) = result.get("error").and_then(Value::as_str) {
        return Some(Simulation::Failed {
            error: error.to_owned(),
            latest_ledger,
        });
    }
    let value = result["results"][0]["xdr"]
        .as_str()
        .and_then(decode_canonical_base64)
        .and_then(|bytes| decode_xdr::<ScVal>(&bytes).ok())?;
    Some(Simulation::Returned {
        value,
        latest_ledger,
    })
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

fn ledger_number(value: &Value) -> Result<u32, StellarError> {
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(StellarError::rpc_validation_failed)
}

fn view_envelope(
    contract: &ContractAddress,
    function: &str,
    args: Vec<ScVal>,
) -> Result<String, StellarError> {
    let function_name = ScSymbol(
        function
            .try_into()
            .map_err(|_| StellarError::invalid_input("view function name too long"))?,
    );
    let args: VecM<ScVal> = args
        .try_into()
        .map_err(|_| StellarError::invalid_input("too many view arguments"))?;
    let operation = Operation {
        source_account: None,
        body: OperationBody::InvokeHostFunction(InvokeHostFunctionOp {
            host_function: HostFunction::InvokeContract(InvokeContractArgs {
                contract_address: contract.to_sc_address(),
                function_name,
                args,
            }),
            auth: VecM::default(),
        }),
    };
    let envelope = TransactionEnvelope::Tx(TransactionV1Envelope {
        tx: Transaction {
            source_account: MuxedAccount::Ed25519(Uint256([0; 32])),
            fee: 100,
            seq_num: SequenceNumber(0),
            cond: Preconditions::None,
            memo: Memo::None,
            operations: vec![operation].try_into().expect("one operation fits"),
            ext: TransactionExt::V0,
        },
        signatures: VecM::default(),
    });
    Ok(encode_base64(
        &envelope
            .to_xdr(Limits::none())
            .expect("view envelopes always encode"),
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use stellar_xdr::{
        ContractCodeEntry, ContractCodeEntryExt, Hash, LedgerEntryData, Limits, WriteXdr,
    };

    use super::*;

    fn code_entry() -> String {
        let data = LedgerEntryData::ContractCode(ContractCodeEntry {
            ext: ContractCodeEntryExt::V0,
            hash: Hash([7; 32]),
            code: vec![0u8; 4].try_into().unwrap(),
        });
        encode_base64(&data.to_xdr(Limits::none()).unwrap())
    }

    #[test]
    fn entries_refuse_an_unrequested_or_repeated_key() {
        let key = ledger::to_base64(&ledger::contract_code([7; 32]));
        let requested: HashSet<String> = [key.clone()].into();
        let entry = json!({"key": key, "xdr": code_entry()});
        let once = json!({"latestLedger": 9, "entries": [entry.clone()]});
        assert_eq!(parse_entries(&once, &requested).unwrap().entries.len(), 1);
        let twice = json!({"latestLedger": 9, "entries": [entry.clone(), entry]});
        assert!(parse_entries(&twice, &requested).is_none());
        let other = json!({"latestLedger": 9, "entries": [{"key": "AAAA", "xdr": code_entry()}]});
        assert!(parse_entries(&other, &requested).is_none());
    }
}
