//! Where the aggregator's accounts live: public PDAs of the program's account.
//!
//! LEZ v0.3 derives a public PDA from the owning program's account id and one
//! 32-byte seed (`AccountId::for_public_pda`). v0.2's SPEL derivation took a
//! list of seeds, and the aggregator used a (value, name) pair for each account.
//! The v0.3 seed is a SHA-256 over the same pair, with the name length-prefixed,
//! so the three kinds of account stay in separate namespaces: no feed id can
//! produce the admin config's seed, and no feed account's id a feed's.
//!
//! `program` is the program's own account id, which v0.3 hands a program as
//! `PlanInput::self_account_id`, and which a client learns from the deployment
//! (the program header's account), not from the image id.

use lee_core::account::AccountId;
use lee_core::program::PdaSeed;
use sha2::{Digest, Sha256};

/// The name half of a feed account's seed.
pub const FEED_ACCOUNT_SEED: &[u8] = b"KANON_FEED_ACCOUNT";
/// The name half of a price account's seed.
pub const PRICE_ACCOUNT_SEED: &[u8] = b"KANON_PRICE_ACCOUNT";
/// The admin configuration's seed name.
pub const ADMIN_CONFIG_SEED: &[u8] = b"KANON_ADMIN_CONFIG";

/// `SHA-256(len(name) as u32 LE || name || value)`, as a PDA seed.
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

/// Where the feed registered under `feed_id` lives: the raw 32 bytes,
/// right-padded, as `register_feed` stores them.
#[must_use]
pub fn feed_account_id(program: &AccountId, feed_id: &[u8; 32]) -> AccountId {
    AccountId::for_public_pda(program, &seed(FEED_ACCOUNT_SEED, feed_id))
}

/// Where that feed's price account lives, derived from the feed *account's*
/// address, so a feed has exactly one.
#[must_use]
pub fn price_account_id(program: &AccountId, feed_account: &AccountId) -> AccountId {
    AccountId::for_public_pda(program, &seed(PRICE_ACCOUNT_SEED, feed_account.value()))
}

/// Both derivations, for a caller that has a feed id and wants the price.
#[must_use]
pub fn price_account_id_for_feed(program: &AccountId, feed_id: &[u8; 32]) -> AccountId {
    price_account_id(program, &feed_account_id(program, feed_id))
}

/// Where this program's admin configuration lives. It takes no input beyond the
/// program, so there is one per deployment.
#[must_use]
pub fn admin_config_id(program: &AccountId) -> AccountId {
    AccountId::for_public_pda(program, &seed(ADMIN_CONFIG_SEED, &[]))
}
