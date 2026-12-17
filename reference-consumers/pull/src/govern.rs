//! The authority's rules and a trust's changes, as decisions.
//!
//! Every program that keeps a pull authority and per-feed trusts runs these
//! same rules: this consumer, and any program built on `kanon-feeds-pull`.
//! They are functions of the stored state and the caller, returning what to
//! write or what to forward, so each program wraps the answer in its own
//! messages and a fix here reaches all of them.

use crate::authority::{self, AuthorityError, ConfigAccount};
use crate::instruction::{AuthorityCall, TrustCall};
use crate::trust::{self, FeedTrust, TrustError, TrustState, MAX_DATA_SERVICE_ID_LEN};

/// What the config does with an authority call it has checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Write this config: the authority was established, nominated or
    /// accepted.
    Config(ConfigAccount),
    /// Forward this change to the feed's trust: the authority allowed it.
    Trust(TrustCall),
}

/// Why an authority call or a trust change was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GovernError {
    Authority(AuthorityError),
    Trust(TrustError),
}

impl From<AuthorityError> for GovernError {
    fn from(err: AuthorityError) -> Self {
        Self::Authority(err)
    }
}

impl From<TrustError> for GovernError {
    fn from(err: TrustError) -> Self {
        Self::Trust(err)
    }
}

/// The config's decision on `call`, made by `by`, over the config's stored
/// state `config`. `genesis` is the build's genesis authority.
///
/// # Errors
///
/// A [`GovernError`]: the authority's refusal, or a registration that is
/// unusable before it is stored.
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
        AuthorityCall::RegisterFeedTrust { trust } => {
            authority::authorise(&authority::stored(config)?, by)?;
            if trust.data_service_id.len() > MAX_DATA_SERVICE_ID_LEN {
                return Err(TrustError::DataServiceIdTooLong {
                    len: trust.data_service_id.len(),
                    max: MAX_DATA_SERVICE_ID_LEN,
                }
                .into());
            }
            // An unusable configuration stored here would answer every later
            // settlement with the same `ConfigError`, where nobody can act on it.
            trust
                .config(&trust.signer_addresses())
                .map_err(TrustError::Config)?;
            Decision::Trust(TrustCall::Register(trust))
        }
        AuthorityCall::RotateSigners {
            feed_id,
            signers,
            threshold,
        } => {
            authority::authorise(&authority::stored(config)?, by)?;
            Decision::Trust(TrustCall::Rotate {
                feed_id,
                signers,
                threshold,
            })
        }
        AuthorityCall::DeregisterFeedTrust { feed_id } => {
            authority::authorise(&authority::stored(config)?, by)?;
            Decision::Trust(TrustCall::Retire { feed_id })
        }
    })
}

/// What a trust writes for a change the config forwarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustWrite {
    /// Store this trust.
    Store(FeedTrust),
    /// Store the retired marker, [`crate::RETIRED`].
    Retire,
}

/// The trust's answer to `call`, over its stored state `stored`.
///
/// # Errors
///
/// A [`TrustError`]: a registration over a live one, a change to a feed that
/// is not live here, or a rotation that would leave it unverifiable.
pub fn change(stored: &[u8], call: TrustCall) -> Result<TrustWrite, TrustError> {
    match call {
        TrustCall::Register(new) => match TrustState::read(stored)? {
            TrustState::Unregistered | TrustState::Retired => Ok(TrustWrite::Store(new)),
            TrustState::Registered(_) => Err(TrustError::AlreadyRegistered),
        },
        TrustCall::Rotate {
            feed_id,
            signers,
            threshold,
        } => {
            let mut live = trust::live(stored, &feed_id)?;
            live.signers = signers;
            live.threshold = threshold;
            // Before the write, so a rotation that would leave the feed
            // unverifiable is refused while the old set is still in place.
            live.config(&live.signer_addresses())
                .map_err(TrustError::Config)?;
            Ok(TrustWrite::Store(live))
        }
        TrustCall::Retire { feed_id } => {
            trust::live(stored, &feed_id)?;
            Ok(TrustWrite::Retire)
        }
    }
}
