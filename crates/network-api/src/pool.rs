//! Which RPC URL a read goes to, and what happens when it fails.
//!
//! A family keeps its own transport (the HTTP client, its identity check,
//! JSON-RPC parsing); [`EndpointPool::run`] decides the order of attempts:
//!
//! - URLs are tried in their configured order (Stellar NET-7), except that a
//!   request keeps using the URL that last answered it, so all reads of one
//!   request see one node (NET-7's SHOULD).
//! - A URL whose calls to one RPC method failed
//!   [`PoolPolicy::failures_to_open`] times in a row is tried last for that
//!   method for [`PoolPolicy::open_for`] (its breaker is open), so a hung URL
//!   costs one timeout, not one per read. Breakers are per method: a URL can
//!   fail `eth_call` while it answers `eth_blockNumber`. A success, from a read or from the
//!   health prober, closes it; a failure while open (the prober confirming
//!   the URL is still down) keeps it open longer. Skipped means tried last,
//!   never dropped: when every other URL fails, an open one is still tried.
//!   When `open_for` passes, it is in line again; the first read that
//!   actually dials it claims the trial, and other reads keep it last while
//!   the trial runs. A trial whose outcome does not count (a timeout cut
//!   short, a wrong network) releases the claim.
//! - Each attempt fits the time left before the request's deadline
//!   ([`within_request`]); with less than [`PoolPolicy::min_attempt`] left,
//!   no attempt starts and the read fails as unavailable.
//! - The last URL left is retried once after a short random delay (or the
//!   URL's `Retry-After`, capped) when it failed without a timeout and the
//!   failure can pass: a connection error, 429 or 5xx. Every coordinator RPC
//!   call is a read, so a retry has no side effect.
//!
//! Nothing here knows a chain; the module is a candidate for guardian-commons
//! once a second project needs it.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::telemetry::{self, RpcOutcome};

/// How the pool treats failures. The defaults suit public RPC providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolPolicy {
    /// Consecutive failures that open a URL's breaker.
    pub failures_to_open: u32,
    /// How long an open breaker skips its URL.
    pub open_for: Duration,
    /// No attempt starts with less time than this before the deadline.
    pub min_attempt: Duration,
    /// The retry waits a random time in this range...
    pub retry_delay: (Duration, Duration),
    /// ...or the URL's `Retry-After`, up to this.
    pub max_retry_after: Duration,
}

impl Default for PoolPolicy {
    fn default() -> Self {
        Self {
            failures_to_open: 3,
            open_for: Duration::from_secs(30),
            min_attempt: Duration::from_millis(250),
            retry_delay: (Duration::from_millis(100), Duration::from_millis(300)),
            max_retry_after: Duration::from_secs(2),
        }
    }
}

/// An answer that refuses this request. The URL is healthy and every URL
/// would answer the same, so it neither counts against the URL nor moves the
/// read to another one; the caller gets it as an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The call itself failed on chain (an EVM revert or execution fault).
    Execution,
}

/// Why [`EndpointPool::run`] produced no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// No URL answered in time.
    Unavailable,
    /// A URL answered with a refusal.
    Refused(Refusal),
}

/// Why one attempt at one URL failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// No response: connection refused, reset, TLS or DNS failure.
    Transport,
    /// No response (or no complete body) within the attempt's time. `fair`
    /// when the attempt had at least half the transport's timeout; a timeout
    /// cut shorter by the request's deadline says little about the URL and
    /// does not count against it. Half, not all: a request timeout at or
    /// below the RPC timeout (both are configurable) must still let a hung
    /// URL's first attempt count.
    Timeout { fair: bool },
    /// A non-2xx HTTP status.
    Status {
        code: u16,
        retry_after: Option<Duration>,
    },
    /// A JSON-RPC error object.
    RpcError,
    /// A 2xx response that is not a JSON-RPC result.
    InvalidBody,
    /// A JSON-RPC result of the wrong shape (not the type or encoding the
    /// method returns): the node is broken or out of sync.
    BadResult,
    /// The URL answered, refusing this request (see [`Refusal`]).
    Refused(Refusal),
    /// A failure whose cause cannot be told apart: the request (which a
    /// caller may choose) or this URL. A response over the size limit (a
    /// contract's large return or a bloated provider envelope), or an
    /// `eth_call` out of gas (the provider's own gas cap, since no `gas` is
    /// sent). Another URL may answer, so the read moves on; it never counts
    /// against the URL, so a caller cannot use it to demote URLs.
    Inconclusive,
    /// The URL serves another network (its identity check failed). Not the
    /// breaker's business: the identity check already keeps the URL out.
    WrongNetwork,
}

impl Failure {
    fn counts_against_url(self) -> bool {
        !matches!(
            self,
            Failure::WrongNetwork
                | Failure::Timeout { fair: false }
                | Failure::Refused(_)
                | Failure::Inconclusive
        )
    }

    fn may_pass(self) -> bool {
        match self {
            Failure::Transport => true,
            Failure::Status { code, .. } => code == 429 || code >= 500,
            _ => false,
        }
    }

    /// The outcome label of `coordinator_rpc_calls_total`.
    pub fn outcome(self) -> RpcOutcome {
        match self {
            Failure::Transport | Failure::WrongNetwork => RpcOutcome::Transport,
            Failure::Timeout { .. } => RpcOutcome::Timeout,
            Failure::Status { .. } => RpcOutcome::HttpStatus,
            Failure::RpcError => RpcOutcome::RpcError,
            Failure::InvalidBody | Failure::BadResult => RpcOutcome::InvalidBody,
            Failure::Refused(_) | Failure::Inconclusive => RpcOutcome::Refused,
        }
    }
}

/// `Retry-After` in seconds; the HTTP-date form is not used by RPC providers
/// and is ignored.
pub fn retry_after(headers: &http::HeaderMap) -> Option<Duration> {
    headers
        .get(http::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

struct RequestScope {
    deadline: Instant,
    /// Pool id to the URL that last answered this request.
    sticky: Mutex<HashMap<u64, usize>>,
}

tokio::task_local! {
    static REQUEST: RequestScope;
}

/// Runs `work` as one request: its RPC reads fit before `deadline` and keep
/// to the URL that answered first. The HTTP layer wraps every handler in it.
pub async fn within_request<F: Future>(deadline: Instant, work: F) -> F::Output {
    REQUEST
        .scope(
            RequestScope {
                deadline,
                sticky: Mutex::new(HashMap::new()),
            },
            work,
        )
        .await
}

/// The deadline of the request this task serves (`within_request`), if any.
pub fn request_deadline() -> Option<Instant> {
    REQUEST.try_with(|scope| scope.deadline).ok()
}

fn sticky(pool: u64) -> Option<usize> {
    REQUEST
        .try_with(|scope| {
            scope
                .sticky
                .lock()
                .expect("sticky lock")
                .get(&pool)
                .copied()
        })
        .ok()
        .flatten()
}

fn remember(pool: u64, index: usize) {
    let _ = REQUEST.try_with(|scope| {
        scope
            .sticky
            .lock()
            .expect("sticky lock")
            .insert(pool, index);
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claim {
    Closed,
    /// This attempt is the trial; `previous` is the expired open time.
    Trial {
        armed: Instant,
        previous: Instant,
    },
    /// Open, or another read's trial is running.
    Busy,
}

#[derive(Debug, Default)]
struct Breaker {
    state: Mutex<BreakerState>,
}

#[derive(Debug, Default, Clone, Copy)]
struct BreakerState {
    failures: u32,
    open_until: Option<Instant>,
}

impl Breaker {
    #[cfg(test)]
    fn is_open(&self, now: Instant) -> bool {
        self.state
            .lock()
            .expect("breaker lock")
            .open_until
            .is_some_and(|until| now < until)
    }

    /// True when this closes a breaker that had opened.
    fn success(&self) -> bool {
        let mut state = self.state.lock().expect("breaker lock");
        let was_open = state.open_until.is_some();
        *state = BreakerState::default();
        was_open
    }

    /// Whether the URL is in line with the closed ones: closed, or open past
    /// `open_for`. Only reads; a trial is claimed when an attempt starts.
    fn eligible(&self, now: Instant) -> bool {
        self.state
            .lock()
            .expect("breaker lock")
            .open_until
            .is_none_or(|until| now >= until)
    }

    /// Called as an attempt at this URL starts. An open breaker past
    /// `open_for` is re-armed for everyone else while this attempt is its
    /// trial, so a hung URL is not tried by every concurrent read at once.
    fn claim(&self, now: Instant, policy: &PoolPolicy) -> Claim {
        let mut state = self.state.lock().expect("breaker lock");
        match state.open_until {
            None => Claim::Closed,
            Some(until) if now < until => Claim::Busy,
            Some(previous) => {
                let armed = now + policy.open_for;
                state.open_until = Some(armed);
                Claim::Trial { armed, previous }
            }
        }
    }

    /// Undoes a trial whose outcome says nothing about the URL (a timeout cut
    /// short, a wrong network): the breaker is eligible again at once. A newer
    /// state (a probe, another failure) is left alone.
    fn release(&self, armed: Instant, previous: Instant) {
        let mut state = self.state.lock().expect("breaker lock");
        if state.open_until == Some(armed) {
            state.open_until = Some(previous);
        }
    }

    /// True when this failure opens a closed breaker. A failure while open
    /// (a failed trial, or the prober confirming the URL is still down)
    /// keeps it open for another `open_for` without reporting it again.
    fn failure(&self, now: Instant, policy: &PoolPolicy) -> bool {
        let mut state = self.state.lock().expect("breaker lock");
        state.failures = state.failures.saturating_add(1);
        if state.failures < policy.failures_to_open {
            return false;
        }
        let was_closed = state.open_until.is_none();
        state.open_until = Some(now + policy.open_for);
        was_closed
    }
}

/// A claimed trial. Dropped without `settle`, as when the read is
/// cancelled mid-attempt (a sibling call failed, an outer timeout) or gives
/// up before its retry, it releases the claim, so the URL is not kept last
/// for `open_for` over an attempt that never finished.
struct TrialGuard {
    breaker: std::sync::Arc<Breaker>,
    armed: Instant,
    previous: Instant,
    settled: bool,
}

impl TrialGuard {
    /// The trial's outcome has set the breaker (closed, or re-opened).
    fn settle(mut self) {
        self.settled = true;
    }
}

impl Drop for TrialGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.breaker.release(self.armed, self.previous);
        }
    }
}

static NEXT_POOL_ID: AtomicU64 = AtomicU64::new(1);

/// The RPC URLs of one network, in configured order, each with a breaker
/// per RPC method: a URL can fail `eth_call` while it answers
/// `eth_blockNumber`, and recovering one method must not clear another's.
#[derive(Debug)]
pub struct EndpointPool {
    id: u64,
    family: &'static str,
    network: String,
    breakers: Vec<Mutex<HashMap<&'static str, std::sync::Arc<Breaker>>>>,
    policy: PoolPolicy,
}

impl EndpointPool {
    pub fn new(family: &'static str, network: &str, urls: usize, policy: PoolPolicy) -> Self {
        Self {
            id: NEXT_POOL_ID.fetch_add(1, Ordering::Relaxed),
            family,
            network: network.to_owned(),
            breakers: (0..urls).map(|_| Mutex::default()).collect(),
            policy,
        }
    }

    fn breaker(&self, index: usize, method: &'static str) -> std::sync::Arc<Breaker> {
        self.breakers[index]
            .lock()
            .expect("breakers lock")
            .entry(method)
            .or_default()
            .clone()
    }

    /// The order this call tries URLs in: the URL that answered this request
    /// before, then the others in configured order; URLs whose breaker for
    /// `method` is open last, never dropped. Also which URLs were eligible
    /// (closed, or open past `open_for`) when the order was made. Reads only.
    fn order(&self, method: &'static str, now: Instant) -> (Vec<usize>, Vec<bool>) {
        let preferred = sticky(self.id).filter(|i| *i < self.breakers.len());
        let mut order: Vec<usize> = preferred.into_iter().collect();
        order.extend((0..self.breakers.len()).filter(|i| Some(*i) != preferred));
        let eligible: Vec<bool> = (0..self.breakers.len())
            .map(|i| self.breaker(i, method).eligible(now))
            .collect();
        let (mut first, last): (Vec<usize>, Vec<usize>) =
            order.into_iter().partition(|i| eligible[*i]);
        first.extend(last);
        (first, eligible)
    }

    /// Tries `attempt(url index, time limit)` for `method` until one answers. The time
    /// limit is what is left before the request's deadline (None outside a
    /// request); the transport applies the smaller of it and its own timeout,
    /// and validates the result inside the attempt, so a malformed one moves
    /// the read on ([`Failure::BadResult`]).
    pub async fn run<T, F, Fut>(&self, method: &'static str, mut attempt: F) -> Result<T, Stop>
    where
        F: FnMut(usize, Option<Duration>) -> Fut,
        Fut: Future<Output = Result<T, Failure>>,
    {
        let deadline = request_deadline();
        let (mut order, eligible) = self.order(method, Instant::now());
        let mut deferred = vec![false; self.breakers.len()];
        let mut trial: Option<TrialGuard> = None;
        let mut attempted = false;
        let mut retried = false;
        let mut position = 0;
        while position < order.len() {
            let index = order[position];
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left < self.policy.min_attempt) {
                return Err(Stop::Unavailable);
            }
            if !retried {
                trial = None;
                let breaker = self.breaker(index, method);
                match breaker.claim(Instant::now(), &self.policy) {
                    Claim::Closed => {}
                    Claim::Trial { armed, previous } => {
                        trial = Some(TrialGuard {
                            breaker,
                            armed,
                            previous,
                            settled: false,
                        });
                    }
                    // Another read's trial is running: try the others first,
                    // and this one last.
                    Claim::Busy
                        if eligible[index] && !deferred[index] && position + 1 < order.len() =>
                    {
                        deferred[index] = true;
                        order.push(index);
                        position += 1;
                        continue;
                    }
                    Claim::Busy => {}
                }
                if attempted {
                    telemetry::rpc_fallback(self.family, &self.network);
                }
            }
            attempted = true;
            match attempt(index, left).await {
                Ok(value) => {
                    self.succeeded(index, method);
                    if let Some(trial) = trial.take() {
                        trial.settle();
                    }
                    remember(self.id, index);
                    return Ok(value);
                }
                Err(Failure::Refused(refusal)) => {
                    self.succeeded(index, method);
                    if let Some(trial) = trial.take() {
                        trial.settle();
                    }
                    remember(self.id, index);
                    return Err(Stop::Refused(refusal));
                }
                Err(failure) => {
                    let last = position + 1 == order.len();
                    if last && !retried && failure.may_pass() {
                        let wait = self.retry_wait(failure);
                        let time_for_it = deadline.is_none_or(|d| {
                            d.saturating_duration_since(Instant::now())
                                >= wait + self.policy.min_attempt
                        });
                        if time_for_it {
                            // Counted once, by the retry's outcome; the trial,
                            // if any, stays claimed.
                            retried = true;
                            tokio::time::sleep(wait).await;
                            continue;
                        }
                    }
                    // A failure that counts moves the trial's open time on
                    // under one lock, so no other read sees the URL eligible
                    // in between; one that does not releases the trial.
                    if failure.counts_against_url() {
                        self.failed(index, method);
                        if let Some(trial) = trial.take() {
                            trial.settle();
                        }
                    } else {
                        trial = None;
                    }
                }
            }
            retried = false;
            position += 1;
        }
        Err(Stop::Unavailable)
    }

    /// The health prober's verdict on a URL, from a call to `method`. A
    /// success closes that method's breaker only. A failure (no answer at
    /// all) says the URL is down, so it counts against every method the URL
    /// has served. Identity mismatches are not reported here.
    pub fn record_probe(&self, index: usize, method: &'static str, ok: bool) {
        if index >= self.breakers.len() {
            return;
        }
        if ok {
            self.succeeded(index, method);
            return;
        }
        let mut methods: Vec<&'static str> = self.breakers[index]
            .lock()
            .expect("breakers lock")
            .keys()
            .copied()
            .collect();
        if !methods.contains(&method) {
            methods.push(method);
        }
        for method in methods {
            self.failed(index, method);
        }
    }

    fn succeeded(&self, index: usize, method: &'static str) {
        if self.breaker(index, method).success() {
            tracing::info!(
                family = self.family,
                network = %self.network,
                url_index = index,
                method,
                "RPC URL answers again; it is used in its configured order"
            );
        }
    }

    fn failed(&self, index: usize, method: &'static str) {
        if self
            .breaker(index, method)
            .failure(Instant::now(), &self.policy)
        {
            telemetry::rpc_breaker_opened(self.family, &self.network);
            if self.breakers.len() > 1 {
                tracing::warn!(
                    family = self.family,
                    network = %self.network,
                    url_index = index,
                    method,
                    tried_last_for_secs = self.policy.open_for.as_secs(),
                    "RPC URL failed repeatedly; other URLs are tried first"
                );
            } else {
                tracing::warn!(
                    family = self.family,
                    network = %self.network,
                    method,
                    "the network's only RPC URL failed repeatedly; there is no other to try"
                );
            }
        }
    }

    /// The least time an attempt is started with.
    pub fn min_attempt(&self) -> Duration {
        self.policy.min_attempt
    }

    fn retry_wait(&self, failure: Failure) -> Duration {
        if let Failure::Status {
            retry_after: Some(after),
            ..
        } = failure
        {
            return after.min(self.policy.max_retry_after);
        }
        let (low, high) = self.policy.retry_delay;
        let span = high.saturating_sub(low).as_millis() as u64;
        // Clock nanoseconds mixed with a counter, so retries that start
        // together do not wait the same time.
        static SPREAD: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::from(d.subsec_nanos()))
            .unwrap_or(0);
        let mixed = nanos ^ SPREAD.fetch_add(0x9e37_79b9, Ordering::Relaxed);
        low + Duration::from_millis(if span == 0 { 0 } else { mixed % (span + 1) })
    }

    #[cfg(test)]
    fn is_open(&self, index: usize) -> bool {
        self.breaker(index, tests::M).is_open(Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    use super::*;

    pub(super) const M: &str = "m";

    fn policy() -> PoolPolicy {
        PoolPolicy {
            failures_to_open: 2,
            open_for: Duration::from_secs(60),
            min_attempt: Duration::from_millis(50),
            retry_delay: (Duration::from_millis(1), Duration::from_millis(2)),
            max_retry_after: Duration::from_millis(20),
        }
    }

    /// Records which URLs were tried; `answers[i]` is URL i's result.
    async fn run(
        pool: &EndpointPool,
        answers: &[Result<u32, Failure>],
    ) -> (Option<u32>, Vec<usize>) {
        let tried = Arc::new(Mutex::new(Vec::new()));
        let result = pool
            .run(M, |index, _| {
                tried.lock().unwrap().push(index);
                let answer = answers[index];
                async move { answer }
            })
            .await;
        let tried = tried.lock().unwrap().clone();
        (result.ok(), tried)
    }

    const DOWN: Result<u32, Failure> = Err(Failure::Status {
        code: 503,
        retry_after: None,
    });

    #[tokio::test]
    async fn urls_are_tried_in_configured_order_until_one_answers() {
        let pool = EndpointPool::new("test", "n", 3, policy());
        assert_eq!(
            run(&pool, &[Err(Failure::Timeout { fair: true }), Ok(2), Ok(3)]).await,
            (Some(2), vec![0, 1])
        );
    }

    #[tokio::test]
    async fn a_url_that_keeps_failing_is_skipped_until_it_answers_again() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        let answers = [Err(Failure::Timeout { fair: true }), Ok(2)];
        run(&pool, &answers).await;
        run(&pool, &answers).await;
        assert!(pool.is_open(0));
        assert_eq!(run(&pool, &answers).await, (Some(2), vec![1]));

        pool.record_probe(0, M, true);
        assert!(!pool.is_open(0));
        assert_eq!(run(&pool, &[Ok(1), Ok(2)]).await, (Some(1), vec![0]));
    }

    #[tokio::test]
    async fn a_skipped_url_is_still_tried_when_every_other_url_fails() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        pool.record_probe(1, M, false);
        pool.record_probe(1, M, false);
        assert!(pool.is_open(1));
        assert_eq!(
            run(&pool, &[Err(Failure::Timeout { fair: true }), Ok(2)]).await,
            (Some(2), vec![0, 1])
        );
        assert!(!pool.is_open(1));
    }

    #[tokio::test]
    async fn when_every_url_is_skipped_they_are_tried_anyway() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        for _ in 0..2 {
            pool.record_probe(0, M, false);
            pool.record_probe(1, M, false);
        }
        assert!(pool.is_open(0) && pool.is_open(1));
        assert_eq!(run(&pool, &[Ok(1), Ok(2)]).await, (Some(1), vec![0]));
        assert!(!pool.is_open(0));
    }

    #[tokio::test]
    async fn a_wrong_network_does_not_count_against_the_url() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        for _ in 0..3 {
            run(&pool, &[Err(Failure::WrongNetwork), Ok(2)]).await;
        }
        assert!(!pool.is_open(0));
    }

    #[tokio::test]
    async fn the_last_url_is_retried_once_after_a_failure_that_may_pass() {
        let pool = EndpointPool::new("test", "n", 1, policy());
        let calls = AtomicU32::new(0);
        let result = pool
            .run(M, |_, _| {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                async move { if n == 0 { DOWN } else { Ok(7) } }
            })
            .await;
        assert_eq!(result, Ok(7));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Once only, and never after a timeout or a malformed answer.
        assert_eq!(run(&pool, &[DOWN]).await, (None, vec![0, 0]));
        assert_eq!(
            run(&pool, &[Err(Failure::Timeout { fair: true })]).await,
            (None, vec![0])
        );
        assert_eq!(
            run(&pool, &[Err(Failure::InvalidBody)]).await,
            (None, vec![0])
        );
        assert_eq!(
            run(
                &pool,
                &[Err(Failure::Status {
                    code: 401,
                    retry_after: None
                })]
            )
            .await,
            (None, vec![0])
        );
    }

    #[tokio::test]
    async fn a_request_keeps_to_the_url_that_answered_it() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        let deadline = Instant::now() + Duration::from_secs(5);
        within_request(deadline, async {
            // URL 0 fails once (not enough to open), URL 1 answers...
            assert_eq!(
                run(&pool, &[Err(Failure::Timeout { fair: true }), Ok(2)]).await,
                (Some(2), vec![0, 1])
            );
            // ...and the next read of the request goes to URL 1 first.
            assert_eq!(run(&pool, &[Ok(1), Ok(2)]).await, (Some(2), vec![1]));
        })
        .await;
        // Another request starts from the configured order again.
        assert_eq!(run(&pool, &[Ok(1), Ok(2)]).await, (Some(1), vec![0]));
    }

    #[tokio::test]
    async fn no_attempt_starts_too_close_to_the_deadline() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        let deadline = Instant::now() + Duration::from_millis(10);
        let (result, tried) = within_request(deadline, run(&pool, &[Ok(1), Ok(2)])).await;
        assert_eq!((result, tried), (None, vec![]));
    }

    #[tokio::test]
    async fn each_attempt_gets_the_time_left_before_the_deadline() {
        let pool = EndpointPool::new("test", "n", 1, policy());
        let deadline = Instant::now() + Duration::from_secs(3);
        let limit = within_request(deadline, async {
            pool.run(M, |_, left| async move { Ok::<_, Failure>(left) })
                .await
        })
        .await
        .unwrap()
        .unwrap();
        assert!(limit <= Duration::from_secs(3) && limit > Duration::from_secs(2));
        assert_eq!(
            pool.run(M, |_, left| async move { Ok::<_, Failure>(left) })
                .await,
            Ok(None)
        );
    }

    #[tokio::test]
    async fn a_timeout_cut_short_by_the_deadline_does_not_count() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        for _ in 0..3 {
            run(&pool, &[Err(Failure::Timeout { fair: false }), Ok(2)]).await;
        }
        assert!(!pool.is_open(0));
        for _ in 0..2 {
            run(&pool, &[Err(Failure::Timeout { fair: true }), Ok(2)]).await;
        }
        assert!(pool.is_open(0));
    }

    #[tokio::test]
    async fn a_refusal_is_an_answer_it_stops_the_read_and_never_counts() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        for _ in 0..3 {
            let tried = Arc::new(Mutex::new(Vec::new()));
            let result = pool
                .run(M, |index, _| {
                    tried.lock().unwrap().push(index);
                    async move { Err::<u32, _>(Failure::Refused(Refusal::Execution)) }
                })
                .await;
            assert_eq!(result, Err(Stop::Refused(Refusal::Execution)));
            assert_eq!(*tried.lock().unwrap(), vec![0], "no other URL is asked");
        }
        assert!(!pool.is_open(0));
    }

    #[tokio::test]
    async fn a_malformed_result_counts_and_moves_to_the_next_url() {
        let pool = EndpointPool::new("test", "n", 2, policy());
        assert_eq!(
            run(&pool, &[Err(Failure::BadResult), Ok(2)]).await,
            (Some(2), vec![0, 1])
        );
        run(&pool, &[Err(Failure::BadResult), Ok(2)]).await;
        assert!(pool.is_open(0));
    }

    #[tokio::test]
    async fn an_open_breaker_expires_and_one_more_failure_reopens_it() {
        let pool = EndpointPool::new(
            "test",
            "n",
            2,
            PoolPolicy {
                open_for: Duration::from_millis(30),
                ..policy()
            },
        );
        pool.record_probe(0, M, false);
        pool.record_probe(0, M, false);
        assert!(pool.is_open(0));
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!pool.is_open(0), "tried again after open_for");
        run(&pool, &[Err(Failure::Timeout { fair: true }), Ok(2)]).await;
        assert!(pool.is_open(0), "one failure reopens it");
    }

    fn expiring_pool() -> EndpointPool {
        EndpointPool::new(
            "test",
            "n",
            2,
            PoolPolicy {
                open_for: Duration::from_millis(30),
                ..policy()
            },
        )
    }

    /// Opens URL `index`'s breaker and waits until `open_for` has passed.
    async fn open_then_expire(pool: &EndpointPool, index: usize) {
        pool.record_probe(index, M, false);
        pool.record_probe(index, M, false);
        assert!(pool.is_open(index));
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    #[tokio::test]
    async fn a_read_that_never_dials_an_expired_url_leaves_it_eligible() {
        let pool = expiring_pool();
        open_then_expire(&pool, 1).await;
        assert_eq!(run(&pool, &[Ok(1), Ok(2)]).await, (Some(1), vec![0]));
        assert!(
            !pool.is_open(1),
            "URL 1 was not dialed, so no trial was spent"
        );
        // When URL 0 fails, URL 1 is next in line, not last.
        assert_eq!(
            run(&pool, &[Err(Failure::Timeout { fair: true }), Ok(2)]).await,
            (Some(2), vec![0, 1])
        );
    }

    #[tokio::test]
    async fn a_trial_whose_failure_does_not_count_leaves_the_url_eligible() {
        let pool = expiring_pool();
        open_then_expire(&pool, 0).await;
        assert_eq!(
            run(&pool, &[Err(Failure::Timeout { fair: false }), Ok(2)]).await,
            (Some(2), vec![0, 1])
        );
        assert!(!pool.is_open(0), "a cut-short timeout released the trial");
        run(&pool, &[Err(Failure::WrongNetwork), Ok(2)]).await;
        assert!(!pool.is_open(0), "so did a wrong network");
    }

    #[tokio::test]
    async fn a_cancelled_trial_leaves_the_url_eligible() {
        let pool = expiring_pool();
        open_then_expire(&pool, 0).await;
        let read = pool.run(M, |_, _| std::future::pending::<Result<u32, Failure>>());
        assert!(
            tokio::time::timeout(Duration::from_millis(10), read)
                .await
                .is_err()
        );
        assert!(!pool.is_open(0), "the dropped read released its trial");
    }

    #[tokio::test]
    async fn a_failed_trial_keeps_the_url_open() {
        let pool = expiring_pool();
        open_then_expire(&pool, 0).await;
        assert_eq!(run(&pool, &[DOWN, Ok(2)]).await, (Some(2), vec![0, 1]));
        assert!(pool.is_open(0), "the failed trial re-opened the breaker");
    }

    #[tokio::test]
    async fn while_a_trial_runs_other_reads_try_the_url_last() {
        let pool = Arc::new(expiring_pool());
        open_then_expire(&pool, 0).await;
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let held = Arc::new(tokio::sync::Mutex::new(Some(held)));
        let trial = {
            let pool = pool.clone();
            let held = held.clone();
            tokio::spawn(async move {
                pool.run(M, |index, _| {
                    let held = held.clone();
                    async move {
                        if index == 0
                            && let Some(held) = held.lock().await.take()
                        {
                            let _ = held.await;
                        }
                        Ok::<_, Failure>(index)
                    }
                })
                .await
            })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(pool.is_open(0), "the trial is running");
        assert_eq!(run(&pool, &[Ok(1), Ok(2)]).await, (Some(2), vec![1]));
        release.send(()).unwrap();
        assert_eq!(trial.await.unwrap(), Ok(0));
        assert!(!pool.is_open(0), "the trial succeeded");
    }

    #[tokio::test]
    async fn a_failed_probe_keeps_an_open_breaker_open_longer() {
        let pool = EndpointPool::new(
            "test",
            "n",
            2,
            PoolPolicy {
                open_for: Duration::from_millis(60),
                ..policy()
            },
        );
        pool.record_probe(0, M, false);
        pool.record_probe(0, M, false);
        tokio::time::sleep(Duration::from_millis(40)).await;
        pool.record_probe(0, M, false);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(pool.is_open(0), "80 ms after opening, 40 after the probe");
    }

    #[tokio::test]
    async fn a_retried_read_counts_once_against_its_url() {
        let pool = EndpointPool::new("test", "n", 1, policy());
        // Both the attempt and its retry fail; with two failures to open,
        // one read must not open the breaker.
        assert_eq!(run(&pool, &[DOWN]).await, (None, vec![0, 0]));
        assert!(!pool.is_open(0));
        run(&pool, &[DOWN]).await;
        assert!(pool.is_open(0));
    }

    #[tokio::test]
    async fn no_retry_starts_without_time_for_the_wait_and_an_attempt() {
        let pool = EndpointPool::new("test", "n", 1, policy());
        // Retry-After is capped at 20 ms and an attempt needs 50 ms: 70 ms
        // are needed, 60 are left.
        let deadline = Instant::now() + Duration::from_millis(60);
        let limited = Err(Failure::Status {
            code: 429,
            retry_after: Some(Duration::from_secs(1)),
        });
        let (result, tried) = within_request(deadline, run(&pool, &[limited])).await;
        assert_eq!((result, tried), (None, vec![0]));
    }

    #[test]
    fn retry_after_reads_seconds_only() {
        let mut headers = http::HeaderMap::new();
        assert_eq!(retry_after(&headers), None);
        headers.insert(http::header::RETRY_AFTER, "3".parse().unwrap());
        assert_eq!(retry_after(&headers), Some(Duration::from_secs(3)));
        headers.insert(
            http::header::RETRY_AFTER,
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        assert_eq!(retry_after(&headers), None);
    }

    #[test]
    fn a_retry_after_is_capped() {
        let pool = EndpointPool::new("test", "n", 1, policy());
        let wait = pool.retry_wait(Failure::Status {
            code: 429,
            retry_after: Some(Duration::from_secs(60)),
        });
        assert_eq!(wait, Duration::from_millis(20));
        let jitter = pool.retry_wait(Failure::Transport);
        assert!(jitter >= Duration::from_millis(1) && jitter <= Duration::from_millis(2));
    }
}
