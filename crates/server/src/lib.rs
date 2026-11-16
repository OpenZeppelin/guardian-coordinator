pub mod stage;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use chrono::Utc;
use coordinator_core::auth::SessionConfig;
use coordinator_core::auth::handlers::FamilyState;
use coordinator_core::auth::store::AuthStore;
use coordinator_core::family::family_router;
use coordinator_core::health::{HealthConfig, HealthRegistry, ready_router};
use coordinator_core::limits::{RateLimitConfig, RateLimits};
use coordinator_core::metrics::MetricsConfig;
use coordinator_core::operator::allowlist::Allowlist;
use coordinator_core::operator::handlers::{
    MAX_SESSION_TTL_SECS, OperatorConfig, OperatorState, router as operator_router,
};
use coordinator_core::operator::store::OperatorStore;
use coordinator_core::proposals::store::{ProposalLimits, ProposalStore};
use coordinator_core::secret::CredentialUrl;
use coordinator_core::storage::encryption::{self, KeyProvider};
use coordinator_core::storage::{build_pool_with, run_migrations};
use coordinator_core::sweep::{SweepConfig, spawn_auth_sweeper, spawn_proposal_sweeper};
use coordinator_core::{BuildInfo, HttpConfig, StatusState, base_router, http};
use coordinator_evm::config::EvmConfig;
use coordinator_evm::family::EvmFamily;
use coordinator_stellar::config::StellarConfig;
use coordinator_stellar::family::{EntryTtlCheck, StellarFamily};

pub struct AppConfig {
    pub database_url: CredentialUrl,
    pub pool_size: usize,
    pub session: SessionConfig,
    pub http: HttpConfig,
    pub stellar: StellarConfig,
    pub evm: EvmConfig,
    pub health: HealthConfig,
    pub limits: ProposalLimits,
    pub rate_limits: RateLimitConfig,
    pub sweep: Option<SweepConfig>,
    pub operator: Option<OperatorSettings>,
    pub metrics: Option<MetricsConfig>,
    /// Keys for encrypting sensitive columns at rest; `None` stores plaintext.
    pub storage_encryption: Option<KeyProvider>,
}

static RECORDER: std::sync::OnceLock<
    Result<metrics_exporter_prometheus::PrometheusHandle, String>,
> = std::sync::OnceLock::new();

fn recorder() -> Result<metrics_exporter_prometheus::PrometheusHandle, String> {
    RECORDER
        .get_or_init(coordinator_core::metrics::install)
        .clone()
}

#[derive(Debug, Clone)]
pub struct OperatorSettings {
    pub allowlist_path: std::path::PathBuf,
    pub origins: Vec<String>,
    pub session_ttl_secs: i64,
}

pub fn operator_settings_from_env() -> Result<Option<OperatorSettings>, String> {
    let Ok(path) = std::env::var("GUARDIAN_OPERATOR_ALLOWLIST_PATH") else {
        return Ok(None);
    };
    let origins = OperatorConfig::parse_origins(
        &std::env::var("GUARDIAN_OPERATOR_ORIGINS").unwrap_or_default(),
    )
    .map_err(|e| format!("GUARDIAN_OPERATOR_ORIGINS: {e}"))?;
    let session_ttl_secs = match std::env::var("GUARDIAN_OPERATOR_SESSION_TTL_SECS") {
        Ok(raw) => raw
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|v| (300..=MAX_SESSION_TTL_SECS).contains(v))
            .ok_or("GUARDIAN_OPERATOR_SESSION_TTL_SECS must be between 300 and 28800")?,
        Err(_) => MAX_SESSION_TTL_SECS,
    };
    Ok(Some(OperatorSettings {
        allowlist_path: path.into(),
        origins,
        session_ttl_secs,
    }))
}

fn env_u32(name: &str, default: u32) -> Result<u32, String> {
    match std::env::var(name) {
        Ok(raw) => raw
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| format!("{name} must be a positive integer")),
        Err(_) => Ok(default),
    }
}

fn env_flag(name: &str, default: bool) -> Result<bool, String> {
    match std::env::var(name) {
        Err(_) => Ok(default),
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(format!("{name} must be true or false")),
        },
    }
}

/// Active proposals one account may hold (`GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT`,
/// 1 to 10000, default 100). The default equals the list's default page, so
/// an account within it lists in one page.
pub fn max_active_from(lookup: impl Fn(&str) -> Option<String>) -> Result<i64, String> {
    match lookup("GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT") {
        None => Ok(coordinator_core::proposals::handlers::DEFAULT_PROPOSAL_PAGE),
        Some(raw) => raw
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|cap| (1..=10_000).contains(cap))
            .ok_or_else(|| {
                "GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT must be between 1 and 10000".to_string()
            }),
    }
}

/// Connections each task's pool may hold (`GUARDIAN_DB_POOL_MAX_SIZE`, 1 to
/// 256, default 16, as in Guardian outside prod). Each task also opens one
/// connection per sweeper (three) and one for migrations at startup.
pub fn pool_size_from(lookup: impl Fn(&str) -> Option<String>) -> Result<usize, String> {
    match lookup("GUARDIAN_DB_POOL_MAX_SIZE") {
        None => Ok(16),
        Some(raw) => raw
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|size| (1..=256).contains(size))
            .ok_or_else(|| "GUARDIAN_DB_POOL_MAX_SIZE must be between 1 and 256".to_string()),
    }
}

pub fn rate_limits_from_env() -> Result<RateLimitConfig, String> {
    let d = RateLimitConfig::default();
    Ok(RateLimitConfig {
        enabled: env_flag("GUARDIAN_RATE_LIMIT_ENABLED", d.enabled)?,
        burst_per_sec: env_u32("GUARDIAN_RATE_BURST_PER_SEC", d.burst_per_sec)?,
        per_min: env_u32("GUARDIAN_RATE_PER_MIN", d.per_min)?,
        verify_per_min: env_u32("GUARDIAN_RATE_VERIFY_PER_MIN", d.verify_per_min)?,
        register_per_min: env_u32("GUARDIAN_RATE_REGISTER_PER_MIN", d.register_per_min)?,
        register_per_address_per_min: env_u32(
            "GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN",
            d.register_per_address_per_min,
        )?,
        proposal_writes_per_min: env_u32(
            "GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN",
            d.proposal_writes_per_min,
        )?,
        max_replicas: env_u32("GUARDIAN_MAX_REPLICAS", d.max_replicas)?,
    })
}

impl AppConfig {
    pub async fn from_env() -> Result<Self, String> {
        let var = |name: &str| std::env::var(name).map_err(|_| format!("{name} must be set"));
        let insecure = std::env::var("GUARDIAN_INSECURE_COOKIES").as_deref() == Ok("true");
        let stellar = match std::env::var("GUARDIAN_STELLAR_CONFIG") {
            Ok(path) => StellarConfig::from_json(
                &std::fs::read_to_string(&path)
                    .map_err(|e| format!("cannot read GUARDIAN_STELLAR_CONFIG: {e}"))?,
            )?,
            Err(_) => StellarConfig::default(),
        };
        let evm = match std::env::var("GUARDIAN_EVM_CONFIG") {
            Ok(path) => EvmConfig::from_json(
                &std::fs::read_to_string(&path)
                    .map_err(|e| format!("cannot read GUARDIAN_EVM_CONFIG: {e}"))?,
            )?,
            Err(_) => EvmConfig::default(),
        };
        let config = Self {
            database_url: CredentialUrl::new(var("GUARDIAN_DATABASE_URL")?),
            pool_size: pool_size_from(|name| std::env::var(name).ok())?,
            session: SessionConfig::new(var("GUARDIAN_DEPLOYMENT_ID")?, !insecure)?,
            http: HttpConfig::from_env()?,
            stellar,
            evm,
            health: match std::env::var("GUARDIAN_RPC_IDENTITY_RECHECK_SECS") {
                Ok(raw) => {
                    let secs: u64 = raw.parse().map_err(|_| {
                        "GUARDIAN_RPC_IDENTITY_RECHECK_SECS must be a whole number of seconds"
                            .to_string()
                    })?;
                    let defaults = HealthConfig::default();
                    HealthConfig::new(
                        defaults.probe_interval,
                        defaults.max_observation_age,
                        std::time::Duration::from_secs(secs),
                    )
                    .map_err(|e| format!("GUARDIAN_RPC_IDENTITY_RECHECK_SECS: {e}"))?
                }
                Err(_) => HealthConfig::default(),
            },
            rate_limits: rate_limits_from_env()?,
            operator: operator_settings_from_env()?,
            metrics: MetricsConfig::from_env()?,
            storage_encryption: encryption::key_provider_from_env(|name| std::env::var(name).ok())
                .await?,
            sweep: Some(match std::env::var("GUARDIAN_SWEEP_INTERVAL_SECS") {
                Ok(raw) => SweepConfig::new(std::time::Duration::from_secs(raw.parse().map_err(
                    |_| {
                        "GUARDIAN_SWEEP_INTERVAL_SECS must be a whole number of seconds".to_string()
                    },
                )?))
                .map_err(|e| format!("GUARDIAN_SWEEP_INTERVAL_SECS: {e}"))?,
                Err(_) => SweepConfig::default(),
            }),
            limits: ProposalLimits {
                max_active_per_account: Some(max_active_from(|name| std::env::var(name).ok())?),
            },
        };
        let lookup = |name: &str| std::env::var(name).ok();
        if stage::Stage::from_lookup(lookup)? == stage::Stage::Prod {
            let problems = stage::production_problems(&stage::ProductionInputs {
                database_url: config.database_url.expose_secret(),
                secure_cookies: config.session.secure_cookies,
                rate_limits: &config.rate_limits,
                max_replicas_set: lookup("GUARDIAN_MAX_REPLICAS").is_some(),
                networks: config.stellar.networks.len() + config.evm.chains.len(),
                storage_encrypted: config.storage_encryption.is_some(),
                cors_origins: lookup("GUARDIAN_CORS_ALLOWED_ORIGINS"),
                operator_origins: config
                    .operator
                    .as_ref()
                    .and_then(|_| lookup("GUARDIAN_OPERATOR_ORIGINS")),
            });
            if !problems.is_empty() {
                return Err(format!(
                    "{} is prod, and the configuration is not safe for production:\n- {}",
                    stage::STAGE_ENV,
                    problems.join("\n- ")
                ));
            }
        }
        Ok(config)
    }
}

pub async fn build_app(config: AppConfig) -> Result<Router, String> {
    run_migrations(&config.database_url).await?;
    let pool = build_pool_with(
        &config.database_url,
        config.pool_size,
        Some(
            config
                .http
                .request_timeout
                .saturating_sub(std::time::Duration::from_secs(2)),
        ),
    )?;
    let ready = ready_router(pool.clone());
    let refresher_pool = pool.clone();
    let store = AuthStore::new(pool.clone());
    let operator_store = OperatorStore::new(pool.clone());
    let columns = encryption::prepare(&pool, config.storage_encryption).await?;
    if columns.is_enabled() {
        tracing::info!("sensitive columns are encrypted at rest");
    }
    let cursor_key = coordinator_core::cursor::CursorKey::shared(&pool).await?;
    let proposals = ProposalStore::new(pool, config.limits)
        .with_encryption(columns)
        .with_cursor_key(cursor_key);
    let secure_cookies = config.session.secure_cookies;
    let deployment_id = config.session.deployment_id.clone();
    let session = Arc::new(config.session);
    let stellar = Arc::new(StellarFamily::new(config.stellar)?);
    let evm = Arc::new(EvmFamily::new(config.evm)?);
    for check in stellar.check_entry_ttl().await {
        match check {
            EntryTtlCheck::Fits { .. } => {}
            EntryTtlCheck::TooLong { .. } => return Err(check.describe()),
            EntryTtlCheck::NotRead { .. } => tracing::warn!("{}", check.describe()),
        }
    }
    let health = Arc::new(HealthRegistry::new(config.health));
    if let Some(metrics) = &config.metrics {
        let handle = recorder()?;
        let listener = tokio::net::TcpListener::bind(metrics.addr)
            .await
            .map_err(|e| format!("cannot bind the metrics listener: {e}"))?;
        let router = coordinator_core::metrics::router(handle.clone(), metrics);
        tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, router).await {
                tracing::error!(%error, "the metrics listener stopped");
            }
        });
        coordinator_core::metrics::spawn_refresher(health.clone(), refresher_pool.clone(), handle);
    }
    if let Some(sweep) = config.sweep {
        spawn_proposal_sweeper(config.database_url.clone(), sweep, stellar.clone());
        spawn_proposal_sweeper(config.database_url.clone(), sweep, evm.clone());
        spawn_auth_sweeper(config.database_url.clone(), sweep);
    }
    health.spawn_prober(stellar.clone());
    health.spawn_prober(evm.clone());

    let mut domains = BTreeMap::new();
    let stellar_block = stellar.status_block(&session.deployment_id, session.session_ttl.as_secs());
    if !stellar_block.networks.is_empty() {
        domains.insert(
            "stellar",
            serde_json::to_value(stellar_block).map_err(|e| e.to_string())?,
        );
    }
    let evm_block = evm.status_block(&session.deployment_id, session.session_ttl.as_secs());
    if evm_block["networks"]
        .as_array()
        .is_some_and(|networks| !networks.is_empty())
    {
        domains.insert("evm", evm_block);
    }
    let status = StatusState::new(
        BuildInfo {
            version: env!("CARGO_PKG_VERSION"),
            git_commit: option_env!("GUARDIAN_GIT_COMMIT").unwrap_or("unknown"),
        },
        Utc::now(),
        domains,
    )
    .with_health(health);

    let limits = Arc::new(RateLimits::new(config.rate_limits));
    limits.warn_if_disabled();
    let operator_limits = limits.clone();
    let routes = base_router(status)
        .merge(ready)
        .merge(family_router(FamilyState {
            network: stellar,
            store: store.clone(),
            proposals: proposals.clone(),
            config: session.clone(),
            limits: limits.clone(),
        }))
        .merge(family_router(FamilyState {
            network: evm,
            store,
            proposals,
            config: session,
            limits,
        }));
    let operator = match &config.operator {
        Some(settings) => {
            Allowlist::load(&settings.allowlist_path)
                .await
                .map_err(|e| format!("GUARDIAN_OPERATOR_ALLOWLIST_PATH: {e}"))?;
            Some(operator_router(OperatorState {
                store: operator_store,
                config: Arc::new(OperatorConfig {
                    allowlist_path: settings.allowlist_path.clone(),
                    origins: settings.origins.clone(),
                    session_ttl: chrono::Duration::seconds(settings.session_ttl_secs),
                    secure_cookies,
                    deployment_id: deployment_id.clone(),
                }),
                limits: operator_limits,
            }))
        }
        None => None,
    };
    Ok(http::finish_with(routes, operator, &config.http))
}

pub fn openapi_documents() -> Vec<(&'static str, String)> {
    let version = env!("CARGO_PKG_VERSION");
    vec![
        (
            "openapi-stellar.json",
            coordinator_core::openapi::family_openapi_json::<StellarFamily>(version) + "\n",
        ),
        (
            "openapi-evm.json",
            coordinator_core::openapi::family_openapi_json::<EvmFamily>(version) + "\n",
        ),
        (
            "openapi-operator.json",
            coordinator_core::openapi::operator_openapi_json(version) + "\n",
        ),
    ]
}

/// Installs logging from `RUST_LOG` and `GUARDIAN_LOG_FORMAT` (`text` by
/// default, `json` under `GUARDIAN_ENV=prod`). HTTP-client and AWS SDK internals are
/// never logged; see `guardian_logging::SILENCED_TARGETS`.
pub fn init_logging() -> Result<(), String> {
    let settings = log_settings(|name| std::env::var(name).ok())?;
    guardian_logging::init(&settings).map_err(|e| e.to_string())
}

/// `text` by default, `json` when `GUARDIAN_ENV=prod`.
pub fn log_settings(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<guardian_logging::LogSettings, String> {
    let default = stage::Stage::from_lookup(&lookup)?.default_log_format();
    guardian_logging::LogSettings::from_lookup(lookup, default).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn http_client_logs_stay_off_even_at_trace() {
        use tracing_subscriber::layer::SubscriberExt;
        for (rust_log, format) in [
            (Some("trace"), "text"),
            (Some("hyper_util=trace,info"), "json"),
            (
                Some(
                    "reqwest::connect=trace,hyper_util::client::legacy=trace,h2::codec=trace,info",
                ),
                "text",
            ),
            (Some("rustls::client=trace,hyper::proto=trace,info"), "json"),
            (None, "text"),
        ] {
            let settings = log_settings(|name| match name {
                "RUST_LOG" => rust_log.map(str::to_string),
                "GUARDIAN_LOG_FORMAT" => Some(format.to_string()),
                _ => None,
            })
            .unwrap();
            let captured = Captured::default();
            let writer = captured.clone();
            let mut settings = settings;
            settings.ansi = false;
            let layer =
                guardian_logging::layer::<tracing_subscriber::Registry, _>(&settings, move || {
                    writer.clone()
                })
                .unwrap();
            tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
                tracing::error!(target: "hyper", "http://secret-host:1/");
                tracing::error!(target: "hyper::proto::h1", "http://secret-host:1/");
                tracing::error!(target: "hyper_util::client::legacy::pool", "http://secret-host:1/");
                tracing::error!(target: "reqwest::connect", "http://secret-host:2/");
                tracing::error!(target: "h2::codec", "http://secret-host:3/");
                tracing::error!(target: "rustls::client", "http://secret-host:4/");
                tracing::error!(target: "aws_sigv4::http_request", "secret-host canonical request");
                tracing::error!(target: "aws_smithy_runtime::client", "secret-host secret id");
                tracing::info!(target: "coordinator_server", "kept line");
            });
            let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
            assert!(!text.contains("secret-host"), "{rust_log:?}: {text}");
            assert!(text.contains("kept line"), "{rust_log:?}: {text}");
            assert!(
                !text.contains('\u{1b}'),
                "no color codes in collected logs: {text:?}"
            );
        }
    }

    #[test]
    fn active_proposals_are_capped_by_default() {
        let with = |v: &'static str| {
            move |name: &str| {
                (name == "GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT").then(|| v.to_string())
            }
        };
        assert_eq!(max_active_from(|_| None), Ok(100));
        assert_eq!(max_active_from(with("250")), Ok(250));
        for bad in ["0", "10001", "none"] {
            assert!(max_active_from(with(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_pool_size_is_bounded() {
        let with = |v: &'static str| {
            move |name: &str| (name == "GUARDIAN_DB_POOL_MAX_SIZE").then(|| v.to_string())
        };
        assert_eq!(pool_size_from(|_| None), Ok(16));
        assert_eq!(pool_size_from(with(" 40 ")), Ok(40));
        for bad in ["0", "257", "-1", "many"] {
            assert!(pool_size_from(with(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn prod_logs_json_unless_told_otherwise() {
        let env = |format: Option<&'static str>| {
            move |name: &str| match name {
                "GUARDIAN_ENV" => Some("prod".to_string()),
                "GUARDIAN_LOG_FORMAT" => format.map(str::to_string),
                _ => None,
            }
        };
        assert_eq!(
            log_settings(env(None)).unwrap().format,
            guardian_logging::LogFormat::Json
        );
        assert_eq!(
            log_settings(env(Some("text"))).unwrap().format,
            guardian_logging::LogFormat::Text
        );
    }

    #[test]
    fn an_unknown_log_format_stops_startup() {
        let err = log_settings(|name| (name == "GUARDIAN_LOG_FORMAT").then(|| "jsno".to_string()))
            .unwrap_err();
        assert!(err.contains("GUARDIAN_LOG_FORMAT"), "{err}");
    }
}
