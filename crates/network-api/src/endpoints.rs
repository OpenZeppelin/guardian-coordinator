use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MAX_VERDICT_AGE: Duration = Duration::from_secs(2 * 3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Unchecked,
    Matches,
    Mismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usable {
    Yes,
    No,
    CheckFirst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    BecameMismatch,
    Recovered,
    Unchanged,
}

#[derive(Debug, Clone, Copy)]
struct State {
    verdict: Verdict,
    checked_at: Option<Instant>,
}

#[derive(Debug)]
pub struct EndpointIdentity {
    state: Mutex<State>,
}

impl Default for EndpointIdentity {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                verdict: Verdict::Unchecked,
                checked_at: None,
            }),
        }
    }
}

impl EndpointIdentity {
    fn read(&self) -> State {
        *self.state.lock().expect("endpoint identity lock")
    }

    pub fn verdict(&self) -> Verdict {
        self.read().verdict
    }

    pub fn usable_now(&self) -> Usable {
        self.usable_at(Instant::now())
    }

    pub fn usable_at(&self, now: Instant) -> Usable {
        let state = self.read();
        let stale = state
            .checked_at
            .is_some_and(|at| now.saturating_duration_since(at) >= MAX_VERDICT_AGE);
        match state.verdict {
            Verdict::Matches if stale => Usable::CheckFirst,
            Verdict::Matches => Usable::Yes,
            Verdict::Mismatch => Usable::No,
            Verdict::Unchecked => Usable::CheckFirst,
        }
    }

    pub fn due(&self, now: Instant, recheck: Duration) -> bool {
        match self.read().checked_at {
            None => true,
            Some(at) => now.saturating_duration_since(at) >= recheck,
        }
    }

    pub fn record(&self, matches: bool, started_at: Instant) -> Transition {
        let mut state = self.state.lock().expect("endpoint identity lock");
        if state.checked_at.is_some_and(|at| at > started_at) {
            return Transition::Unchanged;
        }
        let before = state.verdict;
        let after = if matches {
            Verdict::Matches
        } else {
            Verdict::Mismatch
        };
        *state = State {
            verdict: after,
            checked_at: Some(started_at),
        };
        match (before, after) {
            (Verdict::Matches | Verdict::Unchecked, Verdict::Mismatch) => {
                Transition::BecameMismatch
            }
            (Verdict::Mismatch, Verdict::Matches) => Transition::Recovered,
            _ => Transition::Unchanged,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeReport {
    pub usable: u32,
    pub total: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn a_new_endpoint_is_checked_before_use_and_is_due() {
        let endpoint = EndpointIdentity::default();
        assert_eq!(endpoint.usable_now(), Usable::CheckFirst);
        assert!(endpoint.due(Instant::now(), HOUR));
    }

    #[test]
    fn verdicts_decide_use_and_transitions_are_reported_once() {
        let endpoint = EndpointIdentity::default();
        let t0 = Instant::now();
        assert_eq!(endpoint.record(true, t0), Transition::Unchanged);
        assert_eq!(endpoint.usable_now(), Usable::Yes);
        assert!(!endpoint.due(t0, HOUR));
        assert!(endpoint.due(t0 + HOUR, HOUR));

        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(endpoint.record(false, t1), Transition::BecameMismatch);
        assert_eq!(endpoint.usable_now(), Usable::No);
        let t2 = t1 + Duration::from_secs(1);
        assert_eq!(endpoint.record(false, t2), Transition::Unchanged);

        let t3 = t2 + Duration::from_secs(1);
        assert_eq!(endpoint.record(true, t3), Transition::Recovered);
        assert_eq!(endpoint.usable_now(), Usable::Yes);
    }

    #[test]
    fn a_first_check_finding_another_network_is_a_transition() {
        let endpoint = EndpointIdentity::default();
        assert_eq!(
            endpoint.record(false, Instant::now()),
            Transition::BecameMismatch
        );
        assert_eq!(endpoint.verdict(), Verdict::Mismatch);
    }

    #[test]
    fn an_older_result_never_overwrites_a_newer_one() {
        let endpoint = EndpointIdentity::default();
        let started_early = Instant::now();
        let started_late = started_early + Duration::from_secs(5);
        assert_eq!(
            endpoint.record(false, started_late),
            Transition::BecameMismatch
        );
        assert_eq!(endpoint.record(true, started_early), Transition::Unchanged);
        assert_eq!(endpoint.usable_now(), Usable::No);
    }

    #[test]
    fn a_match_older_than_the_maximum_age_is_checked_again_before_use() {
        let endpoint = EndpointIdentity::default();
        let t0 = Instant::now();
        endpoint.record(true, t0);
        assert_eq!(
            endpoint.usable_at(t0 + MAX_VERDICT_AGE - Duration::from_secs(1)),
            Usable::Yes
        );
        assert_eq!(endpoint.usable_at(t0 + MAX_VERDICT_AGE), Usable::CheckFirst);
    }

    #[test]
    fn a_transport_failure_records_nothing_so_the_endpoint_stays_due() {
        let endpoint = EndpointIdentity::default();
        let t0 = Instant::now();
        endpoint.record(true, t0);
        let later = t0 + HOUR;
        assert!(endpoint.due(later, HOUR));
        assert_eq!(endpoint.usable_now(), Usable::Yes);
        assert!(endpoint.due(later + Duration::from_secs(15), HOUR));
    }
}
