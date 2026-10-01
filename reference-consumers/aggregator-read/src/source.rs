//! Which price account this consumer believes, per feed.
//!
//! One account per feed, at an address this program derives, written only behind
//! the [`crate::authority`] gate. It holds the four things a consumer cannot
//! learn from the price account itself.
//!
//! # Why the aggregator's id is stored rather than compiled
//!
//! Nothing in the canonical price account says who wrote it. `source_id` is the
//! constant `"RedStone"` on every Kanon feed, so it names where the numbers came
//! from and not which program published them. What binds a price account to a
//! particular aggregator is its *address*, which hashes the aggregator's
//! program account, and on LEZ v0.3 the shard it lives in, which only that
//! program can write.
//!
//! That account changes with every new aggregator deployment. Storing it is
//! what lets `UpdateAggregator` follow the next one in one transaction, instead
//! of a rebuild of this consumer that would move every account this program
//! owns. `[M3-05:01]` records the decision.
//!
//! # Why the pair is stored, when the price account carries one
//!
//! Because the account's pair is the aggregator's claim and the point of the
//! check is to compare it against somebody else's. A registration records what
//! *this consumer's authority* believes the feed prices; [`crate::read`] compares
//! that against what the account says, and an order compares its owner's
//! expectation against the registration. Reading the account's pair and checking
//! it against itself would satisfy the words of U7 and verify nothing — the
//! mistake reference consumer B made and fixed, recorded in `[M3-06:02]`.
//!
//! # Why the window is stored, when the aggregator has one too
//!
//! They bound different things. The aggregator's `max_age_ms` bounds how old a
//! *package* may be when it is verified; this one bounds how old the *published
//! price* may be when it is read, which keeps running after the write. RFP-020
//! asks a consumer to reject anything older than its own `maxAge`, and a
//! consumer's is legitimately wider than the verifier's for that reason.

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use lee_core::account::AccountId;
use serde::{Deserialize, Serialize};

/// The widest staleness window an authority may register, in milliseconds.
///
/// A day. The bound exists because a `max_age_ms` near `u64::MAX` would accept
/// any timestamp at all — a configuration field that silently disables the
/// check it configures. Reference consumer B found the same hole in its own
/// window.
///
/// The ceiling is wider than `verifier_core::MAX_MAX_AGE_MS` on purpose, because
/// a published price starts ageing once it is written and a bound below the
/// verifier's would stop an authority registering a window the aggregator's own
/// freshness rules already allow.
pub const MAX_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;

/// What a retired feed's source account holds.
///
/// A shard cannot be handed back, so a retirement writes this, and it is what
/// tells a retired source from one never registered. Shorter than an encoded
/// [`PriceSource`], so neither can be read as the other.
pub const RETIRED: &[u8] = b"KANON_READ_SOURCE_RETIRED";

/// What this consumer's authority says about one feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
pub struct PriceSource {
    /// The RedStone feed id this source is for, zero-padded to 32 bytes.
    pub feed_id: [u8; 32],
    /// The aggregator program whose price account is believed for this feed:
    /// its program account, which is what its addresses hash and whose shard
    /// the price lives in.
    pub aggregator: AccountId,
    /// What the authority says this feed prices.
    pub base_asset: [u8; 32],
    /// The other half of the pair.
    pub quote_asset: [u8; 32],
    /// How stale a published price may be before this consumer refuses it.
    pub max_age_ms: u64,
}

/// What a source account's shard holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceState {
    /// Nothing: no source was ever registered here.
    Unregistered,
    /// [`RETIRED`]: a source was registered and then retired.
    Retired,
    /// A registered source.
    Registered(PriceSource),
}

impl SourceState {
    /// Reads a source account's shard.
    ///
    /// # Errors
    ///
    /// [`SourceError::Undecodable`] for bytes that are none of the three.
    pub fn read(shard: &[u8]) -> Result<Self, SourceError> {
        if shard.is_empty() {
            return Ok(Self::Unregistered);
        }
        if shard == RETIRED {
            return Ok(Self::Retired);
        }
        PriceSource::try_from_slice(shard)
            .map(Self::Registered)
            .map_err(|_| SourceError::Undecodable)
    }
}

/// Why an instruction over a feed's price source was refused.
///
/// 2005 was v0.2's refusal of a squatted address and is reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceError {
    /// No source was ever registered for this feed.
    Unregistered,
    /// The account's bytes are not a source.
    Undecodable,
    /// The stored source is not the feed the instruction named.
    FeedMismatch,
    /// A source is already registered for this feed.
    AlreadyRegistered,
    /// This feed's source was registered and then retired.
    Retired,
    /// The feed id is all zeroes, which names no feed.
    FeedIsZero,
    /// The aggregator id is all zeroes, which is no program.
    AggregatorIsZero,
    /// The staleness window is zero, so nothing could ever be fresh enough.
    WindowIsZero,
    /// The staleness window is wider than [`MAX_MAX_AGE_MS`].
    WindowTooWide,
    /// The serialised source does not fit an account's data. Unreachable while
    /// [`PriceSource`] is fixed-size.
    SourceTooLarge,
    /// The source an instruction carried is not the one stored.
    ///
    /// New on v0.3, where a settlement's `plan` reads the source the
    /// instruction carries. This is what holds it to the stored one.
    SourceChanged,
}

impl SourceError {
    /// A stable number per leaf cause, in this program's 2000 block.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Unregistered => 2001,
            Self::Undecodable => 2002,
            Self::FeedMismatch => 2003,
            Self::AlreadyRegistered => 2004,
            Self::Retired => 2006,
            Self::FeedIsZero => 2007,
            Self::AggregatorIsZero => 2008,
            Self::WindowIsZero => 2009,
            Self::WindowTooWide => 2010,
            Self::SourceTooLarge => 2011,
            Self::SourceChanged => 2012,
        }
    }
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unregistered => "this feed has no price source",
            Self::Undecodable => "the account's bytes are not a price source",
            Self::FeedMismatch => "that account is not the one the named feed derives",
            Self::AlreadyRegistered => "this feed already has a price source",
            Self::Retired => "this feed's price source was retired",
            Self::FeedIsZero => "the zero feed id names no feed",
            Self::AggregatorIsZero => "the zero account is no aggregator",
            Self::WindowIsZero => "a zero staleness window admits nothing",
            Self::WindowTooWide => "that staleness window is wider than a day",
            Self::SourceTooLarge => "the price source does not fit the account",
            Self::SourceChanged => "the source this instruction carried is not the one registered",
        })
    }
}

/// The parameters a registration has to have, checked in `plan`.
///
/// # Errors
///
/// [`SourceError`] for a zero feed id or aggregator, or an unusable window.
pub fn check(source: &PriceSource) -> Result<(), SourceError> {
    if source.feed_id == [0u8; 32] {
        return Err(SourceError::FeedIsZero);
    }
    if *source.aggregator.value() == [0u8; 32] {
        return Err(SourceError::AggregatorIsZero);
    }
    if source.max_age_ms == 0 {
        return Err(SourceError::WindowIsZero);
    }
    if source.max_age_ms > MAX_MAX_AGE_MS {
        return Err(SourceError::WindowTooWide);
    }
    Ok(())
}

/// A live source for `feed_id`: every read of a registration goes through it.
///
/// # Errors
///
/// [`SourceError::Unregistered`], [`SourceError::Retired`],
/// [`SourceError::Undecodable`], or [`SourceError::FeedMismatch`].
pub fn live(shard: &[u8], feed_id: &[u8; 32]) -> Result<PriceSource, SourceError> {
    match SourceState::read(shard)? {
        SourceState::Unregistered => Err(SourceError::Unregistered),
        SourceState::Retired => Err(SourceError::Retired),
        SourceState::Registered(stored) if stored.feed_id != *feed_id => {
            Err(SourceError::FeedMismatch)
        }
        SourceState::Registered(stored) => Ok(stored),
    }
}
