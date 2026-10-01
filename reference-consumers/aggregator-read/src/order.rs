//! The domain, which is thin on purpose.
//!
//! A limit order: opening one records a price somebody is prepared to trade at,
//! settling fills it if the price the aggregator published has reached it.
//! Deliberately the same domain reference consumer B holds, so the two crates
//! differ in one thing and a reader can diff them.
//!
//! # An order id is spent once
//!
//! A filled order's shard keeps the order, marked filled, and an open against
//! a shard that holds anything is refused. An order has no reason to be
//! reused, so the cost of a mistake is a fresh id.
//!
//! # What binds an order, and what does not
//!
//! `terms_still_hold` destructures a whole [`PriceSource`] with no `..`, so a
//! field added to it stops this file compiling until somebody decides whether it
//! binds an open order. Two of the five do. The aggregator's id does not, and
//! that is the decision worth stating: following an aggregator rebuild moves
//! where the price is read from and not what it means, so an order opened before
//! one settles after it.

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use serde::{Deserialize, Serialize};

use crate::read::ReadError;
use crate::source::{PriceSource, SourceError};

/// One open order: whose it is, what it is against, and the price it fills at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
pub struct OrderAccount {
    /// The account that opened this order and signed for it.
    pub owner: [u8; 32],
    /// The RedStone feed this order is priced against.
    pub feed_id: [u8; 32],
    /// The base asset the owner expected when it signed.
    ///
    /// From the owner's own instruction data, not copied from the source
    /// account. That difference is the point: it is the third record, written by
    /// a different party, which is what makes the pair comparisons real rather
    /// than a value held against itself.
    pub base_asset: [u8; 32],
    /// The quote asset the owner expected when it signed.
    pub quote_asset: [u8; 32],
    /// The staleness window the order was priced under.
    ///
    /// Stated by the owner when it opens the order and checked against the
    /// registration then. Binding: an owner that accepted a one-minute-old
    /// price did not accept an hour-old one.
    pub max_age_ms: u64,
    /// The price at or above which the order fills, on RFP-019's `Q64.64` scale.
    ///
    /// No `decimals` beside it, unlike reference consumer B's order: the scale
    /// of a published price is fixed by the account standard, so there is no
    /// per-feed exponent that could move under an open order.
    pub limit_price_q64: u128,
    /// Whether the order has been filled. An order fills once.
    pub filled: bool,
}

/// Why an order could not be opened.
///
/// 1303 and 1306 were v0.2's ownership refusals and are reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// The owner did not sign.
    OwnerDidNotSign,
    /// An order is already open at this id's address.
    AlreadyOpen,
    /// The pair the owner signed for is not the one registered for the feed.
    ///
    /// Nothing the aggregator publishes says which assets a feed really prices,
    /// so a source labelling RedStone's `BTC` feed as ETH/USD would read real
    /// BTC prices and fill an order whose owner believed it was trading ether.
    /// The owner is the only party that can catch it, and this is where.
    PairMismatch,
    /// The order does not fit in an account's data.
    OrderTooLarge,
    /// The feed's price source could not be read.
    Source(SourceError),
    /// The window the owner stated is not the registration's.
    TermsMismatch,
}

impl OpenError {
    /// A stable number per leaf cause, in this program's 1300 block.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::OwnerDidNotSign => 1301,
            Self::AlreadyOpen => 1302,
            Self::PairMismatch => 1304,
            Self::OrderTooLarge => 1305,
            Self::TermsMismatch => 1307,
            Self::Source(err) => err.code(),
        }
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OwnerDidNotSign => f.write_str("the order's owner did not sign"),
            Self::AlreadyOpen => f.write_str("an order is already open at that id"),
            Self::PairMismatch => {
                f.write_str("that is not the pair this feed's source is registered for")
            }
            Self::TermsMismatch => {
                f.write_str("that is not the window this feed's source is registered with")
            }
            Self::OrderTooLarge => f.write_str("the order does not fit in an account"),
            Self::Source(err) => write!(f, "{err}"),
        }
    }
}

impl From<SourceError> for OpenError {
    fn from(err: SourceError) -> Self {
        Self::Source(err)
    }
}

/// Why an order was not filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleError {
    /// No order is open at this id's address.
    NoOrder,
    /// The account's bytes are not an order.
    OrderUndecodable,
    /// The order has already been filled.
    AlreadyFilled,
    /// The source offered is for a feed other than the order's.
    OrderIsForAnotherFeed,
    /// The order no longer fits in an account's data.
    OrderTooLarge,
    /// The published price is below the order's limit.
    ///
    /// The only refusal here that is not a fault: the market has not reached
    /// the limit, and the caller should try again later.
    LimitNotReached {
        /// What the aggregator published.
        price: u128,
        /// What the order asked for.
        limit: u128,
    },
    /// The source's window is no longer the one the order was priced under.
    WindowChanged {
        /// What the order recorded.
        was: u64,
        /// What the source says now.
        now: u64,
    },
    /// The source's pair is no longer the one the order was opened against.
    PairChanged,
    /// The feed's price source could not be read.
    Source(SourceError),
    /// The price account could not be read.
    Read(ReadError),
    /// The order the instruction carried is not the one stored.
    OrderChanged,
}

impl SettleError {
    /// A stable number per leaf cause, in this program's 1400 block.
    ///
    /// The two wrappers dispatch into their own layers rather than reporting a
    /// layer as one number.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::NoOrder => 1401,
            Self::OrderUndecodable => 1402,
            Self::AlreadyFilled => 1403,
            Self::OrderIsForAnotherFeed => 1404,
            Self::OrderTooLarge => 1405,
            Self::LimitNotReached { .. } => 1406,
            Self::WindowChanged { .. } => 1407,
            Self::PairChanged => 1408,
            Self::OrderChanged => 1409,
            Self::Source(err) => err.code(),
            Self::Read(err) => err.code(),
        }
    }
}

impl fmt::Display for SettleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOrder => f.write_str("no order is open at that id"),
            Self::OrderUndecodable => f.write_str("the account's bytes are not an order"),
            Self::AlreadyFilled => f.write_str("that order has already been filled"),
            Self::OrderIsForAnotherFeed => f.write_str("that order is against another feed"),
            Self::OrderTooLarge => f.write_str("the order no longer fits in an account"),
            Self::LimitNotReached { price, limit } => {
                write!(f, "the published price {price} is below the limit {limit}")
            }
            Self::WindowChanged { was, now } => write!(
                f,
                "the order was priced under a {was}ms window and the source now says {now}ms"
            ),
            Self::PairChanged => {
                f.write_str("the source no longer prices the pair this order was opened against")
            }
            Self::OrderChanged => {
                f.write_str("the order this instruction carried is not the one open")
            }
            Self::Source(err) => write!(f, "{err}"),
            Self::Read(err) => write!(f, "{err}"),
        }
    }
}

impl From<SourceError> for SettleError {
    fn from(err: SourceError) -> Self {
        Self::Source(err)
    }
}

impl From<ReadError> for SettleError {
    fn from(err: ReadError) -> Self {
        Self::Read(err)
    }
}

/// Refuses a settlement whose registration no longer describes the order's terms.
///
/// Every field of a [`PriceSource`] is accounted for here, in one destructuring
/// with no `..`, so a field added to it stops this compiling until somebody
/// decides whether it binds an open order.
///
/// # Errors
///
/// [`SettleError::PairChanged`] or [`SettleError::WindowChanged`].
pub fn terms_still_hold(registered: &PriceSource, order: &OrderAccount) -> Result<(), SettleError> {
    let PriceSource {
        // Checked by the settlement itself, against the order's.
        feed_id: _,
        // Deliberately mutable under an open order. Following another
        // aggregator deployment moves where a price is read from, not what it
        // means, and refusing to settle across one would cost the order book.
        aggregator: _,
        // Bound. A retirement and a re-registration can put another pair behind
        // the same feed id, and an order is a claim about a price for a
        // particular pair.
        base_asset,
        quote_asset,
        // Bound. It decides how old a published price may be, which is not
        // something an owner agreed to have moved after signing.
        max_age_ms,
    } = registered;

    if *base_asset != order.base_asset || *quote_asset != order.quote_asset {
        return Err(SettleError::PairChanged);
    }
    if *max_age_ms != order.max_age_ms {
        return Err(SettleError::WindowChanged {
            was: order.max_age_ms,
            now: *max_age_ms,
        });
    }
    Ok(())
}
