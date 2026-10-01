//! Reading the canonical price account, and every way that read refuses.
//!
//! This is the whole of what push mode asks of a consumer. There is no payload,
//! no signature and no transaction sent to the aggregator: a price account is an
//! account, and reading one is a read.
//!
//! What a consumer needs to do it is small enough to list, and listing it is the
//! point of this module. Two seed strings and the rule that hashes them, one
//! source constant, the account type from `kanon-idl`, and the aggregator's
//! program account out of the feed's [`crate::source::PriceSource`]. No aggregator crate is linked, because a
//! Logos module in another repository could not link one either.
//!
//! Each of the three constants below is a copy of a decision that lives in the
//! aggregator, and `tests/derivation.rs` fails if a copy and its original ever
//! disagree. Copied rather than shared for the same reason
//! `kanon_idl::PRICE_ACCOUNT_FIELDS` is: the assertion is what has value, and it
//! only has value if the two are written down separately.
//!
//! # How a read works on LEZ v0.3
//!
//! A program's `plan` reads no account, and each `apply` sees one. So the read
//! is a guard: `plan` names the price account as the *aggregator's* shard
//! (`Plan::inspect`), and this program's own `apply` runs against that shard,
//! able to refuse and unable to write. [`read_published`] is that apply.
//!
//! **The address and the owner are both structural now.** `plan` refuses unless
//! the account is the one the source's aggregator derives, and names the
//! aggregator's shard of it; a shard is written only by its program, so the
//! bytes this guard reads are the aggregator's by construction. v0.2 had to
//! check the owner because anybody could put balance on a derivable address;
//! that refusal (2103) is reserved.
//!
//! **Freshness is the chain's.** The caller states when the price it read was
//! observed, `plan` states the source's window around that moment as the
//! transaction's timestamp window, and this guard refuses a stored price older
//! than the caller said. A newer one is accepted: it can only be fresher, and
//! refusing it would make every settlement race the next price submission.
//! v0.2's stale and ahead-of-clock refusals (2107, 2108) are reserved.
//!
//! # Refuse-on-unavailable
//!
//! Every branch below returns [`ReadError`]. None returns a price with a flag,
//! a zero, or the last value it saw. U7 asks a consumer never to fall back to an
//! unsafe default, and the way to not have a fallback is to not have a return
//! path that could carry one.

use borsh::BorshDeserialize;
use core::fmt;
use kanon_idl::OraclePriceAccount;
use lee_core::account::AccountId;

use crate::address::seed;

/// The aggregator's name seed for a feed account (ADR 33).
pub const FEED_ACCOUNT_SEED: &[u8] = b"KANON_FEED_ACCOUNT";

/// The aggregator's name seed for a feed's price account (ADR 32).
pub const PRICE_ACCOUNT_SEED: &[u8] = b"KANON_PRICE_ACCOUNT";

/// What the aggregator writes into the price account's `source_id`: RedStone,
/// ASCII, right-padded with zeroes.
pub const REDSTONE_SOURCE_ID: AccountId = {
    let mut bytes = [0u8; 32];
    let name = b"RedStone";
    let mut i = 0;
    while i < name.len() {
        bytes[i] = name[i];
        i += 1;
    }
    AccountId::new(bytes)
};

/// How far ahead of the chain clock a published timestamp may sit.
///
/// The same three minutes the verifier allows a package, and for the same
/// reason: a published timestamp is a package's timestamp, so a consumer
/// narrower than the verifier would refuse observations the aggregator was
/// entitled to publish. `tests/derivation.rs` pins the two together.
pub const MAX_AHEAD_MS: u64 = 3 * 60 * 1000;

/// The address a feed's price account lives at, under a given aggregator.
///
/// Two derivations, because the aggregator's own are two: a feed account is
/// derived from the feed id, and a price account from the feed *account's*
/// address. A consumer holding only the feed id therefore computes both.
#[must_use]
pub fn price_account_address(aggregator: &AccountId, feed_id: &[u8; 32]) -> AccountId {
    let feed = AccountId::for_public_pda(aggregator, &seed(FEED_ACCOUNT_SEED, feed_id));
    AccountId::for_public_pda(aggregator, &seed(PRICE_ACCOUNT_SEED, feed.value()))
}

/// The chain times at which a price observed at `observed_ms` is fresh under
/// `max_age_ms`, as a half-open range: `[observed - MAX_AHEAD_MS, observed +
/// max_age_ms]`, both edges inclusive, which is the verifier's own rule.
/// `tests/derivation.rs` holds it to `verifier_core::fresh_while`.
#[must_use]
pub const fn fresh_while(observed_ms: u64, max_age_ms: u64) -> core::ops::Range<u64> {
    observed_ms.saturating_sub(MAX_AHEAD_MS)
        ..observed_ms.saturating_add(max_age_ms).saturating_add(1)
}

/// A price this consumer is prepared to act on.
///
/// Only the two fields that move. The pair and the source have been checked by
/// the time one of these exists.
///
/// The confidence interval is dropped rather than checked. RedStone supplies
/// none and the aggregator writes a zero for that reason, so there is nothing
/// here to bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    /// The price on RFP-019's `Q64.64` scale, as published.
    pub price_q64: u128,
    /// When the observation behind it was taken, not when it was written.
    pub timestamp_ms: u64,
}

/// Why a price account could not be turned into a price.
///
/// 2103, 2107 and 2108 were v0.2's owner, stale and ahead-of-clock refusals and
/// are reserved: see the module header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// The account offered is not the one this feed's source derives, or not
    /// the source's aggregator's shard of it.
    WrongAccount,
    /// Nothing has ever been published for this feed.
    ///
    /// What a registered feed looks like before its first submission. An
    /// operator's next move is to wait, not to fix anything.
    Unavailable,
    /// The account's bytes are not a price account.
    Undecodable,
    /// The account names a source other than RedStone, so it is not one this
    /// adaptor wrote.
    NotRedStone,
    /// The account prices a pair other than the one registered for this feed.
    AssetMismatch,
    /// The stored price is older than the observation the caller claimed.
    OlderThanClaimed {
        /// When the stored observation was taken.
        published_ms: u64,
        /// What the caller said it read.
        claimed_ms: u64,
    },
}

impl ReadError {
    /// A stable number per leaf cause, in this program's 2100 block.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::WrongAccount => 2101,
            Self::Unavailable => 2102,
            Self::Undecodable => 2104,
            Self::NotRedStone => 2105,
            Self::AssetMismatch => 2106,
            Self::OlderThanClaimed { .. } => 2109,
        }
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongAccount => {
                f.write_str("that is not the price account this feed's source derives")
            }
            Self::Unavailable => f.write_str("no price has ever been published for this feed"),
            Self::Undecodable => f.write_str("the account's bytes are not a price account"),
            Self::NotRedStone => f.write_str("that price account names another source"),
            Self::AssetMismatch => f.write_str("that price account prices another pair"),
            Self::OlderThanClaimed {
                published_ms,
                claimed_ms,
            } => write!(
                f,
                "the stored price is from {published_ms}, older than the {claimed_ms} claimed"
            ),
        }
    }
}

/// Reads the aggregator's shard of a price account, or refuses.
///
/// `base` and `quote` are what this consumer's authority registered for the
/// feed, and `observed_ms` what the caller said it read; the chain has already
/// held the caller to its window.
///
/// # Errors
///
/// [`ReadError`], one variant per cause. There is no branch that returns a
/// price without having checked all of them.
pub fn read_published(
    shard: &[u8],
    base: &[u8; 32],
    quote: &[u8; 32],
    observed_ms: u64,
) -> Result<Price, ReadError> {
    if shard.is_empty() {
        return Err(ReadError::Unavailable);
    }
    let published =
        OraclePriceAccount::try_from_slice(shard).map_err(|_| ReadError::Undecodable)?;
    if published.source_id != REDSTONE_SOURCE_ID {
        return Err(ReadError::NotRedStone);
    }
    if published.base_asset.value() != base || published.quote_asset.value() != quote {
        return Err(ReadError::AssetMismatch);
    }
    if published.timestamp < observed_ms {
        return Err(ReadError::OlderThanClaimed {
            published_ms: published.timestamp,
            claimed_ms: observed_ms,
        });
    }
    Ok(Price {
        price_q64: published.price,
        timestamp_ms: published.timestamp,
    })
}
