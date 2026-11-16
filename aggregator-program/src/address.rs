//! Where the aggregator's accounts live: public PDAs of the program's account.
//!
//! LEZ derives a public PDA from the owning program's account id and one
//! 32-byte seed (`AccountId::for_public_pda`). The seed is a SHA-256 over a
//! (name, value) pair, with the name length-prefixed, so the three kinds of
//! account stay in separate namespaces: no feed id can produce the admin
//! config's seed, and no feed account's id a feed's.
//!
//! On 0.4 the seed is also what admits a PDA nobody has written yet: the program
//! sends its first message there with the seed attached, and LEZ admits the
//! account because the seed derives to it from the sender's program. The seed
//! functions are public for that.
//!
//! `program` is the program's own account id, which 0.4 hands a program as
//! `ReceiveInput::receiver.program_account_id`, and which a client learns from
//! the deployment (the program header's account), not from the image id.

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

/// The seed of the feed account for `feed_id`.
#[must_use]
pub fn feed_seed(feed_id: &[u8; 32]) -> PdaSeed {
    seed(FEED_ACCOUNT_SEED, feed_id)
}

/// The seed of the price account belonging to `feed_account`.
#[must_use]
pub fn price_seed(feed_account: &AccountId) -> PdaSeed {
    seed(PRICE_ACCOUNT_SEED, feed_account.value())
}

/// The admin configuration's seed.
#[must_use]
pub fn admin_config_seed() -> PdaSeed {
    seed(ADMIN_CONFIG_SEED, &[])
}

/// Where the feed registered under `feed_id` lives: the raw 32 bytes,
/// right-padded, as `register_feed` stores them.
#[must_use]
pub fn feed_account_id(program: &AccountId, feed_id: &[u8; 32]) -> AccountId {
    AccountId::for_public_pda(program, &feed_seed(feed_id))
}

/// Where that feed's price account lives, derived from the feed *account's*
/// address, so a feed has exactly one.
#[must_use]
pub fn price_account_id(program: &AccountId, feed_account: &AccountId) -> AccountId {
    AccountId::for_public_pda(program, &price_seed(feed_account))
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
    AccountId::for_public_pda(program, &admin_config_seed())
}
