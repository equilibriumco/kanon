//! Kanon's push mode as a SPEL extension (M4-17, U5).
//!
//! A program that wants to read the price Kanon's aggregator published takes two
//! steps, both in files it writes itself:
//!
//! ```toml
//! # Cargo.toml
//! kanon-spel-push = { git = "https://github.com/equilibriumco/logos-kanon-dev", rev = "…" }
//! ```
//!
//! ```rust,ignore
//! #[lez_program]
//! #[kanon_push]
//! mod my_program {
//!     #[instruction]
//!     pub fn act_on_price(
//!         ctx: ProgramContext,
//!         #[account(pda = [arg("feed_id"), r#const("KANON_READ_SOURCE")])] source: AccountWithMetadata,
//!         price: AccountWithMetadata,
//!         clock: AccountWithMetadata,
//!         feed_id: [u8; 32],
//!     ) -> SpelResult {
//!         let published = kanon_spel_push::read(&source, &price, &clock, feed_id, &base, &quote, ctx.self_program_id)?;
//!         // … the program's own logic, on `published.price_q64`
//!     }
//! }
//! ```
//!
//! The marker is written bare, `#[kanon_push]`, below `#[lez_program]`, and is
//! not imported: SPEL matches it by name and `#[lez_program]` removes it. A path
//! such as `#[kanon_spel_push::kanon_push]` is not matched, and the program then
//! builds without the extension's instructions, silently.
//!
//! # What the program gets
//!
//! Six instructions, merged into its dispatcher and its IDL:
//!
//! | instruction | what it does |
//! | --- | --- |
//! | `kanon_push_establish_authority` | the build's genesis key becomes the program's authority, once |
//! | `kanon_push_nominate_authority` | the authority names its successor |
//! | `kanon_push_accept_authority` | the successor takes over |
//! | `kanon_push_register_source` | the authority records which aggregator feed to read, the pair and the maximum age |
//! | `kanon_push_update_aggregator` | the authority points one feed at another aggregator build |
//! | `kanon_push_deregister_source` | the authority retires one feed |
//!
//! and [`read`], which the program calls inside its own instruction.
//!
//! # The genesis key
//!
//! Read when the consuming program is built, from
//! `KANON_SPEL_PUSH_GENESIS_AUTHORITY` (64 hex characters), for the reason
//! `kanon-spel-pull` gives. Unset, it is all zeros, which
//! `kanon_push_establish_authority` refuses.
//!
//! # Where the logic is
//!
//! Every instruction is a thin wrapper over reference consumer A's library,
//! `reference-consumer-aggregator-read`, which holds the authority, the source
//! registration and the price read, and their tests. The accounts are that
//! library's: the config at `KANON_READ_CONFIG`, each feed's source at
//! `feed_id || KANON_READ_SOURCE`, under the consuming program's own id. The error
//! codes are its too.
//!
//! The aggregator's price account is the one account a program cannot declare
//! with a constraint: it is a PDA of the aggregator's program rather than of the
//! caller's, and SPEL's `pda` derives under the caller's own id only. So [`read`]
//! checks its address against the registered aggregator instead, first.

use reference_consumer_aggregator_read::kanon_clock::LezClock;
use reference_consumer_aggregator_read::read::{read_price, ReadError};
use reference_consumer_aggregator_read::source::{self, SourceError};
use spel_framework::prelude::{AccountWithMetadata, ProgramId};

pub use spel_framework::instruction;

/// The seed the authority's account derives from, under the program's own id.
pub use reference_consumer_aggregator_read::authority::CONFIG_ACCOUNT_SEED;
/// What a published price reads as.
pub use reference_consumer_aggregator_read::read::Price;
/// What a registration stores.
pub use reference_consumer_aggregator_read::source::PriceSource;
/// The seed each feed's source account derives from, after the feed id.
pub use reference_consumer_aggregator_read::source::SOURCE_ACCOUNT_SEED;

/// This build's genesis authority. See the crate header.
const GENESIS_AUTHORITY: [u8; 32] = match option_env!("KANON_SPEL_PUSH_GENESIS_AUTHORITY") {
    Some(hex) => genesis_from_hex(hex),
    None => [0u8; 32],
};

/// Decodes the genesis key at compile time, so a malformed one fails the build.
const fn genesis_from_hex(hex: &str) -> [u8; 32] {
    let bytes = hex.as_bytes();
    assert!(
        bytes.len() == 64,
        "KANON_SPEL_PUSH_GENESIS_AUTHORITY must be 64 hex characters"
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
        _ => panic!("KANON_SPEL_PUSH_GENESIS_AUTHORITY is not hexadecimal"),
    }
}

/// Why [`read`] refused.
///
/// Its codes are reference consumer A's, so one number means one cause across
/// every program that reads through this extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushError {
    /// The source account is not this program's, is retired, does not decode, or
    /// is registered for another feed.
    Source(SourceError),
    /// The price account, or the clock, did not yield a usable price.
    Read(ReadError),
    /// The registration prices a different pair from the one the calling program
    /// expects. Reference consumer A's code for the same cause.
    PairMismatch,
}

impl PushError {
    /// The stable number for this cause.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Source(err) => err.code(),
            Self::Read(err) => err.code(),
            Self::PairMismatch => 1304,
        }
    }
}

impl core::fmt::Display for PushError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Source(err) => write!(f, "{err}"),
            Self::Read(err) => write!(f, "{err}"),
            Self::PairMismatch => f.write_str(
                "the feed is registered for a different pair from the one this program expects",
            ),
        }
    }
}

impl From<PushError> for spel_framework::error::SpelError {
    fn from(err: PushError) -> Self {
        Self::custom(err.code(), err.to_string())
    }
}

/// Reads the price the aggregator published for `feed_id`, from the source this
/// program's authority registered.
///
/// `source` is the feed's source account, declared by the calling instruction at
/// `pda = [arg("feed_id"), r#const("KANON_READ_SOURCE")]`. `price` is the
/// aggregator's price account, checked against the address the registered
/// aggregator derives for the feed, first. `clock` is the account LEZ supplied for
/// the clock, refused unless it is the pinned one. `base` and `quote` are the pair
/// the calling program means to price, held against the registration rather than
/// read from it, so a feed re-registered under another pair is refused rather
/// than trusted.
///
/// # Errors
///
/// [`PushError`], one leaf cause per refusal.
pub fn read(
    source: &AccountWithMetadata,
    price: &AccountWithMetadata,
    clock: &AccountWithMetadata,
    feed_id: [u8; 32],
    base: &[u8; 32],
    quote: &[u8; 32],
    self_program_id: ProgramId,
) -> Result<Price, PushError> {
    let registered = source::read(source, self_program_id).map_err(PushError::Source)?;
    if registered.feed_id != feed_id {
        return Err(PushError::Source(SourceError::FeedMismatch));
    }
    if registered.base_asset != *base || registered.quote_asset != *quote {
        return Err(PushError::PairMismatch);
    }
    let now = LezClock::from_account(clock.account_id.value(), clock.account.data.as_ref())
        .map_err(|err| PushError::Read(ReadError::Clock(err)))?;
    read_price(&registered, price, &now).map_err(PushError::Read)
}

/// Establishes this program's authority from the key it was built with.
///
/// Expected accounts: `config`, the authority's account; `authority`, the
/// signer claiming to be this build's genesis key.
///
/// # Errors
///
/// The refusal reference consumer A's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_push_establish_authority(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [r#const("KANON_READ_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_aggregator_read::authority::establish(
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
/// The refusal reference consumer A's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_push_nominate_authority(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [r#const("KANON_READ_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
    nominee: [u8; 32],
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_aggregator_read::authority::nominate(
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
/// The refusal reference consumer A's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_push_accept_authority(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [r#const("KANON_READ_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] nominee: ::spel_framework::prelude::AccountWithMetadata,
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_aggregator_read::authority::accept(
        config,
        nominee,
        ctx.self_program_id,
    )?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}

/// Registers which aggregator feed this program reads, the pair it prices and
/// how old a price may be.
///
/// Expected accounts: `source`, the feed's source account; `authority`, signing;
/// `config`, holding the authority it is checked against.
///
/// # Errors
///
/// The refusal reference consumer A's library gives, as a `SpelError`
/// carrying its code.
#[allow(
    clippy::too_many_arguments,
    reason = "a registration is the feed's whole configuration, and naming each field is what makes it checkable from the IDL"
)]
#[instruction]
pub fn kanon_push_register_source(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [arg("feed_id"), r#const("KANON_READ_SOURCE")])]
    source: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
    #[account(pda = [r#const("KANON_READ_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    feed_id: [u8; 32],
    aggregator: [u32; 8],
    base_asset: [u8; 32],
    quote_asset: [u8; 32],
    max_age_ms: u64,
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_aggregator_read::source::register(
        source,
        authority,
        config,
        feed_id,
        aggregator,
        base_asset,
        quote_asset,
        max_age_ms,
        ctx.self_program_id,
    )?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}

/// Points one feed at another aggregator build, whose id moved because its
/// inputs did.
///
/// Expected accounts: `source`; `authority`, signing; `config`.
///
/// # Errors
///
/// The refusal reference consumer A's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_push_update_aggregator(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [arg("feed_id"), r#const("KANON_READ_SOURCE")])]
    source: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
    #[account(pda = [r#const("KANON_READ_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    feed_id: [u8; 32],
    aggregator: [u32; 8],
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_aggregator_read::source::update_aggregator(
        source,
        authority,
        config,
        feed_id,
        aggregator,
        ctx.self_program_id,
    )?;
    Ok(::spel_framework::prelude::SpelOutput::execute(
        post_states,
        vec![],
    ))
}

/// Retires one feed's source, leaving the account empty and still this
/// program's.
///
/// Expected accounts: `source`; `authority`, signing; `config`.
///
/// # Errors
///
/// The refusal reference consumer A's library gives, as a `SpelError`
/// carrying its code.
#[instruction]
pub fn kanon_push_deregister_source(
    ctx: ::spel_framework::prelude::ProgramContext,
    #[account(mut, pda = [arg("feed_id"), r#const("KANON_READ_SOURCE")])]
    source: ::spel_framework::prelude::AccountWithMetadata,
    #[account(signer)] authority: ::spel_framework::prelude::AccountWithMetadata,
    #[account(pda = [r#const("KANON_READ_CONFIG")])]
    config: ::spel_framework::prelude::AccountWithMetadata,
    feed_id: [u8; 32],
) -> ::spel_framework::prelude::SpelResult {
    let post_states = reference_consumer_aggregator_read::source::deregister(
        source,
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
