//! How long to wait before the next connection attempt.

use std::time::{Duration, Instant};

use rand::Rng;

/// Every delay and interval of the helper, so tests can run them faster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// The first wait after a failure.
    pub first: Duration,
    /// The longest normal wait.
    pub max: Duration,
    /// A connection that lasted this long starts the next backoff from [`Timing::first`].
    pub reset_after: Duration,
    /// After 401 or close code 4001 (the token is not accepted) and 1008.
    pub unauthorized: Duration,
    /// After close code 4003: the feeder awaits approval (MLAT).
    pub awaiting_approval: Duration,
    /// After close code 4006: MLAT waits for the location the owner sets on the website.
    /// Short, so MLAT starts soon after a first location is saved.
    pub awaiting_location: Duration,
    /// A server's `Retry-After` is honoured up to this.
    pub retry_after_cap: Duration,
    /// Our own WebSocket ping.
    pub ping_every: Duration,
    /// Nothing heard from the server for this long: the connection is dead.
    pub silence: Duration,
    /// DNS, TCP, TLS and the WebSocket upgrade together.
    pub connect_timeout: Duration,
    /// How often the config file is checked for changes.
    pub config_poll: Duration,
    /// A waiting Beast connection older than this, with data pending, is dropped at connect time.
    pub stale_local: Duration,
}

impl Timing {
    pub const REAL: Timing = Timing {
        first: Duration::from_secs(1),
        max: Duration::from_secs(60),
        reset_after: Duration::from_secs(60),
        unauthorized: Duration::from_secs(10 * 60),
        awaiting_approval: Duration::from_secs(5 * 60),
        awaiting_location: Duration::from_secs(2 * 60),
        retry_after_cap: Duration::from_secs(60 * 60),
        ping_every: Duration::from_secs(30),
        silence: Duration::from_secs(90),
        connect_timeout: Duration::from_secs(20),
        config_poll: Duration::from_secs(2),
        stale_local: Duration::from_secs(5),
    };
}

impl Default for Timing {
    fn default() -> Self {
        Self::REAL
    }
}

/// What the end of a connection or attempt calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// The usual doubling backoff.
    Normal,
    /// The server asked for at least this long (429, 503): `max(step, f) + uniform(0..=f/2)`
    /// with `f` the Retry-After capped at [`Timing::retry_after_cap`].
    RetryAfter(Duration),
    /// 401 or 4001 (the token is not accepted), 1008.
    Unauthorized,
    /// 4003: awaiting approval.
    AwaitingApproval,
    /// 4006: no location set for MLAT yet.
    AwaitingLocation,
    /// 4002: reconnect at once (once; a repeat soon after backs off normally).
    AtOnce,
}

#[derive(Debug, Clone)]
pub struct Backoff {
    timing: Timing,
    step: Duration,
    connected_at: Option<Instant>,
    last_at_once: Option<Instant>,
}

impl Backoff {
    pub fn new(timing: Timing) -> Self {
        Self {
            timing,
            step: timing.first,
            connected_at: None,
            last_at_once: None,
        }
    }

    /// A connection was established at `now`.
    pub fn connected(&mut self, now: Instant) {
        self.connected_at = Some(now);
    }

    /// The connection or attempt ended at `now`: the wait before the next attempt.
    pub fn next(&mut self, wait: Wait, now: Instant, rng: &mut impl Rng) -> Duration {
        let t = self.timing;
        if let Some(at) = self.connected_at.take()
            && now.saturating_duration_since(at) >= t.reset_after
        {
            self.step = t.first;
        }
        match wait {
            Wait::Normal => self.step_on(rng),
            Wait::RetryAfter(r) => {
                // The server's wait is a floor, with up to half of it again on top, so feeders
                // given the same Retry-After don't all return at once.
                let f = r.min(t.retry_after_cap);
                let extra = rng.random_range(0..=f.as_millis() as u64 / 2);
                self.step_on(rng).max(f) + Duration::from_millis(extra)
            }
            Wait::Unauthorized => t.unauthorized,
            Wait::AwaitingApproval => t.awaiting_approval,
            Wait::AwaitingLocation => t.awaiting_location,
            Wait::AtOnce => {
                let recent = self
                    .last_at_once
                    .is_some_and(|l| now.saturating_duration_since(l) < t.reset_after);
                self.last_at_once = Some(now);
                if recent {
                    self.step_on(rng)
                } else {
                    Duration::ZERO
                }
            }
        }
    }

    /// A random wait between half the step and the step, then the step doubles up to the max.
    fn step_on(&mut self, rng: &mut impl Rng) -> Duration {
        let step = self.step;
        self.step = (step * 2).min(self.timing.max);
        let lo = step.as_millis() as u64 / 2;
        let hi = step.as_millis() as u64;
        Duration::from_millis(rng.random_range(lo..=hi))
    }
}
