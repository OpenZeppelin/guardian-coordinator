use std::fmt;

use axum::http::StatusCode;
use serde_json::{Map, Value};

use crate::error::WireError;

pub const OPERATOR_ERROR_CODES: &[&str] = &[
    "invalid_input",
    "not_found",
    "request_too_large",
    "authentication_failed",
    "operator_forbidden",
    "account_not_found",
    "rate_limit_exceeded",
    "request_timeout",
    "internal_error",
    "storage_error",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatorError {
    MissingPermission(&'static str),
    OriginNotAllowed,
}

impl fmt::Display for OperatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OperatorError::MissingPermission(permission) => {
                write!(f, "operator lacks permission {permission}")
            }
            OperatorError::OriginNotAllowed => f.write_str("request origin is not allowed"),
        }
    }
}

impl WireError for OperatorError {
    fn status(&self) -> StatusCode {
        StatusCode::FORBIDDEN
    }

    fn code(&self) -> &'static str {
        "operator_forbidden"
    }

    fn message(&self) -> &'static str {
        match self {
            OperatorError::MissingPermission(_) => {
                "The operator does not have the permission this call needs."
            }
            OperatorError::OriginNotAllowed => "Operator calls are not accepted from this origin.",
        }
    }

    fn retryable(&self) -> bool {
        false
    }

    fn meta(&self) -> Map<String, Value> {
        let mut meta = Map::new();
        match self {
            OperatorError::MissingPermission(permission) => {
                meta.insert("permission".into(), Value::from(*permission));
            }
            OperatorError::OriginNotAllowed => {
                meta.insert("reason".into(), Value::from("origin"));
            }
        }
        meta
    }

    fn retry_after_secs(&self) -> Option<u32> {
        None
    }
}
