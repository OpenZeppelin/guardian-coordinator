pub mod cookie;
pub mod guard;
pub mod handlers;
pub mod store;

use std::time::Duration;

pub const CHALLENGE_TTL_SECS: i64 = 300;
pub const MAX_SESSION_TTL: Duration = Duration::from_secs(8 * 60 * 60);
pub const MIN_SESSION_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub deployment_id: String,
    pub session_ttl: Duration,
    pub secure_cookies: bool,
    pub max_signers_per_session: usize,
    pub max_open_challenges_per_client: i64,
    pub max_open_challenges_total: i64,
}

impl SessionConfig {
    pub fn new(deployment_id: String, secure_cookies: bool) -> Result<Self, String> {
        let valid_id = {
            let bytes = deployment_id.as_bytes();
            (1..=64).contains(&bytes.len())
                && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
                && bytes.iter().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'.' || *b == b'-'
                })
        };
        if !valid_id {
            return Err(format!("deployment id {deployment_id:?} is not valid"));
        }
        Ok(Self {
            deployment_id,
            session_ttl: MAX_SESSION_TTL,
            secure_cookies,
            max_signers_per_session: 16,
            max_open_challenges_per_client: 64,
            max_open_challenges_total: 100_000,
        })
    }
}
