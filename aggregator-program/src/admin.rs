//! The admin authority: who may register, rotate, retire and pause feeds.
//!
//! One key holds it, recorded in the admin config account. It is established
//! once, by the genesis key compiled into the build, and moves by nomination
//! and acceptance so a typo cannot hand it to nobody.
//!
//! On LEZ v0.3 the checks split by what each phase can see. `plan` checks the
//! signer signed and, for initialisation, is the genesis key. The admin config
//! account's `apply` checks the stored authority, and writes the new state.
//! The transitions here are the second half, as functions of the stored state
//! and the signer's id.

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use serde::{Deserialize, Serialize};

/// The admin configuration: the authority, and a key nominated to take it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
pub struct AdminAccount {
    /// The key that may exercise the authority. `None` once revoked.
    pub admin: Option<[u8; 32]>,
    /// A key nominated to take it, until it accepts.
    pub pending: Option<[u8; 32]>,
}

/// Why an admin instruction, or an instruction the admin gates, was refused.
///
/// The numbers are v0.2's. 801 (a config account another program owns) and
/// 812 (an authority key no program owns, which v0.2 would strand) cannot
/// happen on v0.3 and stay reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminError {
    /// The admin config account's shard is not an authority.
    ConfigUndecodable,
    /// The claimed admin did not sign.
    NotSigned,
    /// The signer is not the authority.
    Unauthorised,
    /// The authority was revoked, or never established.
    NoAuthority,
    /// Initialisation by a key other than this build's genesis key.
    NotGenesisAdmin,
    /// The authority is already established.
    AlreadyInitialised,
    /// Nominating the zero key.
    AuthorityIsZero,
    /// This build carries no genesis key.
    NoGenesisAuthority,
    /// Accepting with no nomination outstanding.
    NoNomination,
    /// Accepting by a key other than the nominee.
    NotTheNominee,
}

impl AdminError {
    /// The code, in the 800 block.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::ConfigUndecodable => 802,
            Self::NotSigned => 803,
            Self::Unauthorised => 804,
            Self::NoAuthority => 805,
            Self::NotGenesisAdmin => 806,
            Self::AlreadyInitialised => 807,
            Self::AuthorityIsZero => 808,
            Self::NoNomination => 809,
            Self::NotTheNominee => 810,
            Self::NoGenesisAuthority => 811,
        }
    }
}

impl fmt::Display for AdminError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConfigUndecodable => {
                f.write_str("the admin config account's data is not an authority")
            }
            Self::NotSigned => f.write_str("the claimed admin did not sign this transaction"),
            Self::Unauthorised => f.write_str("the signer is not this program's admin authority"),
            Self::NoAuthority => f.write_str("the stored authority is one no signer can exercise"),
            Self::NotGenesisAdmin => {
                f.write_str("the signer is not this build's genesis authority")
            }
            Self::AlreadyInitialised => f.write_str("the admin authority is already established"),
            Self::AuthorityIsZero => {
                f.write_str("the zero key is not an authority any signer could exercise")
            }
            Self::NoNomination => f.write_str("no key has been nominated to take the authority"),
            Self::NotTheNominee => f.write_str("the signer is not the nominated key"),
            Self::NoGenesisAuthority => {
                f.write_str("this build carries no genesis authority, so none can be established")
            }
        }
    }
}

/// Reads the admin config account's shard.
///
/// # Errors
///
/// [`AdminError::NoAuthority`] for an empty shard, since nothing was ever
/// established; [`AdminError::ConfigUndecodable`] for data that is not one.
pub fn stored(shard: &[u8]) -> Result<AdminAccount, AdminError> {
    if shard.is_empty() {
        return Err(AdminError::NoAuthority);
    }
    AdminAccount::try_from_slice(shard).map_err(|_| AdminError::ConfigUndecodable)
}

/// That `signer` is the stored authority.
///
/// # Errors
///
/// [`AdminError::NoAuthority`] when none is held, [`AdminError::Unauthorised`]
/// when it is another key's.
pub fn authorise(stored: &AdminAccount, signer: &[u8; 32]) -> Result<(), AdminError> {
    match stored.admin {
        None => Err(AdminError::NoAuthority),
        Some(key) if key == *signer => Ok(()),
        Some(_) => Err(AdminError::Unauthorised),
    }
}

/// The first authority, from an empty shard.
///
/// # Errors
///
/// [`AdminError::AlreadyInitialised`] if the shard is not empty.
pub fn initialise(shard: &[u8], genesis: &[u8; 32]) -> Result<AdminAccount, AdminError> {
    if !shard.is_empty() {
        return Err(AdminError::AlreadyInitialised);
    }
    Ok(AdminAccount {
        admin: Some(*genesis),
        pending: None,
    })
}

/// `signer`, as the authority, nominates `new_admin`.
///
/// # Errors
///
/// What [`authorise`] refuses.
pub fn nominate(
    stored: &AdminAccount,
    signer: &[u8; 32],
    new_admin: [u8; 32],
) -> Result<AdminAccount, AdminError> {
    authorise(stored, signer)?;
    Ok(AdminAccount {
        admin: stored.admin,
        pending: Some(new_admin),
    })
}

/// `signer`, as the nominee, takes the authority.
///
/// # Errors
///
/// [`AdminError::NoNomination`], or [`AdminError::NotTheNominee`].
pub fn accept(stored: &AdminAccount, signer: &[u8; 32]) -> Result<AdminAccount, AdminError> {
    match stored.pending {
        None => Err(AdminError::NoNomination),
        Some(key) if key == *signer => Ok(AdminAccount {
            admin: Some(key),
            pending: None,
        }),
        Some(_) => Err(AdminError::NotTheNominee),
    }
}

/// `signer`, as the authority, gives it up. Nothing can then establish one: the
/// program is frozen as it stands.
///
/// # Errors
///
/// What [`authorise`] refuses.
pub fn revoke(stored: &AdminAccount, signer: &[u8; 32]) -> Result<AdminAccount, AdminError> {
    authorise(stored, signer)?;
    Ok(AdminAccount {
        admin: None,
        pending: None,
    })
}
