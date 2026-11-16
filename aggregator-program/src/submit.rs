//! The submission path's refusals and their codes.
//!
//! Submission is permissionless, and the transaction's sender is never
//! consulted. Authenticity comes from the registered RedStone signer set and
//! nowhere else: a payload is either signed by enough authorised keys or it is
//! not, whoever relays it.
//!
//! On LEZ 0.4 the feed's actor verifies the payload against the registration
//! it holds, and sends the price to the feed's price account (see
//! [`crate::program`]).

use core::fmt;

use verifier_core::backend::BackendError;
use verifier_core::decode::DecodeError;
use verifier_core::time::TimeError;
use verifier_core::{ConfigError, VerifyError};

use crate::publish::PublishError;

/// Why a submission published nothing.
///
/// Every leaf cause keeps its own [`Self::code`], because a caller that cannot
/// tell two failures apart cannot act on either. The numbers are v0.2's: a
/// cause a later LEZ makes impossible keeps its number reserved rather than
/// giving it to something else (104, a price account another program owns;
/// 201-204, the clock account, which v0.3 replaced with a timestamp window;
/// 107, a stale claimed registration, which 0.4's feed actor has no need of).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitError {
    /// Nothing is registered at the feed account.
    FeedNotOurs,
    /// The feed account's shard is not a feed.
    FeedUndecodable,
    /// The feed is paused, so it accepts no submissions.
    FeedPaused,
    /// The price account's shard is not a price.
    PriceAccountUndecodable,
    /// The feed was retired.
    FeedDeregistered,
    /// The feed's stored configuration does not describe a usable feed.
    Config(ConfigError),
    /// Verification refused the payload.
    Verify(VerifyError),
    /// Verification passed and the write did not.
    Publish(PublishError),
}

impl SubmitError {
    /// A stable number per leaf cause, in blocks by origin: 100 for this layer,
    /// 200 the clock (reserved on v0.3), 300 the configuration, 400 the decoder,
    /// 500 the primitives, 600 verification's own answers, 700 the write.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::FeedNotOurs => 101,
            Self::FeedUndecodable => 102,
            Self::FeedPaused => 103,
            Self::PriceAccountUndecodable => 105,
            Self::FeedDeregistered => 106,
            Self::Config(err) => config_code(*err),
            Self::Verify(err) => verify_code(*err),
            Self::Publish(err) => publish_code(*err),
        }
    }
}

/// The clock's codes. Unreachable on v0.3 (verification runs against the
/// payload's own time, and the window is the chain's), kept so a code never
/// changes meaning.
const fn clock_code(err: TimeError) -> u32 {
    match err {
        TimeError::Missing => 201,
        TimeError::WrongAccount => 202,
        TimeError::Undecodable => 203,
        TimeError::Unavailable => 204,
    }
}

pub(crate) const fn config_code(err: ConfigError) -> u32 {
    match err {
        ConfigError::NoSigners => 301,
        ConfigError::ThresholdZero => 302,
        ConfigError::ThresholdExceedsSigners { .. } => 303,
        ConfigError::TooManySigners { .. } => 304,
        ConfigError::DuplicateSigner => 305,
        ConfigError::ZeroSignerAddress => 306,
        ConfigError::FeedIdTooLong { .. } => 307,
        ConfigError::ZeroFeedId => 308,
        ConfigError::DecimalsOutOfRange { .. } => 309,
        ConfigError::MaxAgeZero => 310,
        ConfigError::MaxAgeTooLarge { .. } => 311,
    }
}

const fn decode_code(err: DecodeError) -> u32 {
    match err {
        DecodeError::MissingMarker => 401,
        DecodeError::Truncated => 402,
        DecodeError::LengthOutOfRange => 403,
        DecodeError::NumberOverflow => 404,
        DecodeError::TooLong { .. } => 405,
        DecodeError::NoDataPackages => 406,
        DecodeError::NoDataPoints => 407,
        DecodeError::ZeroWidthValue => 408,
        DecodeError::TrailingBytes(_) => 409,
    }
}

const fn backend_code(err: BackendError) -> u32 {
    match err {
        BackendError::InvalidRecoveryId => 501,
        BackendError::InvalidSignature => 502,
        BackendError::RecoveryFailed => 503,
    }
}

pub(crate) const fn verify_code(err: VerifyError) -> u32 {
    match err {
        // The wrapping variants dispatch to the cause rather than to
        // themselves, which is the whole reason they are wrapped.
        VerifyError::Malformed(err) => decode_code(err),
        VerifyError::InvalidSignature(err) => backend_code(err),
        VerifyError::NoClock(err) => clock_code(err),
        VerifyError::InvalidConfig(err) => config_code(err),
        VerifyError::UnauthorisedSigner => 601,
        VerifyError::ThresholdNotMet { .. } => 602,
        VerifyError::TimestampMismatch { .. } => 603,
        VerifyError::TooManyPackages { .. } => 604,
        VerifyError::StalePackage => 605,
        VerifyError::FuturePackage => 606,
        VerifyError::AssetMismatch => 607,
        VerifyError::ValueOutOfRange => 608,
        VerifyError::ScalingOutOfRange => 609,
    }
}

const fn publish_code(err: PublishError) -> u32 {
    match err {
        PublishError::AssetMismatch => 701,
        PublishError::SourceMismatch => 702,
        PublishError::NotNewer { .. } => 703,
    }
}

impl fmt::Display for SubmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FeedNotOurs => f.write_str("no feed is registered at this feed account"),
            Self::FeedUndecodable => f.write_str("the feed account's data is not a feed"),
            Self::FeedPaused => f.write_str("the feed is paused and accepts no submissions"),
            Self::PriceAccountUndecodable => {
                f.write_str("the price account's data is not a price account")
            }
            Self::FeedDeregistered => {
                f.write_str("this feed was deregistered, so its account holds no feed")
            }
            Self::Config(err) => write!(f, "the feed's stored configuration is unusable: {err:?}"),
            Self::Verify(err) => write!(f, "the payload did not verify: {err:?}"),
            Self::Publish(err) => write!(f, "the verified price was not published: {err:?}"),
        }
    }
}

impl From<VerifyError> for SubmitError {
    fn from(err: VerifyError) -> Self {
        Self::Verify(err)
    }
}

impl From<PublishError> for SubmitError {
    fn from(err: PublishError) -> Self {
        Self::Publish(err)
    }
}
