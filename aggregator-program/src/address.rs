//! Where this program's accounts live, derived once.
//!
//! Every account the aggregator owns sits at an address derived from its
//! program id and a name seed (ADR 32, ADR 33). The seeds have been public since
//! those decisions; the derivations were not, so each caller wrote
//! `compute_pda(&program, &[seed, &seed_from_str(NAME)])` out again — the two
//! guests, the cost harnesses, this crate's own tests and the end-to-end suites.
//! A derivation written out is a derivation that can be written wrong, and being
//! wrong means reading or writing an account that is not the one this program
//! uses.
//!
//! Reference consumer A keeps its own copy on purpose and that stays: it takes
//! `aggregator-program` as a dev-dependency only, so a reading consumer is shown
//! to need the *rules* rather than this crate, and `derivation.rs` asserts the
//! copy still agrees. What changes here is that its test can hold that copy
//! against a published function rather than against a second hand-written
//! derivation.
//!
//! These are `pub` on a crate the guests link, so one implementation serves
//! guest and host alike; `kanon-sdk` re-exports them rather than repeating them.

use lee_core::account::AccountId;
use lee_core::program::ProgramId;
use spel_framework::pda::{compute_pda, seed_from_str};

use crate::admin::ADMIN_CONFIG_SEED;
use crate::register::FEED_ACCOUNT_SEED;
use crate::submit::PRICE_ACCOUNT_SEED;

/// Where the feed registered under `feed_id` lives (ADR 33).
///
/// The feed id is the raw 32 bytes, right-padded, as `register_feed` stores it —
/// not `seed_from_str` of it. Only the *name* half of each seed pair goes through
/// `seed_from_str`.
#[must_use]
pub fn feed_account_id(program: &ProgramId, feed_id: &[u8; 32]) -> AccountId {
    compute_pda(program, &[feed_id, &seed_from_str(FEED_ACCOUNT_SEED)])
}

/// Where that feed's price account lives (ADR 32).
///
/// Derived from the feed *account's* address rather than from the feed id, which
/// is why a caller holding only an id needs both this and
/// [`feed_account_id`] — or [`price_account_id_for_feed`], which chains them.
#[must_use]
pub fn price_account_id(program: &ProgramId, feed_account: &AccountId) -> AccountId {
    compute_pda(
        program,
        &[feed_account.value(), &seed_from_str(PRICE_ACCOUNT_SEED)],
    )
}

/// Both derivations, for a caller that has a feed id and wants the price.
#[must_use]
pub fn price_account_id_for_feed(program: &ProgramId, feed_id: &[u8; 32]) -> AccountId {
    price_account_id(program, &feed_account_id(program, feed_id))
}

/// Where this program's admin configuration lives (`[M2-06:01]`).
///
/// Takes no per-deployment input beyond the program id, which is the property
/// `m0/versions.md` question 4 is about.
#[must_use]
pub fn admin_config_id(program: &ProgramId) -> AccountId {
    compute_pda(program, &[&seed_from_str(ADMIN_CONFIG_SEED)])
}
