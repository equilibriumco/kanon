//! Build Logos modules against Kanon, in either mode.
//!
//! Submitting RedStone data packages to the push aggregator, reading verified
//! prices from the canonical price account, and calling the public-mode pull
//! verification library from a consumer program, behind helpers ergonomic
//! enough that switching modes does not change payload handling.
//!
//! # What is here
//!
//! [`call`] builds a call to the aggregator: the instruction, and the accounts it
//! needs in the order the program declares them. It is not a transport, and the
//! module header says why that is a decision rather than an omission.
//!
//! [`feed`] is what makes that a switch rather than two APIs: one configuration
//! and one price, so moving between modes changes which function a caller calls
//! and not how it holds a payload or reads an answer.
//!
//! [`payload`] produces the bytes [`call::submit_price`] takes, from a `RedStone`
//! DDL gateway's `latest` response. It is the half of push mode that has no
//! alternative: the gateway renders each value as a JSON number and the signature
//! covers an integer, so the integer must be *recovered* rather than read. That
//! belongs here for the same reason `call` does -- it is what a caller needs and
//! is not a transport.
#![forbid(unsafe_code)]

pub mod call;
pub mod feed;
/// Behind the `payload` feature: it needs `serde_json`'s `arbitrary_precision`,
/// and a feature enabled here is enabled for every member of this workspace.
/// `Cargo.toml` has the argument in full.
#[cfg(feature = "payload")]
pub mod payload;
pub mod pull;
pub mod push;

pub use call::Call;

/// Where the chain's time lives: the clock program's shard of the every-block
/// clock account, as a caller asks the sequencer for it and hands the bytes to
/// [`LezClock::from_account`].
#[must_use]
pub fn clock_selector() -> lee_core::account::ProgramShardSelector {
    lee_core::account::ProgramShardSelector::new(
        lee_core::account::AccountId::new(kanon_clock::CLOCK_ACCOUNT_ID),
        lee_core::account::AccountId::new(kanon_clock::CLOCK_PROGRAM_ACCOUNT_ID),
    )
}
pub use feed::{Feed, Price};
/// The chain's clock, as [`push::read_price`] takes it. Re-exported for the reason
/// the address helpers are: a caller of this crate should not need a second
/// dependency to name what a function here asks for.
pub use kanon_clock::LezClock;

/// LEZ's account types, as the selectors and ids in this crate's signatures
/// use them. Re-exported so a caller names them through one dependency.
pub use lee_core;

/// Where the aggregator's accounts live, re-exported rather than repeated.
///
/// A push consumer needs these before it can call [`push::read_price`]: it has to
/// fetch the price account, which means deriving its address. Without them here
/// that consumer would take a direct `aggregator-program` dependency alongside
/// this crate, which is the duplication `address.rs` exists to end -- and its
/// module doc has claimed this re-export since the day it was written.
pub use aggregator_program::{
    admin_config_id, feed_account_id, price_account_id, price_account_id_for_feed,
};
