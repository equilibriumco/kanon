//! How a consumer should read the canonical price account.
//!
//! The same limit order reference consumer B holds, priced from the other side.
//! Opening an order records a price somebody is prepared to trade at; settling
//! fills it if the price the push aggregator published says the market has
//! reached it. The domain is deliberately the one B uses, so the
//! two crates differ in exactly one thing — where the price comes from — and a
//! reader can put them side by side.
//!
//! What B does in `pull_lib::verify_price_as_signed`, this crate does in
//! [`read::read_published`]: no payload, no signatures, no transaction sent to
//! the aggregator. A price account is an account — on LEZ v0.3, the
//! aggregator's shard of one, which this program's `apply` reads as a guard
//! ([`program`] has how).
//!
//! # The four things RFP-020 asks a reading consumer to get right
//!
//! **The pair is checked against something the consumer wrote down.** The price
//! account carries a pair, but it is the aggregator's claim, and comparing a
//! value against itself is not a check. A [`source::PriceSource`] records what
//! this consumer's authority believes the feed prices, [`read::read_published`]
//! compares the account against that, and an order compares its owner's
//! expectation against the source. Three parties, two comparisons. Reference
//! consumer B made the mistake of doing this with one and `[M3-06:02]` records
//! it.
//!
//! **Staleness is the consumer's own window.** [`source::PriceSource::max_age_ms`]
//! is what the authority registered, and it bounds how old a *published price*
//! may be — which keeps running after the aggregator's own window closed. On
//! v0.3 it is stated to the chain as the settlement's timestamp window.
//!
//! **Every cause has its own number.** [`read::ReadError`] and
//! [`order::SettleError`] have no wildcard arm, so a variant added to a layer
//! below stops this crate compiling until somebody decides what to tell its
//! callers. Wrappers dispatch into the wrapped layer's block rather than
//! reporting a layer as one number.
//!
//! | block | causes |
//! |---|---|
//! | 1100 | the accounts an instruction was given |
//! | 1200 | the authority gate |
//! | 1300 | opening an order |
//! | 1400 | settling one |
//! | 2000 | a feed's price source |
//! | 2100 | reading the price account |
//!
//! **Refusing is the only thing this program does when it cannot read a price.**
//! Not a zero, not the last value, not a transaction that writes nothing — a caller
//! has to be able to tell "the market has not reached your limit" from "nobody
//! could tell me the price", because those need different next moves.
//!
//! # What this consumer depends on, and what it does not
//!
//! The aggregator's program account, two seed strings and one source constant. No
//! aggregator crate: [`read`] carries its own copies of the three, and
//! `tests/derivation.rs` fails if a copy and its original disagree. That is not
//! frugality — a Logos module in another repository could not link
//! `aggregator-program` either, so a reference that did would be demonstrating
//! something no reader could copy.
//!
//! The aggregator's program account lives in state rather than in the build,
//! because a new aggregator deployment is a new program account and moves
//! every price account it writes. `[M3-05:01]` records that decision, and the
//! `UpdateAggregator` instruction is what it buys.
#![forbid(unsafe_code)]

pub mod address;
pub mod authority;
pub mod instruction;
pub mod order;
pub mod program;
pub mod read;
pub mod source;

pub use address::{config_address, order_address, source_address};
pub use authority::{AuthorityError, ConfigAccount};
pub use instruction::Instruction;
pub use order::{OpenError, OrderAccount, SettleError};
pub use program::{apply, plan, try_apply, try_plan, AccountsError, Effect, Refusal};
pub use read::{price_account_address, ReadError};
pub use source::{PriceSource, SourceError, SourceState, RETIRED};

/// The account the push aggregator publishes, and the six fields this consumer
/// reads out of it.
///
/// Re-exported because what a push-mode read *is* is a decode of this type,
/// and reaching it through a second dependency invites pinning two versions of
/// one account layout.
pub use kanon_idl;
