use std::collections::HashMap;
use std::time::{Duration, Instant};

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
    client: reqwest::Client,
}

#[derive(Debug)]
struct Failed;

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

    async fn post(
        &self,
        endpoint: &Endpoint,
        method: &'static str,
        params: Value,
    ) -> Result<Value, Failed> {
        let started = std::time::Instant::now();
        let result = self.post_raw(endpoint, method, params).await;
        let outcome = match &result {
            Ok(_) => RpcOutcome::Ok,
            Err(outcome) => *outcome,
        };
        telemetry::rpc_call("stellar", &self.network, method, outcome, started.elapsed());
        result.map_err(|_| Failed)
    }

    async fn post_raw(
        &self,
        endpoint: &Endpoint,
        method: &'static str,
        params: Value,
    ) -> Result<Value, RpcOutcome> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let response = self
            .client
            .post(endpoint.url.expose_secret())
            .json(&body)
            .send()
            .await
            .map_err(|_| RpcOutcome::Transport)?;
        let status = response.status();
        // Any non-2xx status is the endpoint's refusal (429, 5xx, but also an
        // expired API key's 401 or 403), not a malformed answer.
        if !status.is_success() {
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

    async fn check_identity(&self, endpoint: &Endpoint) -> Result<(), Failed> {
        let started = Instant::now();
        let result = self.post(endpoint, "getNetwork", json!({})).await?;
        let served = result["passphrase"].as_str();
        let matches = served.is_some_and(|served| passphrase_matches(&self.passphrase, served));
        match endpoint.identity.record(matches, started) {
            Transition::BecameMismatch => {
                telemetry::rpc_identity_mismatch("stellar", &self.network);
                tracing::error!(
                network = %self.network,
                served_passphrase = served.unwrap_or("<none>"),
                "RPC endpoint serves another network passphrase; it is not used until it serves the configured one"
                );
            }
            Transition::Recovered => tracing::info!(
                network = %self.network,
                "RPC endpoint serves the configured network passphrase again"
            ),
            Transition::Unchanged => {}
        }
        if matches { Ok(()) } else { Err(Failed) }
    }

    async fn ensure_identity(&self, endpoint: &Endpoint) -> Result<(), Failed> {
        match endpoint.identity.usable_now() {
            Usable::Yes => Ok(()),
            Usable::No => Err(Failed),
            Usable::CheckFirst => self.check_identity(endpoint).await,
        }
    }

    pub fn url_count(&self) -> u32 {
        u32::try_from(self.endpoints.len()).unwrap_or(u32::MAX)
    }

    pub async fn probe_urls(&self, budget: Duration, recheck: Duration) -> ProbeReport {
        let rounds = self.endpoints.iter().map(|endpoint| async move {
            let round = async {
                if endpoint.identity.due(Instant::now(), recheck) {
                    let _ = self.check_identity(endpoint).await;
                }
                if endpoint.identity.usable_now() != Usable::Yes {
                    return false;
                }
                match self.post(endpoint, "getLatestLedger", json!({})).await {
                    Ok(result) => ledger_number(&result["sequence"]).is_ok(),
                    Err(Failed) => false,
                }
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

    async fn call(&self, method: &'static str, params: Value) -> Result<Value, StellarError> {
        for (index, endpoint) in self.endpoints.iter().enumerate() {
            if index > 0 {
                telemetry::rpc_fallback("stellar", &self.network);
            }
            if self.ensure_identity(endpoint).await.is_err() {
                continue;
            }
            if let Ok(result) = self.post(endpoint, method, params.clone()).await {
                return Ok(result);
            }
        }
        Err(StellarError::Common(CommonError::RpcUnavailable))
    }

    pub async fn latest_ledger(&self) -> Result<u32, StellarError> {
        let result = self.call("getLatestLedger", json!({})).await?;
        ledger_number(&result["sequence"])
    }

    pub async fn ledger_entries(&self, keys: &[LedgerKey]) -> Result<LedgerEntries, StellarError> {
        if keys.is_empty() || keys.len() > MAX_KEYS_PER_CALL {
            return Err(StellarError::invalid_input(
                "ledger entry batch size out of range",
            ));
        }
        let mut encoded: Vec<String> = Vec::with_capacity(keys.len());
        for key in keys.iter().map(ledger::to_base64) {
            if !encoded.contains(&key) {
                encoded.push(key);
            }
        }
        let result = self
            .call("getLedgerEntries", json!({"keys": encoded}))
            .await?;
        let latest_ledger = ledger_number(&result["latestLedger"])?;
        let mut entries = HashMap::new();
        if let Some(items) = result.get("entries").filter(|v| !v.is_null()) {
            let items = items
                .as_array()
                .ok_or_else(StellarError::rpc_validation_failed)?;
            for item in items {
                let key = item["key"]
                    .as_str()
                    .ok_or_else(StellarError::rpc_validation_failed)?;
                if !encoded.iter().any(|k| k == key) {
                    return Err(StellarError::rpc_validation_failed());
                }
                let data = item["xdr"]
                    .as_str()
                    .and_then(decode_canonical_base64)
                    .and_then(|bytes| decode_xdr::<LedgerEntryData>(&bytes).ok())
                    .ok_or_else(StellarError::rpc_validation_failed)?;
                entries.insert(key.to_owned(), data);
            }
        }
        Ok(LedgerEntries {
            latest_ledger,
            entries,
        })
    }

    pub async fn simulate_view(
        &self,
        contract: &ContractAddress,
        function: &str,
        args: Vec<ScVal>,
    ) -> Result<Simulation, StellarError> {
        let envelope = view_envelope(contract, function, args)?;
        let result = self
            .call("simulateTransaction", json!({"transaction": envelope}))
            .await?;
        let latest_ledger = ledger_number(&result["latestLedger"])?;
        if let Some(error) = result.get("error").and_then(Value::as_str) {
            return Ok(Simulation::Failed {
                error: error.to_owned(),
                latest_ledger,
            });
        }
        let value = result["results"][0]["xdr"]
            .as_str()
            .and_then(decode_canonical_base64)
            .and_then(|bytes| decode_xdr::<ScVal>(&bytes).ok())
            .ok_or_else(StellarError::rpc_validation_failed)?;
        Ok(Simulation::Returned {
            value,
            latest_ledger,
        })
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
