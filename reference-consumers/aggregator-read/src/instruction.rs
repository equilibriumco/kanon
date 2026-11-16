//! What this consumer can be asked to do, as LEZ 0.4 delivers it: borsh, one
//! message per delivery, to one of the program's actors.
//!
//! The first three are what a transaction sends. The rest are what the
//! program sends its own actors on other accounts, because on 0.4 a handler
//! sees only the state on the account it was delivered to; each is refused
//! from anyone but the one actor that sends it.

use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::account::AccountId;

use crate::{OrderAccount, PriceSource};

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
        order_id: [u8; 32],
        feed_id: [u8; 32],
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        /// The window the owner accepts. Must be the registration's.
        max_age_ms: u64,
        limit_price_q64: u128,
    },

    /// Fill an order if the price the aggregator published has reached it.
    ///
    /// To the order's actor. Permissionless.
    Settle {
        /// The id the order's address derives from, which the order checks.
        order_id: [u8; 32],
    },

    /// Internal: the signer's actor asks the config to check the authority
    /// and carry the call out.
    Governed(AuthorityCall),
    /// Internal: the config, having checked the authority, changes a feed's
    /// price source.
    Source(SourceCall),
    /// Internal: the owner's actor offers an order to its feed's source, which
    /// checks its terms against the registration.
    Offer {
        order_id: [u8; 32],
        order: OrderAccount,
    },
    /// Internal: the source, having accepted the terms, opens the order.
    Open(OrderAccount),
    /// Internal: an order asks its feed's source whether the published price
    /// has reached its limit.
    Quote {
        order_id: [u8; 32],
        order: OrderAccount,
    },
    /// Internal: the source, having had the aggregator assert the price, fills
    /// the order.
    Fill,
}

/// What the authority may do, and how it moves.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum AuthorityCall {
    /// Claim the authority for a build that has one compiled in.
    EstablishAuthority,
    /// Name a key that may take the authority over.
    NominateAuthority { nominee: [u8; 32] },
    /// Take an authority that was nominated to this signer.
    AcceptAuthority,
    /// Record which price account this consumer believes for a feed, or record
    /// it again once it was retired.
    RegisterPriceSource { source: PriceSource },
    /// Follow another aggregator deployment, leaving everything else alone.
    UpdateAggregator {
        feed_id: [u8; 32],
        aggregator: AccountId,
    },
    /// Retire a feed's price source.
    DeregisterPriceSource { feed_id: [u8; 32] },
}

impl AuthorityCall {
    /// The feed this call changes, if it changes one.
    #[must_use]
    pub const fn feed_id(&self) -> Option<&[u8; 32]> {
        match self {
            Self::RegisterPriceSource { source } => Some(&source.feed_id),
            Self::UpdateAggregator { feed_id, .. } | Self::DeregisterPriceSource { feed_id } => {
                Some(feed_id)
            }
            Self::EstablishAuthority | Self::NominateAuthority { .. } | Self::AcceptAuthority => {
                None
            }
        }
    }
}

/// A change to one feed's price source, as the config sends it once the
/// authority has been checked.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum SourceCall {
    /// Write this, if nothing live is registered.
    Register(PriceSource),
    /// Follow another aggregator deployment.
    Follow {
        feed_id: [u8; 32],
        aggregator: AccountId,
    },
    /// Retire the named feed's source.
    Retire { feed_id: [u8; 32] },
}

impl SourceCall {
    /// The feed this call changes.
    #[must_use]
    pub const fn feed_id(&self) -> [u8; 32] {
        match self {
            Self::Register(source) => source.feed_id,
            Self::Follow { feed_id, .. } | Self::Retire { feed_id } => *feed_id,
        }
    }
}

/// The aggregator's `AssertPrice`, as its price account decodes it: this
/// consumer's copy, because it links no aggregator crate.
///
/// Borsh encodes an enum variant as its index followed by its fields, and a
/// struct as its fields, so a struct that leads with the index encodes to the
/// same bytes. `tests/derivation.rs` holds the two encodings equal.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct AssertPrice {
    /// The variant's index in the aggregator's `Message`: [`ASSERT_PRICE`].
    pub variant: u8,
    pub base_asset: [u8; 32],
    pub quote_asset: [u8; 32],
    pub at_least_q64: u128,
    pub max_age_ms: u64,
}

/// `AssertPrice`'s index in the aggregator's `Message`.
pub const ASSERT_PRICE: u8 = 6;
