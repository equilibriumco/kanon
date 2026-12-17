//! What this consumer trusts for one feed, and how it changes.
//!
//! One account per feed, at the address the feed's id derives, holding the whole
//! configuration RFP-020 names: the data service, the feed id, the pair, the
//! scale, the staleness window, the authorised signers and the M-of-N threshold.
//!
//! # Per feed, and all of it
//!
//! ADR 30's decision, and its argument reaches further than the roster. A
//! threshold is only meaningful against the set it counts and a window against
//! the cadence of the feed it bounds, so splitting a feed's parameters between a
//! global slot and a per-feed one would mean reading two places and knowing
//! which wins. A global roster is worse than redundant: it cannot represent an
//! estate where one feed's set has moved, and the repair once feeds are live is
//! a migration rather than an edit.
//!
//! This is deliberately the shape the push side stores in its `FeedAccount`, so
//! that ADR 2's "one verification, two modes" is visible to somebody reading the
//! two programs side by side. The two are not identical and the differences are
//! each a decision rather than drift: this carries the `dataServiceId` RFP-020
//! names in a pull consumer's configuration, and it has no pause flag, because
//! pausing is an aggregator's lever over a feed it publishes to others while a
//! consumer that wants to stop acting simply stops sending settlements. What is
//! the same is everything a verification reads.
//!
//! # What a caller may reach, and what only the authority may
//!
//! Nothing here is reachable from a settlement. A settlement reads a trust
//! account and never writes one, and the instructions that write one require
//! the authority to sign ([`crate::authority`]). That is SEC2's pull half: the
//! set comes from the consumer, and "the consumer" means this program's own
//! governed state rather than whoever built the transaction.
//!
//! On LEZ 0.4 the trust account's own actor does the verifying, against the
//! roster it holds ([`crate::program`]), so a caller never names a roster at
//! all.
//!
//! # Rotation moves the set and the threshold together
//!
//! `RotateSigners` takes both, because a threshold is a statement about a
//! set: shrinking a set below its threshold in two steps would leave a window in
//! which the feed cannot verify, and raising a threshold above a set the same
//! way would leave one in which it silently cannot either. The push path's
//! `UpdateSignerSet` takes both for the same reason.
//!
//! Nothing else about a feed rotates. The pair, the scale and the window are
//! fixed for as long as a registration lives, because open orders were priced
//! against them — an order is a claim about a price of *this* pair on *this*
//! scale, and moving either under it would change what the order means rather
//! than what it trusts.
//!
//! Retiring a feed is the one way they move, and it is why an order records them:
//! a registration can be retired and made again on other terms, so an order that
//! carried only its feed id would be settled under whatever the current
//! registration says. A settlement refuses that.

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use pull_lib::{AssetPair, ConfigError, FeedConfig, PullConfig, SignerAddress};
use serde::{Deserialize, Serialize};

/// The longest data service label a registration will store.
///
/// The one field of the configuration `FeedConfig::try_new` does not check, since
/// verification never reads it, so the bound is this program's to set. Without one
/// the only limit is the account's own, and a label travels in every settlement
/// for that feed. Sixty-four is roomy against RedStone's own
/// `redstone-primary-prod`.
pub const MAX_DATA_SERVICE_ID_LEN: usize = 64;

/// What a retired feed's trust account holds.
///
/// A state cannot be handed back, so a retirement writes this, and it is what
/// tells a retired feed from one never registered. Shorter than any encoded
/// [`FeedTrust`], so neither can be read as the other.
pub const RETIRED: &[u8] = b"KANON_PULL_TRUST_RETIRED";

/// What this consumer trusts for one feed.
///
/// Signer addresses are raw bytes rather than [`SignerAddress`], because that
/// type belongs to a `no_std` crate that carries no serialisation.
/// [`Self::config`] converts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
pub struct FeedTrust {
    /// The RedStone data service the roster below belongs to.
    ///
    /// Carried because RFP-020 names it in the configuration a pull consumer
    /// holds, and read by nothing in verification: no payload carries a data
    /// service, and the one envelope slot that could sits outside every
    /// signature. The signers *are* the binding; this is the consumer's own
    /// record of where they came from.
    pub data_service_id: String,
    /// The RedStone feed id, right-padded to the wire width.
    pub feed_id: [u8; 32],
    /// The base asset of the pair this feed prices.
    pub base_asset: [u8; 32],
    /// The quote asset of the pair this feed prices.
    pub quote_asset: [u8; 32],
    /// The power of ten this feed's signers scale values by.
    pub decimals: u8,
    /// How old the oldest package behind a price may be.
    pub max_age_ms: u64,
    /// The authorised signers, in registration order.
    pub signers: Vec<[u8; SignerAddress::LEN]>,
    /// How many distinct authorised signers a price needs.
    pub threshold: u8,
}

impl FeedTrust {
    /// The stored signer set, in the form `verifier-core` takes.
    #[must_use]
    pub fn signer_addresses(&self) -> Vec<SignerAddress> {
        self.signers.iter().copied().map(SignerAddress).collect()
    }

    /// The pair this feed prices.
    #[must_use]
    pub fn pair(&self) -> AssetPair {
        AssetPair::new(self.base_asset, self.quote_asset)
    }

    /// The configuration `pull-lib` verifies against.
    ///
    /// Built through [`FeedConfig::try_new`], which is `verifier-core`'s own
    /// validation and the same function the push path reaches when it decodes a
    /// stored feed. A second set of rules here would be a second answer to the
    /// same question.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] when the stored parameters do not describe a usable feed.
    pub fn config<'a>(
        &'a self,
        signers: &'a [SignerAddress],
    ) -> Result<PullConfig<'a>, ConfigError> {
        Ok(PullConfig {
            data_service_id: &self.data_service_id,
            feed: FeedConfig::try_new(
                &self.feed_id,
                self.pair(),
                self.decimals,
                self.max_age_ms,
                signers,
                self.threshold,
            )?,
        })
    }
}

/// What a trust account's state holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustState {
    /// Nothing: no trust was ever registered here.
    Unregistered,
    /// [`RETIRED`]: a trust was registered and then retired.
    Retired,
    /// A registered trust.
    Registered(FeedTrust),
}

impl TrustState {
    /// Reads a trust account's state.
    ///
    /// # Errors
    ///
    /// [`TrustError::TrustUndecodable`] for bytes that are none of the three.
    pub fn read(state: &[u8]) -> Result<Self, TrustError> {
        if state.is_empty() {
            return Ok(Self::Unregistered);
        }
        if state == RETIRED {
            return Ok(Self::Retired);
        }
        FeedTrust::try_from_slice(state)
            .map(Self::Registered)
            .map_err(|_| TrustError::TrustUndecodable)
    }

    /// The registered trust, or why there is none.
    ///
    /// # Errors
    ///
    /// [`TrustError::NotRegistered`] or [`TrustError::Deregistered`].
    pub fn registered(self) -> Result<FeedTrust, TrustError> {
        match self {
            Self::Unregistered => Err(TrustError::NotRegistered),
            Self::Retired => Err(TrustError::Deregistered),
            Self::Registered(trust) => Ok(trust),
        }
    }
}

/// Why a feed's trust, or an instruction reading it, was refused.
///
/// 2002 was v0.2's refusal of a squatted address and is reserved: a program's
/// state is written only by that program since v0.3, so nobody can occupy one.
/// 2006 (a trust too large for an account, which 0.4 has no cap for) and 2009
/// (v0.3's stale claimed trust) are reserved too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustError {
    /// This feed's trust is already registered at its derived address.
    AlreadyRegistered,
    /// No trust is registered for this feed.
    NotRegistered,
    /// This feed's trust was registered and then retired.
    ///
    /// Its own cause because an operator needs "the authority retired this" and
    /// not "the bytes were unreadable", and the two go to different people.
    Deregistered,
    /// The trust account's bytes are not a trust.
    TrustUndecodable,
    /// The stored trust is not the feed the instruction named.
    FeedMismatch,
    /// The parameters do not describe a usable feed.
    ///
    /// Reported through [`ConfigError`] rather than restated, so one cause has
    /// one meaning wherever it surfaces.
    Config(ConfigError),
    /// The data service label is longer than [`MAX_DATA_SERVICE_ID_LEN`].
    DataServiceIdTooLong {
        /// What was offered.
        len: usize,
        /// The most this program will store.
        max: usize,
    },
}

impl From<ConfigError> for TrustError {
    fn from(err: ConfigError) -> Self {
        Self::Config(err)
    }
}

impl TrustError {
    /// A stable number per leaf cause: this module's own in the 2000 block, and
    /// the configuration's in its own.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::AlreadyRegistered => 2001,
            Self::NotRegistered => 2003,
            Self::TrustUndecodable => 2004,
            Self::FeedMismatch => 2005,
            Self::Deregistered => 2007,
            Self::DataServiceIdTooLong { .. } => 2008,
            Self::Config(err) => crate::config_code(*err),
        }
    }
}

impl fmt::Display for TrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRegistered => f.write_str("this feed's trust is already registered"),
            Self::NotRegistered => f.write_str("no trust is registered for this feed"),
            Self::Deregistered => f.write_str("this feed's trust was retired"),
            Self::TrustUndecodable => f.write_str("the trust account's bytes are not a trust"),
            Self::FeedMismatch => {
                f.write_str("that account is not the feed this instruction named")
            }
            Self::DataServiceIdTooLong { len, max } => write!(
                f,
                "the data service label is {len} bytes and this program stores at most {max}"
            ),
            Self::Config(err) => write!(f, "{err:?}"),
        }
    }
}

/// A live trust for `feed_id`: the management instructions' shared read.
///
/// # Errors
///
/// What [`TrustState::read`] and [`TrustState::registered`] refuse, and
/// [`TrustError::FeedMismatch`] for a trust stored under another id.
pub fn live(state: &[u8], feed_id: &[u8; 32]) -> Result<FeedTrust, TrustError> {
    let stored = TrustState::read(state)?.registered()?;
    if stored.feed_id != *feed_id {
        return Err(TrustError::FeedMismatch);
    }
    Ok(stored)
}
