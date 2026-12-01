use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use coordinator_network_api::secret::CredentialUrl;
use coordinator_network_api::{ProbeReport, WireError};
use coordinator_stellar::ids::ContractAddress;
use coordinator_stellar::ledger;
use coordinator_stellar::rpc::{RpcConfig, SorobanRpc};
use serde_json::{Value, json};

const PASSPHRASE: &str = "Test Stub Network";
const SERVE: u8 = 0;
const WRONG: u8 = 1;
const DOWN: u8 = 2;
const HANG: u8 = 3;
const REDIRECT: u8 = 4;
const OVERSIZED: u8 = 5;
/// getLatestLedger returns a sequence that is not a number.
const GARBAGE: u8 = 6;
/// Only getLedgerEntries answers are over the size limit.
const OVERSIZED_ENTRIES: u8 = 7;
/// getNetwork answers without a passphrase.
const NO_PASSPHRASE: u8 = 8;

#[derive(Default)]
struct Stub {
    mode: AtomicU8,
    identity_calls: AtomicU32,
    reads: AtomicU32,
    /// Reads still to refuse with 503 before serving.
    fail_reads: AtomicU32,
    redirect_to: std::sync::Mutex<String>,
    batch_sizes: std::sync::Mutex<Vec<usize>>,
}

async fn handle(State(stub): State<Arc<Stub>>, Json(body): Json<Value>) -> Response {
    let mode = stub.mode.load(Ordering::SeqCst);
    if mode == HANG {
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    if mode == DOWN {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if mode == REDIRECT {
        let target = stub.redirect_to.lock().unwrap().clone();
        return (
            StatusCode::TEMPORARY_REDIRECT,
            [(axum::http::header::LOCATION, target)],
        )
            .into_response();
    }
    let result = match body["method"].as_str() {
        Some("getNetwork") => {
            stub.identity_calls.fetch_add(1, Ordering::SeqCst);
            match mode {
                WRONG => json!({"passphrase": "Another Network"}),
                NO_PASSPHRASE => json!({}),
                _ => json!({"passphrase": PASSPHRASE}),
            }
        }
        Some("getLedgerEntries") => {
            let keys = body["params"]["keys"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let distinct: std::collections::BTreeSet<_> =
                keys.iter().filter_map(Value::as_str).collect();
            if distinct.len() != keys.len() {
                return Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32603, "message": "could not query captive core"}}))
                    .into_response();
            }
            stub.batch_sizes.lock().unwrap().push(keys.len());
            json!({"latestLedger": 42, "entries": []})
        }
        _ => {
            stub.reads.fetch_add(1, Ordering::SeqCst);
            if stub
                .fail_reads
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if mode == GARBAGE {
                json!({"sequence": "forty-two"})
            } else {
                json!({"sequence": 42})
            }
        }
    };
    let entries = body["method"].as_str() == Some("getLedgerEntries");
    let padding = if mode == OVERSIZED || (mode == OVERSIZED_ENTRIES && entries) {
        "a".repeat(coordinator_stellar::rpc::MAX_RESPONSE_BYTES)
    } else {
        String::new()
    };
    Json(json!({"jsonrpc": "2.0", "id": 1, "result": result, "padding": padding})).into_response()
}

async fn stub() -> (Arc<Stub>, String) {
    let stub = Arc::new(Stub::default());
    let app = axum::Router::new()
        .route("/", post(handle))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (stub, url)
}

fn rpc(urls: &[&str]) -> SorobanRpc {
    SorobanRpc::new(RpcConfig {
        network: "stub".into(),
        passphrase: PASSPHRASE.into(),
        urls: urls
            .iter()
            .map(|u| CredentialUrl::new((*u).to_owned()))
            .collect(),
        timeout: Duration::from_secs(2),
    })
    .unwrap()
}

const BUDGET: Duration = Duration::from_millis(500);
const ALWAYS: Duration = Duration::ZERO;
const HOUR: Duration = Duration::from_secs(3600);

#[tokio::test]
async fn a_url_serving_another_network_is_never_read_and_recovers_after_a_recheck() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    first.mode.store(WRONG, Ordering::SeqCst);
    let rpc = rpc(&[&first_url, &second_url]);

    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    assert_eq!(
        rpc.probe_urls(BUDGET, HOUR).await,
        ProbeReport {
            usable: 1,
            total: 2
        }
    );
    assert_eq!(first.reads.load(Ordering::SeqCst), 0);
    assert!(second.reads.load(Ordering::SeqCst) >= 2);

    first.mode.store(SERVE, Ordering::SeqCst);
    assert_eq!(
        rpc.probe_urls(BUDGET, HOUR).await.usable,
        1,
        "no recheck before it is due"
    );
    assert_eq!(
        rpc.probe_urls(BUDGET, ALWAYS).await,
        ProbeReport {
            usable: 2,
            total: 2
        }
    );
    let before = second.reads.load(Ordering::SeqCst);
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    assert_eq!(
        second.reads.load(Ordering::SeqCst),
        before,
        "the recovered first URL serves again"
    );
}

#[tokio::test]
async fn a_url_that_starts_serving_another_network_is_dropped_at_the_next_recheck() {
    let (first, first_url) = stub().await;
    let (_second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    first.mode.store(WRONG, Ordering::SeqCst);
    assert_eq!(
        rpc.probe_urls(BUDGET, ALWAYS).await,
        ProbeReport {
            usable: 1,
            total: 2
        }
    );
    let reads = first.reads.load(Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    }
    assert_eq!(first.reads.load(Ordering::SeqCst), reads);
}

#[tokio::test]
async fn an_identity_answer_without_a_passphrase_is_retried_not_quarantined() {
    let (only, only_url) = stub().await;
    only.mode.store(NO_PASSPHRASE, Ordering::SeqCst);
    let rpc = rpc(&[&only_url]);
    assert!(rpc.latest_ledger().await.is_err());
    only.mode.store(SERVE, Ordering::SeqCst);
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
}

#[tokio::test]
async fn a_failed_identity_check_is_retried_on_the_next_request() {
    let (first, first_url) = stub().await;
    let (_second, second_url) = stub().await;
    first.mode.store(DOWN, Ordering::SeqCst);
    let rpc = rpc(&[&first_url, &second_url]);
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    first.mode.store(SERVE, Ordering::SeqCst);
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    assert_eq!(first.identity_calls.load(Ordering::SeqCst), 1);
    assert_eq!(first.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn one_hung_url_leaves_the_network_degraded_not_unavailable() {
    let (first, first_url) = stub().await;
    let (_second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    rpc.probe_urls(BUDGET, ALWAYS).await;
    first.mode.store(HANG, Ordering::SeqCst);
    let started = std::time::Instant::now();
    assert_eq!(
        rpc.probe_urls(BUDGET, HOUR).await,
        ProbeReport {
            usable: 1,
            total: 2
        }
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn a_batch_that_repeats_a_key_asks_for_each_key_once() {
    let (stub, url) = stub().await;
    let rpc = rpc(&[&url]);
    let account = ContractAddress([7; 32]).to_sc_address();
    let first = ledger::entry_nonce(account.clone(), 1);
    let second = ledger::entry_nonce(account, 2);
    let entries = rpc
        .ledger_entries(&[first.clone(), second.clone(), first.clone()])
        .await
        .unwrap();
    assert_eq!(entries.latest_ledger, 42);
    assert!(entries.get(&first).is_none());
    assert!(entries.get(&second).is_none());
    assert_eq!(*stub.batch_sizes.lock().unwrap(), vec![2]);
}

#[derive(Clone, Default)]
struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn logs_never_name_an_rpc_url() {
    static CAPTURED: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
    let captured = CAPTURED
        .get_or_init(|| {
            let captured = Captured::default();
            let writer = captured.clone();
            tracing_subscriber::fmt()
                .with_env_filter(tracing_subscriber::EnvFilter::new(
                    "coordinator_stellar=trace,coordinator_network_api=trace",
                ))
                .with_writer(move || writer.clone())
                .init();
            captured
        })
        .clone();
    let (first, first_url) = stub().await;
    let (_second, second_url) = stub().await;
    first.mode.store(WRONG, Ordering::SeqCst);
    let marked = format!("{first_url}?secret-marker-token");
    let unreachable = "http://secret-marker-host.invalid/rpc";
    let rpc = rpc(&[&marked, unreachable, &second_url]);
    let _ = rpc.latest_ledger().await;
    let _ = rpc.probe_urls(BUDGET, ALWAYS).await;
    first.mode.store(SERVE, Ordering::SeqCst);
    let _ = rpc.probe_urls(BUDGET, ALWAYS).await;
    let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("another"), "the mismatch was logged: {text}");
    assert!(
        !text.contains("secret-marker"),
        "a log line names an RPC URL: {text}"
    );
    assert!(
        !text.contains(&second_url),
        "a log line names an RPC URL: {text}"
    );
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    *first.redirect_to.lock().unwrap() = second_url;
    first.mode.store(REDIRECT, Ordering::SeqCst);
    let rpc = rpc(&[&first_url]);
    assert!(rpc.latest_ledger().await.is_err());
    assert_eq!(second.identity_calls.load(Ordering::SeqCst), 0);
    assert_eq!(second.reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_response_over_the_size_limit_is_refused_and_the_next_url_serves() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    first.mode.store(OVERSIZED, Ordering::SeqCst);
    let rpc = rpc(&[&first_url, &second_url]);
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    assert_eq!(first.reads.load(Ordering::SeqCst), 0);
    assert_eq!(second.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_oversized_ledger_entry_answer_never_demotes_the_url() {
    // Entries can be as large as a caller's contract makes them, so an
    // oversized answer must not count against the URL: URL 1 stays first
    // and URL 2 serves.
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    first.mode.store(OVERSIZED_ENTRIES, Ordering::SeqCst);
    let rpc = rpc(&[&first_url, &second_url]);
    let key = ledger::contract_code([1; 32]);
    for _ in 0..4 {
        rpc.ledger_entries(std::slice::from_ref(&key))
            .await
            .unwrap();
    }
    assert_eq!(
        first.batch_sizes.lock().unwrap().len(),
        4,
        "URL 1 is still asked first after four oversized answers"
    );
    assert_eq!(
        second.batch_sizes.lock().unwrap().len(),
        4,
        "URL 2 served each read"
    );
}

#[tokio::test]
async fn a_malformed_result_moves_to_the_next_url_and_counts() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    first.mode.store(GARBAGE, Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    }
    let before = first.reads.load(Ordering::SeqCst);
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    assert_eq!(
        first.reads.load(Ordering::SeqCst),
        before,
        "URL 1 is tried last after three malformed results"
    );
    assert_eq!(second.reads.load(Ordering::SeqCst), 4);
}

// The endpoint pool through SorobanRpc::call.

#[tokio::test]
async fn a_single_url_is_retried_once_after_a_503() {
    let (only, only_url) = stub().await;
    let rpc = rpc(&[&only_url]);
    only.fail_reads.store(1, Ordering::SeqCst);
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    only.fail_reads.store(2, Ordering::SeqCst);
    assert!(rpc.latest_ledger().await.is_err(), "one retry, not two");
}

#[tokio::test]
async fn a_request_keeps_to_the_url_that_answered_it() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    rpc.latest_ledger().await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    coordinator_network_api::pool::within_request(deadline, async {
        first.fail_reads.store(1, Ordering::SeqCst);
        rpc.latest_ledger().await.unwrap();
        assert_eq!(second.reads.load(Ordering::SeqCst), 1);
        rpc.latest_ledger().await.unwrap();
        assert_eq!(second.reads.load(Ordering::SeqCst), 2, "stays on URL 2");
    })
    .await;
    let first_reads = first.reads.load(Ordering::SeqCst);
    rpc.latest_ledger().await.unwrap();
    assert_eq!(
        first.reads.load(Ordering::SeqCst),
        first_reads + 1,
        "a new request starts at URL 1"
    );
}

#[tokio::test]
async fn reads_stop_at_the_request_deadline() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    rpc.latest_ledger().await.unwrap();
    first.mode.store(HANG, Ordering::SeqCst);
    let started = std::time::Instant::now();
    let deadline = started + Duration::from_millis(400);
    let result = coordinator_network_api::pool::within_request(deadline, rpc.latest_ledger()).await;
    assert_eq!(
        result.unwrap_err().code(),
        "rpc_unavailable",
        "the hung URL used the request's whole time"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(second.reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_hung_url_is_tried_last_once_its_breaker_opens() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = SorobanRpc::new(RpcConfig {
        network: "stub".into(),
        passphrase: PASSPHRASE.into(),
        urls: vec![
            CredentialUrl::new(first_url.clone()),
            CredentialUrl::new(second_url.clone()),
        ],
        timeout: Duration::from_millis(300),
    })
    .unwrap();
    rpc.latest_ledger().await.unwrap();
    first.mode.store(HANG, Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    }
    let hung_reads = first.reads.load(Ordering::SeqCst);
    let started = std::time::Instant::now();
    assert_eq!(rpc.latest_ledger().await.unwrap(), 42);
    assert!(started.elapsed() < Duration::from_millis(250));
    assert_eq!(first.reads.load(Ordering::SeqCst), hung_reads);
    assert!(second.reads.load(Ordering::SeqCst) >= 4);
}
