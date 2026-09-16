//! What an operator configures, and what the daemon refuses to start without.
//!
//! F8 asks for a "configurable data service and feeds", so the gateways and the
//! feed set are operator input rather than constants. TOML because a human edits
//! this file, and `deny_unknown_fields` because a typo in an operator's config is
//! a silent misconfiguration otherwise -- a misspelled `heartbeat_ms` would leave
//! the default in place and the daemon would look like it was working.
//!
//! Everything here is validated at load, before any network or chain access, so
//! a bad config fails at startup with a reason rather than at the first tick.

use serde::Deserialize;

/// Why a configuration was refused.
///
/// One variant per rule, carrying what was wrong, because an operator reads this
/// off a terminal at three in the morning and "invalid config" is not a fix.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("the config is not valid TOML: {0}")]
    Syntax(String),

    #[error("no gateways: the data service needs at least one URL to fetch from")]
    NoGateways,

    #[error(
        "gateway {0} is not https. The packages are signed, so TLS is not what makes them \
         trustworthy -- but a plaintext gateway tells the network which feeds this relayer \
         watches, and lets anyone on the path withhold a round silently. Use https, or \
         http://127.0.0.1 for a local test gateway."
    )]
    InsecureGateway(String),

    #[error("no feeds: the relayer would start and have nothing to relay")]
    NoFeeds,

    #[error("feed {0} is configured twice, so one of the two would silently win")]
    DuplicateFeed(String),

    #[error("feed id {0:?} is empty")]
    EmptyFeedId(String),

    #[error(
        "feed id {0:?} is {1} bytes; a feed id is padded into 32 bytes on chain, so a longer \
         one cannot be registered and would never match an account"
    )]
    FeedIdTooLong(String, usize),

    #[error("heartbeat_ms is zero, which would submit continuously rather than on a heartbeat")]
    ZeroHeartbeat,

    #[error("timeout_ms is zero, so no gateway could ever answer in time")]
    ZeroTimeout,

    #[error(
        "timeout_ms is {timeout_ms} and heartbeat_ms is {heartbeat_ms}; a fetch allowed to \
         outlast the round it is for would still be running when the next one is due"
    )]
    TimeoutOutlastsHeartbeat { timeout_ms: u64, heartbeat_ms: u64 },

    #[error(
        "deviation_bps is {0}, and basis points are out of 10000; a threshold at or above \
         100% can never be crossed, so the deviation trigger would never fire"
    )]
    DeviationOutOfRange(u32),
}

/// Where the signed packages come from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataService {
    /// The `RedStone` data service, e.g. `redstone-primary-prod`. Named rather than
    /// assumed because `FEEDS.md` records the roster as a property of the service.
    pub name: String,
    /// Every gateway that serves `name`. Queried in parallel with first success
    /// taken (M4-03), so this is a redundancy list and not a fallback order.
    pub gateways: Vec<String>,
    /// How long one gateway gets to answer, or `None` to derive it.
    ///
    /// Optional because an operator has no way to pick it on day one -- but never
    /// absent in effect: `reqwest` applies no timeout of its own, so a gateway
    /// that accepts and then goes quiet would hold a round open indefinitely and
    /// the daemon would look alive while publishing nothing.
    ///
    /// Omitted, it is *derived from the heartbeat* rather than fixed. A constant
    /// thirty seconds could not be used at all with a heartbeat of thirty seconds
    /// or less, because validation refuses a timeout that could outlast the round
    /// it is for -- so the documented default was one such a deployment had to
    /// override before the daemon would start. @diogofriggo raised that on #77.
    /// See [`RelayerConfig::fetch_timeout`].
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// The ceiling on a derived timeout: long enough for a 1.8 MB response over a
/// slow link, and not worth exceeding however long the heartbeat is.
const DERIVED_TIMEOUT_CEILING_MS: u64 = 30_000;

/// The chain half: where submissions go.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chain {
    /// The sequencer's JSON-RPC endpoint.
    pub sequencer_url: String,
    /// The aggregator's program id, hex, as `TESTNET.md` publishes it. Not derived
    /// from a build here: the daemon submits to whatever is deployed, which is not
    /// necessarily what this checkout would compile.
    pub program_id: String,
}

/// When to submit, independent of what changed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Triggers {
    /// Submit at least this often, whatever the price does (M4-04).
    pub heartbeat_ms: u64,
    /// Submit early when the price moves this far from what is published, in basis
    /// points (M4-04).
    pub deviation_bps: u32,
}

/// One feed to relay.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feed {
    /// The `RedStone` feed id, e.g. `BTC`. Padded into 32 bytes on chain.
    pub id: String,
}

/// An operator's whole configuration, validated.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayerConfig {
    pub data_service: DataService,
    pub chain: Chain,
    pub triggers: Triggers,
    #[serde(default, rename = "feed")]
    pub feeds: Vec<Feed>,
}

impl RelayerConfig {
    /// How long one gateway gets to answer.
    ///
    /// The operator's value when they gave one, and otherwise half the heartbeat
    /// capped at thirty seconds -- always inside the round it belongs to, at every
    /// heartbeat, with no configuration required and none to get wrong.
    #[must_use]
    pub fn fetch_timeout(&self) -> std::time::Duration {
        let ms = self.data_service.timeout_ms.unwrap_or_else(|| {
            (self.triggers.heartbeat_ms / 2).clamp(1, DERIVED_TIMEOUT_CEILING_MS)
        });
        std::time::Duration::from_millis(ms)
    }

    /// Parses and validates, in that order.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] naming the one rule that was broken.
    pub fn parse(toml_text: &str) -> Result<Self, ConfigError> {
        let config: Self =
            toml::from_str(toml_text).map_err(|error| ConfigError::Syntax(error.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.data_service.gateways.is_empty() {
            return Err(ConfigError::NoGateways);
        }
        for gateway in &self.data_service.gateways {
            if !is_transport_secure(gateway) {
                return Err(ConfigError::InsecureGateway(gateway.clone()));
            }
        }

        if self.feeds.is_empty() {
            return Err(ConfigError::NoFeeds);
        }
        let mut seen: Vec<&str> = Vec::with_capacity(self.feeds.len());
        for feed in &self.feeds {
            if feed.id.is_empty() {
                return Err(ConfigError::EmptyFeedId(feed.id.clone()));
            }
            if feed.id.len() > 32 {
                return Err(ConfigError::FeedIdTooLong(feed.id.clone(), feed.id.len()));
            }
            if seen.contains(&feed.id.as_str()) {
                return Err(ConfigError::DuplicateFeed(feed.id.clone()));
            }
            seen.push(&feed.id);
        }

        if self.triggers.heartbeat_ms == 0 {
            return Err(ConfigError::ZeroHeartbeat);
        }
        // Only a value the operator wrote is checked. A derived one is a function
        // of the heartbeat and cannot break the rule.
        if let Some(timeout_ms) = self.data_service.timeout_ms {
            if timeout_ms == 0 {
                return Err(ConfigError::ZeroTimeout);
            }
            if timeout_ms >= self.triggers.heartbeat_ms {
                return Err(ConfigError::TimeoutOutlastsHeartbeat {
                    timeout_ms,
                    heartbeat_ms: self.triggers.heartbeat_ms,
                });
            }
        }
        if self.triggers.deviation_bps == 0 || self.triggers.deviation_bps >= 10_000 {
            return Err(ConfigError::DeviationOutOfRange(
                self.triggers.deviation_bps,
            ));
        }

        Ok(())
    }
}

/// Whether a gateway URL is one we will fetch from.
///
/// `https` anywhere, or `http` on loopback only. The loopback exemption is what
/// lets the end-to-end tests stand up a gateway without a certificate; it is
/// deliberately loopback and not "any private address", because the second is a
/// rule nobody can check at a glance.
fn is_transport_secure(gateway: &str) -> bool {
    if gateway.starts_with("https://") {
        return true;
    }
    let Some(rest) = gateway.strip_prefix("http://") else {
        return false;
    };
    // The host ends at the first `:`, `/`, `?` or `#`; anything else after the
    // loopback name makes it a different host entirely. Prefix-matching alone
    // accepted `http://127.0.0.1.evil.tld` and `http://localhost.attacker.com`,
    // which are not loopback and would have been fetched in plaintext.
    // @diogofriggo on #77.
    // An IPv6 literal is bracketed and full of colons, so it is taken whole before
    // the port separator is looked for at all.
    let host = if let Some(after) = rest.strip_prefix('[') {
        match after.split_once(']') {
            Some((inside, _)) => return inside == "::1",
            None => return false,
        }
    } else {
        rest.split([':', '/', '?', '#']).next().unwrap_or("")
    };
    host == "127.0.0.1" || host == "localhost"
}
