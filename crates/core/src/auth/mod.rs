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

    /// Applies the operator's session limits (Stellar SESS-9, LIM-6, LIM-13);
    /// each unset variable keeps its default above.
    ///
    /// - `GUARDIAN_SESSION_TTL_SECS`: 300 to 28,800 (default 28,800).
    /// - `GUARDIAN_MAX_SIGNERS_PER_SESSION`: 1 to 64 (default 16).
    /// - `GUARDIAN_MAX_OPEN_CHALLENGES_PER_CLIENT`: at least 1 (default 64).
    /// - `GUARDIAN_MAX_OPEN_CHALLENGES_TOTAL`: at least the per-client limit
    ///   (default 100,000).
    pub fn with_limits(mut self, var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let number = |name: &str, min: u64, max: u64| -> Result<Option<u64>, String> {
            var(name)
                .map(|raw| {
                    raw.trim()
                        .parse::<u64>()
                        .ok()
                        .filter(|n| (min..=max).contains(n))
                        .ok_or_else(|| format!("{name} must be a whole number from {min} to {max}"))
                })
                .transpose()
        };
        if let Some(secs) = number(
            "GUARDIAN_SESSION_TTL_SECS",
            MIN_SESSION_TTL.as_secs(),
            MAX_SESSION_TTL.as_secs(),
        )? {
            self.session_ttl = Duration::from_secs(secs);
        }
        if let Some(n) = number("GUARDIAN_MAX_SIGNERS_PER_SESSION", 1, 64)? {
            self.max_signers_per_session = n as usize;
        }
        let cap = i64::MAX as u64;
        if let Some(n) = number("GUARDIAN_MAX_OPEN_CHALLENGES_PER_CLIENT", 1, cap)? {
            self.max_open_challenges_per_client = n as i64;
        }
        if let Some(n) = number("GUARDIAN_MAX_OPEN_CHALLENGES_TOTAL", 1, cap)? {
            self.max_open_challenges_total = n as i64;
        }
        if self.max_open_challenges_total < self.max_open_challenges_per_client {
            return Err("GUARDIAN_MAX_OPEN_CHALLENGES_TOTAL must be at least \
                 GUARDIAN_MAX_OPEN_CHALLENGES_PER_CLIENT"
                .to_string());
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(vars: &[(&str, &str)]) -> Result<SessionConfig, String> {
        let vars: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        SessionConfig::new("test".into(), true)?
            .with_limits(|name| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()))
    }

    #[test]
    fn unset_limits_keep_the_defaults() {
        let c = config(&[]).unwrap();
        assert_eq!(c.session_ttl, MAX_SESSION_TTL);
        assert_eq!(c.max_signers_per_session, 16);
        assert_eq!(c.max_open_challenges_per_client, 64);
        assert_eq!(c.max_open_challenges_total, 100_000);
    }

    #[test]
    fn limits_are_configurable_within_their_bounds() {
        let c = config(&[
            ("GUARDIAN_SESSION_TTL_SECS", "3600"),
            ("GUARDIAN_MAX_SIGNERS_PER_SESSION", "4"),
            ("GUARDIAN_MAX_OPEN_CHALLENGES_PER_CLIENT", "8"),
            ("GUARDIAN_MAX_OPEN_CHALLENGES_TOTAL", "1000"),
        ])
        .unwrap();
        assert_eq!(c.session_ttl, Duration::from_secs(3600));
        assert_eq!(c.max_signers_per_session, 4);
        assert_eq!(c.max_open_challenges_per_client, 8);
        assert_eq!(c.max_open_challenges_total, 1000);
        for bad in [
            ("GUARDIAN_SESSION_TTL_SECS", "299"),
            ("GUARDIAN_SESSION_TTL_SECS", "28801"),
            ("GUARDIAN_MAX_SIGNERS_PER_SESSION", "0"),
            ("GUARDIAN_MAX_OPEN_CHALLENGES_TOTAL", "10"),
            ("GUARDIAN_MAX_OPEN_CHALLENGES_PER_CLIENT", "x"),
        ] {
            assert!(config(&[bad]).is_err(), "{bad:?} was accepted");
        }
    }
}
