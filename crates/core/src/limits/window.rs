use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CLEANUP_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy)]
struct Window {
    started: Instant,
    count: u32,
}

#[derive(Debug)]
struct Entries {
    windows: HashMap<String, Window>,
    cleaned: Instant,
}

#[derive(Debug)]
pub struct WindowLimiter {
    limit: u32,
    window: Duration,
    entries: Mutex<Entries>,
}

impl WindowLimiter {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit,
            window,
            entries: Mutex::new(Entries {
                windows: HashMap::new(),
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

    pub fn check_at(&self, key: &str, now: Instant) -> Result<(), u32> {
        let mut entries = self.entries.lock().expect("rate limit lock");
        if now.saturating_duration_since(entries.cleaned) >= CLEANUP_EVERY {
            let stale = self.window.max(CLEANUP_EVERY) * 2;
            entries
                .windows
                .retain(|_, w| now.saturating_duration_since(w.started) < stale);
            entries.cleaned = now;
        }
        if !entries.windows.contains_key(key) {
            entries.windows.insert(
                key.to_owned(),
                Window {
                    started: now,
                    count: 0,
                },
            );
        }
        let window = entries
            .windows
            .get_mut(key)
            .expect("window was just ensured");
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
}
