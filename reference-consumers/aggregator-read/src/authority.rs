//! Who may change which price account this consumer believes.
//!
//! This consumer reads a price somebody else verified, so what it has to get
//! right is *whose* price. That decision lives in a [`crate::source::PriceSource`]
//! account per feed, and this module holds the one account that says who may
//! write those: an authority, at an address derived from nothing but the program
//! id.
//!
//! # Why an authority at all, when the aggregator's id could be a constant
//!
//! Because the price account's address hashes the aggregator's program account,
//! and which account that is can change: a new aggregator deployment is a new
//! program account, and so a new set of price accounts. A consumer holding that
//! id as a compiled constant would meet each one with a redeployment of its
//! own, taking the config account, the source accounts and every open order
//! with it.
//!
//! So the trigger differs from reference consumer B's and the mechanism is the
//! same one. B follows RedStone's signer rotations; this consumer follows the
//! aggregator's builds. Both are certain to happen and neither is this program's
//! to schedule, which is what makes them configuration rather than constants.
//! `[M3-05:01]` records the decision.
//!
//! What stays compiled is the genesis key below, because there is no earlier
//! state to read it from.
//!
//! # The genesis authority, and the race it closes
//!
//! The first write to the config account decides who governs the program, so an
//! unguarded `establish` is a race that whoever watches for the deployment wins.
//! The authority is therefore a build input: [`establish`] refuses any signer but
//! the compiled key, and refuses a build that configured none. The guest binary
//! carries it, because that is where the build happens.
//!
//! On LEZ v0.3 every address derives from the program's *account*, not its
//! image, so the race recurs per deployment: a new program account presents a
//! fresh config account, and whether an upgrade of the same deployment keeps
//! this one depends on whether its program header is mutable.
//!
//! # Handover is two steps
//!
//! [`nominate`] records a key and [`accept`] requires that key to sign, so a
//! mistyped nomination costs a second nomination rather than the whole
//! administrative surface.
//!
//! # How the checks split on LEZ v0.3
//!
//! `plan` sees who signed and nothing stored, so it checks the signature, the
//! genesis key and the zero key. The config account's `apply` sees the stored
//! authority and nothing else, so it checks the signer against it and writes
//! the next state. The functions here are that second half.
//!
//! v0.2's refusals of a pristine or unowned key (1207, 1212) are gone with the
//! ownership model that made them necessary, and their numbers are reserved.

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use serde::{Deserialize, Serialize};

/// The authority, as the config account stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
pub struct ConfigAccount {
    /// The key that may register a feed's trust and rotate its signers.
    pub authority: [u8; 32],
    /// A key nominated to take over, which is not the authority until it accepts.
    pub pending: Option<[u8; 32]>,
}

/// Why an instruction that reads or changes the authority was refused.
///
/// 1207 and 1212 were v0.2's ownership refusals and are reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityError {
    /// No authority has been established: the config account is empty.
    NotEstablished,
    /// The config account's bytes are not a config.
    ConfigUndecodable,
    /// The account claiming to be the authority did not sign.
    NotSigned,
    /// The signer is not this program's authority.
    Unauthorised,
    /// This build configured no genesis authority, so nothing can establish it.
    ///
    /// Its own cause rather than folded into [`Self::NotGenesisKey`]: a build
    /// nobody configured has no caller who could pass that check, and an
    /// operator needs to be told to set the key rather than to find the right
    /// one.
    NoGenesisAuthority,
    /// The config account already holds an authority.
    AlreadyEstablished,
    /// The signer is not the genesis key this build was configured with.
    NotGenesisKey,
    /// A nomination named the zero key, which nothing can sign for.
    NomineeIsZero,
    /// Nobody has been nominated.
    NoNomination,
    /// The signer is not the nominee.
    NotTheNominee,
}

impl AuthorityError {
    /// A stable number per cause, in this program's 1200 block.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::NotEstablished => 1201,
            Self::ConfigUndecodable => 1202,
            Self::NotSigned => 1203,
            Self::Unauthorised => 1204,
            Self::NoGenesisAuthority => 1205,
            Self::AlreadyEstablished => 1206,
            Self::NotGenesisKey => 1208,
            Self::NomineeIsZero => 1209,
            Self::NoNomination => 1210,
            Self::NotTheNominee => 1211,
        }
    }
}

impl fmt::Display for AuthorityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotEstablished => "this program's authority has not been established",
            Self::ConfigUndecodable => "the config account's bytes are not a config",
            Self::NotSigned => "the authority did not sign",
            Self::Unauthorised => "the signer is not this program's authority",
            Self::NoGenesisAuthority => "this build configured no genesis authority",
            Self::AlreadyEstablished => "this program's authority is already established",
            Self::NotGenesisKey => "the signer is not this build's genesis authority",
            Self::NomineeIsZero => "the zero key cannot be nominated",
            Self::NoNomination => "nobody has been nominated",
            Self::NotTheNominee => "the signer is not the nominee",
        })
    }
}

/// Reads the config account's shard.
///
/// # Errors
///
/// [`AuthorityError::NotEstablished`] for an empty shard,
/// [`AuthorityError::ConfigUndecodable`] for bytes that are not a config.
pub fn stored(shard: &[u8]) -> Result<ConfigAccount, AuthorityError> {
    if shard.is_empty() {
        return Err(AuthorityError::NotEstablished);
    }
    ConfigAccount::try_from_slice(shard).map_err(|_| AuthorityError::ConfigUndecodable)
}

/// That `signer` is the stored authority: the gate every mutating instruction
/// puts on the config account.
///
/// # Errors
///
/// [`AuthorityError::Unauthorised`] for any other key.
pub fn authorise(stored: &ConfigAccount, signer: &[u8; 32]) -> Result<(), AuthorityError> {
    if stored.authority == *signer {
        Ok(())
    } else {
        Err(AuthorityError::Unauthorised)
    }
}

/// The first authority, from an empty shard. `plan` has already checked the
/// signer is this build's genesis key.
///
/// # Errors
///
/// [`AuthorityError::AlreadyEstablished`] if the shard holds anything.
pub fn establish(shard: &[u8], genesis: &[u8; 32]) -> Result<ConfigAccount, AuthorityError> {
    if !shard.is_empty() {
        return Err(AuthorityError::AlreadyEstablished);
    }
    Ok(ConfigAccount {
        authority: *genesis,
        pending: None,
    })
}

/// `signer`, as the authority, nominates `nominee`.
///
/// # Errors
///
/// What [`authorise`] refuses.
pub fn nominate(
    stored: &ConfigAccount,
    signer: &[u8; 32],
    nominee: [u8; 32],
) -> Result<ConfigAccount, AuthorityError> {
    authorise(stored, signer)?;
    Ok(ConfigAccount {
        authority: stored.authority,
        pending: Some(nominee),
    })
}

/// `signer`, as the nominee, takes the authority over.
///
/// # Errors
///
/// [`AuthorityError::NoNomination`], or [`AuthorityError::NotTheNominee`].
pub fn accept(stored: &ConfigAccount, signer: &[u8; 32]) -> Result<ConfigAccount, AuthorityError> {
    match stored.pending {
        None => Err(AuthorityError::NoNomination),
        Some(key) if key == *signer => Ok(ConfigAccount {
            authority: key,
            pending: None,
        }),
        Some(_) => Err(AuthorityError::NotTheNominee),
    }
}
