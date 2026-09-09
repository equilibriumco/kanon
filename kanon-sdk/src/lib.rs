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
#![forbid(unsafe_code)]

pub mod call;
pub mod feed;
pub mod pull;
pub mod push;

pub use call::{clock_account_id, Call};
pub use feed::{Feed, Price};
