use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use chrono::Utc;
use coordinator_core::auth::SessionConfig;
use coordinator_core::auth::handlers::FamilyState;
use coordinator_core::auth::store::AuthStore;
use coordinator_core::family::family_router;
use coordinator_core::health::{HealthConfig, HealthRegistry, ready_router};
use coordinator_core::proposals::store::{ProposalLimits, ProposalStore};
use coordinator_core::secret::CredentialUrl;
use coordinator_core::storage::{build_pool, run_migrations};
use coordinator_core::{BuildInfo, HttpConfig, StatusState, base_router, http};
use coordinator_evm::config::EvmConfig;
use coordinator_evm::family::EvmFamily;
use coordinator_stellar::config::StellarConfig;
use coordinator_stellar::family::StellarFamily;

pub struct AppConfig {
    pub database_url: CredentialUrl,
    pub pool_size: usize,
    pub session: SessionConfig,
    pub http: HttpConfig,
    pub stellar: StellarConfig,
    pub evm: EvmConfig,
    pub health: HealthConfig,
    pub limits: ProposalLimits,
}

impl AppConfig {
    pub fn from_env() -> Result<Self, String> {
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
        Ok(Self {
            database_url: CredentialUrl::new(var("GUARDIAN_DATABASE_URL")?),
            pool_size: 16,
            session: SessionConfig::new(var("GUARDIAN_DEPLOYMENT_ID")?, !insecure)?,
            http: HttpConfig::from_env()?,
            stellar,
            evm,
            health: HealthConfig::default(),
            limits: ProposalLimits {
                max_active_per_account: match std::env::var(
                    "GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT",
                ) {
                    Ok(raw) => Some(raw.parse().map_err(|_| {
                        "GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT must be an integer".to_string()
                    })?),
                    Err(_) => None,
                },
            },
        })
    }
}

pub async fn build_app(config: AppConfig) -> Result<Router, String> {
    run_migrations(&config.database_url).await?;
    let pool = build_pool(&config.database_url, config.pool_size)?;
    let ready = ready_router(pool.clone());
    let store = AuthStore::new(pool.clone());
    let proposals = ProposalStore::new(pool, config.limits);
    let session = Arc::new(config.session);
    let stellar = Arc::new(StellarFamily::new(config.stellar)?);
    let evm = Arc::new(EvmFamily::new(config.evm)?);
    let health = Arc::new(HealthRegistry::new(config.health));
    health.spawn_prober(stellar.clone());
    health.spawn_prober(evm.clone());

    let mut domains = BTreeMap::new();
    domains.insert(
        "stellar",
        serde_json::to_value(
            stellar.status_block(&session.deployment_id, session.session_ttl.as_secs()),
        )
        .map_err(|e| e.to_string())?,
    );
    domains.insert(
        "evm",
        evm.status_block(&session.deployment_id, session.session_ttl.as_secs()),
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

    let routes = base_router(status)
        .merge(ready)
        .merge(family_router(FamilyState {
            network: stellar,
            store: store.clone(),
            proposals: proposals.clone(),
            config: session.clone(),
        }))
        .merge(family_router(FamilyState {
            network: evm,
            store,
            proposals,
            config: session,
        }));
    Ok(http::finish(routes, &config.http))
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
    ]
}
