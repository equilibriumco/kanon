//! Managing a registered feed: rotating its signer set, retiring, pausing.

use verifier_core::ConfigError;

/// Why a management instruction changed nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManageError {
    /// Nothing is registered at the feed account.
    FeedNotOurs,
    /// The feed account's shard is not a feed.
    FeedUndecodable,
    /// The feed was retired.
    FeedDeregistered,
    /// The feed account holds a different feed id than the caller named.
    FeedMismatch,
    /// The new signer set is not a usable feed.
    Config(ConfigError),
    /// Pausing a feed that is already paused.
    AlreadyPaused,
    /// Unpausing a feed that is not paused.
    NotPaused,
    /// The serialised feed does not fit an account shard.
    FeedTooLarge,
}

impl From<ConfigError> for ManageError {
    fn from(err: ConfigError) -> Self {
        Self::Config(err)
    }
}

impl ManageError {
    /// The code: the feed account's shared 100-block causes keep their
    /// submission numbers, the rest are the 1000 block.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::FeedNotOurs => 101,
            Self::FeedUndecodable => 102,
            Self::FeedDeregistered => 106,
            Self::FeedMismatch => 1001,
            Self::FeedTooLarge => 1002,
            Self::AlreadyPaused => 1003,
            Self::NotPaused => 1004,
            Self::Config(err) => crate::submit::config_code(*err),
        }
    }
}

impl core::fmt::Display for ManageError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::FeedNotOurs => f.write_str("no feed is registered at this feed account"),
            Self::FeedUndecodable => f.write_str("the feed account's data is not a feed"),
            Self::FeedDeregistered => f.write_str("this feed was retired"),
            Self::FeedMismatch => {
                f.write_str("the feed account does not hold the feed id the caller named")
            }
            Self::FeedTooLarge => f.write_str("the serialised feed does not fit an account's data"),
            Self::AlreadyPaused => f.write_str("this feed is already paused"),
            Self::NotPaused => f.write_str("this feed is not paused"),
            Self::Config(err) => write!(f, "{err:?}"),
        }
    }
}
