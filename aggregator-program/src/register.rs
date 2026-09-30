//! Registration's refusals and their codes.

use verifier_core::ConfigError;

/// Why a registration wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterError {
    /// A live feed is already registered at this feed id's address.
    AlreadyRegistered,
    /// The configuration is not a usable feed.
    Config(ConfigError),
    /// This feed id has already published a price for a different pair, so a
    /// re-registration may not change what its price account prices.
    PairChanged,
    /// The serialised feed does not fit an account shard.
    FeedTooLarge,
    /// The feed account's shard holds bytes that are neither a feed nor the
    /// retired marker. The submission and management paths' cause, with their
    /// number: a corrupted shard is not a registered feed.
    FeedUndecodable,
    /// The price account's shard holds bytes that are not a price account, so
    /// the pair a re-registration must keep cannot be read. The submission
    /// path's cause, with its number.
    PriceAccountUndecodable,
}

impl From<ConfigError> for RegisterError {
    fn from(err: ConfigError) -> Self {
        Self::Config(err)
    }
}

impl RegisterError {
    /// The code, in the 900 block; a configuration fault keeps its 300 code.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::AlreadyRegistered => 901,
            Self::FeedTooLarge => 902,
            Self::PairChanged => 903,
            Self::FeedUndecodable => 102,
            Self::PriceAccountUndecodable => 105,
            Self::Config(err) => crate::submit::config_code(*err),
        }
    }
}

impl core::fmt::Display for RegisterError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::AlreadyRegistered => {
                f.write_str("this feed id is already registered at its derived address")
            }
            Self::FeedTooLarge => f.write_str("the serialised feed does not fit an account's data"),
            Self::PairChanged => {
                f.write_str("this feed id has already published a different asset pair")
            }
            Self::FeedUndecodable => {
                f.write_str("the feed account's data is neither a feed nor a retirement")
            }
            Self::PriceAccountUndecodable => {
                f.write_str("the price account's data is not a price account")
            }
            Self::Config(err) => write!(f, "{err:?}"),
        }
    }
}
