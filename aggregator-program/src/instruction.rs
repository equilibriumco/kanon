//! The aggregator's messages, as LEZ 0.4 delivers them: borsh, one per
//! delivery, to one of the program's actors.
//!
//! On 0.4 a program is an actor per account: its handler sees one message, the
//! state this program keeps on the receiving account, and who sent it. Each
//! operation therefore names the actor a transaction addresses, and every
//! account the operation touches beyond that one is reached by a sync message
//! from this program to its own actor there. Those internal messages are
//! variants of the same enum, because they arrive through the same entry
//! point; each is accepted only from the exact actor that sends it.

use borsh::{BorshDeserialize, BorshSerialize};
use kanon_idl::OraclePriceAccount;
use verifier_core::SignerAddress;

use crate::FeedAccount;

/// Everything the aggregator's handler accepts.
///
/// The first two are what a transaction sends; the rest are what the program
/// sends itself, and are refused from anyone else.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Message {
    /// Verify a RedStone payload and publish its price.
    ///
    /// To the feed's actor (`feed_account_id`). Permissionless: authenticity
    /// comes from the signatures in the payload, verified against the
    /// registration the feed actor holds.
    SubmitPrice { payload: Vec<u8> },
    /// An operation the admin authority gates, or one that moves it.
    ///
    /// To this program's actor on the signer's own account, as the
    /// transaction's own message, which the signer authorises by signing. Not
    /// from another program: a signature authorises the account for every
    /// delivery in the transaction, so only the root message is the key's
    /// request (112).
    Admin(AdminCall),

    /// Internal: the signer's actor asks the admin config to check the
    /// authority and carry the call out.
    Authority(AdminCall),
    /// Internal: the admin config, having checked the authority, changes a
    /// feed's registration.
    Feed(FeedCall),
    /// Internal: a feed publishes a verified price to its price account.
    Publish(OraclePriceAccount),
    /// Internal: a feed being registered asks its price account to confirm
    /// it has published nothing for another pair.
    PairIs { base: [u8; 32], quote: [u8; 32] },

    /// Refuse unless this price account holds a RedStone price for this pair,
    /// at or above `at_least_q64`, and state the times at which it is no older
    /// than `max_age_ms` as the transaction's timestamp window.
    ///
    /// To a price account's actor, from anyone: it writes nothing, so it is
    /// how another program reads a price on 0.4 ([`crate::read`]).
    AssertPrice {
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        at_least_q64: u128,
        max_age_ms: u64,
    },
}

/// What the admin authority may do, and how the authority moves.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum AdminCall {
    /// Register a feed, or re-register a retired one.
    RegisterFeed {
        feed_id: [u8; 32],
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        decimals: u8,
        max_age_ms: u64,
        signers: Vec<[u8; SignerAddress::LEN]>,
        threshold: u8,
    },
    /// Replace a feed's signer set and threshold.
    UpdateSignerSet {
        feed_id: [u8; 32],
        signers: Vec<[u8; SignerAddress::LEN]>,
        threshold: u8,
    },
    /// Retire a feed. Its price account keeps its last price.
    DeregisterFeed { feed_id: [u8; 32] },
    /// Stop a feed accepting submissions.
    PauseFeed { feed_id: [u8; 32] },
    /// Let a paused feed accept submissions again.
    UnpauseFeed { feed_id: [u8; 32] },
    /// Establish the authority, as this build's genesis key.
    InitialiseAdmin,
    /// Nominate a key to take the authority.
    NominateAdmin { new_admin: [u8; 32] },
    /// Take the authority, as the nominee.
    AcceptAdmin,
    /// Give the authority up for good.
    RevokeAdmin,
}

impl AdminCall {
    /// The feed this call changes, if it changes one.
    #[must_use]
    pub const fn feed_id(&self) -> Option<&[u8; 32]> {
        match self {
            Self::RegisterFeed { feed_id, .. }
            | Self::UpdateSignerSet { feed_id, .. }
            | Self::DeregisterFeed { feed_id }
            | Self::PauseFeed { feed_id }
            | Self::UnpauseFeed { feed_id } => Some(feed_id),
            Self::InitialiseAdmin
            | Self::NominateAdmin { .. }
            | Self::AcceptAdmin
            | Self::RevokeAdmin => None,
        }
    }
}

/// A change to one feed's registration, as the admin config sends it to the
/// feed's actor once the authority has been checked. Each names the feed it
/// means, and the feed actor refuses one that names another (1001): the
/// address is derived from the id, so a mismatch is a collision or a bug, and
/// either should stop the write.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum FeedCall {
    /// Write this registration, if nothing live is registered.
    Register(FeedAccount),
    /// Replace the signer set and threshold.
    Rotate {
        feed_id: [u8; 32],
        signers: Vec<[u8; SignerAddress::LEN]>,
        threshold: u8,
    },
    /// Retire the feed.
    Retire { feed_id: [u8; 32] },
    /// Pause the feed.
    Pause { feed_id: [u8; 32] },
    /// Unpause the feed.
    Unpause { feed_id: [u8; 32] },
}

impl FeedCall {
    /// The feed this call changes.
    #[must_use]
    pub const fn feed_id(&self) -> [u8; 32] {
        match self {
            Self::Register(feed) => feed.feed_id,
            Self::Rotate { feed_id, .. }
            | Self::Retire { feed_id }
            | Self::Pause { feed_id }
            | Self::Unpause { feed_id } => *feed_id,
        }
    }
}
