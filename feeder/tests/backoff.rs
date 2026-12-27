//! The reconnect waits: 1 s doubling to 60 s with 50–100 % jitter, reset after 60 s
//! connected, 10 minutes after 401, 5 minutes after 4003, Retry-After as a floor.

use std::time::{Duration, Instant};

use oceania_feeder::backoff::{Backoff, Timing, Wait};
use rand::{SeedableRng, rngs::StdRng};

const S: Duration = Duration::from_secs(1);

fn rng() -> StdRng {
    StdRng::seed_from_u64(7)
}

#[test]
fn the_real_timing() {
    let t = Timing::REAL;
    assert_eq!(t.first, S);
    assert_eq!(t.max, 60 * S);
    assert_eq!(t.reset_after, 60 * S);
    assert_eq!(t.unauthorized, 600 * S);
    assert_eq!(t.awaiting_approval, 300 * S);
    assert_eq!(t.awaiting_location, 120 * S);
    assert_eq!(t.ping_every, 30 * S);
    assert_eq!(t.silence, 90 * S);
}

#[test]
fn doubles_from_one_second_to_sixty_with_jitter_between_half_and_all() {
    let mut b = Backoff::new(Timing::REAL);
    let mut r = rng();
    let now = Instant::now();
    let steps = [1u64, 2, 4, 8, 16, 32, 60, 60, 60, 60];
    for (i, step) in steps.iter().enumerate() {
        let d = b.next(Wait::Normal, now, &mut r);
        let step = Duration::from_secs(*step);
        assert!(
            d >= step / 2 && d <= step,
            "attempt {i}: {d:?} not in [{:?}, {step:?}]",
            step / 2
        );
    }
}

#[test]
fn jitter_spreads_over_the_whole_range() {
    let mut r = rng();
    let (mut lo, mut hi) = (Duration::MAX, Duration::ZERO);
    for _ in 0..500 {
        let d = Backoff::new(Timing::REAL).next(Wait::Normal, Instant::now(), &mut r);
        lo = lo.min(d);
        hi = hi.max(d);
    }
    // Half a second to a second, and actually spread (not a constant).
    assert!(lo >= S / 2 && lo < Duration::from_millis(560), "{lo:?}");
    assert!(hi <= S && hi > Duration::from_millis(940), "{hi:?}");
}

#[test]
fn sixty_seconds_connected_resets_the_backoff_and_less_does_not() {
    let mut r = rng();
    let t0 = Instant::now();
    let mut b = Backoff::new(Timing::REAL);
    for _ in 0..8 {
        b.next(Wait::Normal, t0, &mut r);
    }
    b.connected(t0);
    let d = b.next(Wait::Normal, t0 + 60 * S, &mut r);
    assert!(d <= S, "reset after 60 s: {d:?}");

    let mut b = Backoff::new(Timing::REAL);
    for _ in 0..8 {
        b.next(Wait::Normal, t0, &mut r);
    }
    b.connected(t0);
    let d = b.next(Wait::Normal, t0 + 59 * S, &mut r);
    assert!(d >= 30 * S, "59 s is not enough to reset: {d:?}");
}

#[test]
fn unauthorized_waits_ten_minutes_and_awaiting_approval_five() {
    let mut r = rng();
    let mut b = Backoff::new(Timing::REAL);
    let now = Instant::now();
    assert_eq!(b.next(Wait::Unauthorized, now, &mut r), 600 * S);
    assert_eq!(b.next(Wait::Unauthorized, now, &mut r), 600 * S);
    assert_eq!(b.next(Wait::AwaitingApproval, now, &mut r), 300 * S);
}

#[test]
fn awaiting_location_waits_two_minutes_every_time() {
    let mut r = rng();
    let mut b = Backoff::new(Timing::REAL);
    let now = Instant::now();
    assert_eq!(b.next(Wait::AwaitingLocation, now, &mut r), 120 * S);
    assert_eq!(b.next(Wait::AwaitingLocation, now, &mut r), 120 * S);
}

#[test]
fn retry_after_is_a_floor_with_jitter_on_top_and_capped_at_an_hour() {
    // wait = max(step, f) + uniform(0..=f/2), f = min(Retry-After, cap)
    let mut r = rng();
    let now = Instant::now();
    let (mut lo, mut hi) = (Duration::MAX, Duration::ZERO);
    for _ in 0..300 {
        let d = Backoff::new(Timing::REAL).next(Wait::RetryAfter(40 * S), now, &mut r);
        assert!(d >= 40 * S && d <= 60 * S, "{d:?}");
        lo = lo.min(d);
        hi = hi.max(d);
    }
    // Spread over the whole extra half, so feeders told the same Retry-After don't return together.
    assert!(lo < 42 * S && hi > 58 * S, "{lo:?}..{hi:?}");
    // A larger backoff step wins over a small Retry-After.
    let mut b = Backoff::new(Timing::REAL);
    for _ in 0..8 {
        b.next(Wait::Normal, now, &mut r);
    }
    let d = b.next(Wait::RetryAfter(S), now, &mut r);
    assert!(d >= 30 * S && d <= 60 * S + S / 2, "{d:?}");
    let d = Backoff::new(Timing::REAL).next(Wait::RetryAfter(86_400 * S), now, &mut r);
    assert!(d >= 3600 * S && d <= 5400 * S, "{d:?}");
}

#[test]
fn at_once_is_immediate_only_when_not_repeated() {
    let mut r = rng();
    let t0 = Instant::now();
    let mut b = Backoff::new(Timing::REAL);
    assert_eq!(b.next(Wait::AtOnce, t0, &mut r), Duration::ZERO);
    let d = b.next(Wait::AtOnce, t0 + 5 * S, &mut r);
    assert!(d >= S / 2, "a repeat within a minute backs off: {d:?}");
    assert_eq!(b.next(Wait::AtOnce, t0 + 120 * S, &mut r), Duration::ZERO);
}
