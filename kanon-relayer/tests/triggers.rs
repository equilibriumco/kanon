//! The boundaries, which is where a trigger's bugs live.
//!
//! A trigger wrong by one basis point or one millisecond costs either a
//! transaction on every tick or a price that never updates, and neither shows up
//! as a crash. So every test here sits exactly on a threshold, one below it, or
//! on a value that would break the arithmetic.

use kanon_relayer::{
    config::Triggers as Configured,
    triggers::{Decision, Published, Scaled, TriggerError, Triggers},
};

/// The feed's decimals. Both sides of every comparison must be on this scale, and
/// the type is what enforces it.
const DECIMALS: u8 = 8;

fn scaled(value: u128) -> Scaled {
    Scaled::new(value, DECIMALS)
}

const HEARTBEAT_MS: u64 = 900_000;
const DEVIATION_BPS: u32 = 50;

fn triggers() -> Triggers {
    Triggers::new(&Configured {
        heartbeat_ms: HEARTBEAT_MS,
        deviation_bps: DEVIATION_BPS,
    })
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
        triggers()
            .decide(None, scaled(PUBLISHED), 0)
            .expect("both sides are on the feed's scale"),
        Decision::FirstPublication
    );
    assert!(Decision::FirstPublication.submits());
}

#[test]
fn the_heartbeat_fires_exactly_on_the_threshold_and_not_one_millisecond_before() {
    let trigger = triggers();

    let due = trigger
        .decide(Some(published_at(0)), scaled(PUBLISHED), HEARTBEAT_MS)
        .expect("both sides are on the feed's scale");
    assert_eq!(
        due,
        Decision::Heartbeat {
            elapsed_ms: HEARTBEAT_MS
        },
        "a threshold a value can sit exactly on without firing never fires on a chain \
         whose clock ticks in whole milliseconds"
    );

    let early = trigger
        .decide(Some(published_at(0)), scaled(PUBLISHED), HEARTBEAT_MS - 1)
        .expect("both sides are on the feed's scale");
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
        trigger
            .decide(Some(published_at(0)), scaled(on_threshold), 1)
            .expect("both sides are on the feed's scale"),
        Decision::Deviation { bps: 50 }
    );
    assert_eq!(
        trigger
            .decide(Some(published_at(0)), scaled(below), 1)
            .expect("both sides are on the feed's scale"),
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
        trigger
            .decide(Some(published_at(0)), scaled(PUBLISHED - 5_000), 1)
            .expect("both sides are on the feed's scale"),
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
        trigger
            .decide(Some(published_at(0)), scaled(moved_a_lot), HEARTBEAT_MS)
            .expect("both sides are on the feed's scale"),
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
    let decision = trigger
        .decide(Some(published_at(10_000)), scaled(PUBLISHED), 9_000)
        .expect("both sides are on the feed's scale");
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
    let decision = trigger
        .decide(
            Some(Published {
                price: scaled(0),
                at_ms: 0,
            }),
            scaled(1),
            1,
        )
        .expect("both sides are on the feed's scale");
    assert_eq!(decision, Decision::Deviation { bps: u32::MAX });
}

#[test]
fn an_enormous_move_saturates_rather_than_overflowing() {
    // `difference * 10_000` does not fit a u128 here. Saturating is right: it can
    // only mean a move far past any threshold an operator could configure.
    let trigger = triggers();
    let decision = trigger
        .decide(
            Some(Published {
                price: scaled(1),
                at_ms: 0,
            }),
            scaled(u128::MAX),
            1,
        )
        .expect("both sides are on the feed's scale");
    assert_eq!(decision, Decision::Deviation { bps: u32::MAX });
}

#[test]
fn an_unchanged_price_inside_the_heartbeat_holds() {
    let trigger = triggers();
    let decision = trigger
        .decide(Some(published_at(0)), scaled(PUBLISHED), 60_000)
        .expect("both sides are on the feed's scale");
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
fn a_scale_mismatch_is_an_error_rather_than_a_plausible_deviation() {
    // @diogofriggo on #78. The candidate is scaled by `parse_latest` at the feed's
    // configured decimals; the published value is read off an account carrying its
    // own. Two bare integers on different scales give a believable basis-point
    // figure rather than an error -- a feed that holds through every move, or
    // submits on every tick, with clean logs. The type refuses instead.
    let trigger = triggers();
    let published = Published {
        price: Scaled::new(PUBLISHED, 8),
        at_ms: 0,
    };
    let candidate = Scaled::new(PUBLISHED, 18);

    assert_eq!(
        trigger.decide(Some(published), candidate, 1),
        Err(TriggerError::ScaleMismatch {
            published: 8,
            candidate: 18,
        })
    );
}

#[test]
fn nothing_published_needs_no_scale_to_agree_with() {
    // There is nothing to compare against, so a first publication cannot mismatch.
    let trigger = triggers();
    assert_eq!(
        trigger.decide(None, Scaled::new(1, 18), 0),
        Ok(Decision::FirstPublication)
    );
}
