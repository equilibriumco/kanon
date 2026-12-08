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

use crate::{config::Feed, RelayerConfig};

/// A price in the representation the chain stores.
///
/// **`Q64.64`, not a base-10 scale.** The canonical price account holds `price`
/// as a 64.64 fixed-point number -- sixty-four binary fractional bits, no decimal
/// exponent -- and `verifier-core` hands a verified round over in the same form
/// through `VerifiedFeed::price`. `RedStone`'s own values arrive at a base-10
/// scale instead, and `Value::to_q64_64` is what converts them; that conversion
/// belongs there rather than here, because the library that verifies a round is
/// the one that should say what the round is worth.
///
/// An earlier version of this type carried a `decimals` field and compared two
/// values only when they agreed on it. That was wrong in a way a runtime check
/// could not save: tagging a `Q64.64` account value with a base-10 exponent does
/// not make it one, so the comparison either refused a legitimate pair or
/// produced a ratio that meant nothing. Copilot caught it on #78, after
/// @diogofriggo raised the underlying risk.
///
/// The newtype survives for the reason the check existed -- `decide` cannot be
/// handed two bare integers whose representations nobody checked. Now there is
/// one representation, so there is nothing left to disagree about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Q64(u128);

impl Q64 {
    /// A value already in `Q64.64`: read off the price account, or taken from
    /// `VerifiedFeed::price`.
    #[must_use]
    pub const fn from_q64_64(raw: u128) -> Self {
        Self(raw)
    }

    /// The underlying fixed-point integer.
    #[must_use]
    pub const fn raw(self) -> u128 {
        self.0
    }
}

/// What is currently published for a feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Published {
    /// The value on the price account, in the `Q64.64` it stores.
    pub price: Q64,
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

    /// The stable code, emitted as the `decision` field.
    ///
    /// Pinned for the reason [`crate::reject::Reason`]'s codes are: an operator
    /// asking "why did this feed publish when it did" groups by this, and prose
    /// that drifts one word at a time takes the answer with it.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::FirstPublication => "first_publication",
            Self::Heartbeat { .. } => "heartbeat",
            Self::Deviation { .. } => "deviation",
            Self::Hold { .. } => "hold",
        }
    }
}

/// The configured thresholds.
#[derive(Debug, Clone, Copy)]
pub struct Triggers {
    heartbeat_ms: u64,
    deviation_bps: u32,
}

impl Triggers {
    /// Takes the thresholds from a configuration that has been validated.
    ///
    /// A whole [`RelayerConfig`] rather than its `triggers` table, because the
    /// table's fields are public and a caller could build one with
    /// `deviation_bps = 0` -- never validated, and a policy that fires `Deviation`
    /// on every tick. "Already validated" was a comment; a `RelayerConfig` is only
    /// obtainable through [`RelayerConfig::parse`], so it is a constraint.
    /// @diogofriggo on #78.
    #[must_use]
    pub const fn new(config: &RelayerConfig) -> Self {
        Self {
            heartbeat_ms: config.triggers.heartbeat_ms,
            deviation_bps: config.triggers.deviation_bps,
        }
    }

    /// `feed`'s thresholds: its own where it sets them, `[triggers]`'s where it
    /// does not (F8, triggers per feed).
    #[must_use]
    pub fn for_feed(config: &RelayerConfig, feed: &Feed) -> Self {
        Self {
            heartbeat_ms: config.heartbeat_ms_for(feed),
            deviation_bps: config.deviation_bps_for(feed),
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
    ///
    /// The basis-point figure truncates, which biases the other way: a 49.99 bps
    /// move reads as 49 and holds against a threshold of 50, so the effective
    /// threshold is up to one basis point higher than the configured one. Left
    /// as it is because it errs toward submitting less rather than more, but
    /// stated because everything else here is documented to the boundary.
    /// @diogofriggo on #78.
    #[must_use]
    pub fn decide(self, published: Option<Published>, candidate: Q64, now_ms: u64) -> Decision {
        let Some(published) = published else {
            return Decision::FirstPublication;
        };

        let elapsed_ms = now_ms.saturating_sub(published.at_ms);
        if elapsed_ms >= self.heartbeat_ms {
            return Decision::Heartbeat { elapsed_ms };
        }

        let bps = deviation_bps(published.price.raw(), candidate.raw());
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

    // Scaling before dividing keeps a move smaller than the published price from
    // truncating to zero. When the scaling does not fit, the answer is *not*
    // necessarily large: a difference too big to multiply, over a published price
    // that is also enormous, can still be a few basis points. Saturating there
    // would fire every threshold on a price that barely moved -- Copilot caught
    // that on #78. So the overflow path does the same arithmetic the long way,
    // whole part and remainder apart, rather than giving up.
    let bps = if let Some(scaled) = difference.checked_mul(10_000) {
        scaled / published
    } else {
        {
            let whole = difference / published;
            let remainder = difference % published;
            // `remainder < published`, so this term is below 10_000 and only the
            // whole part can be large. Dividing the denominator first avoids the
            // multiply that has just overflowed.
            let fraction = if published >= 10_000 {
                remainder / (published / 10_000)
            } else {
                remainder.saturating_mul(10_000) / published
            };
            whole.saturating_mul(10_000).saturating_add(fraction)
        }
    };
    u32::try_from(bps).unwrap_or(u32::MAX)
}
