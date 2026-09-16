//! Back-off growth, its ceiling, and the reset R4 actually asks for.
//!
//! R4: temporary upstream errors leave the daemon recoverable, able to push again
//! once feeds return. Growth without a reset is a daemon that comes back slower
//! and slower across a week of brief blips; a reset without growth is a tight loop
//! against gateways that are already struggling.

use std::time::Duration;

use kanon_relayer::{
    retry::{Backoff, Jitter, Streak},
    RelayerConfig,
};

const BASE_MS: u64 = 1_000;
const MAX_MS: u64 = 60_000;

/// Built through `parse`, the only way to obtain a `RelayerConfig` -- which is
/// why `Backoff::new` takes one.
fn config_with(base_ms: u64, max_ms: u64, heartbeat_ms: u64) -> RelayerConfig {
    let text = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["https://oracle-gateway-1.a.redstone.finance"]
timeout_ms = 1000

[chain]
sequencer_url = "https://testnet.lez.logos.co"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {heartbeat_ms}
deviation_bps = 50

[retry]
base_ms = {base_ms}
max_ms = {max_ms}

[[feed]]
id = "BTC"
"#
    );
    RelayerConfig::parse(&text).expect("the fixture config is valid")
}

fn backoff() -> Backoff {
    Backoff::new(&config_with(BASE_MS, MAX_MS, 900_000))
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
    let fixed = Backoff::new(&config_with(5_000, 5_000, 900_000));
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

// The saturation case moved into a unit test in `src/retry.rs`: reaching u32::MAX
// honestly means seeding the private field, and a loop of forty increments proved
// nothing about it. Copilot on #79.

#[test]
fn jitter_only_ever_shortens_a_delay() {
    // Upward jitter would undo the rule that the ceiling stays below the
    // heartbeat, and reintroduce the skipped round the ceiling exists to prevent.
    let backoff = backoff();
    for failures in 1..12_u32 {
        let full = backoff.delay_after(failures);
        for roll in [
            0_u16,
            1,
            1_000,
            30_000,
            u16::MAX / 2,
            u16::MAX - 1,
            u16::MAX,
        ] {
            let jittered = backoff.jittered(failures, roll);
            assert!(
                jittered <= full,
                "roll {roll} stretched {failures} failures from {full:?} to {jittered:?}"
            );
        }
    }
}

#[test]
fn the_squeeze_is_bounded_so_the_back_off_still_backs_off() {
    // Decorrelation is worth nothing if the low roll collapses the delay: three
    // quarters is the floor.
    let backoff = backoff();
    let full = backoff.delay_after(4);
    assert_eq!(full, Duration::from_secs(8));
    assert_eq!(backoff.jittered(4, 0), Duration::from_secs(6));
    assert_eq!(backoff.jittered(4, u16::MAX), full);
}

#[test]
fn two_daemons_do_not_retry_in_lockstep() {
    // The property the whole thing exists for. Same outage, same failure count,
    // different processes -- the delays must not line up.
    let backoff = backoff();
    let mut one = Jitter::from_seed(1);
    let mut two = Jitter::from_seed(2);

    let (mut agreements, rounds) = (0, 64);
    for _ in 0..rounds {
        if backoff.jittered(5, one.roll()) == backoff.jittered(5, two.roll()) {
            agreements += 1;
        }
    }
    assert!(
        agreements < rounds / 4,
        "{agreements} of {rounds} delays coincided, which is lockstep rather than jitter"
    );
}

#[test]
fn a_seeded_jitter_repeats_so_a_test_can_rely_on_it() {
    let first: Vec<u16> = {
        let mut jitter = Jitter::from_seed(42);
        (0..8).map(|_| jitter.roll()).collect()
    };
    let second: Vec<u16> = {
        let mut jitter = Jitter::from_seed(42);
        (0..8).map(|_| jitter.roll()).collect()
    };
    assert_eq!(first, second);
    assert!(
        first
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            > 4,
        "a generator that returns the same value every time is not jitter: {first:?}"
    );
}
