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

use crate::config;

/// Exponential back-off with a ceiling.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    base_ms: u64,
    max_ms: u64,
}

impl Backoff {
    /// Takes the operator's settings, already validated by [`config`].
    #[must_use]
    pub const fn new(retry: &config::Retry) -> Self {
        Self {
            base_ms: retry.base_ms,
            max_ms: retry.max_ms,
        }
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

/// Consecutive failures, and the reset that is R4's actual requirement.
///
/// Held separately from [`Backoff`] because one is a policy and the other is
/// state: the same policy serves every feed, and each feed fails on its own.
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
    use super::Streak;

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
