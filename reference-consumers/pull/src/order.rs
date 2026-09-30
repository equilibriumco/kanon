//! An order, and the settlement that fills it.
//!
//! The action this consumer gates on a verified price. `OpenOrder` is the
//! owner's statement; `Settle` is anybody's presentation of a payload against
//! it.
//!
//! # An order fixes what it is priced against
//!
//! It stores the feed id, and a settlement requires the trust account it is handed
//! to be that feed's, so an order opened against BTC cannot be filled from an ETH
//! price by passing a different trust account.
//!
//! It also stores the terms it was priced under — the pair its owner signed for,
//! the scale its limit is on, and the staleness window it accepted — and
//! a settlement refuses if the registration no longer matches. That is not
//! belt-and-braces. `RotateSigners` moves only the roster, but a
//! registration can be retired and made again on different terms, which is the
//! recovery path for a mistake; without this an order would be filled under a
//! window or an exponent its owner never accepted.
//!
//! What an authority *can* change under an open order is who may speak for its
//! feed. That is the point of having an authority at all, it is deliberately not
//! part of an order's terms, and it is the same exposure a push consumer has to
//! `UpdateSignerSet`.
//!
//! # An order cannot be withdrawn
//!
//! There is no cancellation. `OpenOrder` and `Settle` are the whole surface,
//! and a settlement is permissionless, so an order stays settleable by anybody the
//! moment the market crosses its limit — for as long as its feed is registered.
//! The only stop is the authority retiring the feed, which reaches every order
//! against it at once.
//!
//! Deliberate, and `[M3-06:02]` records why: cancellation is a venue's concern
//! and demonstrates nothing about pull verification, while a cancel racing a
//! settle in the same block is a trading question this consumer should not be
//! answering. Anybody lifting this into something real needs it first — it is one
//! signed handler over an account its owner already owns.
//!
//! # An order id is spent once
//!
//! A filled order's shard keeps the order, marked filled, and an open against
//! a shard that holds anything is refused. An order has no reason to be
//! reused, so the cost of a mistake is a fresh id.
//!
//! # How a settlement splits on LEZ v0.3
//!
//! A settlement needs three things its `plan` cannot read: the order's terms,
//! the feed's trust, and a clock. So the instruction carries the order and the
//! trust as the caller read them, `plan` verifies the payload against those
//! at the moment it was signed and states the freshness window to the chain,
//! and each account's `apply` refuses unless the claim is exactly what it
//! stores. Every check v0.2 made is still made; a claim that lies meets
//! [`SettleError::OrderChanged`] or [`crate::TrustError::TrustChanged`].
use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use pull_lib::VerifyError;
use serde::{Deserialize, Serialize};

use crate::trust::TrustError;

/// One open order: whose it is, what it is against, and the price it fills at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
pub struct OrderAccount {
    /// The account that opened this order and signed for it.
    pub owner: [u8; 32],
    /// The RedStone feed this order is priced against.
    pub feed_id: [u8; 32],
    /// The base asset the owner expected when it signed.
    ///
    /// Recorded from the owner's own instruction data, not copied from the trust
    /// account, and that difference is the whole point: it is the second,
    /// independently written record that makes `verify_feed`'s pair comparison a
    /// real check rather than a value compared against itself.
    pub base_asset: [u8; 32],
    /// The quote asset the owner expected when it signed.
    pub quote_asset: [u8; 32],
    /// The scale [`Self::limit_price_q64`] was priced on.
    ///
    /// Stated by the owner when it opens the order, and checked against the
    /// registration then: the exponent decides what a payload's integer means,
    /// so the same wire value under a different `decimals` is a different
    /// price, and a limit compared against it would mean something its owner
    /// never chose.
    pub decimals: u8,
    /// The staleness window the order was priced under.
    ///
    /// Also stated and checked at the open, and also binding: an owner that
    /// accepted a one-minute-old price did not accept a fifteen-minute-old one.
    pub max_age_ms: u64,
    /// The price at or above which the order fills, on the `Q64.64` scale
    /// `verifier-core` converts a RedStone value to.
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
    /// This program's registration for that feed refuses the order: none, a
    /// retired one, or bytes that are not one.
    Trust(TrustError),
    /// The pair the owner expected is not the pair this program has registered
    /// for that feed.
    ///
    /// The owner's protection, taken at the moment it commits. A registration
    /// that labelled RedStone's `BTC` feed as ETH/USD would otherwise verify real
    /// BTC packages and fill an order its owner believed was for ether — and no
    /// signer attests to which assets a feed prices, so nothing downstream could
    /// catch it. Refused here, where the owner can still walk away.
    PairMismatch,
    /// The scale or window the owner stated is not the registration's.
    ///
    /// New on v0.3, where the order's own `apply` cannot read the registration
    /// to copy them, so the owner states the terms it prices under and the
    /// trust account's `apply` holds them to the registration.
    TermsMismatch,
    /// The serialised order does not fit an account's data. Unreachable: every
    /// field is fixed-width, and an order is 154 bytes against 100 KiB.
    OrderTooLarge,
}

impl From<TrustError> for OpenError {
    fn from(err: TrustError) -> Self {
        Self::Trust(err)
    }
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
            Self::Trust(err) => err.code(),
        }
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OwnerDidNotSign => f.write_str("the owner of this order did not sign"),
            Self::AlreadyOpen => f.write_str("an order is already open at this id's address"),
            Self::PairMismatch => {
                f.write_str("the pair you expected is not the one registered for that feed")
            }
            Self::TermsMismatch => f.write_str(
                "the scale or window you priced under is not the one registered for that feed",
            ),
            Self::OrderTooLarge => f.write_str("the serialised order does not fit the account"),
            Self::Trust(err) => write!(f, "{err}"),
        }
    }
}

/// Why a settlement was refused, and every one of them refuses it.
///
/// A distinct [`Self::code`] per leaf cause: a caller that cannot tell two
/// failures apart cannot act on either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleError {
    /// No order is open at this id's address.
    NoOrder,
    /// The order account's bytes are not an order.
    OrderUndecodable,
    /// The order has already been filled. An order fills once.
    AlreadyFilled,
    /// The trust offered is for a different feed from the one the order is
    /// priced against.
    ///
    /// The order is what decides: an order priced against BTC is not
    /// settleable from an ETH payload however the accounts are arranged.
    OrderIsForAnotherFeed,
    /// The trust account is not this program's registration for that feed.
    Trust(TrustError),
    /// Verification refused the payload.
    ///
    /// The typed taxonomy, unchanged: `pull-lib` returns `verifier-core`'s error
    /// and this carries it rather than flattening it, which is what leaves an
    /// unauthorised signer distinguishable from a malformed payload at the
    /// program's boundary. Staleness is not among them on v0.3: the chain
    /// refuses a stale settlement before any account's `apply` runs.
    Verify(VerifyError),
    /// The verified price has not reached the order's limit.
    ///
    /// The one refusal that is not a failure: verification succeeded and the
    /// answer was no. It carries both numbers, because "not yet" and "never"
    /// look the same to a caller told only that it was refused.
    LimitNotReached {
        /// What the payload verified to, on the `Q64.64` scale.
        price: u128,
        /// What the order requires.
        limit: u128,
    },
    /// The feed's scale has changed since the order was priced.
    ///
    /// Reachable through the recovery path and only through it: only the roster
    /// and its threshold rotate, but the authority may retire a feed and register
    /// the id again with a different exponent.
    ScaleChanged {
        /// The scale the order was priced on.
        priced_at: u8,
        /// The scale registered now.
        registered: u8,
    },
    /// The feed's staleness window has changed since the order was priced.
    WindowChanged {
        /// The window the order was priced under.
        priced_at: u64,
        /// The window registered now.
        registered: u64,
    },
    /// The serialised order does not fit an account's data. See
    /// [`OpenError::OrderTooLarge`].
    OrderTooLarge,
    /// The order the instruction carried is not the one stored.
    ///
    /// New on v0.3, for the reason [`TrustError::TrustChanged`] is: `plan`
    /// checks the terms and the limit of the order the instruction carries,
    /// and this is what holds that to the stored one.
    OrderChanged,
}

impl From<TrustError> for SettleError {
    fn from(err: TrustError) -> Self {
        Self::Trust(err)
    }
}

impl From<VerifyError> for SettleError {
    fn from(err: VerifyError) -> Self {
        Self::Verify(err)
    }
}

impl SettleError {
    /// A stable number per leaf cause: this instruction's own in the 1400 block,
    /// then one block per layer beneath it. `crate`'s module header carries the
    /// table.
    ///
    /// *Leaf* is the load-bearing word, and [`crate::verify_code`] is where it
    /// is earned: a wrapper answered with one number would report nine decoder
    /// faults as "unreadable". Every match involved is exhaustive with no
    /// wildcard arm, so a variant added anywhere in the taxonomy stops this
    /// compiling until somebody decides what a consumer should tell its callers.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::NoOrder => 1401,
            Self::OrderUndecodable => 1402,
            Self::AlreadyFilled => 1403,
            Self::OrderIsForAnotherFeed => 1404,
            Self::OrderTooLarge => 1405,
            Self::LimitNotReached { .. } => 1406,
            Self::ScaleChanged { .. } => 1407,
            Self::WindowChanged { .. } => 1408,
            Self::OrderChanged => 1409,
            Self::Trust(err) => err.code(),
            Self::Verify(err) => crate::verify_code(*err),
        }
    }
}

impl fmt::Display for SettleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOrder => f.write_str("no order is open at this id's address"),
            Self::OrderUndecodable => f.write_str("the order account's bytes are not an order"),
            Self::AlreadyFilled => f.write_str("this order has already been filled"),
            Self::OrderIsForAnotherFeed => {
                f.write_str("this order is priced against a different feed")
            }
            Self::OrderTooLarge => f.write_str("the serialised order does not fit the account"),
            Self::LimitNotReached { price, limit } => {
                write!(f, "the verified price {price} is below the limit {limit}")
            }
            Self::ScaleChanged {
                priced_at,
                registered,
            } => write!(
                f,
                "this order was priced at {priced_at} decimals and the feed now reports {registered}"
            ),
            Self::WindowChanged {
                priced_at,
                registered,
            } => write!(
                f,
                "this order was priced under a {priced_at} ms window and the feed now allows {registered}"
            ),
            Self::OrderChanged => {
                f.write_str("the order this instruction carried is not the one open")
            }
            Self::Trust(err) => write!(f, "{err}"),
            Self::Verify(err) => write!(f, "{err:?}"),
        }
    }
}

/// Refuses a settlement whose registration no longer describes the order's terms.
///
/// Every field of a registration is accounted for here, in one destructuring with
/// no `..`, so a field added to [`crate::FeedTrust`] stops this compiling until
/// somebody decides whether it binds an open order.
///
/// # Errors
///
/// [`SettleError::ScaleChanged`] or [`SettleError::WindowChanged`].
pub fn terms_still_hold(
    registered: &crate::FeedTrust,
    order: &OrderAccount,
) -> Result<(), SettleError> {
    let crate::FeedTrust {
        // A label for the consumer's own records, read by nothing in
        // verification, so it cannot change what an order means.
        data_service_id: _,
        // Checked against the order's by the settlement itself.
        feed_id: _,
        // Checked by `verify_feed`, against the pair the owner signed for. Left to
        // it deliberately: that comparison is what U7 asks a consumer to
        // demonstrate, and duplicating it here would make it dead again.
        base_asset: _,
        quote_asset: _,
        // Bound to the order. These two decide what its limit means and how old a
        // payload may be, and neither is something an owner agreed to have moved.
        decimals,
        max_age_ms,
        // Deliberately mutable under an open order: rotating who may speak for a
        // feed is the whole reason this program has an authority, and an order is
        // a claim about a price rather than about a roster.
        signers: _,
        threshold: _,
    } = registered;

    if *decimals != order.decimals {
        return Err(SettleError::ScaleChanged {
            priced_at: order.decimals,
            registered: *decimals,
        });
    }
    if *max_age_ms != order.max_age_ms {
        return Err(SettleError::WindowChanged {
            priced_at: order.max_age_ms,
            registered: *max_age_ms,
        });
    }
    Ok(())
}
