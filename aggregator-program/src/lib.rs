//! Push-mode aggregator: verify on the write side, publish the result.
//!
//! A public-mode LEZ 0.4 program that accepts signed RedStone data packages,
//! verifies them through [`verifier_core`], and writes the verified price into
//! the canonical RFP-019 price account that consumers read. Feed registration,
//! signer-set updates, deregistration and pausing are admin-gated per RFP-001.
//!
//! [`program`] is the program: 0.4's actor handler, which receives one message
//! on one of the program's actors and answers with that actor's new state and
//! the messages it sends on. The guest binary at
//! `methods/guest/src/bin/aggregator.rs` hands it to LEZ's `actor_entrypoint!`;
//! everything else is host-testable here.
//!
//! [`instruction`] is the message set, [`address`] where each account
//! lives, and [`feed_account`] the state a registered feed keeps. [`publish`]
//! is the write itself: what a verified feed puts in each of the price
//! account's six fields, and when an existing account may be updated.
//! [`admin`] is the authority's transitions, and [`event`] what each change
//! tells off-chain readers.
//!
//! [`submit`], [`register`] and [`manage`] are the refusals each family of
//! instructions answers with. Their numbers are v0.2's, so a code an operator
//! learned still means what it did. `TRACEABILITY.md` maps each operation to
//! its requirement.
#![forbid(unsafe_code)]

pub mod address;
pub mod admin;
pub mod event;
pub mod feed_account;
pub mod instruction;
pub mod manage;
pub mod program;
pub mod publish;
pub mod read;
pub mod register;
pub mod submit;

pub use address::{
    admin_config_id, admin_config_seed, feed_account_id, feed_seed, price_account_id,
    price_account_id_for_feed, price_seed,
};
pub use feed_account::{FeedAccount, FeedState, RETIRED};
pub use instruction::{AdminCall, FeedCall, Message};
pub use manage::ManageError;
pub use program::{exit_code, handle, Refusal, RouteError};
pub use read::AssertError;
pub use register::RegisterError;
pub use submit::SubmitError;

pub use kanon_idl;
pub use verifier_core;
