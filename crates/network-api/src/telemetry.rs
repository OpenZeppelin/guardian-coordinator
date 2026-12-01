use std::time::Duration;

pub const HTTP_REQUESTS: &str = "coordinator_http_requests_total";
pub const HTTP_DURATION: &str = "coordinator_http_request_duration_seconds";
pub const HTTP_IN_FLIGHT: &str = "coordinator_http_requests_in_flight";
/// Request handlers still running, including those whose request already
/// answered `504 request_timeout`: above in-flight requests, it is work the
/// timeout detached (a slow RPC or database call).
pub const HTTP_HANDLERS_RUNNING: &str = "coordinator_http_handlers_running";
pub const RPC_CALLS: &str = "coordinator_rpc_calls_total";
pub const RPC_DURATION: &str = "coordinator_rpc_call_duration_seconds";
pub const RPC_FALLBACKS: &str = "coordinator_rpc_fallbacks_total";
pub const RPC_BREAKER_OPENED: &str = "coordinator_rpc_breaker_opened_total";
pub const RPC_IDENTITY_MISMATCHES: &str = "coordinator_rpc_identity_mismatches_total";
pub const NETWORK_HEALTH: &str = "coordinator_network_health";
pub const NETWORK_RPC_URLS_USABLE: &str = "coordinator_network_rpc_urls_usable";
pub const NETWORK_OBSERVATION_AGE: &str = "coordinator_network_observation_age_seconds";
pub const RATE_LIMITED: &str = "coordinator_rate_limited_total";
pub const SWEEP_RUNS: &str = "coordinator_sweep_runs_total";
pub const SWEEP_DELETED: &str = "coordinator_sweep_deleted_total";
pub const PROPOSALS_DELETED: &str = "coordinator_proposals_deleted_total";
pub const LIFECYCLE_READS_REFUSED: &str = "coordinator_lifecycle_reads_refused_total";
pub const DB_POOL_CONNECTIONS: &str = "coordinator_db_pool_connections";
pub const DB_POOL_AVAILABLE: &str = "coordinator_db_pool_available";
pub const DB_POOL_WAITING: &str = "coordinator_db_pool_waiting";
pub const OPERATOR_ACTIONS: &str = "coordinator_operator_actions_total";
/// Constant 1 while the server runs, set on every refresh: the
/// traffic-independent heartbeat behind a "metrics missing" alarm.
pub const BUILD_INFO: &str = "coordinator_build_info";
/// Wait for a pooled database connection, per store.
pub const DB_POOL_ACQUIRE: &str = "coordinator_db_pool_acquire_duration_seconds";
/// One store operation, from asking for a connection until it returns.
pub const STORAGE_OPERATION: &str = "coordinator_storage_operation_duration_seconds";
pub const STORAGE_ERRORS: &str = "coordinator_storage_errors_total";

pub const LABELS: [&str; 11] = [
    "family",
    "network",
    "operation",
    "method",
    "outcome",
    "status",
    "limit",
    "kind",
    "reason",
    "action",
    "store",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcOutcome {
    Ok,
    Transport,
    Timeout,
    /// A URL answered, refusing the request (a revert): not a failure.
    Refused,
    HttpStatus,
    RpcError,
    InvalidBody,
}

impl RpcOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            RpcOutcome::Ok => "ok",
            RpcOutcome::Transport => "transport",
            RpcOutcome::Timeout => "timeout",
            RpcOutcome::Refused => "refused",
            RpcOutcome::HttpStatus => "http_status",
            RpcOutcome::RpcError => "rpc_error",
            RpcOutcome::InvalidBody => "invalid_body",
        }
    }
}

pub fn rpc_call(
    family: &'static str,
    network: &str,
    method: &'static str,
    outcome: RpcOutcome,
    elapsed: Duration,
) {
    metrics::counter!(RPC_CALLS, "family" => family, "network" => network.to_owned(), "method" => method, "outcome" => outcome.as_str()).increment(1);
    metrics::histogram!(RPC_DURATION, "family" => family, "network" => network.to_owned(), "method" => method).record(elapsed.as_secs_f64());
}

pub fn rpc_breaker_opened(family: &'static str, network: &str) {
    metrics::counter!(RPC_BREAKER_OPENED, "family" => family, "network" => network.to_owned())
        .increment(1);
}

pub fn rpc_fallback(family: &'static str, network: &str) {
    metrics::counter!(RPC_FALLBACKS, "family" => family, "network" => network.to_owned())
        .increment(1);
}

pub fn rpc_identity_mismatch(family: &'static str, network: &str) {
    metrics::counter!(RPC_IDENTITY_MISMATCHES, "family" => family, "network" => network.to_owned())
        .increment(1);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletionReason {
    Expired,
    Consumed,
    Cancelled,
    Swept,
}

impl DeletionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            DeletionReason::Expired => "expired",
            DeletionReason::Consumed => "consumed",
            DeletionReason::Cancelled => "cancelled",
            DeletionReason::Swept => "swept",
        }
    }
}

pub fn proposals_deleted(family: &'static str, reason: DeletionReason, count: u64) {
    if count > 0 {
        metrics::counter!(PROPOSALS_DELETED, "family" => family, "reason" => reason.as_str())
            .increment(count);
    }
}

pub fn lifecycle_read_refused(family: &'static str) {
    metrics::counter!(LIFECYCLE_READS_REFUSED, "family" => family).increment(1);
}

pub fn rate_limited(limit: &'static str) {
    metrics::counter!(RATE_LIMITED, "limit" => limit).increment(1);
}

pub fn operator_action(action: &'static str) {
    metrics::counter!(OPERATOR_ACTIONS, "action" => action).increment(1);
}
