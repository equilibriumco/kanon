//! What this consumer can be asked to do, as LEZ 0.4 delivers it: borsh, one
//! message per delivery, to one of the program's actors.
//!
//! The first three are what a transaction sends. The rest are what the
//! program sends its own actors on other accounts, because on 0.4 a handler
//! sees only the state on the account it was delivered to; each is refused
//! from anyone but the one actor that sends it.

use borsh::{BorshDeserialize, BorshSerialize};
use pull_lib::SignerAddress;

use crate::{FeedTrust, OrderAccount};

/// Everything the handler accepts.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Message {
    /// An operation the authority gates, or one that moves it.
    ///
    /// To this program's actor on the signer's own account, which the signer
    /// authorises by signing.
    Authority(AuthorityCall),

    /// Record a price its owner is prepared to trade at.
    ///
    /// To this program's actor on the owner's own account, which the owner
    /// authorises by signing.
    OpenOrder {
        /// The id this order's address derives from. Spent once.
        order_id: [u8; 32],
        /// The feed the order is priced against.
        feed_id: [u8; 32],
        /// The base asset the owner is signing for, and not a copy of the
        /// registration's: the comparison is what makes a mislabelled feed
        /// catchable.
        base_asset: [u8; 32],
        /// The quote asset the owner is signing for.
        quote_asset: [u8; 32],
        /// The scale the owner priced the limit on. Must be the registration's.
        decimals: u8,
        /// The window the owner accepts. Must be the registration's.
        max_age_ms: u64,
        /// The price, on RFP-019's `Q64.64` scale, at or above which it fills.
        limit_price_q64: u128,
    },

    /// Fill an order if a payload verified here says the market reached it.
    ///
    /// To the order's actor. Permissionless.
    Settle {
        /// The id the order's address derives from, which the order checks.
        order_id: [u8; 32],
        /// The payload as RedStone serialises it, packages and envelope.
        payload: Vec<u8>,
    },

    /// Internal: the signer's actor asks the config to check the authority
    /// and carry the call out.
    Governed(AuthorityCall),
    /// Internal: the config, having checked the authority, changes a feed's
    /// trust.
    Trust(TrustCall),
    /// Internal: the owner's actor offers an order to its feed's trust, which
    /// checks its terms against the registration.
    Offer {
        /// The id the order's address derives from.
        order_id: [u8; 32],
        /// The order, as its owner signed for it.
        order: OrderAccount,
    },
    /// Internal: the trust, having accepted the terms, opens the order.
    Open(OrderAccount),
    /// Internal: an order asks its feed's trust to verify a payload against
    /// the stored roster and the order's terms.
    Verify {
        /// The id the order's address derives from.
        order_id: [u8; 32],
        /// The order, as stored.
        order: OrderAccount,
        /// The payload as presented.
        payload: Vec<u8>,
    },
    /// Internal: the trust, having verified a price at or above the limit,
    /// fills the order.
    Fill,
}

/// What the authority may do, and how it moves.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum AuthorityCall {
    /// Claim the authority for a build that has one compiled in and nobody
    /// holding it.
    EstablishAuthority,
    /// Name a key that may take the authority over.
    NominateAuthority {
        /// The account id being nominated. Not the authority until it accepts.
        nominee: [u8; 32],
    },
    /// Take an authority that was nominated to this signer.
    AcceptAuthority,
    /// Record what this consumer will believe for a feed, or record it again
    /// once it was retired.
    RegisterFeedTrust {
        /// The whole registration.
        trust: FeedTrust,
    },
    /// Move a feed's roster and threshold together.
    RotateSigners {
        /// The feed whose roster moves.
        feed_id: [u8; 32],
        /// The roster that replaces the stored one.
        signers: Vec<[u8; SignerAddress::LEN]>,
        /// The threshold that replaces the stored one.
        threshold: u8,
    },
    /// Retire a feed.
    DeregisterFeedTrust {
        /// The feed being retired.
        feed_id: [u8; 32],
    },
}

impl AuthorityCall {
    /// The feed this call changes, if it changes one.
    #[must_use]
    pub const fn feed_id(&self) -> Option<&[u8; 32]> {
        match self {
            Self::RegisterFeedTrust { trust } => Some(&trust.feed_id),
            Self::RotateSigners { feed_id, .. } | Self::DeregisterFeedTrust { feed_id } => {
                Some(feed_id)
            }
            Self::EstablishAuthority | Self::NominateAuthority { .. } | Self::AcceptAuthority => {
                None
            }
        }
    }
}

/// A change to one feed's trust, as the config sends it once the authority
/// has been checked.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum TrustCall {
    /// Write this, if nothing live is registered.
    Register(FeedTrust),
    /// Replace the named feed's roster and threshold.
    Rotate {
        feed_id: [u8; 32],
        signers: Vec<[u8; SignerAddress::LEN]>,
        threshold: u8,
    },
    /// Retire the named feed.
    Retire { feed_id: [u8; 32] },
}

impl TrustCall {
    /// The feed this call changes.
    #[must_use]
    pub const fn feed_id(&self) -> [u8; 32] {
        match self {
            Self::Register(trust) => trust.feed_id,
            Self::Rotate { feed_id, .. } | Self::Retire { feed_id } => *feed_id,
        }
    }
}
