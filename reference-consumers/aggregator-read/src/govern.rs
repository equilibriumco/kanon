//! The authority's rules and a source's changes, as decisions.
//!
//! Every program that keeps a push authority and per-feed price sources runs
//! these same rules: this consumer, and any program built on
//! `kanon-feeds-push`. They are functions of the stored state and the caller,
//! returning what to write or what to forward, so each program wraps the
//! answer in its own messages and a fix here reaches all of them.

use crate::authority::{self, AuthorityError, ConfigAccount};
use crate::instruction::{AuthorityCall, SourceCall};
use crate::source::{self, PriceSource, SourceError, SourceState};

/// What the config does with an authority call it has checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Write this config: the authority was established, nominated or
    /// accepted.
    Config(ConfigAccount),
    /// Forward this change to the feed's source: the authority allowed it.
    Source(SourceCall),
}

/// Why an authority call or a source change was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GovernError {
    Authority(AuthorityError),
    Source(SourceError),
}

impl From<AuthorityError> for GovernError {
    fn from(err: AuthorityError) -> Self {
        Self::Authority(err)
    }
}

impl From<SourceError> for GovernError {
    fn from(err: SourceError) -> Self {
        Self::Source(err)
    }
}

/// The config's decision on `call`, made by `by`, over the config's stored
/// state `config`. `genesis` is the build's genesis authority.
///
/// # Errors
///
/// A [`GovernError`]: the authority's refusal, or a source that is unusable
/// before it is stored.
pub fn decide(
    config: &[u8],
    by: &[u8; 32],
    call: AuthorityCall,
    genesis: &[u8; 32],
) -> Result<Decision, GovernError> {
    Ok(match call {
        AuthorityCall::EstablishAuthority => {
            // First, because a build with no genesis key has no caller who
            // could pass anything below, and that is a different fault from
            // getting the key wrong.
            if *genesis == [0u8; 32] {
                return Err(AuthorityError::NoGenesisAuthority.into());
            }
            if by != genesis {
                return Err(AuthorityError::NotGenesisKey.into());
            }
            Decision::Config(authority::establish(config, genesis)?)
        }
        AuthorityCall::NominateAuthority { nominee } => {
            if nominee == [0u8; 32] {
                return Err(AuthorityError::NomineeIsZero.into());
            }
            let stored = authority::stored(config)?;
            Decision::Config(authority::nominate(&stored, by, nominee)?)
        }
        AuthorityCall::AcceptAuthority => {
            let stored = authority::stored(config)?;
            Decision::Config(authority::accept(&stored, by)?)
        }
        AuthorityCall::RegisterPriceSource { source } => {
            authority::authorise(&authority::stored(config)?, by)?;
            // Checked before it is stored, so a source no read could ever
            // satisfy is refused while the authority is still at hand to fix it.
            source::check(&source)?;
            Decision::Source(SourceCall::Register(source))
        }
        AuthorityCall::UpdateAggregator {
            feed_id,
            aggregator,
        } => {
            authority::authorise(&authority::stored(config)?, by)?;
            if *aggregator.value() == [0u8; 32] {
                return Err(SourceError::AggregatorIsZero.into());
            }
            Decision::Source(SourceCall::Follow {
                feed_id,
                aggregator,
            })
        }
        AuthorityCall::DeregisterPriceSource { feed_id } => {
            authority::authorise(&authority::stored(config)?, by)?;
            Decision::Source(SourceCall::Retire { feed_id })
        }
    })
}

/// What a source writes for a change the config forwarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceWrite {
    /// Store this source.
    Store(PriceSource),
    /// Store the retired marker, [`crate::RETIRED`].
    Retire,
}

/// The source's answer to `call`, over its stored state `stored`.
///
/// # Errors
///
/// A [`SourceError`]: a registration over a live one, or a change to a feed
/// that is not live here.
pub fn change(stored: &[u8], call: SourceCall) -> Result<SourceWrite, SourceError> {
    match call {
        SourceCall::Register(new) => match SourceState::read(stored)? {
            SourceState::Unregistered | SourceState::Retired => Ok(SourceWrite::Store(new)),
            SourceState::Registered(_) => Err(SourceError::AlreadyRegistered),
        },
        SourceCall::Follow {
            feed_id,
            aggregator,
        } => {
            let live = source::live(stored, &feed_id)?;
            Ok(SourceWrite::Store(PriceSource { aggregator, ..live }))
        }
        SourceCall::Retire { feed_id } => {
            source::live(stored, &feed_id)?;
            Ok(SourceWrite::Retire)
        }
    }
}
