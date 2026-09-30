//! Push mode: submit a payload, and read what the aggregator published.
//!
//! Submitting is [`crate::call::submit_price`], which builds the call from the
//! feed's stored registration ([`registration`] reads it). This module is the
//! other half too — turning the shard the chain hands back into a [`Price`],
//! with every check a consumer owes before believing it.
//!
//! On LEZ v0.3 an account holds one shard per program, and a caller asks the
//! sequencer for one (`getAccountView` with a shard selector). The price is the
//! aggregator's shard of the price account, which only the aggregator can have
//! written, so v0.2's owner check is the selector check here.
//!
//! # Why this exists when reference consumer A already reads a price
//!
//! `reference-consumers/aggregator-read` is a *program*, and a demonstration: it
//! shows what a consumer must do inside a guest, holding LEZ's own account types,
//! without this crate — which it could not take, being a guest. This is the same
//! sequence for a caller off-chain, holding what an RPC returns.
//!
//! The two are checked against each other rather than trusted to agree:
//! `tests/agrees_with_the_reference_consumer.rs` drives both over one shard and
//! requires the same answer on every cause they share. They share fewer on
//! v0.3: a program never sees a clock, so staleness is the chain's to refuse
//! there and this crate's to report here.

use aggregator_program::kanon_idl::OraclePriceAccount;
use aggregator_program::publish::REDSTONE_SOURCE_ID;
use aggregator_program::{feed_account_id, price_account_id_for_feed, FeedAccount, FeedState};
use borsh::BorshDeserialize;
use kanon_clock::LezClock;
use lee_core::account::{AccountId, ProgramShardSelector};
use verifier_core::feed::MAX_AHEAD_MS;

use crate::feed::{Feed, Price};

/// Why a price account could not be turned into a price.
///
/// One variant per cause, and no branch returns a price without having reached
/// the end of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// Not the aggregator's shard of the address this feed's price account
    /// derives to.
    ///
    /// Checked first, and it is the check that matters most: everything below
    /// says what a shard *contains*, and this says it is the right one.
    WrongAccount,
    /// The shard is empty, so this feed has never published.
    Unavailable,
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

/// Where a feed's price lives: the aggregator's shard of its price account, as
/// a caller asks the sequencer for it.
#[must_use]
pub fn price_selector(program: &AccountId, feed_id: &[u8; 32]) -> ProgramShardSelector {
    ProgramShardSelector::new(price_account_id_for_feed(program, feed_id), *program)
}

/// Where a feed's registration lives: the aggregator's shard of its feed account.
#[must_use]
pub fn feed_selector(program: &AccountId, feed_id: &[u8; 32]) -> ProgramShardSelector {
    ProgramShardSelector::new(feed_account_id(program, feed_id), *program)
}

/// Why a feed account's shard is not a registration a submission can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationError {
    /// Nothing is registered.
    Unregistered,
    /// The feed was retired.
    Retired,
    /// The bytes are not a registration.
    Undecodable,
}

/// The registration a submission has to carry, from the shard
/// [`feed_selector`] names.
///
/// # Errors
///
/// [`RegistrationError`] when the shard holds no live registration.
pub fn registration(shard: &[u8]) -> Result<FeedAccount, RegistrationError> {
    match FeedState::read(shard).map_err(|_| RegistrationError::Undecodable)? {
        FeedState::Unregistered => Err(RegistrationError::Unregistered),
        FeedState::Retired => Err(RegistrationError::Retired),
        FeedState::Registered(feed) => Ok(feed),
    }
}

/// Turns the shard the chain returned into a price.
///
/// `selector` and `shard` are what the caller asked for and got back; `clock`
/// is the chain's time, which a caller reads from the pinned clock account
/// (ADR 13) rather than from its own machine.
///
/// # Errors
///
/// [`ReadError`], one variant per cause.
pub fn read_price(
    program: &AccountId,
    feed: &Feed<'_>,
    selector: &ProgramShardSelector,
    shard: &[u8],
    clock: &LezClock,
) -> Result<Price, ReadError> {
    if *selector != price_selector(program, feed.feed_id) {
        return Err(ReadError::WrongAccount);
    }
    if shard.is_empty() {
        return Err(ReadError::Unavailable);
    }

    let published =
        OraclePriceAccount::try_from_slice(shard).map_err(|_| ReadError::Undecodable)?;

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
