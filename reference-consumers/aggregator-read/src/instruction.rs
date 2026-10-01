//! What this consumer can be asked to do.
//!
//! Borsh, in `PlanInput::instruction_data`, as LEZ v0.3 hands it to `plan`.
//! Each variant names the accounts it expects, in order.

use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::account::AccountId;

use crate::{OrderAccount, PriceSource};

/// One instruction.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Instruction {
    /// Claim the authority for a build that has one compiled in.
    ///
    /// Accounts: `config`, `authority` (signing).
    EstablishAuthority,
    /// Name a key that may take the authority over.
    ///
    /// Accounts: `config`, `authority` (signing).
    NominateAuthority { nominee: [u8; 32] },
    /// Take an authority that was nominated to this signer.
    ///
    /// Accounts: `config`, `nominee` (signing).
    AcceptAuthority,
    /// Record which price account this consumer believes for a feed, or record
    /// it again once it was retired.
    ///
    /// Accounts: `source`, `authority` (signing), `config`.
    RegisterPriceSource { source: PriceSource },
    /// Follow another aggregator deployment, leaving everything else alone.
    ///
    /// Accounts: `source`, `authority` (signing), `config`.
    UpdateAggregator {
        feed_id: [u8; 32],
        aggregator: AccountId,
    },
    /// Retire a feed's price source.
    ///
    /// Accounts: `source`, `authority` (signing), `config`.
    DeregisterPriceSource { feed_id: [u8; 32] },
    /// Record a price its owner is prepared to trade at.
    ///
    /// Accounts: `order`, `owner` (signing), `source`.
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
    /// Accounts: `order`, `source`, `price` (the aggregator's shard of the
    /// feed's price account). Permissionless.
    ///
    /// `order` and `source` are the two accounts as the caller read them, and
    /// `observed_ms` the timestamp of the price it read. Each account's
    /// `apply` holds the caller to what it claimed.
    Settle {
        order_id: [u8; 32],
        order: OrderAccount,
        source: PriceSource,
        observed_ms: u64,
    },
}
