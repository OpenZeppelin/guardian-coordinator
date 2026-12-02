use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use coordinator_network_api::{Network, ProbeReport};
use diesel_async::RunQueryDsl;
use serde::Serialize;
use serde_json::json;

use crate::storage::PgPool;

pub const STORAGE_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// How long one storage check answers `/ready`. `/ready` is reachable from
/// outside (the load balancer serves every path) and has no rate limit, so
/// each request must not take a pool connection: requests within this window
/// share one check, and concurrent ones wait for the check in flight instead
/// of starting their own. The load balancer checks far less often.
const READY_CACHE_FOR: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct ReadyState {
    pool: PgPool,
    last: Arc<tokio::sync::Mutex<Option<(std::time::Instant, bool)>>>,
}

static SHUTTING_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn begin_shutdown() {
    SHUTTING_DOWN.store(true, std::sync::atomic::Ordering::SeqCst);
}

pub fn shutting_down() -> bool {
    std::sync::atomic::AtomicBool::load(&SHUTTING_DOWN, std::sync::atomic::Ordering::SeqCst)
}

#[derive(Debug, Clone, Copy)]
pub struct HealthConfig {
    pub probe_interval: Duration,
    pub max_observation_age: Duration,
    pub identity_recheck: Duration,
}

pub const MAX_IDENTITY_RECHECK: Duration = Duration::from_secs(3600);

impl HealthConfig {
    pub fn new(
        probe_interval: Duration,
        max_observation_age: Duration,
        identity_recheck: Duration,
    ) -> Result<Self, String> {
        if probe_interval < Duration::from_millis(100) {
            return Err("probe interval must be at least 100 ms".into());
        }
        if max_observation_age <= probe_interval {
            return Err("maximum observation age must exceed the probe interval".into());
        }
        if identity_recheck < probe_interval || identity_recheck > MAX_IDENTITY_RECHECK {
            return Err(
                "the RPC identity recheck interval must be between the probe interval and 3600 seconds"
                    .into(),
            );
        }
        Ok(Self {
            probe_interval,
            max_observation_age,
            identity_recheck,
        })
    }

    pub fn url_budget(&self) -> Duration {
        self.probe_interval * 2 / 3
    }
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            probe_interval: Duration::from_secs(15),
            max_observation_age: Duration::from_secs(60),
            identity_recheck: MAX_IDENTITY_RECHECK,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    observed_at: DateTime<Utc>,
    last_success_at: Option<DateTime<Utc>>,
    report: ProbeReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Healthy,
    Degraded,
    Unavailable,
    Unknown,
}

impl HealthStatus {
    fn from_report(report: ProbeReport) -> Self {
        if report.usable == 0 {
            Self::Unavailable
        } else if report.usable < report.total {
            Self::Degraded
        } else {
            Self::Healthy
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkHealth {
    pub network: String,
    pub status: HealthStatus,
    pub observed_at: Option<String>,
    pub last_success_at: Option<String>,
    pub observation_age_ms: Option<i64>,
    pub rpc_urls_usable: Option<u32>,
    pub rpc_urls_total: u32,
}

#[derive(Debug)]
pub struct HealthRegistry {
    config: HealthConfig,
    entries: Mutex<BTreeMap<(String, String), Entry>>,
    networks: Mutex<BTreeMap<String, Vec<(String, u32)>>>,
}

impl HealthRegistry {
    pub fn new(config: HealthConfig) -> Self {
        Self {
            config,
            entries: Mutex::new(BTreeMap::new()),
            networks: Mutex::new(BTreeMap::new()),
        }
    }

    fn record(&self, family: &str, network: &str, report: ProbeReport, now: DateTime<Utc>) {
        let mut entries = self.entries.lock().expect("health lock");
        let key = (family.to_owned(), network.to_owned());
        let previous_success = entries.get(&key).and_then(|e| e.last_success_at);
        entries.insert(
            key,
            Entry {
                observed_at: now,
                last_success_at: if report.usable > 0 {
                    Some(now)
                } else {
                    previous_success
                },
                report,
            },
        );
    }

    pub fn family(&self, family: &str, now: DateTime<Utc>) -> Vec<NetworkHealth> {
        let networks = self
            .networks
            .lock()
            .expect("health lock")
            .get(family)
            .cloned()
            .unwrap_or_default();
        let entries = self.entries.lock().expect("health lock");
        let max_age = chrono::Duration::from_std(self.config.max_observation_age)
            .expect("observation age fits");
        networks
            .into_iter()
            .map(|(network, total)| {
                let entry = entries.get(&(family.to_owned(), network.clone())).copied();
                let fresh = entry.filter(|e| now - e.observed_at <= max_age);
                let status = match fresh {
                    None => HealthStatus::Unknown,
                    Some(e) => HealthStatus::from_report(e.report),
                };
                NetworkHealth {
                    network,
                    status,
                    observed_at: entry.map(|e| e.observed_at.to_rfc3339()),
                    last_success_at: entry
                        .and_then(|e| e.last_success_at)
                        .map(|t| t.to_rfc3339()),
                    // Clamped: a clock stepped back would otherwise give a negative age.
                    observation_age_ms: entry
                        .map(|e| (now - e.observed_at).num_milliseconds().max(0)),
                    rpc_urls_usable: fresh.map(|e| e.report.usable),
                    rpc_urls_total: total,
                }
            })
            .collect()
    }

    pub fn export_gauges(&self, now: DateTime<Utc>) {
        let families: Vec<String> = self
            .networks
            .lock()
            .expect("health lock")
            .keys()
            .cloned()
            .collect();
        for family in families {
            for health in self.family(&family, now) {
                for status in ["healthy", "degraded", "unavailable", "unknown"] {
                    let current = serde_json::to_value(health.status)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    metrics::gauge!(coordinator_network_api::telemetry::NETWORK_HEALTH, "family" => family.clone(), "network" => health.network.clone(), "status" => status)
                        .set(if current == status { 1.0 } else { 0.0 });
                }
                metrics::gauge!(coordinator_network_api::telemetry::NETWORK_RPC_URLS_USABLE, "family" => family.clone(), "network" => health.network.clone())
                    .set(f64::from(health.rpc_urls_usable.unwrap_or(0)));
                if let Some(age) = health.observation_age_ms {
                    metrics::gauge!(coordinator_network_api::telemetry::NETWORK_OBSERVATION_AGE, "family" => family.clone(), "network" => health.network.clone())
                        .set(age as f64 / 1000.0);
                }
            }
        }
    }

    pub fn spawn_prober<N: Network>(self: &Arc<Self>, network: Arc<N>) {
        let names: Vec<(String, u32)> = network
            .networks()
            .into_iter()
            .map(|name| {
                let total = network.rpc_url_count(&name);
                (name, total)
            })
            .collect();
        self.networks
            .lock()
            .expect("health lock")
            .insert(N::FAMILY.to_owned(), names.clone());
        let registry = self.clone();
        tokio::spawn(async move {
            let config = registry.config;
            let mut ticker = tokio::time::interval(config.probe_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let rounds = names.iter().map(|(name, total)| {
                    let network = network.clone();
                    async move {
                        let probe =
                            network.probe(name, config.url_budget(), config.identity_recheck);
                        let report = tokio::time::timeout(config.probe_interval, probe)
                            .await
                            .unwrap_or(ProbeReport {
                                usable: 0,
                                total: *total,
                            });
                        (name, report)
                    }
                });
                for (name, report) in futures_util::future::join_all(rounds).await {
                    registry.record(N::FAMILY, name, report, Utc::now());
                }
            }
        });
    }
}

async fn storage_available(pool: &PgPool) -> bool {
    let check = async {
        let mut conn = pool.get().await.map_err(|_| ())?;
        diesel::sql_query("SELECT 1")
            .execute(&mut conn)
            .await
            .map(|_| ())
            .map_err(|_| ())
    };
    matches!(
        tokio::time::timeout(STORAGE_CHECK_TIMEOUT, check).await,
        Ok(Ok(()))
    )
}

/// Never cached, the same as `/status`: a proxy holding an old answer would
/// hide an outage or a recovery.
async fn ready(State(state): State<ReadyState>) -> Response {
    crate::auth::handlers::no_store(ready_response(state).await)
}

async fn ready_response(state: ReadyState) -> Response {
    if shutting_down() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "shutting_down", "storage": "unknown"})),
        )
            .into_response();
    }
    let available = {
        // Held across the check: one check at a time, and the requests
        // waiting behind it read its answer.
        let mut last = state.last.lock().await;
        match *last {
            Some((at, available)) if at.elapsed() < READY_CACHE_FOR => available,
            _ => {
                let available = storage_available(&state.pool).await;
                *last = Some((std::time::Instant::now(), available));
                available
            }
        }
    };
    match available {
        true => Json(json!({"status": "ready", "storage": "available"})).into_response(),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "not_ready", "storage": "unavailable"})),
        )
            .into_response(),
    }
}

pub fn ready_router(pool: PgPool) -> Router {
    Router::new()
        .route("/ready", get(ready))
        .with_state(ReadyState {
            pool,
            last: Arc::new(tokio::sync::Mutex::new(None)),
        })
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;
    use crate::secret::CredentialUrl;
    use crate::storage::build_pool;

    #[tokio::test]
    async fn unreachable_storage_makes_the_process_not_ready() {
        let pool = build_pool(
            &CredentialUrl::new("postgres://u:p@127.0.0.1:9/none".into()),
            1,
        )
        .unwrap();
        let response = ready_router(pool)
            .oneshot(Request::get("/ready").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers()[axum::http::header::CACHE_CONTROL],
            "no-store"
        );
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["storage"], "unavailable");
    }

    #[tokio::test]
    async fn ready_checks_within_a_second_share_one_storage_check() {
        // An unroutable address: each storage check runs to its timeout.
        let pool = build_pool(
            &CredentialUrl::new("postgres://u:p@10.255.255.1:5432/none".into()),
            1,
        )
        .unwrap();
        let router = ready_router(pool);
        let get = || {
            router
                .clone()
                .oneshot(Request::get("/ready").body(Body::empty()).unwrap())
        };
        assert_eq!(
            get().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let started = std::time::Instant::now();
        let again = futures_util::future::join_all((0..20).map(|_| get())).await;
        assert!(
            again
                .iter()
                .all(|r| r.as_ref().unwrap().status() == StatusCode::SERVICE_UNAVAILABLE)
        );
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "twenty requests right after a check took {:?}: they ran their own",
            started.elapsed()
        );
    }

    #[test]
    fn stale_observations_are_unknown_never_healthy() {
        let registry = HealthRegistry::new(
            HealthConfig::new(
                Duration::from_millis(100),
                Duration::from_secs(1),
                Duration::from_secs(1),
            )
            .unwrap(),
        );
        let names = ["a", "b", "c", "d", "e"].map(|n| (n.to_owned(), if n == "e" { 1 } else { 2 }));
        registry
            .networks
            .lock()
            .unwrap()
            .insert("stellar".into(), names.to_vec());
        let now = Utc::now();
        let report = |usable, total| ProbeReport { usable, total };
        registry.record("stellar", "a", report(2, 2), now);
        registry.record("stellar", "b", report(0, 2), now);
        registry.record(
            "stellar",
            "c",
            report(2, 2),
            now - chrono::Duration::seconds(5),
        );
        registry.record("stellar", "d", report(1, 2), now);
        registry.record("stellar", "e", report(1, 1), now);
        let health = registry.family("stellar", now);
        let statuses: Vec<_> = health.iter().map(|h| h.status).collect();
        assert_eq!(
            statuses,
            [
                HealthStatus::Healthy,
                HealthStatus::Unavailable,
                HealthStatus::Unknown,
                HealthStatus::Degraded,
                HealthStatus::Healthy,
            ]
        );
        assert_eq!(health[1].last_success_at, None);
        assert_eq!(health[2].rpc_urls_usable, None);
        assert_eq!(
            (health[3].rpc_urls_usable, health[3].rpc_urls_total),
            (Some(1), 2)
        );
    }

    #[test]
    fn an_observation_from_the_future_is_zero_ms_old() {
        let registry = HealthRegistry::new(
            HealthConfig::new(
                Duration::from_millis(100),
                Duration::from_secs(1),
                Duration::from_secs(1),
            )
            .unwrap(),
        );
        registry
            .networks
            .lock()
            .unwrap()
            .insert("stellar".into(), vec![("a".to_owned(), 1)]);
        let now = Utc::now();
        // The clock stepped back after the probe recorded its time.
        let later = now + chrono::Duration::seconds(2);
        registry.record(
            "stellar",
            "a",
            ProbeReport {
                usable: 1,
                total: 1,
            },
            later,
        );
        assert_eq!(
            registry.family("stellar", now)[0].observation_age_ms,
            Some(0)
        );
    }

    #[test]
    fn invalid_probe_configuration_is_refused() {
        let s = Duration::from_secs;
        assert!(HealthConfig::new(Duration::from_millis(10), s(1), s(1)).is_err());
        assert!(HealthConfig::new(s(5), s(5), s(5)).is_err());
        assert!(HealthConfig::new(s(5), s(10), s(4)).is_err());
        assert!(HealthConfig::new(s(5), s(10), s(3601)).is_err());
        assert!(HealthConfig::new(s(5), s(10), s(3600)).is_ok());
    }
}
