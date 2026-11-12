use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use coordinator_evm::rpc::EvmRpc;
use coordinator_network_api::ProbeReport;
use coordinator_network_api::secret::CredentialUrl;
use serde_json::{Value, json};

const CHAIN_ID: u64 = 31337;
const SERVE: u8 = 0;
const WRONG: u8 = 1;
const DOWN: u8 = 2;
const HANG: u8 = 3;
const REDIRECT: u8 = 4;
const OVERSIZED: u8 = 5;

#[derive(Default)]
struct Stub {
    mode: AtomicU8,
    identity_calls: AtomicU32,
    reads: AtomicU32,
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
    let result = match body["method"].as_str() {
        Some("eth_chainId") => {
            stub.identity_calls.fetch_add(1, Ordering::SeqCst);
            json!(if mode == WRONG { "0x1" } else { "0x7a69" })
        }
        _ => {
            stub.reads.fetch_add(1, Ordering::SeqCst);
            json!("0x2a")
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
    EvmRpc::new(
        CHAIN_ID,
        urls.iter()
            .map(|u| CredentialUrl::new((*u).to_owned()))
            .collect(),
        Duration::from_secs(2),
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
