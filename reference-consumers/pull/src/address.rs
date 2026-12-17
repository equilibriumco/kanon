//! Where this consumer's accounts live: public PDAs of the program's account.
//!
//! The same scheme the aggregator uses, and for the same reason. LEZ derives
//! a public PDA from the owning program's account id and one 32-byte seed, and each seed here is `SHA-256(len(name) as u32 LE || name || value)`,
//! so the three kinds of account stay in separate namespaces: no feed id can
//! produce an order's seed, and no order id the config's.
//!
//! Spelled out here rather than taken from `aggregator-program`, which this
//! crate must never link (F9).
//!
//! `program` is the program's own account id, which 0.4 hands a program as
//! `ReceiveInput::receiver.program_account_id`, and which a client learns from
//! the deployment. The seeds are public because on 0.4 a message to a PDA
//! nobody has written yet carries its seed, which is what admits the account.

use lee_core::account::AccountId;
use lee_core::program::PdaSeed;
use sha2::{Digest, Sha256};

/// The config account's seed name.
pub const CONFIG_ACCOUNT_SEED: &[u8] = b"KANON_PULL_CONFIG";
/// The name half of a feed's trust account seed.
pub const TRUST_ACCOUNT_SEED: &[u8] = b"KANON_PULL_TRUST";
/// The name half of an order account's seed.
pub const ORDER_ACCOUNT_SEED: &[u8] = b"KANON_PULL_ORDER";

fn seed(name: &[u8], value: &[u8]) -> PdaSeed {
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

/// The config account's seed.
#[must_use]
pub fn config_seed() -> PdaSeed {
    seed(CONFIG_ACCOUNT_SEED, &[])
}

/// The seed of the trust account for `feed_id`.
#[must_use]
pub fn trust_seed(feed_id: &[u8; 32]) -> PdaSeed {
    seed(TRUST_ACCOUNT_SEED, feed_id)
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

/// Where the trust for `feed_id` lives.
#[must_use]
pub fn trust_address(program: &AccountId, feed_id: &[u8; 32]) -> AccountId {
    AccountId::for_public_pda(program, &trust_seed(feed_id))
}

/// Where the order opened under `order_id` lives.
#[must_use]
pub fn order_address(program: &AccountId, order_id: &[u8; 32]) -> AccountId {
    AccountId::for_public_pda(program, &order_seed(order_id))
}
