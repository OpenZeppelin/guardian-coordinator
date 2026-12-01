use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CLEANUP_EVERY: Duration = Duration::from_secs(60);
/// A full map is scanned for stale windows at most this often. Without it,
/// once every window is live each new key would scan the whole map under the
/// lock, so a flood of new keys would turn into lock contention for every
/// request.
const FULL_SCAN_EVERY: Duration = Duration::from_secs(1);
/// Keys one limiter tracks at most. Keys are client-chosen in part (signer
/// ids, account ids), so the map is bounded: when it is full, stale windows
/// are dropped at once, and if it is still full a new key is refused (429)
/// until windows expire. About 48 bytes per key, so a few megabytes per
/// limiter at the cap.
const MAX_KEYS: usize = 100_000;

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
    cleaned: Instant,
    /// When a full map was last scanned and stayed full.
    full_scan: Option<Instant>,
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
                cleaned: Instant::now(),
                full_scan: None,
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
        let mut entries = self.entries.lock().expect("rate limit lock");
        let full = entries.windows.len() >= self.max_keys && !entries.windows.contains_key(&key);
        let retry = || u32::try_from(self.window.as_secs().max(1)).unwrap_or(u32::MAX);
        if full
            && entries
                .full_scan
                .is_some_and(|at| now.saturating_duration_since(at) < FULL_SCAN_EVERY)
        {
            return Err(retry());
        }
        if full || now.saturating_duration_since(entries.cleaned) >= CLEANUP_EVERY {
            // Windows that ended are dropped; when the map is full, also those
            // still open but unused for a whole window.
            let stale = if full {
                self.window
            } else {
                self.window.max(CLEANUP_EVERY) * 2
            };
            entries
                .windows
                .retain(|_, w| now.saturating_duration_since(w.started) < stale);
            entries.cleaned = now;
            if entries.windows.len() >= self.max_keys {
                entries.full_scan = Some(now);
                return Err(retry());
            }
            entries.full_scan = None;
        }
        let window = entries.windows.entry(key).or_insert(Window {
            started: now,
            count: 0,
        });
        if now.saturating_duration_since(window.started) >= self.window {
            *window = Window {
                started: now,
                count: 0,
            };
        }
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
    }

    #[test]
    fn a_full_limiter_drops_ended_windows_then_refuses_new_keys() {
        let limiter = WindowLimiter::with_max_keys(5, Duration::from_secs(60), 3);
        let t0 = Instant::now();
        for key in ["a", "b", "c"] {
            limiter.check_at(key, t0).unwrap();
        }
        assert_eq!(
            limiter.check_at("d", t0),
            Err(60),
            "full: a new key is refused"
        );
        assert!(
            limiter.check_at("a", t0).is_ok(),
            "known keys keep counting"
        );
        assert!(
            limiter.check_at("d", t0 + Duration::from_secs(61)).is_ok(),
            "ended windows make room"
        );
        assert_eq!(limiter.len(), 1);
    }

    #[test]
    fn a_full_map_is_scanned_at_most_once_a_second() {
        let limiter = WindowLimiter::with_max_keys(5, Duration::from_millis(10), 2);
        let t0 = Instant::now();
        for key in ["a", "b"] {
            limiter.check_at(key, t0).unwrap();
        }
        // Scanned: still full, so refused, and the scan is remembered.
        assert!(
            limiter
                .check_at("c", t0 + Duration::from_millis(5))
                .is_err()
        );
        // The windows have ended, but within the second no new scan runs.
        assert!(
            limiter
                .check_at("d", t0 + Duration::from_millis(50))
                .is_err(),
            "a new key within the second is refused without a scan"
        );
        assert_eq!(limiter.len(), 2, "nothing was dropped without a scan");
        // After it, the next new key scans and gets room.
        assert!(
            limiter
                .check_at("e", t0 + Duration::from_millis(1100))
                .is_ok()
        );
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
