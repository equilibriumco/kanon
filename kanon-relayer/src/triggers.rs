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

/// A price together with the scale it is on.
///
/// The scale travels with the number because the two sides of a comparison come
/// from different places: the candidate is scaled by `parse_latest` at the feed's
/// configured decimals, and the published value is read off an account that
/// carries its own. Two bare integers on different scales produce a *plausible*
/// basis-point figure rather than an error -- a feed that holds through every
/// move, or submits on every tick, with clean logs throughout. That is precisely
/// the failure this module's header calls expensive to find, so the type refuses
/// to let it happen. Raised by @diogofriggo reviewing #78.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scaled {
    value: u128,
    decimals: u8,
}

impl Scaled {
    /// A value at `decimals` decimal places.
    #[must_use]
    pub const fn new(value: u128, decimals: u8) -> Self {
        Self { value, decimals }
    }

    /// The integer, on its own scale.
    #[must_use]
    pub const fn value(self) -> u128 {
        self.value
    }

    /// The scale it is on.
    #[must_use]
    pub const fn decimals(self) -> u8 {
        self.decimals
    }
}

/// Why a decision could not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TriggerError {
    #[error(
        "the published price is at {published} decimals and the candidate at {candidate}; \
         comparing them would produce a plausible deviation rather than a true one"
    )]
    ScaleMismatch { published: u8, candidate: u8 },
}

/// What is currently published for a feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Published {
    /// The value on the price account, with the scale it is on.
    pub price: Scaled,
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
    /// # Errors
    ///
    /// [`TriggerError::ScaleMismatch`] when the two prices are not on the same
    /// scale, rather than a deviation computed across them.
    pub fn decide(
        self,
        published: Option<Published>,
        candidate: Scaled,
        now_ms: u64,
    ) -> Result<Decision, TriggerError> {
        let Some(published) = published else {
            return Ok(Decision::FirstPublication);
        };
        if published.price.decimals() != candidate.decimals() {
            return Err(TriggerError::ScaleMismatch {
                published: published.price.decimals(),
                candidate: candidate.decimals(),
            });
        }

        // Saturating, so a clock that went backwards -- a sequencer restart, an
        // account read from a stale replica -- reads as "no time has passed"
        // rather than panicking or wrapping into an enormous elapsed.
        let elapsed_ms = now_ms.saturating_sub(published.at_ms);
        if elapsed_ms >= self.heartbeat_ms {
            return Ok(Decision::Heartbeat { elapsed_ms });
        }

        let bps = deviation_bps(published.price.value(), candidate.value());
        if bps >= self.deviation_bps {
            return Ok(Decision::Deviation { bps });
        }

        Ok(Decision::Hold { elapsed_ms, bps })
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
