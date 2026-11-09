use coordinator_stellar::delegated::DelegatedEntry;
use coordinator_stellar::encoding::{decode_canonical_base64, decode_xdr, encode_base64};
use coordinator_stellar::ids::{ContractAddress, network_id};
use coordinator_stellar::ledger;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use stellar_xdr::{
    AccountId, DecoratedSignature, Hash, HashIdPreimage,
    HashIdPreimageSorobanAuthorizationWithAddress, HostFunction, Int128Parts, InvokeContractArgs,
    InvokeHostFunctionOp, InvokeHostFunctionResult, LedgerEntryData, Limits, Memo, MuxedAccount,
    Operation, OperationBody, OperationResult, OperationResultTr, Preconditions, PublicKey,
    ScAddress, ScBytes, ScMap, ScMapEntry, ScSymbol, ScVal, ScVec, SequenceNumber, Signature,
    SignatureHint, SorobanAddressCredentials, SorobanAuthorizationEntry, SorobanAuthorizedFunction,
    SorobanAuthorizedInvocation, SorobanCredentials, SorobanTransactionData, Transaction,
    TransactionEnvelope, TransactionExt, TransactionResult, TransactionResultResult,
    TransactionSignaturePayload, TransactionSignaturePayloadTaggedTransaction,
    TransactionV1Envelope, Uint256, VecM, WriteXdr,
};

use super::env;

const INCLUSION_FEE: u32 = 100;
const LIFETIME_LEDGERS: u32 = 1_000;

pub fn signature_payload(network: [u8; 32], entry: &SorobanAuthorizationEntry) -> [u8; 32] {
    let SorobanCredentials::AddressV2(credentials) = &entry.credentials else {
        panic!("the harness builds V2 entries only");
    };
    let preimage = HashIdPreimage::SorobanAuthorizationWithAddress(
        HashIdPreimageSorobanAuthorizationWithAddress {
            network_id: Hash(network),
            nonce: credentials.nonce,
            signature_expiration_ledger: credentials.signature_expiration_ledger,
            address: credentials.address.clone(),
            invocation: entry.root_invocation.clone(),
        },
    );
    Sha256::digest(preimage.to_xdr(Limits::none()).unwrap()).into()
}

fn rule_ids(ids: &[u32]) -> ScVal {
    ScVal::Vec(Some(ScVec(
        ids.iter()
            .map(|id| ScVal::U32(*id))
            .collect::<Vec<_>>()
            .try_into()
            .unwrap(),
    )))
}

pub fn auth_digest(payload: &[u8; 32], ids: &[u32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    hasher.update(rule_ids(ids).to_xdr(Limits::none()).unwrap());
    hasher.finalize().into()
}

fn symbol(name: &str) -> ScVal {
    ScVal::Symbol(ScSymbol(name.try_into().unwrap()))
}

pub fn auth_payload(ids: &[u32], mut signers: Vec<(ScVal, Vec<u8>)>) -> ScVal {
    signers.sort_by(|a, b| a.0.cmp(&b.0));
    let signers: Vec<ScMapEntry> = signers
        .into_iter()
        .map(|(key, value)| ScMapEntry {
            key,
            val: ScVal::Bytes(ScBytes(value.try_into().unwrap())),
        })
        .collect();
    ScVal::Map(Some(ScMap(
        vec![
            ScMapEntry {
                key: symbol("context_rule_ids"),
                val: rule_ids(ids),
            },
            ScMapEntry {
                key: symbol("signers"),
                val: ScVal::Map(Some(ScMap(signers.try_into().unwrap()))),
            },
        ]
        .try_into()
        .unwrap(),
    )))
}

pub fn in_host_order(map: &ScMap) -> bool {
    map.0.windows(2).all(|pair| pair[0].key < pair[1].key)
}

async fn rpc(method: &str, params: Value) -> Value {
    let reply: Value = reqwest::Client::new()
        .post(env("STELLAR_LOCAL_RPC_URL"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(reply.get("error").is_none(), "{method}: {reply}");
    reply["result"].clone()
}

fn b64_xdr<T: stellar_xdr::ReadXdr>(value: &Value) -> T {
    decode_xdr(&decode_canonical_base64(value.as_str().unwrap()).unwrap()).unwrap()
}

pub struct SourceAccount {
    signing: SigningKey,
}

impl SourceAccount {
    pub fn from_env() -> Self {
        Self::from_secret_env("STELLAR_LOCAL_SOURCE_SECRET")
    }

    pub fn from_secret_env(name: &str) -> Self {
        let secret = stellar_strkey::ed25519::PrivateKey::from_string(&env(name)).unwrap();
        Self {
            signing: SigningKey::from_bytes(&secret.0),
        }
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.public()
    }

    fn public(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    pub fn address(&self) -> ScAddress {
        ScAddress::Account(AccountId(PublicKey::PublicKeyTypeEd25519(Uint256(
            self.public(),
        ))))
    }

    async fn sequence(&self) -> i64 {
        let key = ledger::to_base64(&ledger::classic_account(self.public()));
        let result = rpc("getLedgerEntries", json!({"keys": [key]})).await;
        let LedgerEntryData::Account(account) = b64_xdr(&result["entries"][0]["xdr"]) else {
            panic!("the source account entry is not an account");
        };
        account.seq_num.0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    Success,
    Failed(Option<InvokeHostFunctionResult>),
    Rejected(String),
}

fn host_function_result(result: &TransactionResult) -> Option<InvokeHostFunctionResult> {
    let TransactionResultResult::TxFailed(operations) = &result.result else {
        return None;
    };
    match operations.first()? {
        OperationResult::OpInner(OperationResultTr::InvokeHostFunction(result)) => {
            Some(result.clone())
        }
        _ => None,
    }
}

pub struct Prepared {
    pub entry: SorobanAuthorizationEntry,
    pub digest: [u8; 32],
    pub latest_ledger: u32,
    function: InvokeContractArgs,
}

fn transfer(from: &ContractAddress, to: ScAddress, amount: i64) -> InvokeContractArgs {
    InvokeContractArgs {
        contract_address: ContractAddress::parse(&env("STELLAR_LOCAL_NATIVE_ASSET"))
            .unwrap()
            .to_sc_address(),
        function_name: ScSymbol("transfer".try_into().unwrap()),
        args: vec![
            ScVal::Address(from.to_sc_address()),
            ScVal::Address(to),
            ScVal::I128(Int128Parts {
                hi: 0,
                lo: amount as u64,
            }),
        ]
        .try_into()
        .unwrap(),
    }
}

fn transaction(
    source: &SourceAccount,
    sequence: i64,
    function: &InvokeContractArgs,
    auth: Vec<SorobanAuthorizationEntry>,
    fee: u32,
    data: Option<SorobanTransactionData>,
) -> Transaction {
    Transaction {
        source_account: MuxedAccount::Ed25519(Uint256(source.public())),
        fee,
        seq_num: SequenceNumber(sequence),
        cond: Preconditions::None,
        memo: Memo::None,
        operations: vec![Operation {
            source_account: None,
            body: OperationBody::InvokeHostFunction(InvokeHostFunctionOp {
                host_function: HostFunction::InvokeContract(function.clone()),
                auth: auth.try_into().unwrap(),
            }),
        }]
        .try_into()
        .unwrap(),
        ext: data.map_or(TransactionExt::V0, TransactionExt::V1),
    }
}

fn unsigned(tx: Transaction) -> String {
    encode_base64(
        &TransactionEnvelope::Tx(TransactionV1Envelope {
            tx,
            signatures: VecM::default(),
        })
        .to_xdr(Limits::none())
        .unwrap(),
    )
}

pub async fn prepare_transfer(account: &ContractAddress, amount: i64) -> Prepared {
    let source = SourceAccount::from_env();
    let function = transfer(account, source.address(), amount);
    let sequence = source.sequence().await + 1;
    let tx = transaction(
        &source,
        sequence,
        &function,
        Vec::new(),
        INCLUSION_FEE,
        None,
    );
    let result = rpc("simulateTransaction", json!({"transaction": unsigned(tx)})).await;
    assert!(
        result.get("error").is_none(),
        "recording simulation: {result}"
    );
    let latest_ledger = result["latestLedger"].as_u64().unwrap() as u32;
    let mut entry: SorobanAuthorizationEntry = b64_xdr(&result["results"][0]["auth"][0]);
    let mut credentials = match entry.credentials {
        SorobanCredentials::Address(credentials) | SorobanCredentials::AddressV2(credentials) => {
            credentials
        }
        other => panic!("the transfer needs address credentials, got {other:?}"),
    };
    credentials.signature_expiration_ledger = latest_ledger + LIFETIME_LEDGERS;
    entry.credentials = SorobanCredentials::AddressV2(credentials);
    let network = network_id(&env("STELLAR_LOCAL_PASSPHRASE"));
    let digest = auth_digest(&signature_payload(network, &entry), &[0]);
    Prepared {
        entry,
        digest,
        latest_ledger,
        function,
    }
}

impl Prepared {
    pub fn auth_entry_xdr(&self) -> String {
        encode_base64(&self.entry.to_xdr(Limits::none()).unwrap())
    }

    pub fn nonce(&self) -> i64 {
        match &self.entry.credentials {
            SorobanCredentials::AddressV2(credentials) => credentials.nonce,
            _ => unreachable!("prepare_transfer builds V2 credentials"),
        }
    }

    pub fn expiration(&self) -> u32 {
        match &self.entry.credentials {
            SorobanCredentials::AddressV2(credentials) => credentials.signature_expiration_ledger,
            _ => unreachable!("prepare_transfer builds V2 credentials"),
        }
    }

    pub fn signed(&self, bundle: &Value) -> SorobanAuthorizationEntry {
        let signers = bundle["signatures"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    b64_xdr::<ScVal>(&s["signer_xdr"]),
                    decode_canonical_base64(s["auth_payload_value"].as_str().unwrap()).unwrap(),
                )
            })
            .collect();
        let mut entry = self.entry.clone();
        if let SorobanCredentials::AddressV2(credentials) = &mut entry.credentials {
            credentials.signature = auth_payload(&[0], signers);
        }
        entry
    }

    pub async fn resources(
        &self,
        entries: &[SorobanAuthorizationEntry],
    ) -> (SorobanTransactionData, u32) {
        let source = SourceAccount::from_env();
        let sequence = source.sequence().await + 1;
        let tx = transaction(
            &source,
            sequence,
            &self.function,
            entries.to_vec(),
            INCLUSION_FEE,
            None,
        );
        let result = rpc("simulateTransaction", json!({"transaction": unsigned(tx)})).await;
        assert!(
            result.get("error").is_none(),
            "enforcing simulation: {result}"
        );
        let fee: u32 = result["minResourceFee"].as_str().unwrap().parse().unwrap();
        (b64_xdr(&result["transactionData"]), fee)
    }

    pub async fn submit(
        &self,
        entries: Vec<SorobanAuthorizationEntry>,
        resources: &(SorobanTransactionData, u32),
    ) -> Applied {
        let source = SourceAccount::from_env();
        let sequence = source.sequence().await + 1;
        let tx = transaction(
            &source,
            sequence,
            &self.function,
            entries,
            INCLUSION_FEE + resources.1 * 2,
            Some(resources.0.clone()),
        );
        send(&source, tx).await
    }
}

async fn send(source: &SourceAccount, tx: Transaction) -> Applied {
    let network = network_id(&env("STELLAR_LOCAL_PASSPHRASE"));
    let hash: [u8; 32] = Sha256::digest(
        TransactionSignaturePayload {
            network_id: Hash(network),
            tagged_transaction: TransactionSignaturePayloadTaggedTransaction::Tx(tx.clone()),
        }
        .to_xdr(Limits::none())
        .unwrap(),
    )
    .into();
    let public = source.public();
    let envelope = TransactionEnvelope::Tx(TransactionV1Envelope {
        tx,
        signatures: vec![DecoratedSignature {
            hint: SignatureHint(public[28..].try_into().unwrap()),
            signature: Signature(
                source
                    .signing
                    .sign(&hash)
                    .to_bytes()
                    .to_vec()
                    .try_into()
                    .unwrap(),
            ),
        }]
        .try_into()
        .unwrap(),
    });
    let sent = rpc(
        "sendTransaction",
        json!({"transaction": encode_base64(&envelope.to_xdr(Limits::none()).unwrap())}),
    )
    .await;
    if sent["status"] == "ERROR" {
        return Applied::Rejected("ERROR".into());
    }
    let hash = sent["hash"].as_str().unwrap().to_owned();
    for _ in 0..60 {
        let status = rpc("getTransaction", json!({"hash": hash})).await;
        match status["status"].as_str().unwrap() {
            "NOT_FOUND" => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
            "SUCCESS" => return Applied::Success,
            "FAILED" => {
                let result: TransactionResult = b64_xdr(&status["resultXdr"]);
                return Applied::Failed(host_function_result(&result));
            }
            other => return Applied::Rejected(other.to_owned()),
        }
    }
    panic!("transaction {hash} not applied within 60 seconds");
}

pub async fn classic_op(secret_env: &str, body: OperationBody) -> Applied {
    let source = SourceAccount::from_secret_env(secret_env);
    let tx = Transaction {
        source_account: MuxedAccount::Ed25519(Uint256(source.public())),
        fee: INCLUSION_FEE,
        seq_num: SequenceNumber(source.sequence().await + 1),
        cond: Preconditions::None,
        memo: Memo::None,
        operations: vec![Operation {
            source_account: None,
            body,
        }]
        .try_into()
        .unwrap(),
        ext: TransactionExt::V0,
    };
    send(&source, tx).await
}

#[derive(Debug, Clone, Copy)]
pub enum Version {
    V1,
    V2,
}

pub fn delegated_entry(
    wallet: &super::wallet::Wallet,
    account: &ContractAddress,
    digest: &[u8; 32],
    nonce: i64,
    expiration: u32,
    version: Version,
    network: [u8; 32],
) -> SorobanAuthorizationEntry {
    let symbol = |name: &str| ScVal::Symbol(ScSymbol(name.try_into().unwrap()));
    let bytes = |value: &[u8]| ScVal::Bytes(ScBytes(value.to_vec().try_into().unwrap()));
    let signature_value = |signature: &[u8]| {
        ScVal::Vec(Some(ScVec(
            vec![ScVal::Map(Some(ScMap(
                vec![
                    ScMapEntry {
                        key: symbol("public_key"),
                        val: bytes(&wallet.public_key()),
                    },
                    ScMapEntry {
                        key: symbol("signature"),
                        val: bytes(signature),
                    },
                ]
                .try_into()
                .unwrap(),
            )))]
            .try_into()
            .unwrap(),
        )))
    };
    let credentials = SorobanAddressCredentials {
        address: ledger::classic_account_address(wallet.public_key()),
        nonce,
        signature_expiration_ledger: expiration,
        signature: signature_value(&[0; 64]),
    };
    let mut entry = SorobanAuthorizationEntry {
        credentials: match version {
            Version::V1 => SorobanCredentials::Address(credentials),
            Version::V2 => SorobanCredentials::AddressV2(credentials),
        },
        root_invocation: SorobanAuthorizedInvocation {
            function: SorobanAuthorizedFunction::ContractFn(InvokeContractArgs {
                contract_address: account.to_sc_address(),
                function_name: ScSymbol("__check_auth".try_into().unwrap()),
                args: vec![bytes(digest)].try_into().unwrap(),
            }),
            sub_invocations: VecM::default(),
        },
    };
    let decoded = DelegatedEntry::decode(
        &entry.to_xdr(Limits::none()).unwrap(),
        coordinator_stellar::delegated::DEFAULT_MAX_ENTRY_BYTES,
    )
    .unwrap();
    let signature = wallet.sign(&decoded.signed_hash(network));
    match &mut entry.credentials {
        SorobanCredentials::Address(credentials) | SorobanCredentials::AddressV2(credentials) => {
            credentials.signature = signature_value(&signature);
        }
        _ => unreachable!("delegated entries use address credentials"),
    }
    entry
}

pub fn entry_base64(entry: &SorobanAuthorizationEntry) -> String {
    encode_base64(&entry.to_xdr(Limits::none()).unwrap())
}
