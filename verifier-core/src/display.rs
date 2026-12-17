//! What each failure says to a person: the cause, then what to do about it.
//!
//! U6 asks for "clear, actionable error messages for all failure modes". The
//! variants already keep every cause apart; this is the sentence each one is
//! read as, so a caller can print an error instead of its `Debug` form
//! (`StalePackage`, `ThresholdNotMet { met: 1, required: 3 }`), which names the
//! cause and says nothing about the remedy. iftech/qa-audits#67.
//!
//! Each message is one line, lower case, with no trailing full stop, so it
//! composes after a caller's own prefix. Wrapping variants say their layer and
//! then the wrapped cause.

use core::fmt;

use crate::{
    backend::BackendError,
    decode::DecodeError,
    error::{ConfigError, VerifyError},
    time::TimeError,
};

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(err) => write!(f, "the payload is malformed: {err}"),
            Self::InvalidSignature(err) => write!(
                f,
                "a signature does not verify: {err}; fetch the payload again, it was \
                 corrupted or altered after signing"
            ),
            Self::UnauthorisedSigner => f.write_str(
                "a package is signed by an address outside the feed's signer set; if the \
                 data service's roster changed, update the feed's signers, otherwise drop \
                 packages from signers the feed does not authorise",
            ),
            Self::ThresholdNotMet { met, required } => write!(
                f,
                "only {met} of the {required} required authorised signers signed; fetch \
                 again or from another gateway, and check the roster if it persists"
            ),
            Self::TimestampMismatch { expected, found } => write!(
                f,
                "the packages describe different moments ({expected} ms and {found} ms); \
                 build the payload from one gateway answer"
            ),
            Self::TooManyPackages { max } => write!(
                f,
                "the payload carries more than {max} packages for this feed; build it from \
                 one gateway answer, one package per signer"
            ),
            Self::StalePackage => f.write_str(
                "a package is older than the feed's maxAge; fetch a fresh payload and send \
                 it promptly",
            ),
            Self::FuturePackage => f.write_str(
                "a package is dated further ahead than clock skew allows; a signer's clock or \
                 this chain's is wrong, so retry later and report it if it persists",
            ),
            Self::AssetMismatch => f.write_str(
                "the feed is configured for a different base or quote asset than expected; \
                 check the pair against the feed's registration",
            ),
            Self::ValueOutOfRange => f.write_str(
                "a package carries a zero, negative or oversized price; do not act on this \
                 feed until the source publishes a usable value",
            ),
            Self::ScalingOutOfRange => f.write_str(
                "the agreed price cannot be represented on the price account's scale; check \
                 the feed's decimals",
            ),
            Self::InvalidConfig(err) => write!(f, "the feed's configuration is invalid: {err}"),
            Self::NoClock(err) => write!(f, "the chain's time could not be read: {err}"),
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingMarker => f.write_str(
                "it does not end with RedStone's marker, so it is not a RedStone payload",
            ),
            Self::Truncated => f.write_str("it is truncated; fetch it again"),
            Self::LengthOutOfRange => {
                f.write_str("a length field runs past the payload; fetch it again")
            }
            Self::NumberOverflow => f.write_str("a number field is wider than 64 bits"),
            Self::TooLong { len, max } => write!(
                f,
                "it is {len} bytes, past the {max} a transaction can verify; send only the \
                 feed's packages"
            ),
            Self::NoDataPackages => f.write_str("it carries no data packages"),
            Self::NoDataPoints => f.write_str("a data package carries no data points"),
            Self::ZeroWidthValue => f.write_str("a data point's value has zero width"),
            Self::TrailingBytes(count) => write!(
                f,
                "{count} bytes follow the declared packages, so it is not the payload that \
                 was signed"
            ),
        }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidRecoveryId => "its recovery id is not 0, 1, 27 or 28",
            Self::InvalidSignature => "it is not a valid low-s secp256k1 signature",
            Self::RecoveryFailed => "no public key recovers from it",
        })
    }
}

impl fmt::Display for TimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "the clock account was not supplied; pass the pinned clock account",
            Self::WrongAccount => {
                "the account given as the clock is not the pinned clock account; pass that one"
            }
            Self::Undecodable => "the clock account's data is not a clock",
            Self::Unavailable => "the clock reads zero, which means no valid time yet; retry",
        })
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSigners => f.write_str("it has no signers; register at least one"),
            Self::ThresholdZero => {
                f.write_str("its threshold is zero, which a price no signer vouched for meets")
            }
            Self::ThresholdExceedsSigners { threshold, signers } => write!(
                f,
                "its threshold is {threshold} and it has {signers} signers, so no payload can \
                 meet it; lower the threshold or add signers"
            ),
            Self::TooManySigners { signers, max } => write!(
                f,
                "it has {signers} signers, past the {max} a feed may register"
            ),
            Self::DuplicateSigner => {
                f.write_str("a signer appears twice; each counts once, so list it once")
            }
            Self::ZeroSignerAddress => {
                f.write_str("a signer is the zero address, which no signature recovers to")
            }
            Self::FeedIdTooLong { len } => write!(
                f,
                "the feed id is {len} bytes, past the 32 the wire format carries"
            ),
            Self::ZeroFeedId => f.write_str("the feed id is empty"),
            Self::DecimalsOutOfRange { decimals, max } => write!(
                f,
                "its decimals are {decimals}, past the {max} the price conversion supports"
            ),
            Self::MaxAgeZero => {
                f.write_str("its maxAge is zero, which no package is young enough to meet")
            }
            Self::MaxAgeTooLarge { max_age_ms, max } => write!(
                f,
                "its maxAge is {max_age_ms} ms, past the {max} ms ceiling (RedStone's own \
                 staleness bound)"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use alloc::{format, string::String};

    use super::*;

    /// Every variant once, the wrapped ones through one cause each.
    fn every_verify_error() -> [VerifyError; 13] {
        [
            VerifyError::Malformed(DecodeError::Truncated),
            VerifyError::InvalidSignature(BackendError::RecoveryFailed),
            VerifyError::UnauthorisedSigner,
            VerifyError::ThresholdNotMet {
                met: 1,
                required: 3,
            },
            VerifyError::TimestampMismatch {
                expected: 1,
                found: 2,
            },
            VerifyError::TooManyPackages { max: 12 },
            VerifyError::StalePackage,
            VerifyError::FuturePackage,
            VerifyError::AssetMismatch,
            VerifyError::ValueOutOfRange,
            VerifyError::ScalingOutOfRange,
            VerifyError::InvalidConfig(ConfigError::ThresholdZero),
            VerifyError::NoClock(TimeError::WrongAccount),
        ]
    }

    #[test]
    fn every_failure_reads_as_a_sentence_and_not_as_its_debug_form() {
        // The audit's check: a message that is the Debug form names the variant
        // and nothing else.
        for err in every_verify_error() {
            let message = format!("{err}");
            assert_ne!(message, format!("{err:?}"), "{err:?} prints its Debug form");
            assert!(message.contains(' '), "{err:?} prints one word: {message}");
        }
    }

    #[test]
    fn no_two_failures_read_the_same() {
        let messages: alloc::vec::Vec<String> = every_verify_error()
            .iter()
            .map(|err| format!("{err}"))
            .collect();
        for (i, a) in messages.iter().enumerate() {
            for b in &messages[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn the_failures_u6_names_each_say_what_to_do() {
        // U6's list, each with the word of its remedy: stale, threshold,
        // unauthorised signer, asset mismatch, malformed, invalid signature,
        // zero or negative price.
        let cases = [
            (VerifyError::StalePackage, "fetch a fresh payload"),
            (
                VerifyError::ThresholdNotMet {
                    met: 1,
                    required: 3,
                },
                "only 1 of the 3",
            ),
            (VerifyError::UnauthorisedSigner, "update the feed's signers"),
            (VerifyError::AssetMismatch, "check the pair"),
            (
                VerifyError::Malformed(DecodeError::Truncated),
                "fetch it again",
            ),
            (
                VerifyError::InvalidSignature(BackendError::InvalidSignature),
                "fetch the payload again",
            ),
            (VerifyError::ValueOutOfRange, "zero, negative"),
        ];
        for (err, says) in cases {
            let message = format!("{err}");
            assert!(message.contains(says), "{err:?} reads {message:?}");
        }
    }
}
