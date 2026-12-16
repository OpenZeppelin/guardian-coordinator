//! `GUARDIAN_ENV=prod`: production defaults and the settings a production
//! server refuses to start with. The variable name and the `prod` value match
//! Guardian's.

use coordinator_core::limits::RateLimitConfig;
use coordinator_core::storage::tls::{TlsPlan, VerifyLevel, parse_tls_plan};

pub const STAGE_ENV: &str = "GUARDIAN_ENV";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Dev,
    Prod,
}

impl Stage {
    /// `prod` or `dev` (case-insensitive); unset or blank is `dev`. Anything
    /// else is an error, so a typo such as `production` cannot silently turn
    /// the production checks off.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        match lookup(STAGE_ENV) {
            None => Ok(Stage::Dev),
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "" | "dev" => Ok(Stage::Dev),
                "prod" => Ok(Stage::Prod),
                _ => Err(format!(
                    "{STAGE_ENV} must be prod or dev, not {:?}",
                    raw.chars().take(32).collect::<String>()
                )),
            },
        }
    }

    pub fn default_log_format(self) -> guardian_logging::LogFormat {
        match self {
            Stage::Dev => guardian_logging::LogFormat::Text,
            Stage::Prod => guardian_logging::LogFormat::Json,
        }
    }
}

/// What the production checks look at, taken from the parsed configuration
/// and from the raw environment where the parsed form has lost it.
pub struct ProductionInputs<'a> {
    pub database_url: &'a str,
    pub secure_cookies: bool,
    pub rate_limits: &'a RateLimitConfig,
    pub max_replicas_set: bool,
    pub networks: usize,
    pub storage_encrypted: bool,
    pub cors_origins: Option<String>,
    /// Only when the operator API is on.
    pub operator_origins: Option<String>,
    pub operator_enabled: bool,
}

/// Every reason a production server must not start; empty when it may.
pub fn production_problems(inputs: &ProductionInputs<'_>) -> Vec<String> {
    let mut problems = Vec::new();
    match parse_tls_plan(inputs.database_url) {
        Ok(TlsPlan::Verify {
            level: VerifyLevel::Full,
            ..
        }) => {}
        Ok(_) => problems.push(
            "GUARDIAN_DATABASE_URL must use sslmode=verify-full with sslrootcert".to_string(),
        ),
        // The ordinary startup path reports the parse error itself.
        Err(_) => {}
    }
    if !inputs.secure_cookies {
        problems.push("GUARDIAN_INSECURE_COOKIES must not be true".to_string());
    }
    let limits = inputs.rate_limits;
    if !limits.enabled {
        problems.push("GUARDIAN_RATE_LIMIT_ENABLED must not be false".to_string());
    }
    if !inputs.max_replicas_set {
        problems.push(
            "GUARDIAN_MAX_REPLICAS must be set to the most tasks that can run (the autoscaling maximum); rate limits are divided by it"
                .to_string(),
        );
    }
    for (name, value) in [
        ("GUARDIAN_RATE_BURST_PER_SEC", limits.burst_per_sec),
        ("GUARDIAN_RATE_PER_MIN", limits.per_min),
        ("GUARDIAN_RATE_VERIFY_PER_MIN", limits.verify_per_min),
        ("GUARDIAN_RATE_REGISTER_PER_MIN", limits.register_per_min),
        (
            "GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN",
            limits.register_per_address_per_min,
        ),
        (
            "GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN",
            limits.proposal_writes_per_min,
        ),
        (
            "GUARDIAN_RATE_PROPOSAL_WRITES_PER_ADDRESS_PER_MIN",
            limits.proposal_writes_per_address_per_min,
        ),
        (
            "the operator challenges per client",
            // Without the operator API there is no such limit to share.
            if inputs.operator_enabled {
                u32::try_from(coordinator_core::operator::store::CHALLENGES_PER_CLIENT)
                    .unwrap_or(u32::MAX)
            } else {
                u32::MAX
            },
        ),
    ] {
        if limits.enabled && value < limits.max_replicas {
            problems.push(format!(
                "{name} ({value}) is below GUARDIAN_MAX_REPLICAS ({}): each task would still allow one, so the stack would allow more than the limit",
                limits.max_replicas
            ));
        }
    }
    if inputs.networks == 0 {
        let variables: Vec<&str> = crate::KNOWN_FAMILIES
            .iter()
            .map(|(_, variable)| *variable)
            .collect();
        problems.push(format!(
            "no network is configured ({})",
            variables.join(", ")
        ));
    }
    if !inputs.storage_encrypted {
        problems.push(
            "storage encryption must be configured (GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID, _KEY_FILE or _KEY)"
                .to_string(),
        );
    }
    // Unset, any web page could make its visitors' browsers call the API and
    // read the answers. An empty value is refused before this check.
    if inputs.cors_origins.is_none() {
        problems.push(
            "GUARDIAN_CORS_ALLOWED_ORIGINS must be set to the https origins of the browser apps that call the API (with none, the coordinator's own public origin); unset allows any origin"
                .to_string(),
        );
    }
    for (name, raw) in [
        ("GUARDIAN_CORS_ALLOWED_ORIGINS", &inputs.cors_origins),
        ("GUARDIAN_OPERATOR_ORIGINS", &inputs.operator_origins),
    ] {
        let plain: Vec<&str> = raw
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|origin| {
                !origin.is_empty() && !origin.to_ascii_lowercase().starts_with("https://")
            })
            .collect();
        if !plain.is_empty() {
            problems.push(format!(
                "{name} may list only https origins, not {}",
                plain.join(", ")
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_URL: &str = "postgres://u:p@db.example:5432/app?sslmode=verify-full&sslrootcert=/etc/guardian/tls/rds-ca.pem";

    fn limits() -> RateLimitConfig {
        RateLimitConfig {
            max_replicas: 4,
            ..RateLimitConfig::default()
        }
    }

    fn good(limits: &RateLimitConfig) -> ProductionInputs<'_> {
        ProductionInputs {
            database_url: GOOD_URL,
            secure_cookies: true,
            rate_limits: limits,
            max_replicas_set: true,
            networks: 2,
            storage_encrypted: true,
            cors_origins: Some("https://wallet.example".into()),
            operator_origins: None,
            operator_enabled: true,
        }
    }

    #[test]
    fn a_production_configuration_passes() {
        let l = limits();
        assert!(production_problems(&good(&l)).is_empty());
    }

    #[test]
    fn every_unsafe_setting_is_reported_at_once() {
        let mut l = limits();
        l.enabled = false;
        let mut inputs = good(&l);
        inputs.database_url = "postgres://u:p@db.example:5432/app?sslmode=require";
        inputs.secure_cookies = false;
        inputs.max_replicas_set = false;
        inputs.networks = 0;
        inputs.storage_encrypted = false;
        inputs.cors_origins = Some("https://ok.example, http://plain.example".into());
        inputs.operator_origins = Some("http://ops.example".into());
        let problems = production_problems(&inputs);
        for expected in [
            "verify-full",
            "INSECURE_COOKIES",
            "RATE_LIMIT_ENABLED",
            "MAX_REPLICAS must be set",
            "no network",
            "storage encryption",
            "http://plain.example",
            "http://ops.example",
        ] {
            assert!(
                problems.iter().any(|p| p.contains(expected)),
                "{expected} missing from {problems:?}"
            );
        }
        assert!(!problems.iter().any(|p| p.contains("ok.example")));
    }

    #[test]
    fn unset_cors_origins_are_refused() {
        let l = limits();
        let mut inputs = good(&l);
        inputs.cors_origins = None;
        let problems = production_problems(&inputs);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].starts_with("GUARDIAN_CORS_ALLOWED_ORIGINS must be set"),
            "{problems:?}"
        );
    }

    #[test]
    fn an_https_origin_in_capitals_is_https() {
        let l = limits();
        let mut inputs = good(&l);
        inputs.cors_origins = Some("HTTPS://wallet.example".into());
        inputs.operator_origins = Some("Https://ops.example".into());
        assert!(production_problems(&inputs).is_empty());
    }

    #[test]
    fn more_replicas_than_operator_challenges_are_refused() {
        let mut l = limits();
        l.max_replicas = 65;
        l.burst_per_sec = 1_000;
        l.per_min = 1_000;
        l.verify_per_min = 1_000;
        l.register_per_min = 1_000;
        l.register_per_address_per_min = 1_000;
        l.proposal_writes_per_min = 1_000;
        l.proposal_writes_per_address_per_min = 1_000;
        let problems = production_problems(&good(&l));
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("operator challenges"), "{problems:?}");
        let mut without_operators = good(&l);
        without_operators.operator_enabled = false;
        assert!(production_problems(&without_operators).is_empty());
    }

    #[test]
    fn verify_ca_and_a_url_without_tls_are_refused() {
        let l = limits();
        for url in [
            "postgres://u:p@db.example/app",
            "postgres://u:p@db.example/app?sslmode=verify-ca&sslrootcert=/ca.pem",
        ] {
            let mut inputs = good(&l);
            inputs.database_url = url;
            assert_eq!(production_problems(&inputs).len(), 1, "{url}");
        }
    }

    #[test]
    fn a_limit_below_the_replica_count_is_refused() {
        let mut l = limits();
        l.max_replicas = 20;
        let problems = production_problems(&good(&l));
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("GUARDIAN_RATE_VERIFY_PER_MIN (10)")),
            "{problems:?}"
        );
    }

    #[test]
    fn the_stage_is_strict() {
        let at = |v: &'static str| move |name: &str| (name == STAGE_ENV).then(|| v.to_string());
        assert_eq!(Stage::from_lookup(|_| None), Ok(Stage::Dev));
        assert_eq!(Stage::from_lookup(at(" PROD ")), Ok(Stage::Prod));
        assert_eq!(Stage::from_lookup(at("")), Ok(Stage::Dev));
        assert!(Stage::from_lookup(at("production")).is_err());
    }
}
