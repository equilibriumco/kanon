//! Push mode: submit a payload, and read what the aggregator published.
//!
//! Submitting is [`crate::call::submit_price`], which builds the call. This
//! module is the other half — turning the account the chain hands back into a
//! [`Price`], with every check a consumer owes before believing it.
//!
//! # Why this exists when reference consumer A already reads a price
//!
//! `reference-consumers/aggregator-read` is a *program*, and a demonstration: it
//! shows what a consumer must do inside a guest, holding LEZ's own account types,
//! without this crate — which it could not take, being a guest. This is the same
//! sequence for a caller off-chain, holding what an RPC returns.
//!
//! The two are checked against each other rather than trusted to agree:
//! `tests/agrees_with_the_reference_consumer.rs` drives both over one account and
//! requires the same answer, because a library that disagreed with the consumer
//! our documentation points at would be worse than either alone.

use aggregator_program::kanon_idl::OraclePriceAccount;
use aggregator_program::price_account_id_for_feed;
use aggregator_program::publish::REDSTONE_SOURCE_ID;
use borsh::BorshDeserialize;
use kanon_clock::LezClock;
use lee_core::account::{Account, AccountId};
use lee_core::program::ProgramId;
use verifier_core::feed::MAX_AHEAD_MS;

use crate::feed::{Feed, Price};

/// Why a price account could not be turned into a price.
///
/// One variant per cause, and no branch returns a price without having reached
/// the end of them. The taxonomy is reference consumer A's, deliberately: a
/// caller that moves between the two should meet the same reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// Not the address this feed's price account derives to.
    ///
    /// Checked first, and it is the check that matters most: everything below
    /// says what an account *contains*, and this says it is the right account.
    WrongAccount,
    /// The account is empty, so this feed has never published.
    Unavailable,
    /// The account is not the aggregator's.
    ///
    /// Covers a squatted address as well as a foreign owner: an account somebody
    /// else claimed carries the default owner, which is not the aggregator's
    /// either.
    NotTheAggregators,
    /// The bytes are not a canonical price account.
    Undecodable,
    /// The account was written by some other source than RedStone.
    NotRedStone,
    /// The published pair is not the one this feed is configured for.
    AssetMismatch,
    /// Older than this feed's `max_age_ms` allows.
    Stale {
        /// When the observation was taken.
        timestamp_ms: u64,
        /// What the chain says the time is.
        now_ms: u64,
    },
    /// Dated further ahead of the clock than tolerance allows.
    AheadOfClock {
        /// When the observation claims to have been taken.
        timestamp_ms: u64,
        /// What the chain says the time is.
        now_ms: u64,
    },
}

/// Turns the account the chain returned into a price.
///
/// `account_id` and `account` are what an RPC gives back for the address
/// [`crate::call::submit_price`] wrote to; `clock` is the chain's time, which a
/// caller reads from the pinned clock account (ADR 13) rather than from its own
/// machine.
///
/// The whole [`Account`] rather than its owner and bytes, because "never
/// published" is a claim about the whole of it: an account carrying this
/// program's ownership but no data is not an unpublished feed, it is an anomaly,
/// and reporting it as the former sends an operator looking for the wrong thing.
/// Reference consumer A draws that line in the same place, and
/// `agrees_with_the_reference_consumer.rs` is what found this crate drawing it
/// somewhere else.
///
/// # Errors
///
/// [`ReadError`], one variant per cause.
pub fn read_price(
    program: &ProgramId,
    feed: &Feed<'_>,
    account_id: &AccountId,
    account: &Account,
    clock: &LezClock,
) -> Result<Price, ReadError> {
    if *account_id != price_account_id_for_feed(program, feed.feed_id) {
        return Err(ReadError::WrongAccount);
    }
    if *account == Account::default() {
        return Err(ReadError::Unavailable);
    }
    // Covers a squatted address as well as a foreign owner: an account somebody
    // else claimed carries the default owner, which is not this program either.
    if account.program_owner != *program {
        return Err(ReadError::NotTheAggregators);
    }

    let published = OraclePriceAccount::try_from_slice(account.data.as_ref())
        .map_err(|_| ReadError::Undecodable)?;

    if published.source_id != REDSTONE_SOURCE_ID {
        return Err(ReadError::NotRedStone);
    }
    if *published.base_asset.value() != feed.assets.base
        || *published.quote_asset.value() != feed.assets.quote
    {
        return Err(ReadError::AssetMismatch);
    }

    let now_ms = clock.timestamp_ms();
    if published.timestamp < now_ms.saturating_sub(feed.max_age_ms) {
        return Err(ReadError::Stale {
            timestamp_ms: published.timestamp,
            now_ms,
        });
    }
    if published.timestamp > now_ms.saturating_add(MAX_AHEAD_MS) {
        return Err(ReadError::AheadOfClock {
            timestamp_ms: published.timestamp,
            now_ms,
        });
    }

    Ok(Price {
        price_q64: published.price,
        timestamp_ms: published.timestamp,
        // The account carries no signer count; `Price::signers` says why.
        signers: None,
    })
}
