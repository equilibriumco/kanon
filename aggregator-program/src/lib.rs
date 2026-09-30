//! Push-mode aggregator: verify on the write side, publish the result.
//!
//! A public-mode LEZ v0.3 program that accepts signed RedStone data packages,
//! verifies them through [`verifier_core`], and writes the verified price into
//! the canonical RFP-019 price account that consumers read. Feed registration,
//! signer-set updates, deregistration and pausing are admin-gated per RFP-001.
//!
//! [`program`] is the program: v0.3's `plan`, which sees the instruction and
//! the accounts' metadata, and `apply`, which runs once per account with that
//! account's shard. The guest binary at `methods/guest/src/bin/aggregator.rs`
//! hands both to LEZ's `run_program`; everything else is host-testable here.
//!
//! [`instruction`] is the instruction set, [`address`] where each account
//! lives, and [`feed_account`] the state a registered feed keeps. [`publish`]
//! is the write itself: what a verified feed puts in each of the price
//! account's six fields, and when an existing account may be updated.
//! [`admin`] is the authority's transitions.
//!
//! [`submit`], [`register`] and [`manage`] are the refusals each family of
//! instructions answers with. Their numbers are v0.2's, so a code an operator
//! learned still means what it did. `TRACEABILITY.md` maps each operation to
//! its requirement.
#![forbid(unsafe_code)]

pub mod address;
pub mod admin;
pub mod feed_account;
pub mod instruction;
pub mod manage;
pub mod program;
pub mod publish;
pub mod register;
pub mod submit;

pub use address::{admin_config_id, feed_account_id, price_account_id, price_account_id_for_feed};
pub use feed_account::{FeedAccount, FeedState, RETIRED};
pub use instruction::Instruction;
pub use manage::ManageError;
pub use program::{apply, plan, try_apply, try_plan, AccountsError, Effect, Refusal};
pub use register::RegisterError;
pub use submit::SubmitError;

pub use kanon_idl;
pub use verifier_core;
