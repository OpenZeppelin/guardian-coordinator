use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use coordinator_network_api::Network;
use diesel_async::RunQueryDsl;
use serde::Serialize;
use serde_json::json;

use crate::storage::PgPool;

pub const STORAGE_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy)]
pub struct HealthConfig {
    pub probe_interval: Duration,
    pub max_observation_age: Duration,
}

impl HealthConfig {
    pub fn new(probe_interval: Duration, max_observation_age: Duration) -> Result<Self, String> {
        if probe_interval < Duration::from_millis(100) {
            return Err("probe interval must be at least 100 ms".into());
        }
        if max_observation_age <= probe_interval {
            return Err("maximum observation age must exceed the probe interval".into());
        }
        Ok(Self {
            probe_interval,
            max_observation_age,
        })
    }
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            probe_interval: Duration::from_secs(15),
            max_observation_age: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    observed_at: DateTime<Utc>,
    last_success_at: Option<DateTime<Utc>>,
    ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Healthy,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkHealth {
    pub network: String,
    pub status: HealthStatus,
    pub observed_at: Option<String>,
    pub last_success_at: Option<String>,
    pub observation_age_ms: Option<i64>,
}

#[derive(Debug)]
pub struct HealthRegistry {
    config: HealthConfig,
    entries: Mutex<BTreeMap<(String, String), Entry>>,
    networks: Mutex<BTreeMap<String, Vec<String>>>,
}

impl HealthRegistry {
    pub fn new(config: HealthConfig) -> Self {
        Self {
            config,
            entries: Mutex::new(BTreeMap::new()),
            networks: Mutex::new(BTreeMap::new()),
        }
    }

    fn record(&self, family: &str, network: &str, ok: bool, now: DateTime<Utc>) {
        let mut entries = self.entries.lock().expect("health lock");
        let key = (family.to_owned(), network.to_owned());
        let previous_success = entries.get(&key).and_then(|e| e.last_success_at);
        entries.insert(
            key,
            Entry {
                observed_at: now,
                last_success_at: if ok { Some(now) } else { previous_success },
                ok,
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
            .map(|network| {
                let entry = entries.get(&(family.to_owned(), network.clone())).copied();
                let status = match entry {
                    None => HealthStatus::Unknown,
                    Some(e) if now - e.observed_at > max_age => HealthStatus::Unknown,
                    Some(e) if e.ok => HealthStatus::Healthy,
                    Some(_) => HealthStatus::Unavailable,
                };
                NetworkHealth {
                    network,
                    status,
                    observed_at: entry.map(|e| e.observed_at.to_rfc3339()),
                    last_success_at: entry
                        .and_then(|e| e.last_success_at)
                        .map(|t| t.to_rfc3339()),
                    observation_age_ms: entry.map(|e| (now - e.observed_at).num_milliseconds()),
                }
            })
            .collect()
    }

    pub fn spawn_prober<N: Network>(self: &Arc<Self>, network: Arc<N>) {
        self.networks
            .lock()
            .expect("health lock")
            .insert(N::FAMILY.to_owned(), network.networks());
        let registry = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(registry.config.probe_interval);
            loop {
                ticker.tick().await;
                for name in network.networks() {
                    let ok = matches!(
                        tokio::time::timeout(registry.config.probe_interval, network.probe(&name))
                            .await,
                        Ok(Ok(()))
                    );
                    registry.record(N::FAMILY, &name, ok, Utc::now());
                }
            }
        });
    }
}

async fn ready(State(pool): State<PgPool>) -> Response {
    let check = async {
        let mut conn = pool.get().await.map_err(|_| ())?;
        diesel::sql_query("SELECT 1")
            .execute(&mut conn)
            .await
            .map(|_| ())
            .map_err(|_| ())
    };
    match tokio::time::timeout(STORAGE_CHECK_TIMEOUT, check).await {
        Ok(Ok(())) => Json(json!({"status": "ready", "storage": "available"})).into_response(),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "not_ready", "storage": "unavailable"})),
        )
            .into_response(),
    }
}

pub fn ready_router(pool: PgPool) -> Router {
    Router::new().route("/ready", get(ready)).with_state(pool)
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
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["storage"], "unavailable");
    }

    #[test]
    fn stale_observations_are_unknown_never_healthy() {
        let registry = HealthRegistry::new(
            HealthConfig::new(Duration::from_millis(100), Duration::from_secs(1)).unwrap(),
        );
        registry
            .networks
            .lock()
            .unwrap()
            .insert("stellar".into(), vec!["a".into(), "b".into(), "c".into()]);
        let now = Utc::now();
        registry.record("stellar", "a", true, now);
        registry.record("stellar", "b", false, now);
        registry.record("stellar", "c", true, now - chrono::Duration::seconds(5));
        let health = registry.family("stellar", now);
        let statuses: Vec<_> = health.iter().map(|h| h.status).collect();
        assert_eq!(
            statuses,
            [
                HealthStatus::Healthy,
                HealthStatus::Unavailable,
                HealthStatus::Unknown
            ]
        );
        assert_eq!(health[1].last_success_at, None);
    }

    #[test]
    fn invalid_probe_configuration_is_refused() {
        assert!(HealthConfig::new(Duration::from_millis(10), Duration::from_secs(1)).is_err());
        assert!(HealthConfig::new(Duration::from_secs(5), Duration::from_secs(5)).is_err());
    }
}
