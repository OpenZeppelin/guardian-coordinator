//! Request body size limit configuration
//!
//! Configures the maximum allowed request body size for HTTP endpoints.

use std::env;

/// Default max request body size: 1 MB
const DEFAULT_MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// Environment variable name for max request bytes
const ENV_VAR_NAME: &str = "GUARDIAN_MAX_REQUEST_BYTES";

/// Body size limit configuration
#[derive(Debug, Clone, Copy)]
pub struct BodyLimitConfig {
    /// Maximum request body size in bytes
    pub max_bytes: usize,
}

/// Smallest and largest accepted limits: below 1 KiB no proposal fits, and
/// above 16 MiB one request could hold a task's memory.
const MIN_MAX_REQUEST_BYTES: usize = 1024;
const MAX_MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

impl BodyLimitConfig {
    /// Reads `GUARDIAN_MAX_REQUEST_BYTES` (default 1 MiB). A value that is
    /// not a number of bytes from 1 KiB to 16 MiB stops startup.
    pub fn from_env() -> Result<Self, String> {
        Self::from_value(env::var(ENV_VAR_NAME).ok().as_deref())
    }

    fn from_value(value: Option<&str>) -> Result<Self, String> {
        let Some(raw) = value else {
            return Ok(Self::default());
        };
        raw.trim()
            .parse::<usize>()
            .ok()
            .filter(|bytes| (MIN_MAX_REQUEST_BYTES..=MAX_MAX_REQUEST_BYTES).contains(bytes))
            .map(|max_bytes| Self { max_bytes })
            .ok_or_else(|| {
                format!(
                    "{ENV_VAR_NAME} must be a number of bytes from {MIN_MAX_REQUEST_BYTES} to {MAX_MAX_REQUEST_BYTES}"
                )
            })
    }

    /// Create a new config with custom max bytes
    pub fn new(max_bytes: usize) -> Self {
        Self { max_bytes }
    }
}

impl Default for BodyLimitConfig {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_REQUEST_BYTES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = BodyLimitConfig::default();
        assert_eq!(config.max_bytes, 1024 * 1024); // 1 MB
    }

    #[test]
    fn test_new_config() {
        let config = BodyLimitConfig::new(5 * 1024 * 1024);
        assert_eq!(config.max_bytes, 5 * 1024 * 1024);
    }

    #[test]
    fn unset_is_the_default() {
        assert_eq!(
            BodyLimitConfig::from_value(None).unwrap().max_bytes,
            1024 * 1024
        );
    }

    #[test]
    fn a_number_in_range_is_taken() {
        assert_eq!(
            BodyLimitConfig::from_value(Some(" 2097152 "))
                .unwrap()
                .max_bytes,
            2097152
        );
    }

    #[test]
    fn anything_else_stops_startup() {
        for bad in ["not_a_number", "0", "1023", "16777217", "-1", ""] {
            let err = BodyLimitConfig::from_value(Some(bad)).unwrap_err();
            assert!(err.contains("GUARDIAN_MAX_REQUEST_BYTES"), "{bad}: {err}");
        }
    }
}
