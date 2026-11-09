use axum::extract::DefaultBodyLimit;
use axum::{Extension, Router};

use crate::error::{ApiError, CommonError};
use crate::middleware::{BodyLimitConfig, CorsConfig};

#[derive(Debug, Clone)]
pub struct HttpConfig {
    pub body_limit: BodyLimitConfig,
    pub cors: CorsConfig,
}

impl HttpConfig {
    pub fn from_env() -> Result<Self, String> {
        Ok(Self {
            body_limit: BodyLimitConfig::from_env(),
            cors: CorsConfig::from_env()?,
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
    let public = public
        .fallback(route_not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(config.cors.layer());
    let routes = match operator {
        Some(operator) => public.merge(operator.method_not_allowed_fallback(method_not_allowed)),
        None => public,
    };
    routes
        .layer(DefaultBodyLimit::max(config.body_limit.max_bytes))
        .layer(Extension(config.body_limit))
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
    use crate::extract::{ApiJson, ApiQuery};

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
    async fn public_routes_answer_cors_preflight_and_operator_routes_do_not() {
        let config = HttpConfig {
            body_limit: BodyLimitConfig::default(),
            cors: CorsConfig::new(vec![HeaderValue::from_static("https://app.example.org")]),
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
}
