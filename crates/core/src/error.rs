use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
pub use coordinator_network_api::error::{COMMON_ERROR_CODES, CommonError, WireError};
use serde::Serialize;
use serde_json::{Map, Value};
use utoipa::ToSchema;

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: &'static str,
    #[schema(value_type = Object)]
    pub meta: Map<String, Value>,
}

#[derive(Debug)]
pub struct ApiError(Box<dyn WireError>);

impl ApiError {
    pub fn body(&self) -> ErrorBody {
        let mut meta = Map::new();
        meta.insert("retryable".into(), Value::Bool(self.0.retryable()));
        if let Some(secs) = self.0.retry_after_secs() {
            meta.insert("retry_after_secs".into(), Value::from(secs));
        }
        meta.extend(self.0.meta());
        ErrorBody {
            code: self.0.code(),
            message: self.0.message(),
            meta,
        }
    }

    pub fn status(&self) -> StatusCode {
        self.0.status()
    }
}

impl<E: WireError> From<E> for ApiError {
    fn from(error: E) -> Self {
        Self(Box::new(error))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.0.status();
        if status.is_server_error() {
            tracing::error!(code = self.0.code(), detail = %self.0, "request failed");
        } else {
            tracing::debug!(code = self.0.code(), detail = %self.0, "request rejected");
        }
        let body = Json(self.body());
        let mut response = match self.0.retry_after_secs() {
            Some(secs) => (status, [("Retry-After", secs.to_string())], body).into_response(),
            None => (status, body).into_response(),
        };
        // Every error, wherever it is answered (the timeout and panic
        // answers in `http::bounded` and the 404 and 405 fallbacks sit outside
        // the routers' `no_store_layer`), says something about one request
        // at one moment, so no copy may be kept.
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
            .extensions_mut()
            .insert(crate::metrics::ErrorCode(self.0.code()));
        response
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;

    use super::*;

    fn samples() -> Vec<CommonError> {
        vec![
            CommonError::InvalidInput { detail: "x".into() },
            CommonError::RequestTooLarge { limit_bytes: 1 },
            CommonError::AccountPaused {
                paused_at: DateTime::UNIX_EPOCH,
                paused_reason: None,
            },
            CommonError::StorageError { detail: "x".into() },
            CommonError::RateLimitExceeded {
                retry_after_secs: 5,
            },
        ]
    }

    #[test]
    fn every_body_has_retryable_and_no_diagnostic_detail() {
        for variant in samples() {
            let body = ApiError::from(variant.clone()).body();
            assert_eq!(
                body.meta.get("retryable"),
                Some(&Value::Bool(variant.retryable()))
            );
            let rendered = serde_json::to_string(&body).unwrap();
            assert!(!rendered.contains("\"x\""), "detail leaked: {rendered}");
        }
    }

    #[test]
    fn rate_limit_carries_retry_after_in_meta_and_header() {
        let response = ApiError::from(CommonError::RateLimitExceeded {
            retry_after_secs: 7,
        })
        .into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()["Retry-After"], "7");
    }

    #[test]
    fn every_error_response_is_no_store() {
        for variant in samples().into_iter().chain([
            CommonError::RequestTimeout,
            CommonError::InternalError,
            CommonError::RouteNotFound,
            CommonError::MethodNotAllowed,
        ]) {
            let response = ApiError::from(variant.clone()).into_response();
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "no-store",
                "{variant:?}"
            );
        }
    }

    #[test]
    fn method_not_allowed_is_invalid_input_with_405() {
        let error = ApiError::from(CommonError::MethodNotAllowed);
        assert_eq!(error.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(error.body().code, "invalid_input");
    }
}
