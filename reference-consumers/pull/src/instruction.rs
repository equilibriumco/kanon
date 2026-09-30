//! What this consumer can be asked to do.
//!
//! Borsh, in `PlanInput::instruction_data`, as LEZ v0.3 hands it to `plan`.
//! Each variant names the accounts it expects, in order, because a caller has
//! to supply them in that order.

use borsh::{BorshDeserialize, BorshSerialize};
use pull_lib::SignerAddress;

use crate::{FeedTrust, OrderAccount};

/// One instruction.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
#[expect(
    clippy::large_enum_variant,
    reason = "decoded once per transaction and matched once; boxing the settlement's claims would add an allocation and save nothing"
)]
pub enum Instruction {
    /// Claim the authority for a build that has one compiled in and nobody
    /// holding it.
    ///
    /// Accounts: `config`, `authority` (signing).
    EstablishAuthority,

    /// Name a key that may take the authority over.
    ///
    /// Accounts: `config`, `authority` (signing).
    NominateAuthority {
        /// The account id being nominated. Not the authority until it accepts.
        nominee: [u8; 32],
    },

    /// Take an authority that was nominated to this signer.
    ///
    /// Accounts: `config`, `nominee` (signing).
    AcceptAuthority,

    /// Record what this consumer will believe for a feed, or record it again
    /// once it was retired.
    ///
    /// Accounts: `trust`, `authority` (signing), `config`.
    RegisterFeedTrust {
        /// The whole registration.
        trust: FeedTrust,
    },

    /// Move a feed's roster and threshold together.
    ///
    /// Accounts: `trust`, `authority` (signing), `config`.
    RotateSigners {
        /// The feed whose roster moves.
        feed_id: [u8; 32],
        /// The roster that replaces the stored one.
        signers: Vec<[u8; SignerAddress::LEN]>,
        /// The threshold that replaces the stored one.
        threshold: u8,
    },

    /// Retire a feed.
    ///
    /// Accounts: `trust`, `authority` (signing), `config`.
    DeregisterFeedTrust {
        /// The feed being retired.
        feed_id: [u8; 32],
    },

    /// Record a price its owner is prepared to trade at.
    ///
    /// Accounts: `order`, `owner` (signing), `trust`.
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
    /// Accounts: `order`, `trust`. Permissionless.
    ///
    /// `order` and `trust` are the two accounts as the caller read them.
    /// `plan` verifies `payload` against them, since it cannot read either
    /// account, and each account's `apply` refuses the settlement unless they
    /// are exactly what it stores.
    Settle {
        /// The id the order's address derives from.
        order_id: [u8; 32],
        /// The order, as stored.
        order: OrderAccount,
        /// The order's feed's trust, as stored.
        trust: FeedTrust,
        /// The payload as RedStone serialises it, packages and envelope.
        payload: Vec<u8>,
    },
}
