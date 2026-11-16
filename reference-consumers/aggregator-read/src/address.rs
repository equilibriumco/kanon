//! Where this consumer's accounts live: public PDAs of the program's account.
//!
//! The same scheme the aggregator uses: LEZ derives a public PDA from the
//! owning program's account id and one 32-byte seed, and each seed here is
//! `SHA-256(len(name) as u32 LE || name || value)`, so the kinds of account stay
//! in separate namespaces. [`crate::read::price_account_address`] uses the same
//! function to find the aggregator's accounts, which is why it lives here.

use lee_core::account::AccountId;
use lee_core::program::PdaSeed;
use sha2::{Digest, Sha256};

/// The config account's seed name.
pub const CONFIG_ACCOUNT_SEED: &[u8] = b"KANON_READ_CONFIG";
/// The name half of a feed's source account seed.
pub const SOURCE_ACCOUNT_SEED: &[u8] = b"KANON_READ_SOURCE";
/// The name half of an order account's seed.
pub const ORDER_ACCOUNT_SEED: &[u8] = b"KANON_READ_ORDER";

pub(crate) fn seed(name: &[u8], value: &[u8]) -> PdaSeed {
    let mut hasher = Sha256::new();
    hasher.update(
        u32::try_from(name.len())
            .expect("a seed name is short")
            .to_le_bytes(),
    );
    hasher.update(name);
    hasher.update(value);
    PdaSeed::new(hasher.finalize().into())
}

/// The config account's seed. Public, like the others, because on 0.4 a
/// message to a PDA nobody has written yet carries its seed, which is what
/// admits the account.
#[must_use]
pub fn config_seed() -> PdaSeed {
    seed(CONFIG_ACCOUNT_SEED, &[])
}

/// The seed of the source account for `feed_id`.
#[must_use]
pub fn source_seed(feed_id: &[u8; 32]) -> PdaSeed {
    seed(SOURCE_ACCOUNT_SEED, feed_id)
}

/// The seed of the order account for `order_id`.
#[must_use]
pub fn order_seed(order_id: &[u8; 32]) -> PdaSeed {
    seed(ORDER_ACCOUNT_SEED, order_id)
}

/// Where this program's config account lives. One per deployment.
#[must_use]
pub fn config_address(program: &AccountId) -> AccountId {
    AccountId::for_public_pda(program, &config_seed())
}

/// Where the price source for `feed_id` lives.
#[must_use]
pub fn source_address(program: &AccountId, feed_id: &[u8; 32]) -> AccountId {
    AccountId::for_public_pda(program, &source_seed(feed_id))
}

/// Where the order opened under `order_id` lives.
#[must_use]
pub fn order_address(program: &AccountId, order_id: &[u8; 32]) -> AccountId {
    AccountId::for_public_pda(program, &order_seed(order_id))
}
