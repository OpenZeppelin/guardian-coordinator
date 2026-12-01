use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::health::HealthRegistry;

#[derive(Debug, Clone)]
pub struct BuildInfo {
    pub version: &'static str,
    pub git_commit: &'static str,
}

#[derive(Debug, Clone)]
pub struct StatusState {
    build: BuildInfo,
    started_at: DateTime<Utc>,
    domains: Arc<BTreeMap<&'static str, serde_json::Value>>,
    health: Option<Arc<HealthRegistry>>,
}

impl StatusState {
    pub fn new(
        build: BuildInfo,
        started_at: DateTime<Utc>,
        domains: BTreeMap<&'static str, serde_json::Value>,
    ) -> Self {
        Self {
            build,
            started_at,
            domains: Arc::new(domains),
            health: None,
        }
    }

    pub fn with_health(mut self, health: Arc<HealthRegistry>) -> Self {
        self.health = Some(health);
        self
    }

    fn response_at(&self, now: DateTime<Utc>) -> StatusResponse {
        StatusResponse {
            status: "ok",
            version: self.build.version,
            git_commit: self.build.git_commit,
            started_at: self.started_at.to_rfc3339(),
            uptime_seconds: (now - self.started_at).num_seconds().max(0) as u64,
            domains: self
                .domains
                .iter()
                .map(|(family, block)| {
                    let mut block = block.clone();
                    if let (Some(health), Some(object)) = (&self.health, block.as_object_mut()) {
                        object.insert(
                            "health".into(),
                            serde_json::to_value(health.family(family, now)).unwrap_or_default(),
                        );
                    }
                    (*family, block)
                })
                .collect(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub status: &'static str,
    pub version: &'static str,
    pub git_commit: &'static str,
    pub started_at: String,
    pub uptime_seconds: u64,
    pub domains: BTreeMap<&'static str, serde_json::Value>,
}

/// Never cached: network health and uptime change, and a proxy or CDN
/// holding an old answer would hide an outage.
async fn status(State(state): State<StatusState>) -> Response {
    crate::auth::handlers::no_store(Json(state.response_at(Utc::now())).into_response())
}

pub fn base_router(state: StatusState) -> Router {
    Router::new()
        .route("/", get(status))
        .route("/status", get(status))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    fn state() -> StatusState {
        StatusState::new(
            BuildInfo {
                version: "0.1.0",
                git_commit: "abc1234",
            },
            Utc::now(),
            BTreeMap::new(),
        )
    }

    #[tokio::test]
    async fn status_reports_build_and_empty_domains() {
        for path in ["/", "/status"] {
            let response = base_router(state())
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                    .unwrap();
            assert_eq!(body["status"], "ok");
            assert_eq!(body["version"], "0.1.0");
            assert_eq!(body["git_commit"], "abc1234");
            assert_eq!(body["domains"], serde_json::json!({}));
            assert!(body.get("environment").is_none());
        }
    }
}
