use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Forward,
    WrongNetwork,
    Down,
    Held,
    /// Holds `eth_call` only; other reads pass, so a request that pins a
    /// block with `eth_blockNumber` is held at its first call at that block.
    HeldCalls,
}

struct Inner {
    target: String,
    mode: AtomicU8,
    reads: AtomicU32,
    methods: std::sync::Mutex<Vec<String>>,
    client: reqwest::Client,
    held: AtomicU32,
    release: tokio::sync::Semaphore,
}

#[derive(Clone)]
pub struct RpcProxy {
    inner: Arc<Inner>,
    pub url: String,
}

const IDENTITY_METHODS: [&str; 2] = ["getNetwork", "eth_chainId"];

async fn handle(State(inner): State<Arc<Inner>>, Json(body): Json<Value>) -> Response {
    let method = body["method"].as_str().unwrap_or_default().to_owned();
    let identity = IDENTITY_METHODS.contains(&method.as_str());
    if !identity {
        inner.reads.fetch_add(1, Ordering::SeqCst);
        inner.methods.lock().unwrap().push(method.clone());
    }
    match inner.mode.load(Ordering::SeqCst) {
        2 => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        1 if method == "getNetwork" => {
            return Json(json!({"jsonrpc": "2.0", "id": body["id"], "result": {"passphrase": "Another Network ; 2026"}}))
                .into_response();
        }
        1 if method == "eth_chainId" => {
            return Json(json!({"jsonrpc": "2.0", "id": body["id"], "result": "0x1"}))
                .into_response();
        }
        1 => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        3 if !identity => {
            inner.held.fetch_add(1, Ordering::SeqCst);
            let _ = inner.release.acquire().await;
        }
        4 if method == "eth_call" => {
            inner.held.fetch_add(1, Ordering::SeqCst);
            let _ = inner.release.acquire().await;
        }
        _ => {}
    }
    match inner.client.post(&inner.target).json(&body).send().await {
        Ok(response) => {
            let status = StatusCode::from_u16(response.status().as_u16()).unwrap();
            let bytes = response.bytes().await.unwrap_or_default();
            (status, [("content-type", "application/json")], bytes).into_response()
        }
        Err(_) => StatusCode::BAD_GATEWAY.into_response(),
    }
}

impl RpcProxy {
    pub async fn start(target: &str) -> Self {
        let inner = Arc::new(Inner {
            target: target.to_owned(),
            mode: AtomicU8::new(0),
            reads: AtomicU32::new(0),
            methods: std::sync::Mutex::new(Vec::new()),
            client: reqwest::Client::new(),
            held: AtomicU32::new(0),
            release: tokio::sync::Semaphore::new(0),
        });
        let app = axum::Router::new()
            .route("/", post(handle))
            .with_state(inner.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { inner, url }
    }

    pub fn set(&self, mode: Mode) {
        let value = match mode {
            Mode::Forward => 0,
            Mode::WrongNetwork => 1,
            Mode::Down => 2,
            Mode::Held => 3,
            Mode::HeldCalls => 4,
        };
        self.inner.mode.store(value, Ordering::SeqCst);
    }

    pub fn held(&self) -> u32 {
        self.inner.held.load(Ordering::SeqCst)
    }

    pub fn release(&self) {
        self.inner
            .release
            .add_permits(tokio::sync::Semaphore::MAX_PERMITS / 2);
    }

    pub fn reads(&self) -> u32 {
        self.inner.reads.load(Ordering::SeqCst)
    }

    pub fn reset_reads(&self) {
        self.inner.reads.store(0, Ordering::SeqCst);
        self.inner.methods.lock().unwrap().clear();
    }

    pub fn methods(&self) -> Vec<String> {
        self.inner.methods.lock().unwrap().clone()
    }
}
