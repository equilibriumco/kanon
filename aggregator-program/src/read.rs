//! What another program may ask of a price account.
//!
//! On LEZ 0.4 a program sees only its own state, so a consumer cannot read the
//! price account's bytes on chain. It asks the owner instead, in the form 0.4's
//! clock uses for time (`AssertTimestamp`): it sends the price account an
//! [`crate::Message::AssertPrice`] stating what it needs, and the aggregator
//! refuses -- failing the consumer's whole transaction -- unless the published
//! price is RedStone's, for the consumer's pair, at or above its limit, and
//! fresh by the consumer's own window, which the aggregator states to the
//! chain as the transaction's timestamp window.
//!
//! Nothing here writes. The bytes stay RFP-019's canonical layout, and an
//! off-chain reader still decodes them itself.

use core::fmt;

/// Why a price account did not satisfy what was asked of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssertError {
    /// Nothing has been published here.
    Unpublished,
    /// The price was written by a source other than RedStone.
    NotRedStone,
    /// The published pair is not the one the consumer asked for.
    PairMismatch,
    /// The published price is below the consumer's limit.
    BelowLimit {
        /// What is published, on the `Q64.64` scale.
        price: u128,
        /// What was asked for.
        at_least: u128,
    },
    /// A window of zero would accept no time at all.
    MaxAgeZero,
}

impl AssertError {
    /// Codes in their own 1100 block, the aggregator's answers to a consumer.
    /// A price account that does not decode keeps the submission path's 105.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Unpublished => 1101,
            Self::NotRedStone => 1102,
            Self::PairMismatch => 1103,
            Self::BelowLimit { .. } => 1104,
            Self::MaxAgeZero => 1105,
        }
    }
}

impl fmt::Display for AssertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unpublished => f.write_str("nothing has been published for this feed"),
            Self::NotRedStone => f.write_str("the price was not published from RedStone"),
            Self::PairMismatch => f.write_str("the published pair is not the one asked for"),
            Self::BelowLimit { price, at_least } => {
                write!(f, "the published price {price} is below {at_least}")
            }
            Self::MaxAgeZero => f.write_str("a window of zero accepts no time at all"),
        }
    }
}
