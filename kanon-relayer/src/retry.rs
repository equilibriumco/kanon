//! What happens after a round fails (M4-05), and how the daemon comes back (R4).
//!
//! R4 asks that temporary upstream errors leave the daemon *recoverable, able to
//! push again once feeds return*. That is two properties, and they pull in
//! opposite directions. Retrying immediately turns a gateway outage into a tight
//! loop against gateways that are already struggling. Backing off without limit
//! turns a thirty-second outage into an hour of silence, long after the feeds
//! came back.
//!
//! So: exponential growth with a ceiling, and a streak that resets the moment a
//! round succeeds. The ceiling is the interesting half -- it is bounded by the
//! heartbeat, because a back-off longer than the heartbeat does not delay a
//! round, it *skips* one, and the published price ages out while the daemon waits
//! on a gateway that is answering again.
//!
//! # What the daemon does with a failed round
//!
//! Nothing, and that is the policy rather than an omission. It does not submit,
//! because a fetch that failed produced no packages and the only alternative
//! would be republishing a value whose signatures are no longer fresh. It does
//! not advance what it believes is published. It waits [`Backoff::delay_after`]
//! and tries again.
//!
//! Kept pure, for the reason [`crate::triggers`] is: a back-off that grows wrong
//! is a daemon that either hammers an outage or sleeps through the recovery, and
//! neither looks like a failure from outside.

use std::time::Duration;

use crate::RelayerConfig;

/// Exponential back-off with a ceiling.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    base_ms: u64,
    max_ms: u64,
}

impl Backoff {
    /// Takes the back-off from a configuration that has been validated.
    ///
    /// A whole [`RelayerConfig`] rather than its `retry` table, for the reason
    /// `Triggers::new` takes one: the table's fields are public and optional, so a
    /// caller could hand over settings nothing had checked or derived. A
    /// `RelayerConfig` is only obtainable through [`RelayerConfig::parse`], and
    /// the derivation of anything omitted lives there too. @diogofriggo on #78
    /// and #79.
    #[must_use]
    pub fn new(config: &RelayerConfig) -> Self {
        let (base_ms, max_ms) = config.backoff_ms();
        Self { base_ms, max_ms }
    }

    /// [`Self::delay_after`], squeezed by a roll from [`Jitter`].
    ///
    /// Between 75% and 100% of the unjittered delay: never longer, so the
    /// heartbeat bound the ceiling carries is preserved exactly.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub const fn jittered(self, failures: u32, roll: u16) -> Duration {
        // The delay is built from `u64` milliseconds and capped at `max_ms`, so
        // this cannot truncate; `as_millis` widening to `u128` is an artefact of
        // `Duration`'s interface rather than a range this can reach.
        let full = self.delay_after(failures).as_millis();
        let span = 10_000 - JITTER_FLOOR;
        let keep = JITTER_FLOOR + (roll as u64 * span) / (u16::MAX as u64);
        // Widened before the multiply. `max_ms` is an operator's number and can
        // sit near `u64::MAX` under a long heartbeat, and scaling by ten thousand
        // first would panic in debug or wrap to a *short* delay in release --
        // turning the longest back-off into the tightest loop. Copilot on #82.
        let squeezed = full * keep as u128 / 10_000;
        // A delay that rounds away is not a delay. `base_ms = 1` is a valid
        // configuration -- validation refuses only zero -- and the lowest roll
        // keeps 75% of it, which integer division floors to nothing. The first
        // retry then ran with no pause at all: the tight loop against a dead
        // gateway that the back-off exists to prevent, on a configuration the
        // daemon accepts. Copilot on #82.
        //
        // Conditioned on `full` rather than applied always, because zero has a
        // meaning here: `delay_after(0)` is the no-failures case, where the
        // heartbeat paces the loop and a millisecond of back-off would be a
        // fiction.
        let squeezed = if full > 0 && squeezed == 0 {
            1
        } else {
            squeezed
        };
        Duration::from_millis(if squeezed > u64::MAX as u128 {
            u64::MAX
        } else {
            squeezed as u64
        })
    }

    /// How long to wait after `failures` consecutive failures.
    ///
    /// Zero failures is zero delay: a round that succeeded is followed by the
    /// heartbeat, not by a back-off. The first failure waits `base_ms`, and each
    /// one after doubles, to `max_ms`.
    ///
    /// Saturating throughout. A daemon left running against a dead gateway for a
    /// week reaches a failure count where `2^n` overflows, and the answer there is
    /// the ceiling -- not a panic, and not a wrap back to milliseconds, which
    /// would turn a long outage into the tight loop the ceiling exists to prevent.
    #[must_use]
    pub const fn delay_after(self, failures: u32) -> Duration {
        if failures == 0 {
            return Duration::ZERO;
        }
        let doublings = failures - 1;
        let grown = match 1_u64.checked_shl(doublings) {
            Some(factor) => match self.base_ms.checked_mul(factor) {
                Some(grown) => grown,
                None => self.max_ms,
            },
            None => self.max_ms,
        };
        Duration::from_millis(if grown > self.max_ms {
            self.max_ms
        } else {
            grown
        })
    }
}

/// The narrowest a jittered delay may be squeezed, in parts of ten thousand.
///
/// Seventy-five percent. Enough to decorrelate a fleet, small enough that the
/// back-off still does its job on the low roll.
const JITTER_FLOOR: u64 = 7_500;

/// Spreads a fleet's retries so they do not arrive together.
///
/// Without this, every relayer that failed on the same gateway outage retries at
/// the same second, then the same two seconds, in lockstep -- against a gateway
/// that is just coming back. The ceiling protects the gateway from one daemon and
/// not from the fleet, and these are `RedStone`'s shared public gateways rather
/// than ours. @diogofriggo on #79.
///
/// **Downward only.** A jitter that could lengthen a delay would undo the rule
/// that the ceiling stays below the heartbeat, and reintroduce the skipped round
/// the ceiling exists to prevent. Squeezing is free; stretching is not.
///
/// Seeded from the process rather than from a clock or a counter, so two daemons
/// started at the same instant on the same outage still diverge. No dependency:
/// `RandomState` is seeded randomly per process, which is exactly the property
/// needed, and the rest is a two-line generator whose statistical quality does
/// not matter for picking a number between 0.75 and 1.
#[derive(Debug, Clone)]
pub struct Jitter {
    state: u64,
}

impl Jitter {
    /// Seeded from this process, so separate daemons decorrelate.
    #[must_use]
    pub fn from_process_entropy() -> Self {
        use std::hash::{BuildHasher as _, Hasher as _};
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(0x6b61_6e6f_6e5f_6a74);
        Self::from_seed(hasher.finish())
    }

    /// Seeded explicitly, for tests that need the same sequence twice.
    #[must_use]
    pub const fn from_seed(seed: u64) -> Self {
        // Zero is the one state xorshift cannot leave, so it is nudged.
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            },
        }
    }

    /// The next roll, for [`Backoff::jittered`].
    pub const fn roll(&mut self) -> u16 {
        // xorshift64. Not cryptographic and does not need to be: it chooses how
        // much of a delay to keep.
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 48) as u16
    }
}

impl Default for Jitter {
    fn default() -> Self {
        Self::from_process_entropy()
    }
}

/// Consecutive failures, and the reset that is R4's actual requirement.
///
/// Held separately from [`Backoff`] because one is a policy and the other is
/// state. **The state is per *round*, not per feed**: M4-03 fetches one response
/// for the whole data service, so a fetch failure fails every feed at once and no
/// feed can fail independently of the others. An earlier version of this comment
/// said per-feed, which would have put the counter in the wrong place when M4-08
/// wires it up. @diogofriggo on #79.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Streak {
    failures: u32,
}

impl Streak {
    /// No failures yet.
    #[must_use]
    pub const fn new() -> Self {
        Self { failures: 0 }
    }

    /// Records a failure and returns the new count.
    ///
    /// Saturating, so a daemon that has been failing for long enough to reach
    /// `u32::MAX` stays at the ceiling rather than wrapping to zero and retrying
    /// instantly -- which would look exactly like a recovery that never happened.
    pub const fn record_failure(&mut self) -> u32 {
        self.failures = self.failures.saturating_add(1);
        self.failures
    }

    /// Records a success, which clears the streak.
    ///
    /// This is the half of R4 that is easy to leave out: a daemon that backs off
    /// correctly but never resets keeps the last outage's delay forever, and comes
    /// back slower and slower across a week of brief blips.
    pub const fn record_success(&mut self) {
        self.failures = 0;
    }

    /// Consecutive failures so far.
    #[must_use]
    pub const fn failures(self) -> u32 {
        self.failures
    }
}

#[cfg(test)]
mod tests {
    use super::{Backoff, Streak};

    #[test]
    fn the_smallest_configurable_back_off_still_pauses() {
        // `base_ms = 1` passes validation, which refuses only zero. The lowest
        // roll keeps 75% of the delay, and 75% of one millisecond floors to
        // nothing -- so the first retry had no pause at all and the daemon spun
        // against a dead gateway as fast as it could open sockets. Copilot on
        // #82. Built by hand because `Backoff::new` derives from a whole config
        // and this is about the arithmetic, not the derivation.
        let smallest = Backoff {
            base_ms: 1,
            max_ms: 1,
        };
        for roll in [0, 1, u16::MAX / 2, u16::MAX] {
            assert_eq!(
                smallest.jittered(1, roll),
                std::time::Duration::from_millis(1),
                "a one-millisecond back-off rounded away at roll {roll}"
            );
        }

        // Zero keeps its meaning: no failures, so the heartbeat paces the loop
        // and a millisecond of back-off would be a fiction.
        assert_eq!(
            smallest.jittered(0, 0),
            std::time::Duration::ZERO,
            "a round that succeeded is followed by the heartbeat, not a pause"
        );
    }

    #[test]
    fn a_streak_at_the_ceiling_stays_there_rather_than_wrapping_to_zero() {
        // Copilot on #79: the integration test claimed to cover this and could not
        // -- forty increments never approach u32::MAX, and its assertion would have
        // passed even if the counter wrapped. Reaching the ceiling honestly means
        // seeding the private field, which only a unit test can do.
        //
        // Wrapping here would read as a recovery that never happened: the daemon
        // would go from its longest back-off to retrying instantly, against
        // something that has been down for weeks.
        let mut streak = Streak {
            failures: u32::MAX - 1,
        };
        assert_eq!(streak.record_failure(), u32::MAX);
        assert_eq!(streak.record_failure(), u32::MAX, "saturated, not wrapped");
        assert_eq!(streak.record_failure(), u32::MAX);

        // And a success still clears it, however long the outage was.
        streak.record_success();
        assert_eq!(streak.failures(), 0);
    }
}
