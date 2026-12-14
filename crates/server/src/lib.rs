pub mod stage;

#[cfg(not(any(feature = "stellar", feature = "evm")))]
compile_error!("build at least one network family: enable the `stellar` or `evm` feature");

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
#[cfg(feature = "evm")]
use coordinator_evm::{config::EvmConfig, family::EvmFamily};
use coordinator_network_api::Family;
#[cfg(feature = "stellar")]
use coordinator_stellar::{config::StellarConfig, family::StellarFamily};

pub struct AppConfig {
    pub database_url: CredentialUrl,
    pub pool_size: usize,
    pub session: SessionConfig,
    pub http: HttpConfig,
    /// `None` leaves the family off: no routes, no prober, no sweeper.
    #[cfg(feature = "stellar")]
    pub stellar: Option<StellarConfig>,
    #[cfg(feature = "evm")]
    pub evm: Option<EvmConfig>,
    pub health: HealthConfig,
    pub limits: ProposalLimits,
    pub rate_limits: RateLimitConfig,
    pub sweep: Option<SweepConfig>,
    pub operator: Option<OperatorSettings>,
    pub metrics: Option<MetricsConfig>,
    /// Keys for encrypting sensitive columns at rest; `None` stores plaintext.
    pub storage_encryption: Option<KeyProvider>,
}

/// Every family the coordinator knows, compiled into this build or not, with
/// the variable naming its configuration file. A build refuses the variable
/// of a family it does not contain instead of ignoring it.
pub const KNOWN_FAMILIES: [(&str, &str); 2] = [
    ("stellar", "GUARDIAN_STELLAR_CONFIG"),
    ("evm", "GUARDIAN_EVM_CONFIG"),
];

/// The families compiled into this build.
pub fn compiled_families() -> Vec<&'static str> {
    vec![
        #[cfg(feature = "stellar")]
        <StellarFamily as coordinator_network_api::Network>::FAMILY,
        #[cfg(feature = "evm")]
        <EvmFamily as coordinator_network_api::Network>::FAMILY,
    ]
}

/// Refuses the configuration variable of a known family this build does not
/// contain.
pub fn refuse_uncompiled_families(lookup: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let compiled = compiled_families();
    for (family, variable) in KNOWN_FAMILIES {
        if lookup(variable).is_some() && !compiled.contains(&family) {
            return Err(format!(
                "{variable} is set, but this build has no {family} family (built with: {})",
                compiled.join(", ")
            ));
        }
    }
    Ok(())
}

/// Reads the family's configuration file when its variable is set; `None`
/// leaves the family off. A file that names no network is refused.
pub fn load_family<F: Family>(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Option<F::Config>, String> {
    let Some(path) = lookup(F::CONFIG_VAR) else {
        return Ok(None);
    };
    let json = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", F::CONFIG_VAR))?;
    let config = F::parse_config(&json)?;
    if F::network_count(&config) == 0 {
        return Err(format!(
            "{} names no network; leave it unset to turn the {} family off",
            F::CONFIG_VAR,
            F::FAMILY
        ));
    }
    Ok(Some(config))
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
        proposal_writes_per_address_per_min: env_u32(
            "GUARDIAN_RATE_PROPOSAL_WRITES_PER_ADDRESS_PER_MIN",
            d.proposal_writes_per_address_per_min,
        )?,
        max_replicas: env_u32("GUARDIAN_MAX_REPLICAS", d.max_replicas)?,
    })
}

impl AppConfig {
    pub async fn from_env() -> Result<Self, String> {
        let var = |name: &str| std::env::var(name).map_err(|_| format!("{name} must be set"));
        // A boolean like the others: a value that is neither true nor false
        // stops startup instead of being read as "secure".
        let insecure = env_flag("GUARDIAN_INSECURE_COOKIES", false)?;
        refuse_uncompiled_families(|name| std::env::var(name).ok())?;
        let config = Self {
            database_url: CredentialUrl::new(var("GUARDIAN_DATABASE_URL")?),
            pool_size: pool_size_from(|name| std::env::var(name).ok())?,
            session: SessionConfig::new(var("GUARDIAN_DEPLOYMENT_ID")?, !insecure)?
                .with_limits(|name| std::env::var(name).ok())?,
            http: HttpConfig::from_env()?,
            #[cfg(feature = "stellar")]
            stellar: load_family::<StellarFamily>(|name| std::env::var(name).ok())?,
            #[cfg(feature = "evm")]
            evm: load_family::<EvmFamily>(|name| std::env::var(name).ok())?,
            health: match std::env::var("GUARDIAN_RPC_IDENTITY_RECHECK_SECS") {
                Ok(raw) => {
                    let secs: u64 = raw.trim().parse().map_err(|_| {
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
                Ok(raw) => SweepConfig::new(std::time::Duration::from_secs(
                    raw.trim().parse().map_err(|_| {
                        "GUARDIAN_SWEEP_INTERVAL_SECS must be a whole number of seconds".to_string()
                    })?,
                ))
                .map_err(|e| format!("GUARDIAN_SWEEP_INTERVAL_SECS: {e}"))?,
                Err(_) => SweepConfig::default(),
            }),
            limits: ProposalLimits {
                max_active_per_account: Some(max_active_from(|name| std::env::var(name).ok())?),
                observation_page: None,
            },
        };
        let lookup = |name: &str| std::env::var(name).ok();
        if stage::Stage::from_lookup(lookup)? == stage::Stage::Prod {
            let problems = stage::production_problems(&stage::ProductionInputs {
                database_url: config.database_url.expose_secret(),
                secure_cookies: config.session.secure_cookies,
                rate_limits: &config.rate_limits,
                max_replicas_set: lookup("GUARDIAN_MAX_REPLICAS").is_some(),
                networks: config.network_count(),
                storage_encrypted: config.storage_encryption.is_some(),
                cors_origins: lookup("GUARDIAN_CORS_ALLOWED_ORIGINS"),
                operator_origins: config
                    .operator
                    .as_ref()
                    .and_then(|_| lookup("GUARDIAN_OPERATOR_ORIGINS")),
                operator_enabled: config.operator.is_some(),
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

impl AppConfig {
    /// Networks across the configured families.
    pub fn network_count(&self) -> usize {
        #[allow(unused_mut)]
        let mut count = 0;
        #[cfg(feature = "stellar")]
        {
            count += self
                .stellar
                .as_ref()
                .map_or(0, StellarFamily::network_count);
        }
        #[cfg(feature = "evm")]
        {
            count += self.evm.as_ref().map_or(0, EvmFamily::network_count);
        }
        count
    }
}

/// A configured family, built and checked, with its `/status` block.
struct Prepared<F> {
    family: Arc<F>,
    status: serde_json::Value,
}

/// Builds a configured family, runs its startup check and renders its
/// `/status` block, starting nothing, so a family that fails leaves no task
/// of another one running.
async fn prepare<F: Family>(
    config: Option<F::Config>,
    session: &SessionConfig,
) -> Result<Option<Prepared<F>>, String> {
    let Some(config) = config else {
        return Ok(None);
    };
    let family = F::from_config(config)?;
    family.startup_check().await?;
    let status = family.status_json(&session.deployment_id, session.session_ttl.as_secs())?;
    Ok(Some(Prepared {
        family: Arc::new(family),
        status,
    }))
}

/// What every family shares when it is mounted.
struct Mounting<'a> {
    store: &'a AuthStore,
    proposals: &'a ProposalStore,
    session: &'a Arc<SessionConfig>,
    limits: &'a Arc<RateLimits>,
    health: &'a Arc<HealthRegistry>,
    sweep: Option<SweepConfig>,
    database_url: &'a CredentialUrl,
    domains: BTreeMap<&'static str, serde_json::Value>,
    routers: Vec<Router>,
    serving: Vec<String>,
}

impl Mounting<'_> {
    /// Starts one prepared family: its sweeper, prober, `/status` block and
    /// routes. An unconfigured family gets none of them, so its paths answer
    /// `404 not_found`.
    fn start<F: Family>(&mut self, prepared: Option<Prepared<F>>) {
        let Some(Prepared { family, status }) = prepared else {
            return;
        };
        self.domains.insert(F::FAMILY, status);
        if let Some(sweep) = self.sweep {
            spawn_proposal_sweeper(self.database_url.clone(), sweep, family.clone());
        }
        self.health.spawn_prober(family.clone());
        let networks = family.networks();
        self.serving
            .push(format!("{} ({})", F::FAMILY, networks.join(", ")));
        self.routers.push(family_router(FamilyState {
            network: family,
            store: self.store.clone(),
            proposals: self.proposals.clone(),
            config: self.session.clone(),
            limits: self.limits.clone(),
        }));
    }
}

pub async fn build_app(config: AppConfig) -> Result<Router, String> {
    // Checked before anything is spawned, so a bad allowlist leaves no task.
    if let Some(settings) = &config.operator {
        Allowlist::load(&settings.allowlist_path)
            .await
            .map_err(|e| format!("GUARDIAN_OPERATOR_ALLOWLIST_PATH: {e}"))?;
    }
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
    // Both stores issue challenges on this pool, so they share one budget.
    let gates = coordinator_core::storage::IssuingGates::new(&pool);
    let store = AuthStore::with_gates(pool.clone(), &gates);
    let operator_store = OperatorStore::with_gates(pool.clone(), &gates);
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
    #[cfg(feature = "stellar")]
    let stellar = prepare::<StellarFamily>(config.stellar, &session).await?;
    #[cfg(feature = "evm")]
    let evm = prepare::<EvmFamily>(config.evm, &session).await?;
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
        spawn_auth_sweeper(config.database_url.clone(), sweep);
    }
    let limits = Arc::new(RateLimits::new(config.rate_limits));
    limits.warn_if_disabled();

    let mut mounting = Mounting {
        store: &store,
        proposals: &proposals,
        session: &session,
        limits: &limits,
        health: &health,
        sweep: config.sweep,
        database_url: &config.database_url,
        domains: BTreeMap::new(),
        routers: Vec::new(),
        serving: Vec::new(),
    };
    #[cfg(feature = "stellar")]
    mounting.start(stellar);
    #[cfg(feature = "evm")]
    mounting.start(evm);
    let Mounting {
        domains,
        routers,
        serving,
        ..
    } = mounting;
    tracing::info!(
        compiled = %compiled_families().join(", "),
        serving = %serving.join("; "),
        "network families"
    );

    let status = StatusState::new(
        BuildInfo {
            version: env!("CARGO_PKG_VERSION"),
            git_commit: option_env!("GUARDIAN_GIT_COMMIT").unwrap_or("unknown"),
        },
        Utc::now(),
        domains,
    )
    .with_health(health);

    let operator_limits = limits.clone();
    let routes = routers
        .into_iter()
        .fold(base_router(status).merge(ready), Router::merge);
    let operator = config.operator.as_ref().map(|settings| {
        operator_router(OperatorState {
            store: operator_store,
            config: Arc::new(OperatorConfig {
                allowlist_path: settings.allowlist_path.clone(),
                origins: settings.origins.clone(),
                session_ttl: chrono::Duration::seconds(settings.session_ttl_secs),
                secure_cookies,
                deployment_id: deployment_id.clone(),
            }),
            limits: operator_limits,
        })
    });
    Ok(http::finish_with(routes, operator, &config.http))
}

pub fn openapi_documents() -> Vec<(&'static str, String)> {
    let version = env!("CARGO_PKG_VERSION");
    vec![
        #[cfg(feature = "stellar")]
        (
            "openapi-stellar.json",
            coordinator_core::openapi::family_openapi_json::<StellarFamily>(version) + "\n",
        ),
        #[cfg(feature = "evm")]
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

/// Logs panics through tracing, so in prod they are JSON lines like every
/// other log line (Logs Insights and the error-log alarm see them) instead of
/// the default hook's plain text on stderr.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic with a non-string payload".to_owned());
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        tracing::error!(panic = %message, %location, "panic");
    }));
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

    #[allow(unused_imports)]
    use coordinator_network_api::Network;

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
    fn every_compiled_family_is_a_known_family() {
        #[cfg(feature = "stellar")]
        assert!(KNOWN_FAMILIES.contains(&(StellarFamily::FAMILY, StellarFamily::CONFIG_VAR)));
        #[cfg(feature = "evm")]
        assert!(KNOWN_FAMILIES.contains(&(EvmFamily::FAMILY, EvmFamily::CONFIG_VAR)));
        assert!(!compiled_families().is_empty());
    }

    #[test]
    fn a_family_this_build_lacks_is_refused_not_ignored() {
        let compiled = compiled_families();
        for (family, variable) in KNOWN_FAMILIES {
            let result = refuse_uncompiled_families(|name| (name == variable).then(String::new));
            if compiled.contains(&family) {
                assert_eq!(result, Ok(()), "{family}");
            } else {
                let err = result.unwrap_err();
                assert!(err.contains(variable) && err.contains(family), "{err}");
            }
        }
        assert_eq!(refuse_uncompiled_families(|_| None), Ok(()));
    }

    fn config_file(contents: &str) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "coordinator-family-{}-{}.json",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn load_from<F: Family>(contents: Option<&str>) -> Result<Option<F::Config>, String> {
        let path = contents.map(config_file);
        let result = load_family::<F>(|name| {
            (name == F::CONFIG_VAR)
                .then(|| path.as_ref().map(|p| p.display().to_string()))
                .flatten()
        });
        if let Some(path) = path {
            std::fs::remove_file(path).unwrap();
        }
        result
    }

    #[cfg(feature = "stellar")]
    #[test]
    fn stellar_is_off_without_a_file_and_refuses_an_empty_one() {
        assert!(load_from::<StellarFamily>(None).unwrap().is_none());
        let err = load_from::<StellarFamily>(Some(r#"{"networks": []}"#)).unwrap_err();
        assert!(
            err.contains("GUARDIAN_STELLAR_CONFIG names no network"),
            "{err}"
        );
    }

    #[cfg(feature = "evm")]
    #[test]
    fn evm_is_off_without_a_file_and_refuses_an_empty_one() {
        assert!(load_from::<EvmFamily>(None).unwrap().is_none());
        let err = load_from::<EvmFamily>(Some(r#"{"chains": []}"#)).unwrap_err();
        assert!(
            err.contains("GUARDIAN_EVM_CONFIG names no network"),
            "{err}"
        );
        let one = load_from::<EvmFamily>(Some(
            r#"{"chains": [{"chain_id": 1, "rpc_urls": ["https://rpc.example"], "entrypoint": "0x0000000071727de22e5e9d8baf0edac6f37da032"}]}"#,
        ))
        .unwrap()
        .unwrap();
        assert_eq!(EvmFamily::network_count(&one), 1);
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
