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

    #[error(
        "gateway {0} carries a query or a fragment. A gateway is a base URL: the fetch \
         appends the data service's path to it"
    )]
    GatewayUrlNotABase(String),

    #[error("gateway {0}: api_key_file is empty, so there is no key to send")]
    GatewayKeyFileEmpty(String),

    #[error(
        "the gateway key file {path:?} could not be read: {detail}. The daemon reads it at \
         startup and every round, so this fails now rather than as a refused fetch"
    )]
    GatewayKeyUnreadable { path: String, detail: String },

    #[error(
        "the gateway key file {0:?} is readable by somebody other than its owner. Whoever can \
         read it can spend this relayer's rate limit: rotate the key, then `chmod 600`"
    )]
    GatewayKeyExposed(String),

    #[error(
        "the gateway key file {0:?} does not hold a key: one line of visible ASCII, at most \
         1024 characters"
    )]
    GatewayKeyMalformed(String),

    #[error(
        "the gateway key file {0:?} is the signing key's file. A gateway key is sent to the \
         gateway on every request; the signing key must never leave this machine"
    )]
    GatewayKeyIsSigningKey(String),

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

    #[error("poll_ms is zero, which would fetch continuously rather than on an interval")]
    ZeroPoll,

    #[error(
        "poll_ms is {poll_ms} and heartbeat_ms is {heartbeat_ms}; looking less often than the \
         heartbeat means a submission is always overdue by the time it is noticed, and \
         deviation_bps can never fire"
    )]
    PollOutlastsHeartbeat { poll_ms: u64, heartbeat_ms: u64 },

    #[error("heartbeat_ms is zero, which would submit continuously rather than on a heartbeat")]
    ZeroHeartbeat,

    #[error("timeout_ms is zero, so no gateway could ever answer in time")]
    ZeroTimeout,

    #[error("retry base_ms is zero, which would retry a failed round without pausing")]
    ZeroRetryBase,

    #[error(
        "decimals is {0}, past the largest scale the price conversion supports; above that \
         there is no canonical Q64.64 price to produce"
    )]
    DecimalsOutOfRange(u8),

    #[error(
        "the program id {0:?} is not 32 bytes of hex; no feed or price account derives from \
         it, so every round would assess nothing and back off forever"
    )]
    ProgramIdMalformed(String),

    #[error(
        "the zone id {0:?} is not 32 bytes of hex: it is what `getZoneId` answers for the \
         chain the relayer is meant to sign for"
    )]
    ZoneIdMalformed(String),

    #[error(
        "gas_limit {0} is outside 1..={max}: LEZ refuses a transaction declaring more than a \
         block may execute, and one declaring none cannot run",
        max = MAX_GAS_LIMIT
    )]
    GasLimitOutOfRange(u64),

    #[error("the signer key file path is empty, so there is no key to sign with")]
    SignerKeyFileEmpty,

    #[error(
        "the signer key file {path:?} could not be read: {detail}. The daemon reads it once \
         at startup, so this fails now rather than at the first submission"
    )]
    SignerKeyUnreadable { path: String, detail: String },

    #[error(
        "the signer key file {0:?} is readable by somebody other than its owner. A key that \
         has been readable is a key that has to be treated as disclosed: rotate it, then \
         `chmod 600`"
    )]
    SignerKeyExposed(String),

    #[error(
        "the signer key file {0:?} does not hold 64 hex characters, which is what a \
         secp256k1 private key is"
    )]
    SignerKeyMalformed(String),

    #[error(
        "the signer key file {0:?} is over a kilobyte, and a secp256k1 private key is 64 hex \
         characters; is `[signer] key_file` the key, or some other file?"
    )]
    SignerKeyTooLarge(String),

    #[error("the wallet account is empty, so there is no balance to watch")]
    WalletAccountEmpty,

    #[error(
        "the wallet account {0:?} is not 32 bytes of hex; an account id is 32 bytes, and \
         `TESTNET.md` publishes them as 64 hex characters"
    )]
    WalletAccountMalformed(String),

    #[error(
        "the sequencer {0:?} is not https, and not http on loopback; the daemon reads the \
         wallet balance from it, so a plaintext endpoint publishes which account an operator \
         watches"
    )]
    InsecureSequencer(String),

    #[error(
        "wallet critical_below is {critical_below} and warn_below is {warn_below}; a critical \
         threshold at or above the warning one means the warning can never fire on its own, \
         and the two levels exist to be reached in order"
    )]
    WalletThresholdsInverted {
        warn_below: u64,
        critical_below: u64,
    },

    #[error("wallet warn_below is zero, so no balance could ever be below it")]
    WalletWarnBelowZero,

    #[error(
        "retry max_ms is {max_ms} and base_ms is {base_ms}; a ceiling below the first wait \
         is not a ceiling"
    )]
    RetryCeilingBelowBase { base_ms: u64, max_ms: u64 },

    #[error(
        "a failed round spends up to {timeout_ms} ms timing out and then waits up to {max_ms} \
         ms, which is {poll_ms} ms or more together -- the next round would be due before \
         this one finished failing. Lower timeout_ms or [retry].max_ms, or raise \
         [triggers].poll_ms"
    )]
    RoundOutlastsPoll {
        timeout_ms: u64,
        max_ms: u64,
        poll_ms: u64,
    },

    #[error(
        "retry max_ms is {max_ms} and the poll interval is {poll_ms} ms; a back-off at least as \
         long as the heartbeat does not delay a round, it skips one, and the published price \
         ages out while the daemon waits on a gateway that is answering again. Set \
         [retry].max_ms below the heartbeat -- the default of 60000 assumes a heartbeat \
         measured in minutes"
    )]
    RetryCeilingOutlastsPoll { max_ms: u64, poll_ms: u64 },

    #[error(
        "timeout_ms is {timeout_ms} and the poll interval is {poll_ms} ms; a fetch allowed to \
         outlast the round it is for would still be running when the next one is due"
    )]
    TimeoutOutlastsPoll { timeout_ms: u64, poll_ms: u64 },

    #[error(
        "deviation_bps is {0}, and basis points are out of 10000; a threshold at or above \
         100% can never be crossed, so the deviation trigger would never fire"
    )]
    DeviationOutOfRange(u32),

    /// One of the errors above, in a feed's own triggers rather than in
    /// `[triggers]`, so the message says which feed to fix. @diogofriggo on
    /// #145.
    #[error("feed {feed}: {error}")]
    InFeed {
        feed: String,
        error: Box<ConfigError>,
    },
}

/// Where the signed packages come from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataService {
    /// The `RedStone` data service. Defaults to [`DEFAULT_DATA_SERVICE`], the
    /// one F8 names and the one `FEEDS.md` records the roster for. Configurable
    /// because the roster is a property of the service: a different service
    /// needs its own roster registered, and the default covers only this one.
    #[serde(default = "default_data_service")]
    pub name: String,
    /// Every gateway that serves `name`. Queried in parallel with first success
    /// taken (M4-03), so this is a redundancy list and not a fallback order.
    ///
    /// Each is a URL, or `{ url, api_key_file }` for a gateway that asks for a
    /// key -- which every one of `RedStone`'s has since November 2026.
    pub gateways: Vec<GatewayEntry>,
    /// The scale the service publishes values at, unless a feed overrides it.
    ///
    /// Eight for `redstone-primary-prod`, which `FEEDS.md` records alongside the
    /// roster -- but the service is configurable, so the exponent cannot be a
    /// constant. Pointed at a service that publishes at a different scale, a
    /// hard-coded eight reconstructs every value against the wrong exponent and
    /// either rejects every signature or, worse, finds a candidate that verifies
    /// at a value nobody meant. Copilot on #82.
    #[serde(default = "default_decimals")]
    pub decimals: u8,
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

/// One configured gateway: a bare URL, or a URL with the file its key is in.
///
/// A bare URL stays valid because a local test gateway asks for no key, and
/// because every configuration written before keys existed is one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum GatewayEntry {
    /// A gateway that asks for no key.
    Url(String),
    /// A gateway that is sent an `x-api-key`.
    Keyed(KeyedGateway),
}

/// A gateway and the file holding the key it asks for.
///
/// The key is in a file rather than in this configuration, so the
/// configuration can be shown, committed or pasted into an issue without
/// leaking it, and the file is held to the signing key's rule: its owner's
/// alone.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyedGateway {
    /// The gateway's base URL.
    pub url: String,
    /// The file holding its API key, one line.
    pub api_key_file: String,
}

impl GatewayEntry {
    /// The gateway's base URL.
    #[must_use]
    pub fn url(&self) -> &str {
        match self {
            Self::Url(url) | Self::Keyed(KeyedGateway { url, .. }) => url,
        }
    }

    /// The entry as log lines name it: the URL, and the key file for a keyed
    /// one, as [`crate::gateway::Gateway::name`] does, so two keys for one URL
    /// are told apart. @diogofriggo on #144.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Url(url) => url.clone(),
            Self::Keyed(keyed) => format!("{} (key {})", keyed.url, keyed.api_key_file),
        }
    }

    /// The gateway this entry names, with its key read from its file now.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] naming the file and what was wrong with it, never the
    /// key.
    pub fn read(&self) -> Result<crate::gateway::Gateway, ConfigError> {
        match self {
            Self::Url(url) => Ok(crate::gateway::Gateway::open(url.clone())),
            Self::Keyed(keyed) => kanon_chain::api_key_from_file(&keyed.api_key_file)
                .map(|key| crate::gateway::Gateway {
                    url: keyed.url.clone(),
                    key: Some(key),
                    key_file: Some(keyed.api_key_file.clone()),
                })
                .map_err(|error| match error {
                    kanon_chain::ApiKeyFileError::Unreadable { path, detail } => {
                        ConfigError::GatewayKeyUnreadable { path, detail }
                    }
                    kanon_chain::ApiKeyFileError::Exposed(path) => {
                        ConfigError::GatewayKeyExposed(path)
                    }
                    kanon_chain::ApiKeyFileError::Malformed(path) => {
                        ConfigError::GatewayKeyMalformed(path)
                    }
                }),
        }
    }
}

/// Whether two paths name one file: the same device and inode, or, where
/// either cannot be looked at, the same path as written.
fn same_file(a: &str, b: &str) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => a == b,
    }
}

/// The data service a configuration that names none fetches: `RedStone`'s
/// primary production service, F8's default.
pub const DEFAULT_DATA_SERVICE: &str = "redstone-primary-prod";

fn default_data_service() -> String {
    DEFAULT_DATA_SERVICE.to_owned()
}

/// What `redstone-primary-prod` publishes at, and what `FEEDS.md` records.
const fn default_decimals() -> u8 {
    8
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
    /// The aggregator's program account, hex, as `TESTNET.md` publishes it: on
    /// LEZ v0.3 the account its program header lives in. Not derived from a build
    /// here: the daemon submits to whatever is deployed, which is not necessarily
    /// what this checkout would compile.
    pub program_id: String,
    /// The most cycles a submission may run, for every feed. LEZ v0.3 charges
    /// gas as cycles, one for one, and refuses a transaction without a limit.
    /// When absent, each submission declares what its feed's roster needs
    /// ([`kanon_sdk::call::submission_gas`]), which is what to want: the limit
    /// is also what a block reserves for the transaction, and running out of
    /// gas is charged the whole of it.
    #[serde(default)]
    pub gas_limit: Option<u64>,
    /// The zone signatures are for, hex, as the sequencer's `getZoneId`
    /// answers it. Optional. Each signature covers the zone, and the zone is
    /// asked of the sequencer every round, so without this a sequencer that
    /// answers another chain's zone gets signatures valid there. With it, a
    /// round whose sequencer answers any other zone signs nothing
    /// (`zone_mismatch`) and fails, and enough of them stop the daemon as an
    /// endpoint refusal does. Set it on a chain that is not reset; a devnet
    /// reset is a new zone, and the daemon then stops until this is updated.
    /// QA #432.
    #[serde(default)]
    pub zone_id: Option<String>,
}

/// Whether a gateway URL is one a path can be appended to: no query and no
/// fragment, which would swallow it. Both [`RelayerConfig::parse`] and
/// [`RelayerConfig::endpoints`] hold gateways to it, one rule in one place.
/// @diogofriggo on #149.
fn is_base_url(url: &str) -> bool {
    !url.contains(['?', '#'])
}

/// The endpoints a configuration names: [`RelayerConfig::endpoints`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    /// `[chain] sequencer_url`, as written.
    pub sequencer_url: String,
    /// `[data_service] gateways`' URLs, as written, in order.
    pub gateways: Vec<String>,
}

/// The most a transaction may declare: LEZ's `MAX_GAS_EXEC`.
pub const MAX_GAS_LIMIT: u64 = 10_000_000;

impl Chain {
    /// The gas limit a submission to a feed registered with `signers` signers
    /// declares: `[chain] gas_limit` if set, otherwise what the roster needs.
    #[must_use]
    pub fn gas_limit(&self, signers: usize) -> u64 {
        self.gas_limit
            .unwrap_or_else(|| kanon_sdk::call::submission_gas(signers))
    }
}

/// When to submit, independent of what changed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Triggers {
    /// Submit at least this often, whatever the price does (M4-04).
    ///
    /// A **publish** threshold, not a poll interval. The two were one value until
    /// the submission landed, and that made `deviation_bps` dead configuration:
    /// the loop looked at prices once a heartbeat, so by the time it looked,
    /// `elapsed >= heartbeat` was always true and [`Decision::Heartbeat`] was
    /// returned before the price move was ever examined. See [`Self::poll_ms`].
    pub heartbeat_ms: u64,
    /// Submit early when the price moves this far from what is published, in basis
    /// points (M4-04).
    pub deviation_bps: u32,
    /// How often to look, or `None` to derive it.
    ///
    /// This is what paces the loop, and it is the longest a move can go unnoticed.
    /// Every other timing is derived from it rather than from the heartbeat,
    /// because the round budget has to fit the interval between rounds: a fetch
    /// and a back-off that together outlast the next poll would make the poll a
    /// fiction.
    ///
    /// Omitted, it is a quarter of the heartbeat -- the ratio the back-off ceiling
    /// already uses, so there is one fraction in this file rather than two. That
    /// costs four times the bandwidth of polling on the heartbeat, which is the
    /// price of `deviation_bps` doing anything at all; set it equal to
    /// `heartbeat_ms` to opt out and publish on the heartbeat alone.
    #[serde(default)]
    pub poll_ms: Option<u64>,
}

/// What happens after a round fails.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retry {
    /// The wait after the first failure, or `None` to derive it. Each failure
    /// after doubles it.
    #[serde(default)]
    pub base_ms: Option<u64>,
    /// The ceiling on that growth, or `None` to derive it.
    ///
    /// Derived rather than fixed for the reason the fetch timeout is: a constant
    /// minute is refused outright for any heartbeat of a minute or less, so the
    /// documented default was one such a deployment had to override before the
    /// daemon would start. @diogofriggo on #79. See [`RelayerConfig::backoff`].
    #[serde(default)]
    pub max_ms: Option<u64>,
}

/// The ceiling on a derived first wait.
const DERIVED_RETRY_BASE_CEILING_MS: u64 = 1_000;

/// The ceiling on a derived back-off ceiling.
const DERIVED_RETRY_MAX_CEILING_MS: u64 = 60_000;

/// Thresholds for the balance the daemon submits from.
///
/// Optional in full, and off when absent. There is no default, because what a
/// round spends depends on the cadence, the roster and the base fee, which move
/// independently: a number picked here would page one operator every hour and
/// never warn another. `RELAYER.md` says how to size it from the daemon's own
/// balance log. See [`crate::wallet`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wallet {
    /// The account whose balance is watched, hex, as `TESTNET.md` publishes it.
    ///
    /// Hex rather than the base58 the wire wants, because `TESTNET.md`'s address
    /// table is hex and [`Chain::program_id`] is already hex two sections above
    /// it -- one spelling per file beats one per field. [`account_bytes`] is the
    /// single place the two meet, and validation refuses anything it cannot read
    /// rather than leaving it to be discovered by a sequencer refusing every
    /// tick.
    pub account: String,
    /// Below this, an operator should top up when convenient.
    ///
    /// `u64` rather than the `u128` a LEZ balance is: TOML has no `u128`, and a
    /// threshold beyond `u64::MAX` is not a number an operator means.
    pub warn_below: u64,
    /// Below this, an operator should top up now.
    pub critical_below: u64,
}

/// Where the key that signs submissions comes from.
///
/// A path rather than the key itself, and that is the whole of the design. A
/// private key written into a configuration file reaches logs, process listings,
/// backups and anybody who can read the file the daemon was pointed at -- the
/// same argument this file already makes for refusing credentials in a URL. A
/// path is greppable, rotatable without editing the configuration, and can carry
/// permissions of its own.
///
/// Optional, and absent means the daemon does not submit. That is the default
/// and it is deliberate: a relayer that starts submitting because a dependency
/// was upgraded is worse than one that says it is not configured to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signer {
    /// The file holding the secp256k1 private key, as 64 hex characters.
    ///
    /// Read once at startup. The daemon refuses a file any other user can read,
    /// because a key that has been world-readable is a key that has to be
    /// treated as disclosed.
    pub key_file: String,
}

/// One feed to relay.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feed {
    /// The `RedStone` feed id, e.g. `BTC`. Padded into 32 bytes on chain.
    pub id: String,
    /// This feed's scale, when it differs from the service's.
    ///
    /// Per feed because ADR 17 records that `RedStone`'s feeds need not share an
    /// exponent, and the verifier's `FeedConfig` carries one each.
    #[serde(default)]
    pub decimals: Option<u8>,
    /// This feed's heartbeat, when it differs from `[triggers]`'s.
    ///
    /// Per feed because F8 asks for triggers per feed: a feed registered with a
    /// shorter window, or one consumers want fresher, needs publishing more
    /// often than the rest. See [`RelayerConfig::heartbeat_ms_for`].
    #[serde(default)]
    pub heartbeat_ms: Option<u64>,
    /// This feed's deviation threshold, when it differs from `[triggers]`'s. A
    /// volatile feed may want a wider one, a stable one a narrower one.
    #[serde(default)]
    pub deviation_bps: Option<u32>,
}

/// An operator's whole configuration, validated.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayerConfig {
    pub data_service: DataService,
    pub chain: Chain,
    pub triggers: Triggers,
    /// Optional in full, and in part: anything omitted is derived from the
    /// heartbeat by [`RelayerConfig::backoff_ms`], so it fits inside a round at
    /// every heartbeat rather than only at a realistic one.
    #[serde(default)]
    pub retry: Retry,
    /// Absent means the daemon reads and decides but never submits.
    #[serde(default)]
    pub signer: Option<Signer>,
    /// Absent means wallet monitoring is off, and the daemon says so at startup.
    #[serde(default)]
    pub wallet: Option<Wallet>,
    #[serde(default, rename = "feed")]
    pub feeds: Vec<Feed>,
}

impl RelayerConfig {
    /// The scale a feed is published at: its own, or the service's.
    #[must_use]
    pub fn decimals_for(&self, feed_id: &str) -> u8 {
        self.feeds
            .iter()
            .find(|feed| feed.id == feed_id)
            .and_then(|feed| feed.decimals)
            .unwrap_or(self.data_service.decimals)
    }

    /// The signing key, read from the file the operator named.
    ///
    /// Read on demand rather than held: a key kept in a long-lived struct is a
    /// key in every core dump and every `Debug` print of a configuration, and
    /// this is called once at startup and once per submission.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] naming the file and what was wrong with it: unreadable,
    /// readable by anyone but its owner, or not 64 hex characters.
    pub fn signing_key(&self) -> Result<Option<[u8; 32]>, ConfigError> {
        let Some(signer) = &self.signer else {
            return Ok(None);
        };

        // The reading, the `0o077` check and the trailing-newline trim are
        // `kanon_chain::key_from_file` now: `kanon submit`, `kanon register` and
        // `kanon signers` all read a key the same way, and a second copy of a
        // permission check is the last copy anyone should make.
        //
        // The variants stay this crate's. They are what `RELAYER.md` documents
        // and what the configuration tests assert on, and a shared function
        // cannot know it is being called about a `[signer]` section in a TOML
        // file -- which is the whole of what these messages tell an operator.
        kanon_chain::key_from_file(&signer.key_file)
            .map(Some)
            .map_err(|error| match error {
                kanon_chain::KeyFileError::Unreadable { path, detail } => {
                    ConfigError::SignerKeyUnreadable { path, detail }
                }
                kanon_chain::KeyFileError::Exposed(path) => ConfigError::SignerKeyExposed(path),
                kanon_chain::KeyFileError::Malformed(path) => ConfigError::SignerKeyMalformed(path),
                kanon_chain::KeyFileError::TooLarge(path) => ConfigError::SignerKeyTooLarge(path),
            })
    }

    /// The gateways to fetch from, each with its key read from its file.
    ///
    /// Read every round, so a rotated key is picked up without a restart. The
    /// daemon calls this once at startup too, so a missing or exposed file
    /// stops it there.
    ///
    /// Unlike the signing key, the last key that read is also held, for the
    /// life of the process: a round falls back to it while a rotation leaves
    /// the file unreadable (`Relayer::with_keys`, `key_fallback_window`). It
    /// said nothing long-lived carried it, which stopped being true with the
    /// fallback (QA #432).
    ///
    /// # Errors
    ///
    /// [`ConfigError`] naming the file and what was wrong with it, never the
    /// key.
    pub fn gateways(&self) -> Result<Vec<crate::gateway::Gateway>, ConfigError> {
        self.data_service
            .gateways
            .iter()
            .map(GatewayEntry::read)
            .collect()
    }

    /// How long a whole round gets: the gateways *and* the chain reads after them.
    ///
    /// Not one gateway, which is what this said while the deadline it produces
    /// covered every gateway the round tries and then the chain phase too --
    /// @diogofriggo on #84. [`crate::Relayer::round`] splits it, reserving
    /// [`crate::CHAIN_PHASE_SHARE`] of it for the chain; this is the total.
    ///
    /// The operator's value when they gave one, and otherwise half the *poll
    /// interval* capped at thirty seconds -- always inside the round it belongs
    /// to, at every poll, with no configuration required and none to get wrong.
    #[must_use]
    pub fn fetch_timeout(&self) -> std::time::Duration {
        let ms = self
            .data_service
            .timeout_ms
            .unwrap_or_else(|| (self.poll_ms() / 2).clamp(1, DERIVED_TIMEOUT_CEILING_MS));
        std::time::Duration::from_millis(ms)
    }

    /// How often the loop looks, in milliseconds.
    ///
    /// The operator's value when they gave one, and otherwise a quarter of the
    /// heartbeat. This paces the loop; `heartbeat_ms` decides when a price is due
    /// whatever it did.
    #[must_use]
    pub fn poll_ms(&self) -> u64 {
        self.triggers
            .poll_ms
            .unwrap_or_else(|| (self.shortest_heartbeat_ms() / 4).max(1))
    }

    /// The shortest heartbeat any feed runs on: `[triggers]`'s, or a feed's own
    /// when it is shorter. One loop polls every feed, so a derived poll follows
    /// the feed that needs looking at most often.
    #[must_use]
    pub fn shortest_heartbeat_ms(&self) -> u64 {
        self.feeds
            .iter()
            .filter_map(|feed| feed.heartbeat_ms)
            .fold(self.triggers.heartbeat_ms, u64::min)
    }

    /// `feed`'s heartbeat: its own when it sets one, `[triggers]`'s otherwise.
    #[must_use]
    pub fn heartbeat_ms_for(&self, feed: &Feed) -> u64 {
        feed.heartbeat_ms.unwrap_or(self.triggers.heartbeat_ms)
    }

    /// `feed`'s deviation threshold: its own when it sets one, `[triggers]`'s
    /// otherwise.
    #[must_use]
    pub fn deviation_bps_for(&self, feed: &Feed) -> u32 {
        feed.deviation_bps.unwrap_or(self.triggers.deviation_bps)
    }

    /// The oldest a published price gets before its replacement is sent, when no
    /// price moves, given that a round is already `round_age_ms` old when it is
    /// published.
    ///
    /// The heartbeat runs from the price's own timestamp, the round's slot, not
    /// from when it landed: a price published at poll `Q` is stamped about
    /// `Q - round_age`, falls due `heartbeat` after that, and is replaced at the
    /// first poll at or after, and never before the next one. So the age it
    /// reaches is `ceil((heartbeat - round_age) / poll) * poll + round_age`, at
    /// least one poll plus the round age. @diogofriggo on #120.
    #[must_use]
    pub fn worst_price_age_ms(&self, round_age_ms: u64) -> u64 {
        self.worst_age_at(self.triggers.heartbeat_ms, round_age_ms)
    }

    /// As [`Self::worst_price_age_ms`], for `feed`'s own heartbeat.
    #[must_use]
    pub fn worst_price_age_ms_for(&self, feed: &Feed, round_age_ms: u64) -> u64 {
        self.worst_age_at(self.heartbeat_ms_for(feed), round_age_ms)
    }

    fn worst_age_at(&self, heartbeat_ms: u64, round_age_ms: u64) -> u64 {
        let poll = self.poll_ms().max(1);
        let polls = heartbeat_ms
            .saturating_sub(round_age_ms)
            .div_ceil(poll)
            .max(1);
        polls.saturating_mul(poll).saturating_add(round_age_ms)
    }

    /// The back-off settings, with anything omitted derived from the heartbeat.
    ///
    /// A quarter of the heartbeat for the ceiling and a fortieth for the first
    /// wait, each capped at the constants above. Both together with the derived
    /// fetch timeout stay inside one round at every heartbeat, which is what a
    /// pair of fixed defaults could not do.
    #[must_use]
    pub fn backoff_ms(&self) -> (u64, u64) {
        let max_ms = self
            .retry
            .max_ms
            .unwrap_or_else(|| (self.poll_ms() / 4).clamp(1, DERIVED_RETRY_MAX_CEILING_MS));
        // Only a derived base is clamped to the ceiling. An operator who writes a
        // base above their own ceiling has written something contradictory, and
        // validation says so rather than silently making it consistent.
        let base_ms = self.retry.base_ms.unwrap_or_else(|| {
            (self.poll_ms() / 40)
                .clamp(1, DERIVED_RETRY_BASE_CEILING_MS)
                .min(max_ms)
        });
        (base_ms, max_ms)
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

    /// The sequencer and gateways a configuration names, and nothing else read
    /// or checked.
    ///
    /// For the module's dashboard reads, which may go only to these
    /// (logos-co/audit-reports#432, K-06). [`Self::parse`] validates the whole
    /// configuration, signing key included, so every read loaded the signing
    /// key and failed for reasons unrelated to reading: a key mid-rotation, a
    /// trigger typo. @diogofriggo on #148. No key file is opened here. Each
    /// read still applies the transport rule to what it is about to contact;
    /// a gateway with a query or a fragment is refused, as [`Self::parse`]
    /// refuses it, because the fetch appends its path to the URL as written.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Syntax`] when the text is not TOML or lacks
    /// `[chain] sequencer_url`; [`ConfigError::GatewayUrlNotABase`] as above.
    pub fn endpoints(toml_text: &str) -> Result<Endpoints, ConfigError> {
        #[derive(Deserialize)]
        struct Partial {
            data_service: PartialDataService,
            chain: PartialChain,
        }
        #[derive(Deserialize)]
        struct PartialDataService {
            #[serde(default)]
            gateways: Vec<GatewayEntry>,
        }
        #[derive(Deserialize)]
        struct PartialChain {
            sequencer_url: String,
        }

        let partial: Partial =
            toml::from_str(toml_text).map_err(|error| ConfigError::Syntax(error.to_string()))?;
        let gateways: Vec<String> = partial
            .data_service
            .gateways
            .iter()
            .map(|entry| entry.url().to_owned())
            .collect();
        if let Some(url) = gateways.iter().find(|url| !is_base_url(url)) {
            return Err(ConfigError::GatewayUrlNotABase(url.clone()));
        }
        Ok(Endpoints {
            sequencer_url: partial.chain.sequencer_url,
            gateways,
        })
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.data_service.gateways.is_empty() {
            return Err(ConfigError::NoGateways);
        }
        for gateway in &self.data_service.gateways {
            if !is_transport_secure(gateway.url()) {
                return Err(ConfigError::InsecureGateway(gateway.url().to_owned()));
            }
            // `latest_url` appends to the URL as written, so a query here
            // would swallow the path the fetch means to ask for.
            // logos-co/audit-reports#432, K-06.
            if !is_base_url(gateway.url()) {
                return Err(ConfigError::GatewayUrlNotABase(gateway.url().to_owned()));
            }
            if let GatewayEntry::Keyed(keyed) = gateway {
                if keyed.api_key_file.is_empty() {
                    return Err(ConfigError::GatewayKeyFileEmpty(keyed.url.clone()));
                }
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
        // Before anything that reads the poll: a derived poll is a quarter of the
        // shortest heartbeat, so a feed's own zero made it 1 ms and a rule about
        // the poll refused the file first, without naming the feed. @diogofriggo
        // on #145.
        if let Some(feed) = self.feeds.iter().find(|feed| feed.heartbeat_ms == Some(0)) {
            return Err(ConfigError::InFeed {
                feed: feed.id.clone(),
                error: Box::new(ConfigError::ZeroHeartbeat),
            });
        }
        if self.poll_ms() == 0 {
            return Err(ConfigError::ZeroPoll);
        }
        // Looking less often than the heartbeat makes every submission overdue by
        // the time it is noticed, and makes `deviation_bps` unreachable: `decide`
        // tests the heartbeat first, so a price move is never examined. Equal is
        // allowed and is the opt-out -- publish on the heartbeat alone.
        if self.poll_ms() > self.triggers.heartbeat_ms {
            return Err(ConfigError::PollOutlastsHeartbeat {
                poll_ms: self.poll_ms(),
                heartbeat_ms: self.triggers.heartbeat_ms,
            });
        }
        // Only a value the operator wrote is checked. A derived one is a function
        // of the heartbeat and cannot break the rule.
        if let Some(timeout_ms) = self.data_service.timeout_ms {
            if timeout_ms == 0 {
                return Err(ConfigError::ZeroTimeout);
            }
            if timeout_ms >= self.poll_ms() {
                return Err(ConfigError::TimeoutOutlastsPoll {
                    timeout_ms,
                    poll_ms: self.poll_ms(),
                });
            }
        }
        // Bounded by what the price conversion supports, not by what a `u128` can
        // parse. `Value::to_q64_64` has a table up to `MAX_DECIMALS` and answers
        // `None` above it, so a scale past that produces no canonical price at
        // all -- and zero is perfectly valid, for a feed published in whole units.
        // Copilot on #82 caught the check being wrong in both directions.
        for decimals in std::iter::once(self.data_service.decimals)
            .chain(self.feeds.iter().filter_map(|feed| feed.decimals))
        {
            if decimals > verifier_core::value::MAX_DECIMALS {
                return Err(ConfigError::DecimalsOutOfRange(decimals));
            }
        }
        // Checked at load for the reason the signer key is: a typo here parses
        // fine, the daemon comes up looking healthy, and then every round returns
        // before the assessment loop -- `assessed == 0`, so the round counts as
        // failed and backs off, with `Verdict::Weather` so `refused_in_a_row`
        // never rises and it never stops. Silent, permanent and indefinite.
        // `RELAYER.md` already said this was refused at load; @diogofriggo on #84
        // noticed it was not.
        if crate::submit::program_id(&self.chain.program_id).is_none() {
            return Err(ConfigError::ProgramIdMalformed(
                self.chain.program_id.clone(),
            ));
        }
        if let Some(zone) = self
            .chain
            .zone_id
            .as_ref()
            .filter(|zone| kanon_chain::account_bytes(zone).is_none())
        {
            return Err(ConfigError::ZoneIdMalformed(zone.clone()));
        }
        // At load, for the reason `program_id` is: a limit above the cap is
        // refused at the door on every submission, and one of zero runs nothing,
        // and either way the daemon would look healthy while publishing nothing.
        if let Some(gas_limit) = self
            .chain
            .gas_limit
            .filter(|g| !(1..=MAX_GAS_LIMIT).contains(g))
        {
            return Err(ConfigError::GasLimitOutOfRange(gas_limit));
        }
        if let Some(signer) = &self.signer {
            if signer.key_file.is_empty() {
                return Err(ConfigError::SignerKeyFileEmpty);
            }
            // Read and checked here rather than at the first submission, for the
            // reason every other rule in this function is: a daemon that comes up
            // and then cannot sign is a daemon that looks healthy while
            // publishing nothing.
            self.signing_key()?;
            // A gateway key is sent as `x-api-key` on every request, so a
            // configuration naming the signing key's file as one sends the
            // signing key to the gateway. It passes the key reader: 64 hex
            // characters at mode 0600 is one line of visible ASCII.
            // logos-co/audit-reports#432, K-01. Compared as files, so a symlink
            // or a second hard link to it is the same file.
            for gateway in &self.data_service.gateways {
                if let GatewayEntry::Keyed(keyed) = gateway {
                    if same_file(&keyed.api_key_file, &signer.key_file) {
                        return Err(ConfigError::GatewayKeyIsSigningKey(
                            keyed.api_key_file.clone(),
                        ));
                    }
                }
            }
        }
        if !is_transport_secure(&self.chain.sequencer_url) {
            return Err(ConfigError::InsecureSequencer(
                self.chain.sequencer_url.clone(),
            ));
        }
        if let Some(wallet) = &self.wallet {
            if wallet.account.is_empty() {
                return Err(ConfigError::WalletAccountEmpty);
            }
            // Checked here rather than at the first read, because a daemon that
            // accepted an unreadable address would come up, look monitored, and
            // then log a refusal from the sequencer every tick forever. The
            // configuration is validated before any network access precisely so
            // that class of error costs a message instead.
            if account_bytes(&wallet.account).is_none() {
                return Err(ConfigError::WalletAccountMalformed(wallet.account.clone()));
            }
            if wallet.warn_below == 0 {
                return Err(ConfigError::WalletWarnBelowZero);
            }
            if wallet.critical_below >= wallet.warn_below {
                return Err(ConfigError::WalletThresholdsInverted {
                    warn_below: wallet.warn_below,
                    critical_below: wallet.critical_below,
                });
            }
        }
        if let Some(base_ms) = self.retry.base_ms {
            if base_ms == 0 {
                return Err(ConfigError::ZeroRetryBase);
            }
        }
        let (base_ms, max_ms) = self.backoff_ms();
        if max_ms < base_ms {
            return Err(ConfigError::RetryCeilingBelowBase { base_ms, max_ms });
        }
        if self.retry.max_ms.is_some() && max_ms >= self.poll_ms() {
            return Err(ConfigError::RetryCeilingOutlastsPoll {
                max_ms,
                poll_ms: self.poll_ms(),
            });
        }

        // The sum is what actually competes with the *poll* interval, which is
        // what paces the loop. Each rule above refuses a value that alone could
        // outlast a round, on the argument that work still running when the next
        // round is due is a skipped round -- but a failed round spends the timeout
        // failing and *then* waits the back-off, so two values each just inside
        // the interval add to nearly twice it. @diogofriggo on #79, measured
        // against the heartbeat until the poll interval became its own value.
        let timeout_ms = u64::try_from(self.fetch_timeout().as_millis()).unwrap_or(u64::MAX);
        let spent = timeout_ms.saturating_add(max_ms);
        if spent >= self.poll_ms() {
            return Err(ConfigError::RoundOutlastsPoll {
                timeout_ms,
                max_ms,
                poll_ms: self.poll_ms(),
            });
        }
        if self.triggers.deviation_bps == 0 || self.triggers.deviation_bps >= 10_000 {
            return Err(ConfigError::DeviationOutOfRange(
                self.triggers.deviation_bps,
            ));
        }
        // A feed's own triggers are held to the rules `[triggers]`'s are. The
        // poll is one for every feed, so it has to fit inside each heartbeat.
        for feed in &self.feeds {
            let in_feed = |error| ConfigError::InFeed {
                feed: feed.id.clone(),
                error: Box::new(error),
            };
            // Not zero: checked above, before the poll was derived from it.
            let heartbeat_ms = self.heartbeat_ms_for(feed);
            if self.poll_ms() > heartbeat_ms {
                return Err(in_feed(ConfigError::PollOutlastsHeartbeat {
                    poll_ms: self.poll_ms(),
                    heartbeat_ms,
                }));
            }
            let deviation_bps = self.deviation_bps_for(feed);
            if deviation_bps == 0 || deviation_bps >= 10_000 {
                return Err(in_feed(ConfigError::DeviationOutOfRange(deviation_bps)));
            }
        }

        Ok(())
    }
}

/// An account id, from the hex an operator writes to the 32 bytes the chain uses.
///
/// Re-exported from `kanon-chain`, which is where the wire spelling lives now
/// that the CLI needs it too.
pub use kanon_chain::account_bytes;

/// Whether an endpoint URL is one we will talk to.
///
/// Re-exported from `kanon-chain`, which is where the transport rule lives now
/// that the CLI points at a sequencer too. @diogofriggo on #85: the extraction
/// moved the transport and left its policy behind.
pub use kanon_chain::is_transport_secure;
