//! How a consumer should verify a RedStone payload inline.
//!
//! A limit order, in the smallest program that can hold one and still govern
//! what it trusts. Opening an order records a price somebody is prepared to
//! trade at; settling fills it if a payload the program verifies itself says
//! the market has reached it. The domain is thin on purpose — what a reader
//! should take from this crate is the seam between a LEZ program and
//! [`pull_lib`], not the trade.
//!
//! Four things that seam has to get right, and each is the reason a module here
//! looks the way it does.
//!
//! # 1. The signer set is the consumer's, and the consumer is not the caller
//!
//! The roster, the threshold, the window, the scale and the pair live in a
//! [`trust::FeedTrust`] account this program owns, one per feed, written only by
//! an instruction the [`authority`] gate stands in front of.
//!
//! That is the whole security model of pull mode (SEC2), and it is the half
//! `pull-lib` cannot check. The roster arrives there as a slice, and a slice
//! built from program-owned state is indistinguishable from one built from the
//! transaction's own instruction data: a consumer that read its signers off the
//! wire would satisfy every signature in that crate and have handed its caller
//! the right to speak for the feed.
//!
//! On LEZ v0.3 the roster *does* arrive on the wire, because a settlement's
//! `plan` verifies and cannot read an account. What keeps SEC2 is the other
//! half of the split in [`program`]: the trust account's own `apply` refuses
//! the settlement unless the roster it carried is exactly the stored one
//! ([`TrustError::TrustChanged`]). The caller can name any roster; only the
//! consumer's is ever accepted. A v0.3 consumer that verified in `plan` and
//! skipped that check would be the consumer this paragraph warns about.
//!
//! **A consumer registers nothing with the aggregator, which is not the same as
//! registering nothing.** F9 asks for a pull path with no dependency on the
//! aggregator's price account, and this crate has none — no aggregator crate is
//! in its build closure and CI asserts it. What it does have is state of its
//! own, governed by its own authority, because a compiled-in roster makes
//! RedStone's next signer rotation a redeployment. `[M3-06:02]` records that
//! and what it replaced.
//!
//! # 2. Freshness is stated to the chain
//!
//! On v0.2 a consumer read the LEZ clock account and had to bind the clock's
//! bytes to the account they came from. v0.3 has no clock a `plan` can read,
//! and a better mechanism: [`pull_lib::verify_price_as_signed`] verifies at
//! the moment the packages were signed and hands back the chain times at which
//! that verification is fresh under the consumer's own `max_age_ms`. `plan`
//! states them as the transaction's timestamp window, and the chain refuses a
//! settlement outside it before any account is touched. A consumer that
//! dropped the window would have no staleness check at all, which is why
//! `pull-lib` returns the two together.
//!
//! # 3. Every typed error refuses the action
//!
//! [`order::SettleError`] enumerates every way a settlement can fail, with a
//! distinct code per leaf cause, and there is no arm that returns a price
//! anyway. A stale payload does not fill at the last price it saw; an
//! unauthorised signer does not fill at a smaller quorum; a malformed payload
//! does not fill at zero. **Refusing is the only thing this program does when it
//! cannot verify a price** (U7), and it refuses by failing the transaction
//! rather than by writing nothing — a caller must be able to tell "not filled"
//! from "could not tell".
//!
//! The numbers are this program's own and are not the aggregator's. What U6 asks
//! to be shared is the typed value: a cause is one [`pull_lib::VerifyError`]
//! variant whichever mode meets it, because both modes call one verifier, and
//! M3-04 asserts that identity over the same inputs. An integer is a program's
//! interface to its own callers, so a consumer numbering its causes in its own
//! space is not a second taxonomy. What would be one is a consumer that
//! collapsed a taxonomy into a single code — including the four `VerifyError`
//! variants that carry another error, each of which dispatches into that layer's
//! block here rather than reporting its whole layer as one number:
//!
//! | block | causes |
//! |---|---|
//! | 1100 | the accounts an instruction was given |
//! | 1200 | the authority gate |
//! | 1300 | opening an order |
//! | 1400 | settling one |
//! | 1500 | a configuration fault, wherever it surfaces |
//! | 1600 | a verification failure `VerifyError` names itself |
//! | 1700 | the decoder |
//! | 1800 | signature recovery |
//! | 1900 | the clock (reserved: unreachable on v0.3) |
//! | 2000 | a feed's trust |
//!
//! # 4. Where the payload came from is not this program's business, and is
//! somebody's
//!
//! A settlement verifies bytes it was handed. It cannot know, and does not
//! ask, how they reached the transaction — which is correct, because a payload is
//! either signed by enough authorised keys or it is not, whoever carried it.
//!
//! That leaves a choice for whoever integrates this, and it is not a neutral one.
//! Fetching from RedStone's gateway at read time is the obvious route and it
//! exposes the fetcher's network address to RedStone on every read, which on a
//! privacy-first chain is worth a decision rather than a default. Taking the
//! bytes from a relayer that fetched them, or from instruction data a caller
//! already assembled, moves that exposure somewhere it may be more acceptable —
//! and costs nothing in authenticity, since the signatures are checked here
//! either way.
//!
//! Named here because this is where a consumer author meets it. The
//! recommendation belongs to the SDK doc packet (S5) and the end-to-end README
//! (S4), and neither is written yet.
//!
//! # 5. Verification is not authorisation
//!
//! A settlement is permissionless: anybody may present a payload for
//! anybody's order, exactly as anybody may submit a price to the push
//! aggregator. Nothing about the sender is checked, because the sender attests
//! to nothing — the signatures in the payload are the only claim of authenticity
//! there is, and they are RedStone's rather than the sender's.
//!
//! Opening an order requires the owner's signature, because opening an
//! order is a statement about the owner. The instructions in [`trust`] require
//! the authority's, because what this program trusts is a statement about the
//! program.
#![forbid(unsafe_code)]

pub mod address;
pub mod authority;
pub mod instruction;
pub mod order;
pub mod program;
pub mod trust;

pub use address::{config_address, order_address, trust_address};
pub use authority::{AuthorityError, ConfigAccount};
pub use instruction::Instruction;
pub use order::{OpenError, OrderAccount, SettleError};
pub use program::{apply, plan, try_apply, try_plan, AccountsError, Effect, Refusal};
pub use trust::{FeedTrust, TrustError, TrustState, RETIRED};

/// The library this consumer's verification is: `verify_price`, the error types
/// it answers with.
///
/// Re-exported for the reason `pull-lib` itself re-exports `verifier_core`: a
/// consumer built from this crate as a template needs the mode's own types, and
/// reaching them through a second dependency invites pinning two versions of one
/// verification. `[M3-08:01]` records the other caller -- the cost measurement,
/// which prices `verify_price` directly, and could not reach it from this
/// consumer's guest workspace without adding an edge there that moved
/// `PULL_CONSUMER_ID`, and with it every account a deployed consumer owns.
pub use pull_lib;

use pull_lib::{BackendError, ConfigError, DecodeError, TimeError, VerifyError};

/// Right-pads a name to the 32 bytes both a feed id and an asset id travel in.
///
/// `padded(b"BTC")` is the feed id RedStone signs for BTC. Public because a
/// client building a registration has to produce the same bytes, and every place
/// that spelled the padding out by hand was a place it could drift.
///
/// # Panics
///
/// If `name` is longer than 32 bytes. In a `const` context — which is every use
/// in this crate, and the use it exists for — that is a compile error. Called at
/// runtime it aborts the transaction, so a caller building a feed id from bytes
/// it did not choose should check the length first.
#[must_use]
pub const fn padded(name: &[u8]) -> [u8; 32] {
    assert!(name.len() <= 32, "an identifier is at most 32 bytes");
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < name.len() {
        out[i] = name[i];
        i += 1;
    }
    out
}

/// One number per configuration fault, in the 1500 block.
///
/// Reached three ways — a registration refused, a rotation refused, and
/// `VerifyError::InvalidConfig` — and all of them arrive here, because one cause
/// reached by several routes is still one cause and deserves one number.
#[must_use]
pub const fn config_code(err: ConfigError) -> u32 {
    match err {
        ConfigError::MaxAgeZero => 1501,
        ConfigError::MaxAgeTooLarge { .. } => 1502,
        ConfigError::DecimalsOutOfRange { .. } => 1503,
        ConfigError::NoSigners => 1504,
        ConfigError::ThresholdZero => 1505,
        ConfigError::TooManySigners { .. } => 1506,
        ConfigError::ThresholdExceedsSigners { .. } => 1507,
        ConfigError::ZeroSignerAddress => 1508,
        ConfigError::DuplicateSigner => 1509,
        ConfigError::FeedIdTooLong { .. } => 1510,
        ConfigError::ZeroFeedId => 1511,
    }
}

/// One number per verification failure that `VerifyError` names itself, in the
/// 1600 block.
///
/// Four of its variants carry another error, and each of those dispatches to the
/// block for that layer instead of consuming a number here. That matters more
/// than it looks: `Malformed` alone covers nine decoder faults, so answering it
/// with one number would tell a caller that a payload was unreadable and not
/// whether the marker was missing, the length was absurd or a value had zero
/// width. Collapsing a wrapper is exactly the failure U6 is about, and it is the
/// shape the push path already avoids the same way.
#[must_use]
pub const fn verify_code(err: VerifyError) -> u32 {
    match err {
        VerifyError::UnauthorisedSigner => 1601,
        VerifyError::ThresholdNotMet { .. } => 1602,
        VerifyError::AssetMismatch => 1603,
        VerifyError::StalePackage => 1604,
        VerifyError::FuturePackage => 1605,
        VerifyError::ValueOutOfRange => 1606,
        VerifyError::ScalingOutOfRange => 1607,
        VerifyError::TimestampMismatch { .. } => 1608,
        VerifyError::TooManyPackages { .. } => 1609,
        VerifyError::Malformed(err) => decode_code(err),
        VerifyError::InvalidSignature(err) => backend_code(err),
        VerifyError::NoClock(err) => clock_code(err),
        VerifyError::InvalidConfig(err) => config_code(err),
    }
}

/// One number per decoder fault, in the 1700 block.
#[must_use]
pub const fn decode_code(err: DecodeError) -> u32 {
    match err {
        DecodeError::MissingMarker => 1701,
        DecodeError::Truncated => 1702,
        DecodeError::LengthOutOfRange => 1703,
        DecodeError::NumberOverflow => 1704,
        DecodeError::TooLong { .. } => 1705,
        DecodeError::NoDataPackages => 1706,
        DecodeError::NoDataPoints => 1707,
        DecodeError::ZeroWidthValue => 1708,
        DecodeError::TrailingBytes(_) => 1709,
    }
}

/// One number per signature-recovery fault, in the 1800 block.
#[must_use]
pub const fn backend_code(err: BackendError) -> u32 {
    match err {
        BackendError::InvalidRecoveryId => 1801,
        BackendError::InvalidSignature => 1802,
        BackendError::RecoveryFailed => 1803,
    }
}

/// One number per clock fault, in the 1900 block.
///
/// Unreachable on v0.3, where verification runs at the payload's own moment
/// and never reads a clock. Kept so `verify_code` stays exhaustive and the
/// numbers stay reserved.
#[must_use]
pub const fn clock_code(err: TimeError) -> u32 {
    match err {
        TimeError::Missing => 1901,
        TimeError::WrongAccount => 1902,
        TimeError::Undecodable => 1903,
        TimeError::Unavailable => 1904,
    }
}
