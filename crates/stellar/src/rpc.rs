use std::collections::HashMap;
use std::time::Duration;

use coordinator_network_api::CommonError;
use coordinator_network_api::secret::CredentialUrl;
use serde_json::{Value, json};
use stellar_xdr::{
    HostFunction, InvokeContractArgs, InvokeHostFunctionOp, LedgerEntryData, LedgerKey, Limits,
    Memo, MuxedAccount, Operation, OperationBody, Preconditions, ScSymbol, ScVal, SequenceNumber,
    Transaction, TransactionEnvelope, TransactionExt, TransactionV1Envelope, Uint256, VecM,
    WriteXdr,
};
use tokio::sync::Mutex;

use crate::encoding::{decode_canonical_base64, decode_xdr, encode_base64};
use crate::error::StellarError;
use crate::ids::ContractAddress;
use crate::ledger;

pub const MAX_KEYS_PER_CALL: usize = 200;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct RpcConfig {
    pub network: String,
    pub passphrase: String,
    pub urls: Vec<CredentialUrl>,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Identity {
    Unchecked,
    Matches,
    Mismatch,
}

#[derive(Debug)]
struct Endpoint {
    url: CredentialUrl,
    identity: Mutex<Identity>,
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
                    identity: Mutex::new(Identity::Unchecked),
                })
                .collect(),
            client,
        })
    }

    async fn post(
        &self,
        endpoint: &Endpoint,
        method: &str,
        params: Value,
    ) -> Result<Value, Failed> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let response = self
            .client
            .post(endpoint.url.expose_secret())
            .json(&body)
            .send()
            .await
            .map_err(|_| Failed)?;
        let status = response.status();
        if status.as_u16() == 429 || status.is_server_error() {
            return Err(Failed);
        }
        let mut payload: Value = response.json().await.map_err(|_| Failed)?;
        if payload.get("error").is_some() {
            return Err(Failed);
        }
        payload.get_mut("result").map(Value::take).ok_or(Failed)
    }

    async fn ensure_identity(&self, endpoint: &Endpoint) -> Result<(), Failed> {
        let mut identity = endpoint.identity.lock().await;
        match *identity {
            Identity::Matches => return Ok(()),
            Identity::Mismatch => return Err(Failed),
            Identity::Unchecked => {}
        }
        let result = self.post(endpoint, "getNetwork", json!({})).await?;
        if result["passphrase"]
            .as_str()
            .is_some_and(|served| passphrase_matches(&self.passphrase, served))
        {
            *identity = Identity::Matches;
            Ok(())
        } else {
            tracing::error!(network = %self.network, "RPC endpoint serves another network passphrase");
            *identity = Identity::Mismatch;
            Err(Failed)
        }
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, StellarError> {
        for endpoint in &self.endpoints {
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
        let encoded: Vec<String> = keys.iter().map(ledger::to_base64).collect();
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
