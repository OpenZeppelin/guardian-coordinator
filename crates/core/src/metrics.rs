use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use coordinator_network_api::telemetry;
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};
use subtle::ConstantTimeEq;

use crate::health::HealthRegistry;
use crate::storage::PgPool;

const DURATION_BUCKETS: &[f64] = &[
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
];
pub const REFRESH_EVERY: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorCode(pub &'static str);

#[derive(Clone)]
pub struct MetricsConfig {
    pub addr: SocketAddr,
    pub path: String,
    pub bearer_token: Option<String>,
}

impl std::fmt::Debug for MetricsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetricsConfig")
            .field("addr", &self.addr)
            .field("path", &self.path)
            .field("bearer_token", &self.bearer_token.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl MetricsConfig {
    pub fn from_env() -> Result<Option<Self>, String> {
        let enabled = match std::env::var("GUARDIAN_METRICS_ENABLED") {
            Err(_) => false,
            Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                _ => return Err("GUARDIAN_METRICS_ENABLED must be true or false".into()),
            },
        };
        if !enabled {
            return Ok(None);
        }
        let addr: SocketAddr = std::env::var("GUARDIAN_METRICS_ADDR")
            .unwrap_or_else(|_| "127.0.0.1:9464".into())
            .trim()
            .parse()
            .map_err(|_| "GUARDIAN_METRICS_ADDR must be host:port".to_string())?;
        let path = std::env::var("GUARDIAN_METRICS_PATH").unwrap_or_else(|_| "/metrics".into());
        if !path.starts_with('/') || path.len() < 2 {
            return Err("GUARDIAN_METRICS_PATH must start with / and name a path".into());
        }
        let bearer_token = match std::env::var("GUARDIAN_METRICS_BEARER_TOKEN") {
            Ok(token) if token.len() < 16 => {
                return Err("GUARDIAN_METRICS_BEARER_TOKEN must be at least 16 characters".into());
            }
            Ok(token) => Some(token),
            Err(_) => None,
        };
        if bearer_token.is_none() && !addr.ip().is_loopback() {
            return Err(
                "GUARDIAN_METRICS_BEARER_TOKEN is required when GUARDIAN_METRICS_ADDR is not a loopback address"
                    .into(),
            );
        }
        Ok(Some(Self {
            addr,
            path,
            bearer_token,
        }))
    }
}

/// Gauges not set for this long leave the scrape. Every refreshed gauge is set
/// each `REFRESH_EVERY`, so if the refresher stops, `coordinator_build_info`
/// and the health and pool gauges disappear instead of freezing at their last
/// value, and the CloudWatch heartbeat alarm sees it.
pub const GAUGE_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

pub fn install() -> Result<PrometheusHandle, String> {
    PrometheusBuilder::new()
        .idle_timeout(
            metrics_util::MetricKindMask::GAUGE,
            Some(GAUGE_IDLE_TIMEOUT),
        )
        .set_buckets_for_metric(Matcher::Suffix("duration_seconds".into()), DURATION_BUCKETS)
        .map_err(|e| e.to_string())?
        .install_recorder()
        .map_err(|e| format!("cannot install the metrics recorder: {e}"))
}

#[derive(Clone)]
struct Scrape {
    handle: PrometheusHandle,
    token: Option<Arc<String>>,
}

async fn scrape(State(scrape): State<Scrape>, headers: HeaderMap) -> Response {
    if let Some(token) = &scrape.token {
        let presented = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        if !bool::from(presented.as_bytes().ct_eq(token.as_bytes())) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        scrape.handle.render(),
    )
        .into_response()
}

pub fn router(handle: PrometheusHandle, config: &MetricsConfig) -> Router {
    Router::new()
        .route(&config.path, get(scrape))
        .with_state(Scrape {
            handle,
            token: config.bearer_token.clone().map(Arc::new),
        })
}

static FAMILIES: std::sync::RwLock<Vec<&'static str>> = std::sync::RwLock::new(Vec::new());

/// Labels requests under `/<family>/` with the family's name. `family_router`
/// calls it for every mounted family, so a new family needs no change here.
pub fn register_family(family: &'static str) {
    let mut families = FAMILIES.write().unwrap_or_else(|e| e.into_inner());
    if !families.contains(&family) {
        families.push(family);
    }
}

fn family_of(route: &str) -> &'static str {
    let Some(first) = route.split('/').nth(1) else {
        return "core";
    };
    if first == "operator" {
        return "operator";
    }
    FAMILIES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .copied()
        .find(|family| *family == first)
        .unwrap_or("core")
}

fn method_label(method: &Method) -> Option<&'static str> {
    [
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::HEAD,
        Method::OPTIONS,
    ]
    .into_iter()
    .find(|known| known == method)
    .map(|known| match known {
        Method::GET => "GET",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::HEAD => "HEAD",
        _ => "OPTIONS",
    })
}

struct InFlight(metrics::Gauge);

impl InFlight {
    fn enter() -> Self {
        let gauge = metrics::gauge!(telemetry::HTTP_IN_FLIGHT);
        gauge.increment(1.0);
        Self(gauge)
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.decrement(1.0);
    }
}

pub async fn http_layer(request: Request, next: Next) -> Response {
    let matched = request.extensions().get::<MatchedPath>();
    let (family, operation) = match (matched, method_label(request.method())) {
        (Some(path), Some(method)) => (
            family_of(path.as_str()),
            format!("{method} {}", path.as_str()),
        ),
        _ => ("core", "unmatched".to_owned()),
    };
    let started = Instant::now();
    let in_flight = InFlight::enter();
    let response = next.run(request).await;
    drop(in_flight);
    let outcome = match response.extensions().get::<ErrorCode>() {
        Some(ErrorCode(code)) => *code,
        None if response.status().is_success() => "ok",
        None if response.status().is_client_error() => "client_error",
        None => "server_error",
    };
    metrics::counter!(telemetry::HTTP_REQUESTS, "family" => family, "operation" => operation.clone(), "outcome" => outcome).increment(1);
    metrics::histogram!(telemetry::HTTP_DURATION, "family" => family, "operation" => operation)
        .record(started.elapsed().as_secs_f64());
    response
}

pub fn spawn_refresher(health: Arc<HealthRegistry>, pool: PgPool, handle: PrometheusHandle) {
    // Standard process_* series (CPU seconds, resident memory, open and
    // maximum file descriptors, threads, start time), as Guardian exports.
    let process = metrics_process::Collector::default();
    process.describe();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(REFRESH_EVERY);
        loop {
            ticker.tick().await;
            handle.run_upkeep();
            metrics::gauge!(telemetry::BUILD_INFO).set(1.0);
            process.collect();
            health.export_gauges(chrono::Utc::now());
            let status = pool.status();
            metrics::gauge!(telemetry::DB_POOL_CONNECTIONS).set(status.size as f64);
            metrics::gauge!(telemetry::DB_POOL_AVAILABLE).set(status.available as f64);
            metrics::gauge!(telemetry::DB_POOL_WAITING).set(status.waiting as f64);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_come_from_the_route_prefix() {
        register_family("stellar");
        register_family("evm");
        assert_eq!(family_of("/solana/auth/verify"), "core");
        assert_eq!(family_of("/stellar/proposals/{proposal_id}"), "stellar");
        assert_eq!(family_of("/evm/auth/verify"), "evm");
        assert_eq!(family_of("/operator/accounts"), "operator");
        assert_eq!(family_of("/status"), "core");
    }

    #[test]
    fn unknown_methods_share_one_label() {
        assert_eq!(method_label(&Method::GET), Some("GET"));
        assert_eq!(method_label(&Method::OPTIONS), Some("OPTIONS"));
        assert_eq!(
            method_label(&Method::from_bytes(b"FOOBAR123").unwrap()),
            None
        );
        assert_eq!(method_label(&Method::CONNECT), None);
    }
}
