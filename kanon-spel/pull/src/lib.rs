//! Kanon's pull mode as a SPEL extension (M4-17, U5).
//!
//! A program that wants to verify RedStone prices inline takes two steps, both in
//! files it writes itself:
//!
//! ```toml
//! # Cargo.toml
//! kanon-spel-pull = { git = "https://github.com/equilibriumco/logos-kanon-dev", rev = "…" }
//! ```
//!
//! ```rust,ignore
//! #[lez_program]
//! #[kanon_pull]
//! mod my_program {
//!     #[instruction]
//!     pub fn act_on_price(
//!         ctx: ProgramContext,
//!         #[account(pda = [arg("feed_id"), r#const("KANON_PULL_TRUST")])] trust: AccountWithMetadata,
//!         clock: AccountWithMetadata,
//!         feed_id: [u8; 32],
//!         payload: Vec<u8>,
//!     ) -> SpelResult {
//!         let verified = kanon_spel_pull::verify(&trust, &clock, feed_id, &pair, &payload, ctx.self_program_id)?;
//!         // … the program's own logic, on `verified.price`
//!     }
//! }
//! ```
//!
//! The marker is written bare, `#[kanon_pull]`, below `#[lez_program]`, and is
//! not imported: SPEL matches it by name and `#[lez_program]` removes it. A path
//! such as `#[kanon_spel_pull::kanon_pull]` is not matched, and the program then
//! builds without the extension's instructions, silently.
//!
//! # What the program gets
//!
//! Six instructions, merged into its dispatcher and its IDL:
//!
//! | instruction | what it does |
//! | --- | --- |
//! | `kanon_pull_establish_authority` | the build's genesis key becomes the program's authority, once |
//! | `kanon_pull_nominate_authority` | the authority names its successor |
//! | `kanon_pull_accept_authority` | the successor takes over |
//! | `kanon_pull_register_feed` | the authority records what the program trusts for one feed |
//! | `kanon_pull_rotate_signers` | the authority replaces one feed's signer set and threshold |
//! | `kanon_pull_deregister_feed` | the authority retires one feed |
//!
//! and [`verify`], which the program calls inside its own instruction.
//!
//! # The genesis key
//!
//! Read when the consuming program is built, from
//! `KANON_SPEL_PULL_GENESIS_AUTHORITY` (64 hex characters): this crate compiles as
//! part of the program's guest, so the key is a build input of that program, the
//! mechanism the aggregator's `[M2-06:01]` uses. Unset, it is all zeros, which
//! `kanon_pull_establish_authority` refuses, so a forgotten key is a program no
//! one can configure rather than one whoever moves first can.
//!
//! # Where the logic is
//!
//! Every instruction is a thin wrapper over reference consumer B's library,
//! `reference-consumer-pull`, which holds the authority and trust-account logic
//! and its tests. The accounts are that library's: the config at
//! `KANON_PULL_CONFIG`, each feed's trust at `feed_id || KANON_PULL_TRUST`, both
//! under the consuming program's own id. The error codes are its too, so a client
//! that reads reference consumer B's errors reads these.
//!
//! No aggregator crate is reachable from here, which is what F9 requires of a
//! pull-only program and what `pull has no aggregator dependency` checks.

use reference_consumer_pull::pull_lib::{verify_price, InProgramBackend};
use reference_consumer_pull::{trust, TrustError};
use spel_framework::prelude::{AccountWithMetadata, ProgramId};

pub use spel_framework::instruction;

/// What [`verify`] takes and returns, re-exported so a program needs no direct
/// dependency on `pull-lib`.
pub use reference_consumer_pull::pull_lib::{AssetPair, VerifiedFeed, VerifyError};
/// What a registration stores.
pub use reference_consumer_pull::FeedTrust;
/// The seed the authority's account derives from, under the program's own id.
pub use reference_consumer_pull::CONFIG_ACCOUNT_SEED;
/// The seed each feed's trust account derives from, after the feed id.
pub use reference_consumer_pull::TRUST_ACCOUNT_SEED;

/// This build's genesis authority. See the crate header.
const GENESIS_AUTHORITY: [u8; 32] = match option_env!("KANON_SPEL_PULL_GENESIS_AUTHORITY") {
    Some(hex) => genesis_from_hex(hex),
    None => [0u8; 32],
};

/// Decodes the genesis key at compile time, so a malformed one fails the build.
const fn genesis_from_hex(hex: &str) -> [u8; 32] {
    let bytes = hex.as_bytes();
    assert!(
        bytes.len() == 64,
        "KANON_SPEL_PULL_GENESIS_AUTHORITY must be 64 hex characters"
    );
    let mut key = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        key[i] = (nibble(bytes[i * 2]) << 4) | nibble(bytes[i * 2 + 1]);
        i += 1;
    }
    key
}

const fn nibble(character: u8) -> u8 {
    match character {
        b'0'..=b'9' => character - b'0',
        b'a'..=b'f' => character - b'a' + 10,
        b'A'..=b'F' => character - b'A' + 10,
        _ => panic!("KANON_SPEL_PULL_GENESIS_AUTHORITY is not hexadecimal"),
    }
}

/// Why [`verify`] refused a payload.
///
/// Its codes are reference consumer B's, so one number means one cause across
/// every program that verifies through this extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullError {
    /// The trust account is not this program's, is retired, does not decode, or
    /// is registered for another feed.
    Trust(TrustError),
    /// The payload did not verify against what the authority registered.
    Verify(VerifyError),
}

impl PullError {
    /// The stable number for this cause.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Trust(err) => err.code(),
            Self::Verify(err) => reference_consumer_pull::verify_code(*err),
        }
    }
}

impl core::fmt::Display for PullError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Trust(err) => write!(f, "{err}"),
            // `VerifyError` has no `Display`; reference consumer B renders it
            // the same way.
            Self::Verify(err) => write!(f, "{err:?}"),
        }
    }
}

impl From<PullError> for spel_framework::error::SpelError {
    fn from(err: PullError) -> Self {
        Self::custom(err.code(), err.to_string())
    }
}

/// Verifies `payload` for `feed_id` against what this program's authority
/// registered, and returns the price.
///
/// `trust` is the feed's trust account, declared by the calling instruction at
/// `pda = [arg("feed_id"), r#const("KANON_PULL_TRUST")]`, so the program's IDL
/// publishes where it lives. `clock` is the account LEZ supplied for the clock;
/// `pull-lib` refuses any account but the pinned one, so a caller cannot choose
/// its own time. `expected` is the pair the calling program means to price,
/// held against the registration's rather than read from it, so a feed
/// re-registered under another pair is refused rather than trusted.
///
/// # Errors
///
/// [`PullError`], one leaf cause per refusal.
pub fn verify(
    trust: &AccountWithMetadata,
    clock: &AccountWithMetadata,
    feed_id: [u8; 32],
    expected: &AssetPair,
    payload: &[u8],
    self_program_id: ProgramId,
) -> Result<VerifiedFeed, PullError> {
    let registered = trust::read(trust, self_program_id).map_err(PullError::Trust)?;
    if registered.feed_id != feed_id {
        return Err(PullError::Trust(TrustError::FeedMismatch));
    }
    let signers = registered.signer_addresses();
    let config = registered
        .config(&signers)
        .map_err(|err| PullError::Trust(TrustError::Config(err)))?;
    verify_price(
        payload,
        &config,
        expected,
        clock.account_id.value(),
        clock.account.data.as_ref(),
        &InProgramBackend::new(),
    )
    .map_err(PullError::Verify)
}

/// Establishes this program's authority from the key it was built with.
///
/// Expected accounts: `config`, the authority's account; `authority`, the
/// signer claiming to be this build's genesis key.
///
/// # Errors
///
/// The refusal reference consumer B's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_pull_establish_authority(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [r#const("KANON_PULL_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_pull::authority::establish(
        config,
        authority,
        &GENESIS_AUTHORITY,
        ctx.self_program_id,
    )?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}

/// Records a key that may take the authority over once it accepts.
///
/// Expected accounts: `config`; `authority`, the current authority, signing.
///
/// # Errors
///
/// The refusal reference consumer B's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_pull_nominate_authority(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [r#const("KANON_PULL_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
    nominee: [u8; 32],
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_pull::authority::nominate(
        config,
        authority,
        nominee,
        ctx.self_program_id,
    )?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}

/// Takes the authority over, as the nominee.
///
/// Expected accounts: `config`; `nominee`, the nominated key, signing.
///
/// # Errors
///
/// The refusal reference consumer B's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_pull_accept_authority(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [r#const("KANON_PULL_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] nominee: ::spel_framework::prelude::AccountWithMetadata,
) -> ::spel_framework::prelude::SpelResult {
    let post_states =
        reference_consumer_pull::authority::accept(config, nominee, ctx.self_program_id)?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}

/// Registers what this program trusts for one feed.
///
/// Expected accounts: `trust`, the feed's trust account; `authority`, signing;
/// `config`, holding the authority it is checked against.
///
/// # Errors
///
/// The refusal reference consumer B's library gives, as a `SpelError`
/// carrying its code.
#[allow(
    clippy::too_many_arguments,
    reason = "a registration is the feed's whole configuration, and naming each field is what makes it checkable from the IDL"
)]
#[instruction]
pub fn kanon_pull_register_feed(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [arg("feed_id"), r#const("KANON_PULL_TRUST")])]
    trust: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
    #[account(pda = [r#const("KANON_PULL_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    data_service_id: String,
    feed_id: [u8; 32],
    base_asset: [u8; 32],
    quote_asset: [u8; 32],
    decimals: u8,
    max_age_ms: u64,
    signers: Vec<[u8; 20]>,
    threshold: u8,
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_pull::trust::register(
        trust,
        authority,
        config,
        data_service_id,
        feed_id,
        base_asset,
        quote_asset,
        decimals,
        max_age_ms,
        signers,
        threshold,
        ctx.self_program_id,
    )?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}

/// Replaces one feed's signer set and threshold, together.
///
/// Expected accounts: `trust`; `authority`, signing; `config`.
///
/// # Errors
///
/// The refusal reference consumer B's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_pull_rotate_signers(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [arg("feed_id"), r#const("KANON_PULL_TRUST")])]
    trust: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
    #[account(pda = [r#const("KANON_PULL_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    feed_id: [u8; 32],
    signers: Vec<[u8; 20]>,
    threshold: u8,
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_pull::trust::rotate_signers(
        trust,
        authority,
        config,
        feed_id,
        signers,
        threshold,
        ctx.self_program_id,
    )?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}

/// Retires what this program trusts for one feed.
///
/// Expected accounts: `trust`; `authority`, signing; `config`.
///
/// # Errors
///
/// The refusal reference consumer B's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_pull_deregister_feed(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [arg("feed_id"), r#const("KANON_PULL_TRUST")])]
    trust: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
    #[account(pda = [r#const("KANON_PULL_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    feed_id: [u8; 32],
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_pull::trust::deregister(
        trust,
        authority,
        config,
        feed_id,
        ctx.self_program_id,
    )?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}
