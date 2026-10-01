//! IDL artefacts for the aggregator and the canonical price account.
//!
//! The canonical account is defined upstream. Logos publishes it as
//! `OraclePriceAccount` in `logos-blockchain/lez-programs`, and RFP-019 requires
//! external adaptors to populate that struct rather than inventing one. On LEZ
//! v0.2 this crate re-exported it.
//!
//! On LEZ v0.3 (M5-00) it defines [`OraclePriceAccount`] itself, field for field
//! and in the same order, so the borsh encoding is upstream's. `lez-programs`
//! has no v0.3 build yet, and its v0.2 crate cannot share a graph with v0.3.
//! When it does, this goes back to a re-export. Until then the conformance test
//! is what keeps the two from drifting: it reads the vendored upstream IDL and
//! compares its fields with [`PRICE_ACCOUNT_FIELDS`].
//!
//! `reference/twap_oracle-idl.json` is the published IDL artefact, vendored at a
//! named commit. It is not a second source of truth — the type above is — but it
//! is what lets a test notice if the two ever stop agreeing, which is the whole
//! job of the conformance test alongside it.
//!
//! `aggregator-idl.json` is the adaptor's own IDL, and the one artefact here that
//! this repository defines. It is generated from the guest program's source by
//! `aggregator-program`'s `generate-idl` binary rather than written, so it cannot
//! describe a surface the program does not have, and the tests beside that
//! generator assert the surface twice over: that the committed artefact is
//! current, and that the instruction discriminants and argument order it
//! publishes are the ones the wire codec produces.
//!
//! # Published, and how to use it
//!
//! `IDL.md` at the repository root is the adaptor IDL's standalone deliverable
//! (M4-12): where it comes from, what keeps it true, and how to use it --
//! through `spel-cli`, which reads it and becomes a command line for the program,
//! and through `kanon`, the operator CLI built on the same instruction enum.
//! SPEL's typed-client generator is the part that does not work here yet; that
//! document says why and what would change it.
#![forbid(unsafe_code)]

use borsh::{BorshDeserialize, BorshSerialize};

/// The canonical LEZ oracle price account, re-exported from the crate that
/// defines it.
///
/// Six fields: `base_asset`, `quote_asset`, `price`, `timestamp`, `source_id`
/// and `confidence_interval`. Producers own how it is written and consumers only
/// read and validate, so the push aggregator writes this and the
/// aggregator-read reference consumer reads it.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct OraclePriceAccount {
    /// Canonical identifier for the priced asset.
    pub base_asset: AccountId,
    /// Canonical identifier for the quote asset that denominates `price`.
    pub quote_asset: AccountId,
    /// Amount of `quote_asset` one unit of `base_asset` is worth, as `Q64.64`.
    pub price: u128,
    /// Price observation timestamp, in milliseconds.
    pub timestamp: u64,
    /// The source account that populated this account.
    pub source_id: AccountId,
    /// Source-provided confidence interval, or zero when there is none.
    pub confidence_interval: u128,
}

/// The account identifier type the price account's three id fields are made of,
/// re-exported from where the account is defined.
///
/// Here so that writing a price account needs one dependency rather than two,
/// and so that the type a Kanon caller constructs is the type upstream declares
/// rather than one that happens to have the same shape.
pub use lee_core::account::AccountId;

/// The program identifier type, re-exported for the same reason as
/// [`AccountId`]: a program that names itself in a price account it writes
/// needs both types, and should get them from one place.
pub use lee_core::program::ProgramId;

/// Fractional bits in [`OraclePriceAccount::price`], as upstream defines them.
///
/// The account carries no exponent, so this constant is the whole of what a
/// consumer needs in order to read the field: the real price is
/// `price / 2^PRICE_FRACTIONAL_BITS`, and a token amount converts with
/// `(amount * price) >> PRICE_FRACTIONAL_BITS`. Upstream defines it
/// as 64; restated here until `lez-programs` has a v0.3 build to re-export it
/// from again.
pub const PRICE_FRACTIONAL_BITS: u32 = 64;

/// The vendored reference IDL, so the conformance test reads it from the binary
/// rather than reaching for a path relative to an unpredictable working
/// directory.
pub const REFERENCE_TWAP_ORACLE_IDL: &str = include_str!("../reference/twap_oracle-idl.json");

/// The fields the published IDL declares for the price account, in order.
///
/// Duplicated from the artefact deliberately: if this list and the artefact
/// disagree, one of them changed, and that is exactly what the test wants to
/// catch. Keeping it here rather than deriving it is what makes the assertion
/// mean something.
pub const PRICE_ACCOUNT_FIELDS: [(&str, &str); 6] = [
    ("base_asset", "account_id"),
    ("quote_asset", "account_id"),
    ("price", "u128"),
    ("timestamp", "u64"),
    ("source_id", "account_id"),
    ("confidence_interval", "u128"),
];
