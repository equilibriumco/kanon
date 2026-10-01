//! The aggregator's instructions, as LEZ v0.3 hands them to `plan`: borsh, in
//! `PlanInput::instruction_data`. Each variant names the accounts it expects, in
//! order.

use borsh::{BorshDeserialize, BorshSerialize};
use verifier_core::SignerAddress;

use crate::FeedAccount;

/// One aggregator instruction.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Instruction {
    /// Verify a RedStone payload and publish its price.
    ///
    /// Accounts: `[feed, price]`. Permissionless.
    ///
    /// `registration` is the feed as the submitter read it. `plan` verifies the
    /// payload against it, since it cannot read the feed account itself, and
    /// the feed account's `apply` refuses the submission unless it is exactly
    /// what is stored.
    SubmitPrice {
        registration: FeedAccount,
        payload: Vec<u8>,
    },
    /// Register a feed, or re-register a retired one.
    ///
    /// Accounts: `[feed, price, admin config, admin]`, the admin signing.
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
    ///
    /// Accounts: `[feed, admin config, admin]`, the admin signing.
    UpdateSignerSet {
        feed_id: [u8; 32],
        signers: Vec<[u8; SignerAddress::LEN]>,
        threshold: u8,
    },
    /// Retire a feed. Its price account keeps its last price.
    ///
    /// Accounts: `[feed, admin config, admin]`, the admin signing.
    DeregisterFeed { feed_id: [u8; 32] },
    /// Stop a feed accepting submissions.
    ///
    /// Accounts: `[feed, admin config, admin]`, the admin signing.
    PauseFeed { feed_id: [u8; 32] },
    /// Let a paused feed accept submissions again.
    ///
    /// Accounts: `[feed, admin config, admin]`, the admin signing.
    UnpauseFeed { feed_id: [u8; 32] },
    /// Establish the authority, as this build's genesis key.
    ///
    /// Accounts: `[admin config, admin]`, the admin signing.
    InitialiseAdmin,
    /// Nominate a key to take the authority.
    ///
    /// Accounts: `[admin config, admin]`, the admin signing.
    NominateAdmin { new_admin: [u8; 32] },
    /// Take the authority, as the nominee.
    ///
    /// Accounts: `[admin config, nominee]`, the nominee signing.
    AcceptAdmin,
    /// Give the authority up for good.
    ///
    /// Accounts: `[admin config, admin]`, the admin signing.
    RevokeAdmin,
}
