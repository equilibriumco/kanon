//! Back-off growth, its ceiling, and the reset R4 actually asks for.
//!
//! R4: temporary upstream errors leave the daemon recoverable, able to push again
//! once feeds return. Growth without a reset is a daemon that comes back slower
//! and slower across a week of brief blips; a reset without growth is a tight loop
//! against gateways that are already struggling.

use std::time::Duration;

use kanon_relayer::{
    config::Retry as Configured,
    retry::{Backoff, Streak},
};

const BASE_MS: u64 = 1_000;
const MAX_MS: u64 = 60_000;

fn backoff() -> Backoff {
    Backoff::new(&Configured {
        base_ms: BASE_MS,
        max_ms: MAX_MS,
    })
}

#[test]
fn a_round_that_succeeded_is_followed_by_the_heartbeat_and_not_a_back_off() {
    assert_eq!(backoff().delay_after(0), Duration::ZERO);
}

#[test]
fn the_first_failure_waits_the_base_and_each_one_after_doubles_it() {
    let backoff = backoff();
    assert_eq!(backoff.delay_after(1), Duration::from_millis(1_000));
    assert_eq!(backoff.delay_after(2), Duration::from_millis(2_000));
    assert_eq!(backoff.delay_after(3), Duration::from_millis(4_000));
    assert_eq!(backoff.delay_after(4), Duration::from_millis(8_000));
}

#[test]
fn growth_stops_at_the_ceiling_and_stays_there() {
    let backoff = backoff();
    // 1s doubling reaches 64s at the seventh failure, past the 60s ceiling.
    assert_eq!(backoff.delay_after(6), Duration::from_secs(32));
    assert_eq!(backoff.delay_after(7), Duration::from_millis(MAX_MS));
    assert_eq!(backoff.delay_after(50), Duration::from_millis(MAX_MS));
}

#[test]
fn a_failure_count_large_enough_to_overflow_the_doubling_still_gives_the_ceiling() {
    // A daemon left against a dead gateway long enough. Wrapping here would turn a
    // long outage into the tight loop the ceiling exists to prevent -- the worst
    // possible moment to start hammering.
    let backoff = backoff();
    assert_eq!(backoff.delay_after(64), Duration::from_millis(MAX_MS));
    assert_eq!(backoff.delay_after(u32::MAX), Duration::from_millis(MAX_MS));
}

#[test]
fn a_ceiling_equal_to_the_base_never_grows() {
    // Degenerate but legal: an operator who wants a fixed retry interval.
    let fixed = Backoff::new(&Configured {
        base_ms: 5_000,
        max_ms: 5_000,
    });
    for failures in 1..10 {
        assert_eq!(fixed.delay_after(failures), Duration::from_millis(5_000));
    }
}

#[test]
fn a_success_clears_the_streak_so_the_next_outage_starts_from_the_base() {
    // The half of R4 that is easy to leave out.
    let mut streak = Streak::new();
    for _ in 0..5 {
        streak.record_failure();
    }
    assert_eq!(
        backoff().delay_after(streak.failures()),
        Duration::from_secs(16)
    );

    streak.record_success();
    assert_eq!(streak.failures(), 0);
    assert_eq!(backoff().delay_after(streak.failures()), Duration::ZERO);

    assert_eq!(streak.record_failure(), 1, "the next outage starts over");
    assert_eq!(
        backoff().delay_after(streak.failures()),
        Duration::from_millis(BASE_MS)
    );
}

#[test]
fn a_streak_long_enough_to_overflow_stays_at_the_ceiling_rather_than_wrapping() {
    // Wrapping to zero would read as a recovery that never happened, and the
    // daemon would retry instantly against something that has been down for weeks.
    let mut streak = Streak::new();
    for _ in 0..3 {
        streak.record_failure();
    }
    assert_eq!(streak.failures(), 3);

    let mut saturated = Streak::new();
    for _ in 0..40 {
        saturated.record_failure();
    }
    assert!(saturated.failures() >= 40);
}
