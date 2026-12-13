use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CLEANUP_EVERY: Duration = Duration::from_secs(60);
/// Keys one limiter tracks at most. Keys are client-chosen in part (signer
/// ids, account ids), so the map is bounded. A full map never refuses a new
/// key: refusing would let a few addresses keep it full and lock every new
/// key out, sign-ins included. Instead the window that started first is
/// evicted to make room, so ended windows go first. Eviction also forgets a
/// used-up window: to evict its own, a client must first add about this many
/// new keys. From one address the per-address limits (burst and sustained,
/// in `limits/mod.rs`) make that far slower than waiting for the window to
/// end, but many addresses together (several IPv6 /64s at the sustained
/// limit, say) can turn a table over within one window. That matters most
/// for `operator_verify`, whose keys cost nothing to mint. Under such a
/// flood the limits are best effort; eviction is still better than refusing
/// every new key.
/// Memory at the cap, on 64-bit targets: the map holds at most this many
/// 48-byte entries in 131,072 buckets (about 6.4 MB), and the queue, compacted
/// only past twice this many entries, grows to 262,144 slots of 32 bytes
/// (about 8.4 MB). Neither shrinks afterwards, so a limiter that once filled
/// keeps about 15 MB (about 150 bytes per key), and the eleven in
/// `RateLimits` about 165 MB if every table fills.
pub(super) const MAX_KEYS: usize = 100_000;

#[derive(Debug, Clone, Copy)]
struct Window {
    started: Instant,
    count: u32,
}

#[derive(Debug)]
struct Entries {
    // Keyed by a 128-bit keyed hash of the limit key, so an entry has a
    // fixed size however long the key is. The hash keys are random per
    // process, so a client cannot aim collisions at another client's window.
    windows: HashMap<u128, Window>,
    /// Every window start in the order it happened, so the front is the
    /// oldest. An entry whose key was dropped or has started a new window
    /// since no longer matches its window and is skipped. Eviction is then
    /// O(1) amortized: a flood of new keys never scans the map under the lock.
    order: VecDeque<(u128, Instant)>,
    cleaned: Instant,
}

fn current(windows: &HashMap<u128, Window>, (key, started): &(u128, Instant)) -> bool {
    windows.get(key).is_some_and(|w| w.started == *started)
}

impl Entries {
    fn start(&mut self, key: u128, now: Instant, max_keys: usize) {
        self.windows.insert(
            key,
            Window {
                started: now,
                count: 0,
            },
        );
        self.order.push_back((key, now));
        // Restarted windows leave entries behind. At most `max_keys` entries
        // match, so compacting at twice that bounds the queue and runs at
        // most once per `max_keys` starts.
        if self.order.len() > max_keys.saturating_mul(2) {
            let windows = &self.windows;
            self.order.retain(|entry| current(windows, entry));
        }
    }

    /// Evicts the windows that started first until one more key fits.
    fn make_room(&mut self, max_keys: usize) {
        while self.windows.len() >= max_keys {
            let Some(entry) = self.order.pop_front() else {
                return;
            };
            if current(&self.windows, &entry) {
                self.windows.remove(&entry.0);
            }
        }
    }
}

#[derive(Debug)]
pub struct WindowLimiter {
    limit: u32,
    window: Duration,
    max_keys: usize,
    hashers: (RandomState, RandomState),
    entries: Mutex<Entries>,
}

impl WindowLimiter {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self::with_max_keys(limit, window, MAX_KEYS)
    }

    fn with_max_keys(limit: u32, window: Duration, max_keys: usize) -> Self {
        Self {
            limit,
            window,
            max_keys,
            hashers: (RandomState::new(), RandomState::new()),
            entries: Mutex::new(Entries {
                windows: HashMap::new(),
                order: VecDeque::new(),
                cleaned: Instant::now(),
            }),
        }
    }

    pub fn limit(&self) -> u32 {
        self.limit
    }

    pub fn check(&self, key: &str) -> Result<(), u32> {
        self.check_at(key, Instant::now())
    }

    fn key(&self, key: &str) -> u128 {
        (u128::from(self.hashers.0.hash_one(key)) << 64) | u128::from(self.hashers.1.hash_one(key))
    }

    pub fn check_at(&self, key: &str, now: Instant) -> Result<(), u32> {
        let key = self.key(key);
        let mut guard = self.entries.lock().expect("rate limit lock");
        let entries = &mut *guard;
        if now.saturating_duration_since(entries.cleaned) >= CLEANUP_EVERY {
            // Frees the memory of windows that ended long ago while the map
            // is not full; a full map makes room by eviction instead.
            let stale = self.window.max(CLEANUP_EVERY) * 2;
            entries
                .windows
                .retain(|_, w| now.saturating_duration_since(w.started) < stale);
            let windows = &entries.windows;
            entries.order.retain(|entry| current(windows, entry));
            entries.cleaned = now;
        }
        match entries.windows.get(&key) {
            Some(w) if now.saturating_duration_since(w.started) < self.window => {}
            Some(_) => entries.start(key, now, self.max_keys),
            None => {
                entries.make_room(self.max_keys);
                entries.start(key, now, self.max_keys);
            }
        }
        let window = entries
            .windows
            .get_mut(&key)
            .expect("the window was just ensured");
        if window.count >= self.limit {
            let left = self
                .window
                .saturating_sub(now.saturating_duration_since(window.started));
            return Err(u32::try_from(left.as_secs().max(1)).unwrap_or(u32::MAX));
        }
        window.count += 1;
        Ok(())
    }

    /// Whether `key` has used up its window, without counting a request.
    pub fn is_exhausted(&self, key: &str) -> bool {
        let key = self.key(key);
        let now = Instant::now();
        let entries = self.entries.lock().expect("rate limit lock");
        entries.windows.get(&key).is_some_and(|w| {
            now.saturating_duration_since(w.started) < self.window && w.count >= self.limit
        })
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.lock().unwrap().windows.len()
    }

    #[cfg(test)]
    fn queued(&self) -> usize {
        self.entries.lock().unwrap().order.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_per_key_within_a_window_and_resets_after_it() {
        let limiter = WindowLimiter::new(2, Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(limiter.check_at("a", t0).is_ok());
        assert!(limiter.check_at("a", t0).is_ok());
        let retry = limiter
            .check_at("a", t0 + Duration::from_secs(20))
            .unwrap_err();
        assert_eq!(retry, 40);
        assert!(limiter.check_at("b", t0).is_ok(), "keys are independent");
        assert!(limiter.check_at("a", t0 + Duration::from_secs(60)).is_ok());
    }

    #[test]
    fn retry_after_is_at_least_one_second() {
        let limiter = WindowLimiter::new(1, Duration::from_secs(1));
        let t0 = Instant::now();
        limiter.check_at("a", t0).unwrap();
        assert_eq!(
            limiter.check_at("a", t0 + Duration::from_millis(999)),
            Err(1)
        );
    }

    #[test]
    fn stale_keys_are_removed() {
        let limiter = WindowLimiter::new(5, Duration::from_secs(1));
        let t0 = Instant::now();
        for key in ["a", "b", "c"] {
            limiter.check_at(key, t0).unwrap();
        }
        assert_eq!(limiter.len(), 3);
        limiter
            .check_at("d", t0 + Duration::from_secs(200))
            .unwrap();
        assert_eq!(limiter.len(), 1);
        assert_eq!(limiter.queued(), 1);
    }

    #[test]
    fn a_full_limiter_evicts_the_window_that_started_first() {
        let limiter = WindowLimiter::with_max_keys(1, Duration::from_secs(60), 3);
        let t0 = Instant::now();
        for (i, key) in ["a", "b", "c"].into_iter().enumerate() {
            limiter
                .check_at(key, t0 + Duration::from_secs(i as u64))
                .unwrap();
        }
        let t = t0 + Duration::from_secs(5);
        assert!(
            limiter.check_at("c", t).is_err(),
            "known keys keep counting"
        );
        assert_eq!(limiter.len(), 3, "a known key evicts nothing");
        assert!(
            limiter.check_at("d", t).is_ok(),
            "full: a new key is admitted"
        );
        assert_eq!(limiter.len(), 3);
        assert!(limiter.check_at("b", t).is_err(), "b was not evicted");
        assert!(limiter.check_at("a", t).is_ok(), "a, the oldest, was");
        assert!(limiter.check_at("c", t).is_err(), "c was not evicted");
        assert!(limiter.check_at("b", t).is_ok(), "then b, the next oldest");
    }

    #[test]
    fn a_restarted_window_counts_from_its_new_start() {
        let limiter = WindowLimiter::with_max_keys(1, Duration::from_secs(10), 2);
        let t0 = Instant::now();
        limiter.check_at("a", t0).unwrap();
        limiter.check_at("b", t0 + Duration::from_secs(5)).unwrap();
        limiter.check_at("a", t0 + Duration::from_secs(11)).unwrap();
        let t = t0 + Duration::from_secs(12);
        assert!(limiter.check_at("c", t).is_ok());
        assert!(
            limiter.check_at("a", t).is_err(),
            "a restarted after b, so b was evicted"
        );
        assert!(limiter.check_at("b", t).is_ok());
    }

    #[test]
    fn a_full_table_of_live_windows_admits_new_keys_and_stays_bounded() {
        let limiter = WindowLimiter::with_max_keys(1, Duration::from_secs(60), 100);
        let t0 = Instant::now();
        for i in 0..100 {
            limiter.check_at(&format!("live{i}"), t0).unwrap();
        }
        for i in 0..1_000 {
            assert!(
                limiter.check_at(&format!("new{i}"), t0).is_ok(),
                "new key {i} admitted while every window is live"
            );
            assert_eq!(limiter.len(), 100);
            assert!(limiter.queued() <= 200);
        }
    }

    #[test]
    fn restarts_keep_the_queue_bounded() {
        let limiter = WindowLimiter::with_max_keys(1, Duration::from_millis(1), 2);
        let t0 = Instant::now();
        for i in 0..1_000 {
            limiter
                .check_at("a", t0 + Duration::from_millis(i))
                .unwrap();
            assert!(limiter.queued() <= 4);
        }
        assert_eq!(limiter.len(), 1);
    }

    #[test]
    fn long_keys_take_no_more_room_than_short_ones() {
        let limiter = WindowLimiter::new(1, Duration::from_secs(60));
        let t0 = Instant::now();
        let long = "x".repeat(10_000);
        limiter.check_at(&long, t0).unwrap();
        assert!(
            limiter.check_at(&long, t0).is_err(),
            "the same long key is one window"
        );
        assert!(
            limiter.check_at("x", t0).is_ok(),
            "a different key is another"
        );
    }
}
