pub mod auth;
pub mod cursor;
pub mod error;
pub mod extract;
pub mod family;
pub mod health;
pub mod http;
pub mod limits;
pub mod metrics;
pub mod middleware;
pub mod openapi;
pub mod operator;
pub mod proposals;
pub use coordinator_network_api::secret;
pub mod status;
pub mod storage;
pub mod sweep;

pub use error::{ApiError, CommonError, WireError};
pub use http::HttpConfig;
pub use status::{BuildInfo, StatusState, base_router};

#[cfg(test)]
mod dto_assertions {
    use serde::Serialize;
    use static_assertions::assert_impl_all;

    assert_impl_all!(crate::status::StatusResponse: Serialize);
    assert_impl_all!(crate::error::ErrorBody: Serialize);
}
