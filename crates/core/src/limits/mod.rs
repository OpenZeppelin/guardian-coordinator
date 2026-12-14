mod cooldown;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::extract::{MatchedPath, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use coordinator_network_api::CommonError;

pub use window::WindowLimiter;

use cooldown::Cooldowns;

use crate::auth::handlers::ClientKey;
use crate::error::ApiError;

pub const SHARED_KEY: &str = "unknown";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitConfig {
    pub enabled: bool,
    pub burst_per_sec: u32,
    pub per_min: u32,
    pub verify_per_min: u32,
    pub register_per_min: u32,
    /// Registrations per client address, whatever the session or account:
    /// each registration reads the chain, and sessions are free to create.
    pub register_per_address_per_min: u32,
    pub proposal_writes_per_min: u32,
    /// Proposal creates and approvals per client address, whatever the
    /// session: on EVM a create reads the chain before it checks membership,
    /// and sessions are free to create.
    pub proposal_writes_per_address_per_min: u32,
    pub max_replicas: u32,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            burst_per_sec: 200,
            per_min: 5_000,
            verify_per_min: 10,
            register_per_min: 10,
            register_per_address_per_min: 30,
            proposal_writes_per_min: 60,
            proposal_writes_per_address_per_min: 180,
            max_replicas: 1,
        }
    }
}

impl RateLimitConfig {
    pub fn share(&self, limit: u32) -> u32 {
        (limit / self.max_replicas.max(1)).max(1)
    }

    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }
}

#[derive(Debug)]
pub struct RateLimits {
    enabled: bool,
    burst: WindowLimiter,
    sustained: WindowLimiter,
    verify: WindowLimiter,
    /// Operator verify, apart from `verify`: it is limited before any lookup,
    /// so its keys (any well-formed public key) are client-chosen, and a
    /// flood of them in a shared table would evict family verify windows.
    operator_verify: WindowLimiter,
    register_session: WindowLimiter,
    register_account: WindowLimiter,
    register_address: WindowLimiter,
    proposal_writes: WindowLimiter,
    proposal_writes_address: WindowLimiter,
    /// Operator challenges per client, listed key or not (CHALLENGES_PER_CLIENT
    /// over the challenge lifetime, as the store's cap for listed keys).
    operator_challenges: WindowLimiter,
    /// Accounts whose last prune of inactive proposals, of several pages,
    /// left the create refused.
    fruitless_prunes: WindowLimiter,
    /// Clients the challenge store refused at their per-client cap.
    challenge_cooldowns: Cooldowns,
    shared_key_logged: std::sync::Mutex<Option<Instant>>,
    warned_disabled: AtomicBool,
}

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
/// After a prune of several pages that left the create refused (whether or
/// not it removed proposals), the same account is not pruned again for this
/// long: a create at the cap then fails fast instead of reading every stored
/// proposal of the account from the chain again. Applies whether or not rate
/// limiting is enabled.
const FRUITLESS_PRUNE_PAUSE: Duration = Duration::from_secs(30);
/// After the store refuses a family challenge because the client holds its
/// most open challenges, the client's next requests are refused here for the
/// store's retry time but at most this long, instead of each taking the
/// deployment-wide issue lock only to be refused. Short, because the client
/// frees a slot by logging in. Only a refusal starts one: a fixed count per
/// window would refuse an office behind one address that logs in all day.
/// Applies whether or not rate limiting is enabled, like the store's caps it
/// stands in for. Per process: each replica learns of a refusal by asking the
/// store once itself.
const CHALLENGE_COOLDOWN: Duration = Duration::from_secs(5);

impl RateLimits {
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            enabled: config.enabled,
            burst: WindowLimiter::new(config.share(config.burst_per_sec), SECOND),
            sustained: WindowLimiter::new(config.share(config.per_min), MINUTE),
            verify: WindowLimiter::new(config.share(config.verify_per_min), MINUTE),
            operator_verify: WindowLimiter::new(config.share(config.verify_per_min), MINUTE),
            register_session: WindowLimiter::new(config.share(config.register_per_min), MINUTE),
            register_account: WindowLimiter::new(config.share(config.register_per_min), MINUTE),
            register_address: WindowLimiter::new(
                config.share(config.register_per_address_per_min),
                MINUTE,
            ),
            proposal_writes: WindowLimiter::new(
                config.share(config.proposal_writes_per_min),
                MINUTE,
            ),
            proposal_writes_address: WindowLimiter::new(
                config.share(config.proposal_writes_per_address_per_min),
                MINUTE,
            ),
            // The store caps open challenges per client at this number across
            // every task; each task's share keeps the stack under it, so a 429
            // never comes from the store (which only listed keys reach).
            operator_challenges: WindowLimiter::new(
                config.share(
                    u32::try_from(crate::operator::store::CHALLENGES_PER_CLIENT)
                        .unwrap_or(u32::MAX),
                ),
                Duration::from_secs(
                    u64::try_from(crate::operator::handlers::CHALLENGE_TTL_SECS).unwrap_or(300),
                ),
            ),
            fruitless_prunes: WindowLimiter::new(1, FRUITLESS_PRUNE_PAUSE),
            challenge_cooldowns: Cooldowns::new(CHALLENGE_COOLDOWN, window::MAX_KEYS),
            shared_key_logged: std::sync::Mutex::new(None),
            warned_disabled: AtomicBool::new(false),
        }
    }

    fn apply(
        &self,
        limiter: &WindowLimiter,
        name: &'static str,
        key: &str,
    ) -> Result<(), CommonError> {
        if !self.enabled {
            return Ok(());
        }
        limiter.check(key).map_err(|retry_after_secs| {
            coordinator_network_api::telemetry::rate_limited(name);
            CommonError::RateLimitExceeded { retry_after_secs }
        })
    }

    pub fn check_operator_challenge(&self, client: &ClientKey) -> Result<(), CommonError> {
        self.apply(&self.operator_challenges, "operator_challenge", &client.0)
    }

    /// Refuses a family challenge while the client cools down after the store
    /// refused it at its per-client cap, with the store's retry time left.
    pub fn check_challenge_cooldown(&self, client: &ClientKey) -> Result<(), CommonError> {
        match self.challenge_cooldowns.check_at(&client.0, Instant::now()) {
            None => Ok(()),
            Some(retry_after_secs) => {
                coordinator_network_api::telemetry::rate_limited("challenge_cooldown");
                Err(CommonError::RateLimitExceeded { retry_after_secs })
            }
        }
    }

    /// Records that the store refused the client at its per-client cap.
    pub fn challenge_cap_reached(&self, client: &ClientKey, retry_after_secs: u32) {
        self.challenge_cooldowns
            .start_at(&client.0, retry_after_secs, Instant::now());
    }

    /// The client's challenge cooldown, for the challenge store to check
    /// once a request holds its turn and to start at a refusal.
    pub fn challenge_cooldown<'a>(&'a self, client: &'a ClientKey) -> ChallengeCooldown<'a> {
        ChallengeCooldown {
            limits: self,
            client,
        }
    }

    /// Whether a create at the cap may prune the account's inactive proposals.
    pub fn prune_allowed(&self, account_id: &str) -> bool {
        !self.fruitless_prunes.is_exhausted(account_id)
    }

    /// Records a prune of several pages that left the create refused,
    /// pausing the account's next one.
    pub fn prune_left_create_refused(&self, account_id: &str) {
        let _ = self.fruitless_prunes.check(account_id);
    }

    pub fn warn_if_disabled(&self) {
        if !self.enabled && !self.warned_disabled.swap(true, Ordering::SeqCst) {
            tracing::warn!("rate limiting is disabled (GUARDIAN_RATE_LIMIT_ENABLED)");
        }
    }

    fn note_shared_key(&self) {
        let mut last = self.shared_key_logged.lock().expect("shared key log lock");
        let now = Instant::now();
        if last.is_none_or(|at| now.saturating_duration_since(at) >= MINUTE) {
            *last = Some(now);
            tracing::warn!("a request had no client address; it is limited under one shared key");
        }
    }

    pub fn check_address(&self, client: &ClientKey, route: &str) -> Result<(), CommonError> {
        if client.0 == SHARED_KEY {
            self.note_shared_key();
        }
        self.apply(&self.burst, "burst", &format!("{}|{route}", client.0))?;
        self.apply(&self.sustained, "sustained", &client.0)
    }

    pub fn check_verify(
        &self,
        client: &ClientKey,
        family: &str,
        network: &str,
        signer_id: &str,
    ) -> Result<(), CommonError> {
        self.apply(
            &self.verify,
            "verify",
            &format!("{}|{family}|{network}|{signer_id}", client.0),
        )
    }

    /// Operator verify per client address and public key, in its own table.
    pub fn check_operator_verify(
        &self,
        client: &ClientKey,
        public_key: &str,
    ) -> Result<(), CommonError> {
        self.apply(
            &self.operator_verify,
            "operator_verify",
            &format!("{}|{public_key}", client.0),
        )
    }

    /// The narrower limits go first, the address limit last, for the reason
    /// given at `check_proposal_write`: a session or an account at its own
    /// limit then takes none of the address's slots. A request the address
    /// limit refuses has still been counted by the session and account
    /// limits, as at `check_proposal_write`.
    pub fn check_register(
        &self,
        client: &ClientKey,
        session_id: i64,
        account_id: &str,
    ) -> Result<(), CommonError> {
        self.apply(&self.register_session, "register", &session_id.to_string())?;
        self.apply(
            &self.register_account,
            "register",
            &format!("{}|{account_id}", client.0),
        )?;
        self.apply(&self.register_address, "register_address", &client.0)
    }

    /// The session limit goes first. A limiter counts a request when it lets
    /// it through, so with the address first a session retrying past its own
    /// limit would still use up the address's budget, and every other
    /// session behind that address (an office, a NAT) would get 429. This
    /// way a looping session uses at most its own limit, and a client that
    /// mints fresh sessions is still bound by the address limit. The reverse
    /// does not hold: a request the address limit refuses has already been
    /// counted against its session, whose window can stay used up after the
    /// address's window starts again.
    pub fn check_proposal_write(
        &self,
        client: &ClientKey,
        session_id: i64,
    ) -> Result<(), CommonError> {
        self.apply(
            &self.proposal_writes,
            "proposal_writes",
            &session_id.to_string(),
        )?;
        self.apply(
            &self.proposal_writes_address,
            "proposal_writes_address",
            &client.0,
        )
    }
}

/// One client's challenge cooldown (`RateLimits::challenge_cooldown`).
pub struct ChallengeCooldown<'a> {
    limits: &'a RateLimits,
    client: &'a ClientKey,
}

impl crate::auth::store::ClientCooldown for ChallengeCooldown<'_> {
    fn check(&self) -> Result<(), CommonError> {
        self.limits.check_challenge_cooldown(self.client)
    }

    fn start(&self, retry_after_secs: u32) {
        self.limits
            .challenge_cap_reached(self.client, retry_after_secs);
    }
}

pub async fn address_limit_layer(
    State(limits): State<std::sync::Arc<RateLimits>>,
    request: Request,
    next: Next,
) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_default();
    let client = request
        .extensions()
        .get::<ClientKey>()
        .cloned()
        .unwrap_or_else(|| ClientKey(SHARED_KEY.into()));
    match limits.check_address(&client, &route) {
        Ok(()) => next.run(request).await,
        Err(error) => ApiError::from(error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: &str) -> ClientKey {
        ClientKey(k.into())
    }

    #[test]
    fn replicas_share_a_limit_but_never_below_one() {
        let config = RateLimitConfig {
            max_replicas: 4,
            ..RateLimitConfig::default()
        };
        assert_eq!(config.share(5_000), 1_250);
        assert_eq!(config.share(3), 1);
    }

    #[test]
    fn operator_challenges_are_a_per_task_share_of_the_store_cap() {
        let limits = RateLimits::new(RateLimitConfig {
            max_replicas: 4,
            ..RateLimitConfig::default()
        });
        let client = key("203.0.113.9");
        for _ in 0..16 {
            limits.check_operator_challenge(&client).unwrap();
        }
        assert!(limits.check_operator_challenge(&client).is_err());
    }

    #[test]
    fn verify_is_keyed_by_address_and_signer_never_signer_alone() {
        let limits = RateLimits::new(RateLimitConfig {
            verify_per_min: 2,
            ..RateLimitConfig::default()
        });
        for _ in 0..2 {
            limits.check_verify(&key("a"), "stellar", "n", "s").unwrap();
        }
        let refused = limits
            .check_verify(&key("a"), "stellar", "n", "s")
            .unwrap_err();
        assert!(
            matches!(refused, CommonError::RateLimitExceeded { retry_after_secs } if retry_after_secs > 0)
        );
        limits.check_verify(&key("b"), "stellar", "n", "s").unwrap();
        limits
            .check_verify(&key("a"), "stellar", "n", "other")
            .unwrap();
        limits.check_verify(&key("a"), "evm", "n", "s").unwrap();
    }

    #[test]
    fn operator_verify_neither_counts_against_nor_evicts_family_verify() {
        let limits = RateLimits::new(RateLimitConfig {
            verify_per_min: 1,
            ..RateLimitConfig::default()
        });
        let client = key("a");
        limits.check_verify(&client, "stellar", "n", "s").unwrap();
        // Same client and signer string: still a separate count.
        limits.check_operator_verify(&client, "s").unwrap();
        assert!(limits.check_operator_verify(&client, "s").is_err());
        // More fresh operator keys than a table holds: in a shared table they
        // would have evicted the family window and admitted the next verify.
        for i in 0..=window::MAX_KEYS {
            let _ = limits.check_operator_verify(&client, &format!("{i:064x}"));
        }
        assert!(
            limits.check_verify(&client, "stellar", "n", "s").is_err(),
            "the family verify window survives an operator verify flood"
        );
    }

    #[test]
    fn register_is_keyed_by_session_and_by_account_with_address() {
        let limits = RateLimits::new(RateLimitConfig {
            register_per_min: 1,
            ..RateLimitConfig::default()
        });
        limits.check_register(&key("a"), 1, "acc").unwrap();
        assert!(
            limits.check_register(&key("a"), 1, "other").is_err(),
            "same session"
        );
        assert!(
            limits.check_register(&key("a"), 2, "acc").is_err(),
            "same account and address"
        );
        limits.check_register(&key("b"), 3, "acc").unwrap();
    }

    #[test]
    fn register_is_also_limited_per_address_across_sessions_and_accounts() {
        let limits = RateLimits::new(RateLimitConfig {
            register_per_address_per_min: 2,
            ..RateLimitConfig::default()
        });
        limits.check_register(&key("a"), 1, "acc1").unwrap();
        limits.check_register(&key("a"), 2, "acc2").unwrap();
        assert!(
            limits.check_register(&key("a"), 3, "acc3").is_err(),
            "fresh sessions and accounts from one address"
        );
        limits.check_register(&key("b"), 4, "acc4").unwrap();
    }

    #[test]
    fn a_session_or_account_at_its_register_limit_does_not_use_up_its_address() {
        let limits = RateLimits::new(RateLimitConfig {
            register_per_min: 1,
            register_per_address_per_min: 3,
            ..RateLimitConfig::default()
        });
        limits.check_register(&key("a"), 1, "acc1").unwrap();
        for _ in 0..10 {
            assert!(
                limits.check_register(&key("a"), 1, "acc2").is_err(),
                "same session"
            );
        }
        for session in 2..12 {
            assert!(
                limits.check_register(&key("a"), session, "acc1").is_err(),
                "same account and address"
            );
        }
        limits
            .check_register(&key("a"), 20, "acc3")
            .expect("the refused requests took none of the address's slots");
        limits.check_register(&key("a"), 21, "acc4").unwrap();
        assert!(
            limits.check_register(&key("a"), 22, "acc5").is_err(),
            "the address limit still binds fresh sessions and accounts"
        );
    }

    #[test]
    fn proposal_writes_are_keyed_by_session() {
        let limits = RateLimits::new(RateLimitConfig {
            proposal_writes_per_min: 1,
            ..RateLimitConfig::default()
        });
        limits.check_proposal_write(&key("a"), 7).unwrap();
        assert!(limits.check_proposal_write(&key("a"), 7).is_err());
        limits.check_proposal_write(&key("a"), 8).unwrap();
    }

    #[test]
    fn proposal_writes_are_also_limited_per_address_across_sessions() {
        let limits = RateLimits::new(RateLimitConfig {
            proposal_writes_per_address_per_min: 2,
            ..RateLimitConfig::default()
        });
        limits.check_proposal_write(&key("a"), 1).unwrap();
        limits.check_proposal_write(&key("a"), 2).unwrap();
        assert!(
            limits.check_proposal_write(&key("a"), 3).is_err(),
            "fresh sessions from one address"
        );
        limits.check_proposal_write(&key("b"), 4).unwrap();
    }

    #[test]
    fn a_session_at_its_limit_does_not_use_up_its_address() {
        let limits = RateLimits::new(RateLimitConfig {
            proposal_writes_per_min: 2,
            proposal_writes_per_address_per_min: 3,
            ..RateLimitConfig::default()
        });
        limits.check_proposal_write(&key("a"), 1).unwrap();
        limits.check_proposal_write(&key("a"), 1).unwrap();
        for _ in 0..10 {
            assert!(limits.check_proposal_write(&key("a"), 1).is_err());
        }
        limits
            .check_proposal_write(&key("a"), 2)
            .expect("the refused retries took none of the address's slots");
        assert!(
            limits.check_proposal_write(&key("a"), 3).is_err(),
            "the address limit still binds fresh sessions"
        );
    }

    #[test]
    fn address_limits_burst_per_route_and_sustained_per_address() {
        let limits = RateLimits::new(RateLimitConfig {
            burst_per_sec: 1,
            per_min: 3,
            ..RateLimitConfig::default()
        });
        limits.check_address(&key("a"), "/x").unwrap();
        assert!(
            limits.check_address(&key("a"), "/x").is_err(),
            "burst per route"
        );
        limits.check_address(&key("a"), "/y").unwrap();
        limits.check_address(&key("a"), "/z").unwrap();
        assert!(
            limits.check_address(&key("a"), "/w").is_err(),
            "sustained per address"
        );
        limits.check_address(&key("b"), "/x").unwrap();
    }

    #[test]
    fn a_challenge_cooldown_follows_a_cap_refusal_even_with_limits_disabled() {
        let limits = RateLimits::new(RateLimitConfig::disabled());
        let client = key("a");
        limits.check_challenge_cooldown(&client).unwrap();
        limits.challenge_cap_reached(&client, 200);
        let refused = limits.check_challenge_cooldown(&client).unwrap_err();
        assert!(
            matches!(refused, CommonError::RateLimitExceeded { retry_after_secs } if (199..=200).contains(&retry_after_secs)),
            "{refused:?}"
        );
        limits.check_challenge_cooldown(&key("b")).unwrap();
    }

    #[test]
    fn disabled_limits_allow_everything() {
        let limits = RateLimits::new(RateLimitConfig {
            burst_per_sec: 1,
            ..RateLimitConfig::disabled()
        });
        for _ in 0..10 {
            limits.check_address(&key("a"), "/x").unwrap();
        }
    }
}
