//! The boundaries, which is where a trigger's bugs live.
//!
//! A trigger wrong by one basis point or one millisecond costs either a
//! transaction on every tick or a price that never updates, and neither shows up
//! as a crash. So every test here sits exactly on a threshold, one below it, or
//! on a value that would break the arithmetic.

use kanon_relayer::{
    triggers::{Decision, Published, Triggers, Q64},
    RelayerConfig,
};

/// Both sides are `Q64.64`, the representation the price account stores and the
/// one `VerifiedFeed::price` hands over. There is no second scale to disagree
/// with, which is the point.
fn scaled(value: u128) -> Q64 {
    Q64::from_q64_64(value)
}

const HEARTBEAT_MS: u64 = 900_000;
const DEVIATION_BPS: u32 = 50;

/// Built through `parse`, because that is the only way to obtain a
/// `RelayerConfig` -- which is the point of `Triggers::new` taking one.
fn triggers() -> Triggers {
    let text = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["https://oracle-gateway-1.a.redstone.finance"]

[chain]
sequencer_url = "https://testnet.lez.logos.co"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {HEARTBEAT_MS}
deviation_bps = {DEVIATION_BPS}

[[feed]]
id = "BTC"
"#
    );
    Triggers::new(&RelayerConfig::parse(&text).expect("the fixture config is valid"))
}

/// A published price the basis-point arithmetic is easy to read against:
/// 1 bp is 100, 50 bps is `5_000`.
const PUBLISHED: u128 = 1_000_000;

fn published_at(at_ms: u64) -> Published {
    Published {
        price: scaled(PUBLISHED),
        at_ms,
    }
}

#[test]
fn nothing_published_submits() {
    assert_eq!(
        triggers().decide(None, scaled(PUBLISHED), 0),
        Decision::FirstPublication
    );
    assert!(Decision::FirstPublication.submits());
}

#[test]
fn the_heartbeat_fires_exactly_on_the_threshold_and_not_one_millisecond_before() {
    let trigger = triggers();

    let due = trigger.decide(Some(published_at(0)), scaled(PUBLISHED), HEARTBEAT_MS);
    assert_eq!(
        due,
        Decision::Heartbeat {
            elapsed_ms: HEARTBEAT_MS
        },
        "a threshold a value can sit exactly on without firing never fires on a chain \
         whose clock ticks in whole milliseconds"
    );

    let early = trigger.decide(Some(published_at(0)), scaled(PUBLISHED), HEARTBEAT_MS - 1);
    assert_eq!(
        early,
        Decision::Hold {
            elapsed_ms: HEARTBEAT_MS - 1,
            bps: 0
        }
    );
    assert!(!early.submits());
}

#[test]
fn deviation_fires_exactly_on_the_threshold_and_not_one_point_below() {
    let trigger = triggers();
    // 50 bps of 1_000_000 is 5_000.
    let on_threshold = PUBLISHED + 5_000;
    let below = PUBLISHED + 4_999;

    assert_eq!(
        trigger.decide(Some(published_at(0)), scaled(on_threshold), 1),
        Decision::Deviation { bps: 50 }
    );
    assert_eq!(
        trigger.decide(Some(published_at(0)), scaled(below), 1),
        Decision::Hold {
            elapsed_ms: 1,
            bps: 49
        }
    );
}

#[test]
fn a_fall_counts_as_much_as_a_rise() {
    // Symmetry is not decorative: a relayer that only noticed rises would hold
    // through every crash, which is the move consumers most need published.
    let trigger = triggers();
    assert_eq!(
        trigger.decide(Some(published_at(0)), scaled(PUBLISHED - 5_000), 1),
        Decision::Deviation { bps: 50 }
    );
}

#[test]
fn when_both_would_fire_the_heartbeat_is_the_reason_reported() {
    // The submission was due whatever the price did, and a log line claiming the
    // price moved would send an operator looking for a move that was incidental.
    let trigger = triggers();
    let moved_a_lot = PUBLISHED * 2;
    assert_eq!(
        trigger.decide(Some(published_at(0)), scaled(moved_a_lot), HEARTBEAT_MS),
        Decision::Heartbeat {
            elapsed_ms: HEARTBEAT_MS
        }
    );
}

#[test]
fn a_clock_that_went_backwards_reads_as_no_time_passed() {
    // A sequencer restart or a read from a stale replica. Wrapping would produce
    // an enormous elapsed and submit on every tick forever.
    let trigger = triggers();
    let decision = trigger.decide(Some(published_at(10_000)), scaled(PUBLISHED), 9_000);
    assert_eq!(
        decision,
        Decision::Hold {
            elapsed_ms: 0,
            bps: 0
        }
    );
}

#[test]
fn a_published_price_of_zero_submits_rather_than_dividing_by_it() {
    // Zero is not a price and the on-chain verifier rejects it, so any candidate
    // against it is an unbounded move.
    let trigger = triggers();
    let decision = trigger.decide(
        Some(Published {
            price: scaled(0),
            at_ms: 0,
        }),
        scaled(1),
        1,
    );
    assert_eq!(decision, Decision::Deviation { bps: u32::MAX });
}

#[test]
fn an_enormous_move_saturates_rather_than_overflowing() {
    // `difference * 10_000` does not fit a u128 here. Saturating is right: it can
    // only mean a move far past any threshold an operator could configure.
    let trigger = triggers();
    let decision = trigger.decide(
        Some(Published {
            price: scaled(1),
            at_ms: 0,
        }),
        scaled(u128::MAX),
        1,
    );
    assert_eq!(decision, Decision::Deviation { bps: u32::MAX });
}

#[test]
fn an_unchanged_price_inside_the_heartbeat_holds() {
    let trigger = triggers();
    let decision = trigger.decide(Some(published_at(0)), scaled(PUBLISHED), 60_000);
    assert_eq!(
        decision,
        Decision::Hold {
            elapsed_ms: 60_000,
            bps: 0
        }
    );
    assert!(!decision.submits());
}

#[test]
fn an_enormous_difference_over_an_enormous_price_is_still_a_small_move() {
    // Copilot on #78. `difference * 10_000` overflows here, but the true ratio is
    // ten basis points -- a price that barely moved. Saturating to u32::MAX would
    // fire every configured threshold on it, every round, forever.
    let trigger = triggers();
    let published = u128::MAX;
    let difference = u128::MAX / 1_000;
    let decision = trigger.decide(
        Some(Published {
            price: scaled(published),
            at_ms: 0,
        }),
        scaled(published - difference),
        1,
    );
    assert_eq!(
        decision,
        Decision::Hold {
            elapsed_ms: 1,
            bps: 10
        },
        "a one-in-a-thousand move is 10 bps, whatever the magnitudes are"
    );
}

#[test]
fn a_genuinely_enormous_move_still_saturates() {
    // The other side of the same arithmetic: when the ratio really is past
    // anything configurable, the answer is still the ceiling.
    let trigger = triggers();
    let decision = trigger.decide(
        Some(Published {
            price: scaled(1),
            at_ms: 0,
        }),
        scaled(u128::MAX),
        1,
    );
    assert_eq!(decision, Decision::Deviation { bps: u32::MAX });
}

/// Two feeds, one on `[triggers]`'s thresholds and one on its own (F8: "update
/// triggers per feed").
fn two_feeds() -> RelayerConfig {
    RelayerConfig::parse(&format!(
        r#"
[data_service]
gateways = ["https://oracle-gateway-1.a.redstone.finance"]

[chain]
sequencer_url = "https://testnet.lez.logos.co"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {HEARTBEAT_MS}
deviation_bps = {DEVIATION_BPS}

[[feed]]
id = "BTC"

[[feed]]
id = "ETH"
heartbeat_ms = 120000
deviation_bps = 200
"#
    ))
    .expect("a feed with its own triggers is valid")
}

#[test]
fn each_feed_keeps_its_own_heartbeat() {
    let config = two_feeds();
    let [btc, eth] = [&config.feeds[0], &config.feeds[1]];
    let now = 120_000;
    // ETH's own two minutes have passed; BTC's fifteen have not.
    assert_eq!(
        Triggers::for_feed(&config, eth).decide(Some(published_at(0)), scaled(PUBLISHED), now),
        Decision::Heartbeat { elapsed_ms: now }
    );
    assert!(matches!(
        Triggers::for_feed(&config, btc).decide(Some(published_at(0)), scaled(PUBLISHED), now),
        Decision::Hold { .. }
    ));
}

#[test]
fn each_feed_keeps_its_own_deviation_threshold() {
    let config = two_feeds();
    let [btc, eth] = [&config.feeds[0], &config.feeds[1]];
    // 100 bps: past BTC's 50, inside ETH's 200.
    let moved = scaled(PUBLISHED + 10_000);
    assert!(matches!(
        Triggers::for_feed(&config, btc).decide(Some(published_at(0)), moved, 1),
        Decision::Deviation { .. }
    ));
    assert!(matches!(
        Triggers::for_feed(&config, eth).decide(Some(published_at(0)), moved, 1),
        Decision::Hold { .. }
    ));
}

#[test]
fn a_derived_poll_follows_the_shortest_heartbeat() {
    // A quarter of ETH's two minutes, not of the service's fifteen: one loop
    // polls every feed, and ETH's heartbeat could not be kept at 225 s polls.
    assert_eq!(two_feeds().poll_ms(), 30_000);
}
