use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use coordinator_evm::rpc::{BlockTag, EvmRpc};
use coordinator_network_api::ProbeReport;
use coordinator_network_api::WireError;
use coordinator_network_api::secret::CredentialUrl;
use serde_json::{Value, json};

const CHAIN_ID: u64 = 31337;
const SERVE: u8 = 0;
const WRONG: u8 = 1;
const DOWN: u8 = 2;
const HANG: u8 = 3;
const REDIRECT: u8 = 4;
const OVERSIZED: u8 = 5;
/// eth_call reverts (JSON-RPC error code 3); other methods serve.
const REVERT: u8 = 6;
/// eth_call returns more than the response limit; other methods serve.
const HUGE_CALL: u8 = 7;
/// Reads return a result that is not a hex quantity.
const GARBAGE: u8 = 8;
/// Reads answer 200 at once and then never finish the body.
const SLOW_BODY: u8 = 9;
/// eth_call reverts the Nethermind way: -32015, the revert in `data`.
const VM_ERROR: u8 = 10;
/// Reads carry `"error": null` next to the result.
const NULL_ERROR: u8 = 11;
/// eth_call fails out of gas, geth style (-32000, in the message).
const OUT_OF_GAS: u8 = 12;
/// eth_call fails out of gas, Nethermind style (-32015, in `data`).
const NETHERMIND_OUT_OF_GAS: u8 = 13;
/// eth_call answers 503; other methods serve.
const CALL_DOWN: u8 = 14;
/// eth_chainId answers null; other methods serve.
const NO_CHAIN_ID: u8 = 15;

#[derive(Default)]
struct Stub {
    mode: AtomicU8,
    identity_calls: AtomicU32,
    reads: AtomicU32,
    /// Reads still to refuse with 503 before serving.
    fail_reads: AtomicU32,
    redirect_to: std::sync::Mutex<String>,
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
    let is_call = body["method"] == "eth_call";
    if mode == SLOW_BODY && body["method"] != "eth_chainId" {
        stub.reads.fetch_add(1, Ordering::SeqCst);
        let hung = futures_util::stream::once(async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"{}"))
        });
        return (StatusCode::OK, axum::body::Body::from_stream(hung)).into_response();
    }
    if mode == REVERT && is_call {
        return Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": 3, "message": "execution reverted", "data": "0x"}}))
            .into_response();
    }
    if is_call && matches!(mode, OUT_OF_GAS | NETHERMIND_OUT_OF_GAS | CALL_DOWN) {
        stub.reads.fetch_add(1, Ordering::SeqCst);
        return match mode {
            OUT_OF_GAS => Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32000, "message": "out of gas"}}))
                .into_response(),
            NETHERMIND_OUT_OF_GAS => Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32015, "message": "VM execution error.", "data": "OutOfGas"}}))
                .into_response(),
            _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    }
    if mode == VM_ERROR && is_call {
        return Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32015, "message": "VM execution error.", "data": "Reverted 0x"}}))
            .into_response();
    }
    if mode == NULL_ERROR && body["method"] != "eth_chainId" {
        stub.reads.fetch_add(1, Ordering::SeqCst);
        return Json(json!({"jsonrpc": "2.0", "id": 1, "result": "0x2a", "error": null}))
            .into_response();
    }
    if mode == HUGE_CALL && is_call {
        let huge = format!(
            "0x{}",
            "00".repeat(coordinator_evm::rpc::MAX_RESPONSE_BYTES)
        );
        return Json(json!({"jsonrpc": "2.0", "id": 1, "result": huge})).into_response();
    }
    let result = match body["method"].as_str() {
        Some("eth_chainId") => {
            stub.identity_calls.fetch_add(1, Ordering::SeqCst);
            match mode {
                WRONG => json!("0x1"),
                NO_CHAIN_ID => Value::Null,
                _ => json!("0x7a69"),
            }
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
                json!("not a quantity")
            } else {
                json!("0x2a")
            }
        }
    };
    let padding = if mode == OVERSIZED {
        "a".repeat(coordinator_evm::rpc::MAX_RESPONSE_BYTES)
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

fn rpc(urls: &[&str]) -> EvmRpc {
    rpc_with_timeout(urls, Duration::from_secs(2))
}

fn rpc_with_timeout(urls: &[&str], timeout: Duration) -> EvmRpc {
    EvmRpc::new(
        CHAIN_ID,
        urls.iter()
            .map(|u| CredentialUrl::new((*u).to_owned()))
            .collect(),
        timeout,
    )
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

    assert_eq!(rpc.block_number().await.unwrap(), 42);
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
    assert_eq!(rpc.block_number().await.unwrap(), 42);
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
    assert_eq!(rpc.block_number().await.unwrap(), 42);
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
        assert_eq!(rpc.block_number().await.unwrap(), 42);
    }
    assert_eq!(first.reads.load(Ordering::SeqCst), reads);
}

#[tokio::test]
async fn an_identity_answer_without_a_chain_id_is_retried_not_quarantined() {
    // A malformed answer is not another chain: the URL is asked again on
    // the next request instead of waiting out the recheck interval.
    let (only, only_url) = stub().await;
    only.mode.store(NO_CHAIN_ID, Ordering::SeqCst);
    let rpc = rpc(&[&only_url]);
    assert!(rpc.block_number().await.is_err());
    only.mode.store(SERVE, Ordering::SeqCst);
    assert_eq!(rpc.block_number().await.unwrap(), 42);
}

#[tokio::test]
async fn a_failed_identity_check_is_retried_on_the_next_request() {
    let (first, first_url) = stub().await;
    let (_second, second_url) = stub().await;
    first.mode.store(DOWN, Ordering::SeqCst);
    let rpc = rpc(&[&first_url, &second_url]);
    assert_eq!(rpc.block_number().await.unwrap(), 42);
    first.mode.store(SERVE, Ordering::SeqCst);
    assert_eq!(rpc.block_number().await.unwrap(), 42);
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
                    "coordinator_evm=trace,coordinator_network_api=trace",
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
    let _ = rpc.block_number().await;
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
    assert!(rpc.block_number().await.is_err());
    assert_eq!(second.identity_calls.load(Ordering::SeqCst), 0);
    assert_eq!(second.reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_response_over_the_size_limit_is_refused_and_the_next_url_serves() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    first.mode.store(OVERSIZED, Ordering::SeqCst);
    let rpc = rpc(&[&first_url, &second_url]);
    assert_eq!(rpc.block_number().await.unwrap(), 42);
    assert_eq!(first.reads.load(Ordering::SeqCst), 0);
    assert_eq!(second.reads.load(Ordering::SeqCst), 1);
}

// The endpoint pool (coordinator_network_api::pool) through real HTTP.

#[tokio::test]
async fn a_hung_url_costs_a_timeout_only_until_its_breaker_opens() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc_with_timeout(&[&first_url, &second_url], Duration::from_millis(300));
    rpc.block_number().await.unwrap();
    first.mode.store(HANG, Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(rpc.block_number().await.unwrap(), 42);
    }
    let hung_reads = first.reads.load(Ordering::SeqCst);
    let started = std::time::Instant::now();
    assert_eq!(rpc.block_number().await.unwrap(), 42);
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "an open breaker skips the hung URL"
    );
    assert_eq!(first.reads.load(Ordering::SeqCst), hung_reads);

    // A probe that finds it answering again puts it back first in line.
    first.mode.store(SERVE, Ordering::SeqCst);
    rpc.probe_urls(BUDGET, HOUR).await;
    let before = second.reads.load(Ordering::SeqCst);
    rpc.block_number().await.unwrap();
    assert_eq!(second.reads.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn a_single_url_is_retried_once_after_a_503() {
    let (only, only_url) = stub().await;
    let rpc = rpc(&[&only_url]);
    only.fail_reads.store(1, Ordering::SeqCst);
    assert_eq!(rpc.block_number().await.unwrap(), 42);
    only.fail_reads.store(2, Ordering::SeqCst);
    assert!(rpc.block_number().await.is_err(), "one retry, not two");
}

#[tokio::test]
async fn reads_stop_at_the_request_deadline() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    rpc.block_number().await.unwrap();
    first.mode.store(HANG, Ordering::SeqCst);
    let started = std::time::Instant::now();
    let deadline = started + Duration::from_millis(400);
    let result = coordinator_network_api::pool::within_request(deadline, rpc.block_number()).await;
    assert!(
        result.is_err(),
        "the hung URL used the request's whole time"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "not the 2 s timeout"
    );
    assert_eq!(
        second.reads.load(Ordering::SeqCst),
        0,
        "no attempt starts without time for it"
    );
}

#[tokio::test]
async fn a_request_keeps_to_the_url_that_answered_it() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    rpc.block_number().await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    coordinator_network_api::pool::within_request(deadline, async {
        first.fail_reads.store(1, Ordering::SeqCst);
        rpc.block_number().await.unwrap();
        assert_eq!(second.reads.load(Ordering::SeqCst), 1);
        // URL 1 answers again, but this request stays on URL 2.
        rpc.block_number().await.unwrap();
        assert_eq!(second.reads.load(Ordering::SeqCst), 2);
    })
    .await;
    let first_reads = first.reads.load(Ordering::SeqCst);
    rpc.block_number().await.unwrap();
    assert_eq!(
        first.reads.load(Ordering::SeqCst),
        first_reads + 1,
        "a new request starts at URL 1"
    );
}

// What counts against a URL.

const TO: [u8; 20] = [0x11; 20];

#[tokio::test]
async fn a_revert_is_the_contracts_answer_not_a_failing_url() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    first.mode.store(REVERT, Ordering::SeqCst);
    for _ in 0..5 {
        let refused = rpc.call(&TO, &[0x01]).await.unwrap_err();
        assert_eq!(refused.code(), "rpc_validation_failed");
    }
    assert_eq!(
        second.reads.load(Ordering::SeqCst),
        0,
        "every URL would answer the same"
    );
    assert_eq!(
        rpc.call_at_or_revert(&TO, &[0x01], BlockTag::Latest)
            .await
            .unwrap(),
        None
    );
    // Not counted: URL 1 still serves first.
    let before = first.reads.load(Ordering::SeqCst);
    rpc.block_number().await.unwrap();
    assert_eq!(first.reads.load(Ordering::SeqCst), before + 1);
}

#[tokio::test]
async fn an_oversized_response_asks_another_url_without_blaming_this_one() {
    // Over the size limit: the contract's large return or this provider's
    // bloated envelope; which one cannot be told.
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    first.mode.store(HUGE_CALL, Ordering::SeqCst);
    for _ in 0..4 {
        assert_eq!(rpc.call(&TO, &[0x01]).await.unwrap(), vec![0x2a]);
    }
    assert_eq!(second.reads.load(Ordering::SeqCst), 4, "URL 2 answered");
    first.mode.store(SERVE, Ordering::SeqCst);
    let before = first.reads.load(Ordering::SeqCst);
    rpc.call(&TO, &[0x01]).await.unwrap();
    assert_eq!(
        first.reads.load(Ordering::SeqCst),
        before + 1,
        "URL 1 not demoted"
    );
}

#[tokio::test]
async fn out_of_gas_asks_another_url_without_blaming_this_one() {
    // No `gas` is sent, so a provider's own cap can stop the call; another
    // provider may run it.
    for mode in [OUT_OF_GAS, NETHERMIND_OUT_OF_GAS] {
        let (first, first_url) = stub().await;
        let (second, second_url) = stub().await;
        let rpc = rpc(&[&first_url, &second_url]);
        first.mode.store(mode, Ordering::SeqCst);
        for _ in 0..4 {
            assert_eq!(
                rpc.call_at_or_revert(&TO, &[0x01], BlockTag::Latest)
                    .await
                    .unwrap(),
                Some(vec![0x2a]),
                "not a revert: URL 2 runs the call"
            );
        }
        first.mode.store(SERVE, Ordering::SeqCst);
        let before = first.reads.load(Ordering::SeqCst);
        rpc.call(&TO, &[0x01]).await.unwrap();
        assert_eq!(
            first.reads.load(Ordering::SeqCst),
            before + 1,
            "URL 1 not demoted"
        );
        assert_eq!(second.reads.load(Ordering::SeqCst), 4);
    }
}

#[tokio::test]
async fn a_method_that_still_fails_stays_last_when_another_recovers() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    first.mode.store(CALL_DOWN, Ordering::SeqCst);
    for _ in 0..3 {
        rpc.call(&TO, &[0x01]).await.unwrap();
    }
    // URL 1 answers eth_blockNumber, to reads and to the prober...
    rpc.block_number().await.unwrap();
    rpc.probe_urls(BUDGET, HOUR).await;
    // ...but its eth_call breaker stays open: calls go to URL 2 first.
    let before = first.reads.load(Ordering::SeqCst);
    let second_before = second.reads.load(Ordering::SeqCst);
    rpc.call(&TO, &[0x01]).await.unwrap();
    assert_eq!(first.reads.load(Ordering::SeqCst), before);
    assert_eq!(second.reads.load(Ordering::SeqCst), second_before + 1);
}

#[tokio::test]
async fn a_malformed_result_moves_to_the_next_url_and_counts() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    first.mode.store(GARBAGE, Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(rpc.block_number().await.unwrap(), 42);
    }
    let before = first.reads.load(Ordering::SeqCst);
    assert_eq!(rpc.block_number().await.unwrap(), 42);
    assert_eq!(
        first.reads.load(Ordering::SeqCst),
        before,
        "URL 1 is tried last after three malformed results"
    );
    assert_eq!(second.reads.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn a_body_cut_short_by_the_deadline_is_a_timeout_that_does_not_count() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    rpc.block_number().await.unwrap();
    first.mode.store(SLOW_BODY, Ordering::SeqCst);
    // Each request has 400 ms, under half the 2 s RPC timeout: the hung body
    // is a timeout cut short, not a URL failure (as a malformed body would be).
    for _ in 0..4 {
        let deadline = std::time::Instant::now() + Duration::from_millis(400);
        let _ = coordinator_network_api::pool::within_request(deadline, rpc.block_number()).await;
    }
    first.mode.store(SERVE, Ordering::SeqCst);
    let before = second.reads.load(Ordering::SeqCst);
    rpc.block_number().await.unwrap();
    assert_eq!(
        second.reads.load(Ordering::SeqCst),
        before,
        "URL 1 was not demoted"
    );
}

#[tokio::test]
async fn a_nethermind_revert_is_an_answer_too() {
    let (first, first_url) = stub().await;
    let (second, second_url) = stub().await;
    let rpc = rpc(&[&first_url, &second_url]);
    first.mode.store(VM_ERROR, Ordering::SeqCst);
    assert_eq!(
        rpc.call_at_or_revert(&TO, &[0x01], BlockTag::Latest)
            .await
            .unwrap(),
        None
    );
    assert_eq!(second.reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_null_error_next_to_a_result_is_a_result() {
    let (only, only_url) = stub().await;
    let rpc = rpc(&[&only_url]);
    only.mode.store(NULL_ERROR, Ordering::SeqCst);
    assert_eq!(rpc.block_number().await.unwrap(), 42);
}

/// Records `coordinator_rpc_calls_total` outcomes, for one test.
#[derive(Default)]
struct Outcomes(Arc<std::sync::Mutex<Vec<String>>>);

struct OutcomeCounter(Arc<std::sync::Mutex<Vec<String>>>, String);

impl metrics::CounterFn for OutcomeCounter {
    fn increment(&self, _: u64) {
        self.0.lock().unwrap().push(self.1.clone());
    }
    fn absolute(&self, _: u64) {}
}

impl metrics::Recorder for Outcomes {
    fn describe_counter(
        &self,
        _: metrics::KeyName,
        _: Option<metrics::Unit>,
        _: metrics::SharedString,
    ) {
    }
    fn describe_gauge(
        &self,
        _: metrics::KeyName,
        _: Option<metrics::Unit>,
        _: metrics::SharedString,
    ) {
    }
    fn describe_histogram(
        &self,
        _: metrics::KeyName,
        _: Option<metrics::Unit>,
        _: metrics::SharedString,
    ) {
    }
    fn register_counter(&self, key: &metrics::Key, _: &metrics::Metadata<'_>) -> metrics::Counter {
        if key.name() != "coordinator_rpc_calls_total" {
            return metrics::Counter::noop();
        }
        let outcome = key
            .labels()
            .find(|l| l.key() == "outcome")
            .map(|l| l.value().to_owned())
            .unwrap_or_default();
        metrics::Counter::from_arc(Arc::new(OutcomeCounter(self.0.clone(), outcome)))
    }
    fn register_gauge(&self, _: &metrics::Key, _: &metrics::Metadata<'_>) -> metrics::Gauge {
        metrics::Gauge::noop()
    }
    fn register_histogram(
        &self,
        _: &metrics::Key,
        _: &metrics::Metadata<'_>,
    ) -> metrics::Histogram {
        metrics::Histogram::noop()
    }
}

#[test]
fn a_malformed_result_is_recorded_as_invalid_body_not_ok() {
    // The stub runs on its own runtime; the client runs inside the local
    // recorder on a second one.
    let server = tokio::runtime::Runtime::new().unwrap();
    let (stub, url) = server.block_on(stub());
    stub.mode.store(GARBAGE, Ordering::SeqCst);
    let outcomes = Outcomes::default();
    let seen = outcomes.0.clone();
    metrics::with_local_recorder(&outcomes, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let _ = rpc(&[&url]).block_number().await;
            });
    });
    let seen = seen.lock().unwrap().clone();
    assert!(seen.contains(&"invalid_body".to_owned()), "{seen:?}");
    // The identity check answered properly; the read did not.
    assert_eq!(seen.iter().filter(|o| *o == "ok").count(), 1, "{seen:?}");
}
