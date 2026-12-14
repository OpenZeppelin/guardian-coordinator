use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
struct Cooldown {
    /// Until when the key is answered without asking the store.
    until: Instant,
    /// When the store said the key could retry.
    retry_at: Instant,
}

/// Keys answered `429` for a short time after a refusal, each for its own
/// duration (a `WindowLimiter` has one window for every key). Bounded like
/// the limiters: a full map first drops the cooldowns that ended, and if
/// every one is still running it records none. A key without a cooldown is
/// only sent on to the store, which refuses it again, so dropping one is
/// safe.
#[derive(Debug)]
pub(super) struct Cooldowns {
    longest: Duration,
    max_keys: usize,
    entries: Mutex<HashMap<String, Cooldown>>,
}

fn whole_secs_up(left: Duration) -> u32 {
    let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
    u32::try_from(secs.max(1)).unwrap_or(u32::MAX)
}

impl Cooldowns {
    pub(super) fn new(longest: Duration, max_keys: usize) -> Self {
        Self {
            longest,
            max_keys,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// The seconds until the store's retry time while `key` cools down.
    pub(super) fn check_at(&self, key: &str, now: Instant) -> Option<u32> {
        let mut entries = self.entries.lock().expect("cooldown lock");
        match entries.get(key) {
            Some(c) if now < c.until => {
                Some(whole_secs_up(c.retry_at.saturating_duration_since(now)))
            }
            Some(_) => {
                entries.remove(key);
                None
            }
            None => None,
        }
    }

    /// Starts a cooldown of the store's retry time, at most `longest`.
    pub(super) fn start_at(&self, key: &str, retry_after_secs: u32, now: Instant) {
        let retry = Duration::from_secs(u64::from(retry_after_secs.max(1)));
        let cooldown = Cooldown {
            until: now + retry.min(self.longest),
            retry_at: now + retry,
        };
        let mut entries = self.entries.lock().expect("cooldown lock");
        if !entries.contains_key(key) && entries.len() >= self.max_keys {
            entries.retain(|_, c| now < c.until);
            if entries.len() >= self.max_keys {
                return;
            }
        }
        entries.insert(key.to_owned(), cooldown);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONGEST: Duration = Duration::from_secs(5);

    #[test]
    fn a_cooldown_lasts_the_shorter_of_the_retry_time_and_the_longest() {
        let cooldowns = Cooldowns::new(LONGEST, 10);
        let t0 = Instant::now();
        assert_eq!(cooldowns.check_at("a", t0), None);
        cooldowns.start_at("a", 120, t0);
        assert_eq!(cooldowns.check_at("a", t0), Some(120));
        assert_eq!(
            cooldowns.check_at("a", t0 + Duration::from_millis(4_500)),
            Some(116),
            "the answer counts down to the store's retry time"
        );
        assert_eq!(cooldowns.check_at("a", t0 + LONGEST), None);
        assert_eq!(cooldowns.len(), 0, "an ended cooldown is dropped");

        cooldowns.start_at("b", 2, t0);
        assert_eq!(
            cooldowns.check_at("b", t0 + Duration::from_millis(1_500)),
            Some(1)
        );
        assert_eq!(cooldowns.check_at("b", t0 + Duration::from_secs(2)), None);
        assert_eq!(cooldowns.check_at("c", t0), None, "keys are independent");
    }

    #[test]
    fn a_retry_time_of_zero_still_answers_at_least_one_second() {
        let cooldowns = Cooldowns::new(LONGEST, 10);
        let t0 = Instant::now();
        cooldowns.start_at("a", 0, t0);
        assert_eq!(
            cooldowns.check_at("a", t0 + Duration::from_millis(999)),
            Some(1)
        );
        assert_eq!(cooldowns.check_at("a", t0 + Duration::from_secs(1)), None);
    }

    #[test]
    fn a_full_table_drops_ended_cooldowns_and_never_grows() {
        let cooldowns = Cooldowns::new(LONGEST, 2);
        let t0 = Instant::now();
        cooldowns.start_at("a", 1, t0);
        cooldowns.start_at("b", 60, t0);
        cooldowns.start_at("c", 60, t0);
        assert_eq!(cooldowns.len(), 2, "both live: c is not recorded");
        assert_eq!(cooldowns.check_at("c", t0), None);
        let later = t0 + Duration::from_secs(2);
        cooldowns.start_at("c", 60, later);
        assert_eq!(cooldowns.len(), 2, "a ended and made room");
        assert!(cooldowns.check_at("c", later).is_some());
        assert!(cooldowns.check_at("b", later).is_some());
        cooldowns.start_at("b", 60, later);
        assert_eq!(cooldowns.len(), 2, "a known key replaces its own");
    }
}
