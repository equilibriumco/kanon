//! When to submit, and why (M4-04).
//!
//! Two reasons to publish a price: the heartbeat has elapsed, so the published
//! value is about to age out whatever the market did, or the price has moved far
//! enough that holding would leave consumers reading a stale number through
//! exactly the move that matters.
//!
//! Kept pure -- no clock, no chain, no network -- because this is where a
//! relayer's bugs are cheapest to have and most expensive to find. A trigger that
//! is wrong by one basis point or one millisecond costs either a transaction on
//! every tick or a price that never updates, and neither shows up as a crash.
//! Everything here is decided from three numbers the caller supplies.

use crate::config;

/// What is currently published for a feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Published {
    /// The value on the price account, on the feed's own scale.
    pub price: u128,
    /// When it was observed, in milliseconds -- the account's `timestamp`, which
    /// is the round the price came from and not when the transaction landed.
    pub at_ms: u64,
}

/// Whether to submit, and the reason an operator will read in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Nothing is published yet, so the first observation is worth publishing.
    FirstPublication,
    /// The heartbeat elapsed. Due whatever the price did.
    Heartbeat { elapsed_ms: u64 },
    /// The price moved past the threshold before the heartbeat came round.
    Deviation { bps: u32 },
    /// Neither, with both numbers, so a log line says how close it came.
    Hold { elapsed_ms: u64, bps: u32 },
}

impl Decision {
    /// Whether this decision means a submission.
    #[must_use]
    pub const fn submits(self) -> bool {
        !matches!(self, Self::Hold { .. })
    }
}

/// The configured thresholds.
#[derive(Debug, Clone, Copy)]
pub struct Triggers {
    heartbeat_ms: u64,
    deviation_bps: u32,
}

impl Triggers {
    /// Takes the operator's thresholds, already validated by [`config`].
    #[must_use]
    pub const fn new(triggers: &config::Triggers) -> Self {
        Self {
            heartbeat_ms: triggers.heartbeat_ms,
            deviation_bps: triggers.deviation_bps,
        }
    }

    /// Decides from what is published, what was just observed, and the time.
    ///
    /// The heartbeat is checked first, and when both would fire it is the reason
    /// reported. That is deliberate: if the heartbeat elapsed the submission was
    /// due regardless of the price, and a log line claiming the price moved would
    /// invite an operator to go looking for a move that was incidental. `Hold`
    /// carries both numbers, so nothing is hidden either way.
    ///
    /// Both thresholds are inclusive -- `elapsed >= heartbeat_ms`, `bps >=
    /// deviation_bps` -- because a threshold that a value can sit exactly on
    /// without firing is a threshold that never fires on a chain whose clock
    /// ticks in whole milliseconds.
    #[must_use]
    pub fn decide(self, published: Option<Published>, candidate: u128, now_ms: u64) -> Decision {
        let Some(published) = published else {
            return Decision::FirstPublication;
        };

        // Saturating, so a clock that went backwards -- a sequencer restart, an
        // account read from a stale replica -- reads as "no time has passed"
        // rather than panicking or wrapping into an enormous elapsed.
        let elapsed_ms = now_ms.saturating_sub(published.at_ms);
        if elapsed_ms >= self.heartbeat_ms {
            return Decision::Heartbeat { elapsed_ms };
        }

        let bps = deviation_bps(published.price, candidate);
        if bps >= self.deviation_bps {
            return Decision::Deviation { bps };
        }

        Decision::Hold { elapsed_ms, bps }
    }
}

/// How far `candidate` is from `published`, in basis points of `published`.
///
/// Saturates rather than overflowing or dividing by zero. A published price of
/// zero is not a price -- the on-chain verifier rejects it -- so any candidate
/// against it is treated as an unbounded move, which submits.
fn deviation_bps(published: u128, candidate: u128) -> u32 {
    if published == 0 {
        return u32::MAX;
    }
    let difference = published.abs_diff(candidate);
    // Scale before dividing, so a move smaller than the published price is not
    // truncated to zero. Saturating covers the case where the multiply would not
    // fit, which can only mean a move far past any configurable threshold.
    let scaled = difference
        .checked_mul(10_000)
        .map_or(u128::MAX, |scaled| scaled / published);
    u32::try_from(scaled).unwrap_or(u32::MAX)
}
