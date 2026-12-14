use axum::extract::DefaultBodyLimit;
use axum::response::IntoResponse;
use axum::{Extension, Router};

use crate::error::{ApiError, CommonError};
use crate::middleware::{BodyLimitConfig, ClientIpSource, CorsConfig};

#[derive(Debug, Clone)]
pub struct HttpConfig {
    pub body_limit: BodyLimitConfig,
    pub cors: CorsConfig,
    pub request_timeout: std::time::Duration,
    /// Where rate limits and challenge bounds take the client address from.
    pub client_ip: ClientIpSource,
}

pub const DEFAULT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Handlers still running, including those whose request already got
/// `504 request_timeout`: the handler runs on in its own task (so a timeout
/// never cancels a transaction halfway), and shutdown waits for it.
static RUNNING_HANDLERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct RunningHandler;

impl RunningHandler {
    fn enter() -> Self {
        let running = RUNNING_HANDLERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        metrics::gauge!(coordinator_network_api::telemetry::HTTP_HANDLERS_RUNNING)
            .set(running as f64);
        RunningHandler
    }
}

impl Drop for RunningHandler {
    fn drop(&mut self) {
        let running = RUNNING_HANDLERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) - 1;
        metrics::gauge!(coordinator_network_api::telemetry::HTTP_HANDLERS_RUNNING)
            .set(running as f64);
    }
}

/// Resolves once no handler task is running. After the listener has drained,
/// shutdown awaits this within its grace period, so a handler that outlived
/// its request's timeout still finishes its writes before the process exits.
pub async fn handlers_finished() {
    while RUNNING_HANDLERS.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

async fn bounded(
    axum::extract::State(limit): axum::extract::State<std::time::Duration>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let running = RunningHandler::enter();
    // RPC reads fit before the request's deadline and keep to one URL
    // (coordinator_network_api::pool). A handler that outlives the deadline
    // starts no further RPC attempt; its caller already has 504.
    let deadline = std::time::Instant::now() + limit;
    let handler = tokio::spawn(async move {
        let _running = running;
        coordinator_network_api::pool::within_request(deadline, next.run(request)).await
    });
    match tokio::time::timeout(limit, handler).await {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            // The panic itself is logged by the panic hook (main.rs); this
            // records which request it ended.
            tracing::error!(%error, "a request handler panicked");
            ApiError::from(CommonError::InternalError).into_response()
        }
        Err(_) => ApiError::from(CommonError::RequestTimeout).into_response(),
    }
}

impl HttpConfig {
    pub fn from_env() -> Result<Self, String> {
        Ok(Self {
            body_limit: BodyLimitConfig::from_env()?,
            cors: CorsConfig::from_env()?,
            client_ip: ClientIpSource::from_env()?,
            request_timeout: match std::env::var("GUARDIAN_REQUEST_TIMEOUT_SECS") {
                Ok(raw) => raw
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .filter(|secs| (5..=300).contains(secs))
                    .map(std::time::Duration::from_secs)
                    .ok_or("GUARDIAN_REQUEST_TIMEOUT_SECS must be between 5 and 300")?,
                Err(_) => DEFAULT_REQUEST_TIMEOUT,
            },
        })
    }
}

async fn route_not_found() -> ApiError {
    CommonError::RouteNotFound.into()
}

async fn method_not_allowed() -> ApiError {
    CommonError::MethodNotAllowed.into()
}

pub fn finish(routes: Router, config: &HttpConfig) -> Router {
    finish_with(routes, None, config)
}

pub fn finish_with(public: Router, operator: Option<Router>, config: &HttpConfig) -> Router {
    let bound = || axum::middleware::from_fn_with_state(config.request_timeout, bounded);
    let public = public
        .fallback(route_not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(bound())
        .layer(config.cors.layer());
    let routes = match operator {
        Some(operator) => public.merge(
            operator
                .method_not_allowed_fallback(method_not_allowed)
                .layer(bound()),
        ),
        None => public,
    };
    routes
        .layer(axum::middleware::from_fn(crate::metrics::http_layer))
        .layer(DefaultBodyLimit::max(config.body_limit.max_bytes))
        .layer(Extension(config.body_limit))
        .layer(Extension(config.client_ip))
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::{HeaderValue, Request, StatusCode, header};
    use axum::routing::{get, post};
    use serde::Deserialize;
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;
    use crate::extract::{ApiJson, ApiPath, ApiQuery};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Echo {
        #[allow(dead_code)]
        name: String,
    }

    #[derive(Deserialize)]
    struct Lookup {
        #[allow(dead_code)]
        account_id: String,
    }

    async fn echo(ApiJson(_): ApiJson<Echo>) -> &'static str {
        "ok"
    }

    async fn lookup(ApiQuery(_): ApiQuery<Lookup>) -> &'static str {
        "ok"
    }

    fn app() -> Router {
        let config = HttpConfig {
            body_limit: BodyLimitConfig::new(64),
            cors: CorsConfig::new(Vec::new()),
            client_ip: ClientIpSource::Forwarded,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        };
        finish(
            Router::new()
                .route("/echo", post(echo))
                .route("/lookup", get(lookup)),
            &config,
        )
    }

    async fn call(request: Request<Body>) -> (StatusCode, Value) {
        let response = app().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn post_json(body: &str) -> Request<Body> {
        Request::post("/echo")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap()
    }

    fn assert_envelope(body: &Value, code: &str) {
        assert_eq!(body["code"], code, "body: {body}");
        assert!(body["message"].is_string());
        assert!(body["meta"]["retryable"].is_boolean());
    }

    #[tokio::test]
    async fn a_slow_request_gets_request_timeout_with_the_common_body() {
        let config = HttpConfig {
            body_limit: BodyLimitConfig::default(),
            cors: CorsConfig::new(Vec::new()),
            client_ip: ClientIpSource::Forwarded,
            request_timeout: std::time::Duration::from_millis(50),
        };
        let slow = Router::new().route(
            "/slow",
            get(|| async {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                "late"
            }),
        );
        let response = finish(slow, &config)
            .oneshot(Request::get("/slow").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["code"], "request_timeout");
        assert_eq!(body["meta"]["retryable"], true);
    }

    #[tokio::test]
    async fn a_timed_out_request_keeps_its_cors_headers() {
        let config = HttpConfig {
            body_limit: BodyLimitConfig::default(),
            cors: CorsConfig::new(vec![HeaderValue::from_static("https://app.example.org")]),
            client_ip: ClientIpSource::Forwarded,
            request_timeout: std::time::Duration::from_millis(50),
        };
        let slow = Router::new().route(
            "/slow",
            get(|| async {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                "late"
            }),
        );
        let response = finish(slow, &config)
            .oneshot(
                Request::get("/slow")
                    .header(header::ORIGIN, "https://app.example.org")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "https://app.example.org"
        );
    }

    #[tokio::test]
    async fn a_malformed_path_parameter_is_invalid_input() {
        let config = HttpConfig {
            body_limit: BodyLimitConfig::default(),
            cors: CorsConfig::new(Vec::new()),
            client_ip: ClientIpSource::Forwarded,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        };
        let routes = Router::new().route(
            "/item/{id}",
            get(|ApiPath(_): ApiPath<String>| async { "ok" }),
        );
        let response = finish(routes, &config)
            .oneshot(Request::get("/item/%FF").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap_or(Value::Null);
        assert_envelope(&body, "invalid_input");
    }

    #[tokio::test]
    async fn a_panicking_handler_gets_internal_error_with_the_common_body() {
        let config = HttpConfig {
            body_limit: BodyLimitConfig::default(),
            cors: CorsConfig::new(Vec::new()),
            client_ip: ClientIpSource::Forwarded,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        };
        async fn broken() -> &'static str {
            panic!("handler bug")
        }
        let routes = Router::new().route("/broken", get(broken));
        let response = finish(routes, &config)
            .oneshot(Request::get("/broken").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap_or(Value::Null);
        assert_envelope(&body, "internal_error");
        assert_eq!(body["meta"]["retryable"], false);
    }

    #[tokio::test]
    async fn public_routes_answer_cors_preflight_and_operator_routes_do_not() {
        let config = HttpConfig {
            body_limit: BodyLimitConfig::default(),
            cors: CorsConfig::new(vec![HeaderValue::from_static("https://app.example.org")]),
            client_ip: ClientIpSource::Forwarded,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        };
        let public = Router::new().route("/stellar/auth/challenge", post(|| async { "ok" }));
        let operator = Router::new().route("/operator/session", get(|| async { "ok" }));
        let app = finish_with(public, Some(operator), &config);
        let preflight = |path: &str| {
            Request::builder()
                .method("OPTIONS")
                .uri(path)
                .header(header::ORIGIN, "https://app.example.org")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap()
        };
        let public = app
            .clone()
            .oneshot(preflight("/stellar/auth/challenge"))
            .await
            .unwrap();
        assert_eq!(
            public
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "https://app.example.org"
        );
        let missing = app.clone().oneshot(preflight("/nowhere")).await.unwrap();
        assert!(
            missing
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_some()
        );
        let operator = app.oneshot(preflight("/operator/session")).await.unwrap();
        assert!(
            operator
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }

    #[tokio::test]
    async fn malformed_json_is_invalid_input() {
        let (status, body) = call(post_json("{not json")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_envelope(&body, "invalid_input");
    }

    #[tokio::test]
    async fn unknown_field_is_invalid_input() {
        let (status, body) = call(post_json(r#"{"name":"a","extra":1}"#)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_envelope(&body, "invalid_input");
    }

    #[tokio::test]
    async fn missing_content_type_is_invalid_input_400() {
        let request = Request::post("/echo")
            .body(Body::from(r#"{"name":"a"}"#))
            .unwrap();
        let (status, body) = call(request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_envelope(&body, "invalid_input");
    }

    #[tokio::test]
    async fn oversized_body_is_request_too_large() {
        let big = format!(r#"{{"name":"{}"}}"#, "a".repeat(200));
        let (status, body) = call(post_json(&big)).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_envelope(&body, "request_too_large");
        assert_eq!(body["meta"]["limit_bytes"], 64);
    }

    #[tokio::test]
    async fn missing_query_parameter_is_invalid_input() {
        let (status, body) = call(Request::get("/lookup").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_envelope(&body, "invalid_input");
    }

    #[tokio::test]
    async fn wrong_method_is_invalid_input_405() {
        let (status, body) = call(Request::get("/echo").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_envelope(&body, "invalid_input");
    }

    #[tokio::test]
    async fn unknown_path_is_json_not_found() {
        let (status, body) = call(Request::get("/nope").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_envelope(&body, "not_found");
    }

    #[tokio::test]
    async fn the_fallbacks_are_no_store() {
        for request in [
            Request::get("/nope").body(Body::empty()).unwrap(),
            Request::get("/echo").body(Body::empty()).unwrap(),
        ] {
            let response = app().oneshot(request).await.unwrap();
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
    }
}
