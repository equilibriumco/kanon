//! Headless RedStone-to-LEZ relayer.
//!
//! The work lives here rather than in `main.rs` because the daemon is one of two
//! shells over it: F8 asks for "a Logos module **with** a Logos Core headless
//! daemon", and a Logos Core module is a `cdylib` built from a Rust crate beside
//! a LIDL interface (`logos-co/logos-chat-module` is the template). Both shells
//! are thin over this library, so packaging the module later is packaging rather
//! than a rewrite.
//!
//! # What is here, and what is not
//!
//! M4-01 is the skeleton: the configuration an operator supplies, and the daemon
//! lifecycle -- start, tick, stop on a signal without losing work. That last part
//! is the half worth having early, because "clean shutdown" (M4-08) is a property
//! of the loop's shape and is expensive to retrofit onto a loop that cannot be
//! interrupted.
//!
//! # What is here
//!
//! The module list below is the inventory; `TRACEABILITY.md` maps each task to
//! the requirement it serves and is the thing that is actually checked. An
//! in-prose "not here yet" list used to live here and went stale three pull
//! requests running, so it is gone rather than corrected a fourth time --
//! @diogofriggo's suggestion on #79.
//!
//! The tick reads the wallet balance, when an operator configured thresholds,
//! and runs a round beside it: fetch the gateways and reconstruct the exact
//! values their signatures cover. **It neither decides nor submits.** Deciding
//! needs the feed and price accounts, submitting needs a transaction, and no task
//! in the plan defines either -- so a round ends at a reconstructed package and a
//! log line saying what is missing. That is the entire gap between this and a
//! working relayer, and an earlier version of this paragraph claimed the round
//! decided, which Copilot checked against the code on #82 and found false.
#![forbid(unsafe_code)]

pub mod config;
pub mod gateway;
pub mod reject;
pub mod retry;
pub mod triggers;
pub mod wallet;

use std::future::Future;

pub use kanon_chain::{account_bytes, RpcError};

/// This library's version, as its manifest declares it.
///
/// Public so a host embedding the relayer can say which one it embeds: the
/// Logos Core module (`kanon-module/`) reports it through its contract, and a
/// version that came from the embedder's own manifest would describe the
/// wrapper rather than the relayer inside it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use config::{
    ConfigError, Endpoints, GatewayEntry, KeyedGateway, RelayerConfig, DEFAULT_DATA_SERVICE,
};
pub use gateway::{
    Answered, FetchError, Gateway, PackageError, Reconstructed, RoundFailed, SignedPackage,
};
/// The sequencer transport, shared with the CLI rather than written twice.
pub use kanon_chain::{self as chain, submit};
pub use reject::Reason;
pub use retry::{Backoff, Jitter, Streak};
pub use triggers::{Decision, Published, Triggers, Q64};
pub use wallet::Level;

/// What one round did.
///
/// Returned from [`Relayer::round`] so the loop can count and a test can assert,
/// rather than only appearing in a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RoundOutcome {
    /// Feeds whose packages reconstructed and were assessed.
    pub assessed: usize,
    /// Feeds a trigger said to submit.
    pub due: usize,
    /// Whether the fetch itself failed, so nothing could be assessed.
    pub fetch_failed: bool,
    /// Due feeds left unsent because no gateway served a round the chain
    /// would take: none complete, none newer than the published one, or none
    /// that verifies against the registration and the chain's clock.
    pub unusable: usize,
    /// Whether a submission was due and the sequencer answered a zone other
    /// than `[chain] zone_id`. Nothing can be sent to it, and nothing will
    /// change that but the configuration: see [`Verdict::EndpointRefused`].
    pub wrong_zone: bool,
    /// What kind of failure this was, and therefore what to do about it.
    pub verdict: Verdict,
}

/// Why a round failed, at the resolution the response turns on.
///
/// A single `transient` flag was too coarse, and the way it was too coarse ended
/// the process. `reject::Reason` declares both a 403 from a gateway and a package
/// no candidate verifies "permanent", which is true of each in its own terms --
/// but they are permanent about different things, and only one of them is about
/// anything an operator can fix. @diogofriggo on #82.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Verdict {
    /// Nothing went wrong, or nothing a retry will not clear.
    #[default]
    Weather,

    /// The data served this round cannot be used.
    ///
    /// Permanent about *this round's bytes* and about nothing else. The next
    /// round is new data: a rendering the scaler cannot read, or a signature no
    /// candidate matches, is a property of what the service published this
    /// minute. The live service already serves `1e-7` for `MOG` and `SWELL/ETH`,
    /// which `scale_decimal` refuses -- so a daemon that exited over this would
    /// exit because `RedStone` used exponent notation, which is not a
    /// misconfiguration anybody can act on.
    DataUnusable,

    /// The endpoint refused, for a reason no retry can change.
    ///
    /// Permanent about the *configuration*: a wrong URL, a revoked credential, a
    /// path that no longer exists -- or a sequencer answering a zone other than
    /// `[chain] zone_id`, which after a devnet reset it does every round until
    /// the configuration is updated. Counted a failure and not a skipped feed,
    /// because a daemon that skipped it reported healthy rounds while
    /// publishing nothing. @diogofriggo on #149. This is the one worth stopping for, because
    /// stopping is what surfaces it -- and even here not on the first round. See
    /// [`REFUSALS_BEFORE_STOPPING`].
    EndpointRefused,
}

impl Verdict {
    /// The stable code, emitted as a field beside the round's other reasons.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Weather => "weather",
            Self::DataUnusable => "data_unusable",
            Self::EndpointRefused => "endpoint_refused",
        }
    }

    /// Whether retrying this round could ever produce a different answer.
    ///
    /// `DataUnusable` says yes, and that is the whole distinction: the retry is
    /// against data that will have moved on, not against the same bytes.
    #[must_use]
    pub const fn is_transient(self) -> bool {
        !matches!(self, Self::EndpointRefused)
    }
}

impl RoundOutcome {
    /// Whether this round is one to back off from.
    ///
    /// A fetch that failed, **or** a round that assessed nothing. The second was
    /// the one worth stating when it was added: a gateway answering `{}` is a
    /// successful HTTP request that produced no price, and counting it as a good
    /// round clears an outage streak on data that never arrived -- missing data
    /// masquerading as recovery. Copilot on #82.
    ///
    /// It is **unreachable now**, and the honest note is worth more than the
    /// guard. The loop breaks only when a configured feed is present in
    /// `reconstructed.kept`, and the assessment loop counts exactly those feeds,
    /// so a round returning without `fetch_failed` has `assessed >= 1`. The
    /// `{}`-answering gateway is caught upstream instead: it disqualifies itself
    /// with `gateway_served_no_usable_feed` and the round leaves through the
    /// empty-gateway-list exit with `fetch_failed` set. The condition stays as a
    /// second line of defence against a future caller that assesses feeds some
    /// other way, but nothing today reaches it -- @diogofriggo on #82 noticed the
    /// comment describing a guard that was doing nothing.
    ///
    /// A round whose every due feed was [`Self::unusable`] failed too. It sent
    /// nothing and published nothing, and counting it good was how a gateway
    /// stuck on an old round kept the daemon reporting healthy rounds, with no
    /// back-off, while the feed went stale (logos-co/audit-reports#432, K-02).
    ///
    /// So did a round whose sequencer answered the wrong zone, for the same
    /// reason. See [`Self::wrong_zone`].
    #[must_use]
    pub const fn failed(self) -> bool {
        self.fetch_failed
            || self.assessed == 0
            || (self.due > 0 && self.unusable >= self.due)
            || self.wrong_zone
    }
}

/// One round of [`Relayer::run_observed`], as it completes.
///
/// Borrowed rather than owned: an observer that wants to keep it copies what it
/// needs, and one that only forwards it -- the Logos module turning it into an
/// event -- costs the loop no allocation.
#[derive(Debug, Clone, Copy)]
pub struct Tick<'a> {
    /// Which round this was, counting from one, as [`RunOutcome::ticks`] counts.
    pub number: u64,
    /// What the round did.
    pub outcome: &'a RoundOutcome,
    /// Consecutive failed rounds after this one: zero if it succeeded.
    pub failures: u32,
}

/// How a run ended, and what it did.
///
/// Returned rather than logged so a test can assert the loop stopped because it
/// was asked to, and not because it fell out of its own accord. A daemon that
/// exits quietly on its own is the failure mode this type exists to make visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOutcome {
    /// Ticks **completed** before the shutdown signal arrived.
    ///
    /// A tick abandoned part-way is not one of them. The counter used to be
    /// raised on entry, so a stop arriving while the sequencer was slow reported
    /// work the daemon had just thrown away -- and nothing had been logged for
    /// it either. Copilot on #81.
    pub ticks: u64,
    /// Whether the loop stopped because it was asked to.
    pub stopped_on_request: bool,
    /// Consecutive failed rounds at the moment it stopped.
    ///
    /// Not persisted anywhere, and deliberately: see [`Relayer::run`] on why a
    /// restart is allowed to forget it.
    pub failures: u32,

    /// Whether the run ended because the endpoints refused.
    ///
    /// Carried so `main` can report it as its own exit code rather than as the
    /// generic failure. The two are not alike to a supervisor: a daemon that fell
    /// out of its loop should be restarted, and a daemon that concluded its
    /// gateway URLs are wrong should not -- restarting walks it into the same
    /// refusal, a heartbeat later, forever. @diogofriggo on #83, where the
    /// operator documentation described this condition as a configuration error
    /// while the process reported the restart-me code.
    pub endpoints_refused: bool,
}

/// The price a round would submit, as the account stores it.
///
/// The median across the packages, which is what `verifier-core` computes on the
/// chain side and so what the published value will be. Taken here from the values
/// this round already recovered rather than by verifying the payload again: the
/// program does the authoritative verification, and what a trigger needs is
/// whether the number moved.
///
/// Only the points for this feed count. A package may carry several, and a
/// package filed under BTC may mention ETH.
fn candidate_price(
    packages: &[gateway::SignedPackage],
    feed_id: &str,
    decimals: u8,
) -> Option<triggers::Q64> {
    let mut values: Vec<verifier_core::Value> = packages
        .iter()
        .flat_map(|package| package.points.iter())
        .filter(|(point, _)| point == feed_id)
        .filter_map(|(_, value)| verifier_core::Value::from_be_slice(value))
        .collect();

    verifier_core::value::median(&mut values)?
        .to_q64_64(decimals)
        .map(triggers::Q64::from_q64_64)
}

/// A signer address as an operator compares it against `FEEDS.md`: `0x` and
/// forty lower-case hex digits.
fn address_hex(address: &[u8; 20]) -> String {
    format!("0x{}", chain::hex(address))
}

/// What is left of the round's budget, or `None` when it is spent.
///
/// The gateway loop has been bounded by one deadline since the fallback was
/// added; the chain phase was not, and that made `RoundOutlastsPoll` promise a
/// bound validation could no longer provide. With F feeds the round could spend
/// `2 + 2F` timeouts inside an interval budgeted one. @diogofriggo on #84.
fn remaining(deadline: tokio::time::Instant) -> Option<std::time::Duration> {
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    (!left.is_zero()).then_some(left)
}

/// `duration` in whole milliseconds, for a log field.
fn millis(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// What the round knows about the signer.
///
/// Four states, and the first is why: `Unknown` means nothing has been looked at
/// yet. Establishing a signer costs a key file read, a secp256k1 derivation and
/// a sequencer round trip, and most rounds have nothing due -- so it happens on
/// the first feed that needs it rather than at the top of every round, which at
/// four polls per heartbeat is four times the saving it used to be.
/// @diogofriggo on #84.
///
/// The other three are separate because an operator acts differently on each:
/// nothing to submit with, a sequencer that would not say, and a signer ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signing {
    /// Not established yet, because no feed has been due.
    Unknown,
    /// No `[signer]` section. The default, and not a fault.
    NotConfigured,
    /// A signer is configured and could not be made ready, and which read
    /// stopped it: the per-feed line names it, because it is the line
    /// `RELAYER.md` sends the operator to. @diogofriggo on #141.
    Unavailable(Unready),
    /// The key, the next nonce to sign with, and the zone to sign for.
    ///
    /// All carried so none is redone per feed: the key was read and the
    /// account derived once already, and re-reading the file per due feed is a
    /// `stat`, a read and a hex decode for an answer that cannot have changed
    /// mid-round. The zone is asked for once a round rather than once at
    /// startup, so a chain recreated under a running daemon is signed for as it
    /// now is rather than refused without a reason (`kanon_chain::zone_id`).
    Ready {
        key: [u8; 32],
        nonce: u128,
        zone: [u8; 32],
    },
}

/// Which part of a signer could not be established this round.
///
/// Separate codes because they point at different faults: an unreadable key or
/// nonce is the operator's file or the signer's account, a missing zone is a
/// sequencer that does not answer `getZoneId` -- one older than LEZ v0.4.1, or
/// not the chain configured -- and would stop every submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unready {
    /// The key, its account or its nonce.
    Nonce,
    /// The zone every signature is bound to.
    Zone,
    /// The sequencer answered a zone other than the configured one.
    ZoneMismatch,
}

impl Unready {
    fn code(self) -> &'static str {
        match self {
            Self::Nonce => "no_nonce_this_round",
            Self::Zone => "no_zone_this_round",
            Self::ZoneMismatch => "zone_mismatch",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Nonce => {
                "a submission is due and the signer's nonce is unknown, so nothing was sent"
            }
            Self::Zone => {
                "a submission is due and the chain's zone is unknown, so nothing was signed or sent"
            }
            Self::ZoneMismatch => {
                "a submission is due and the sequencer's zone is not the configured one, so \
                 nothing was signed or sent"
            }
        }
    }
}

/// Why a feed's published price could not be established.
///
/// Two causes with one consequence -- the feed is skipped -- and separate codes,
/// because an operator acts differently: a read that failed is the sequencer,
/// and an account that will not decode is the program schema or somebody else's
/// account at that address.
#[derive(Debug, thiserror::Error)]
enum PublishedError {
    #[error("{0}")]
    Read(#[from] RpcError),

    #[error("the price account holds bytes that are not a price account: {0}")]
    Undecodable(String),
}

impl PublishedError {
    fn code(&self) -> &'static str {
        match self {
            Self::Read(error) => error.code(),
            Self::Undecodable(_) => "price_account_undecodable",
        }
    }
}

/// One feed's submission, as the round assembled it.
///
/// A struct rather than six parameters, which is the shape clippy asks for and
/// also the shape that stops `feed` and `feed_id` -- a label and 32 bytes of the
/// same name -- being passed in the wrong order.
struct Due<'a> {
    feed: &'a str,
    /// The feed as the chain stores it, which the submission carries: the
    /// program verifies against it and refuses one that is not what is stored.
    registration: aggregator_program::FeedAccount,
    packages: &'a [gateway::SignedPackage],
    decision: triggers::Decision,
    /// The signing key, read once for the round rather than once per feed.
    key: [u8; 32],
    nonce: u128,
    /// The chain's zone, which the signature is bound to.
    zone: [u8; 32],
}

/// Why a due feed's round was not sent: the chain would have refused it, and
/// charged for the refusal. See [`Relayer::usable_round`].
#[derive(Debug, thiserror::Error)]
enum UnusableRound {
    #[error("no round was signed by as many of the roster as the threshold asks")]
    NoCompleteRound,
    #[error("the newest complete round ({round_ms}) is not newer than the published one ({published_ms})")]
    NotNewer { round_ms: u64, published_ms: u64 },
    #[error("the round does not verify (the chain's code {code}): {detail}")]
    Unverifiable { code: u32, detail: String },
}

impl UnusableRound {
    /// The `reason` field each is logged under, documented in `RELAYER.md`.
    const fn code(&self) -> &'static str {
        match self {
            Self::NoCompleteRound => "no_complete_round",
            Self::NotNewer { .. } => "round_not_newer",
            Self::Unverifiable { .. } => "round_unverifiable",
        }
    }
}

/// The fraction of a round's budget the chain phase is guaranteed.
///
/// Four, so a quarter. The gateway phase may spend the other three quarters and
/// no more, whatever it does with them -- which is the point: before this the
/// gateway phase could spend the whole budget and the chain reads that follow it
/// inherited an exhausted deadline. See the split in [`Relayer::round`].
///
/// A quarter rather than a half because the two phases are not the same size. The
/// gateway budget is sized for a 1.8 MB body over a slow link; the chain phase is
/// a handful of JSON-RPC calls whose answers are a number each. At the shipped
/// example's 30 s that leaves 22.5 s for the body and 7.5 s for the calls.
const CHAIN_PHASE_SHARE: u32 = 4;

/// Consecutive endpoint-refusing rounds before the daemon stops itself.
///
/// Not one, and that is the whole point. The shipped example configures two
/// gateways at the same provider -- same WAF, same DNS zone -- so a bot-challenge
/// 403, a 404 during a path change, or a redirect into a captive portal reaches
/// both at once. That is *one* event, not two independent ones, and on the first
/// round it is indistinguishable from the wrong-URL case that stopping exists to
/// surface. The daemon would exit, the supervisor would restart it into the same
/// 403, and prices would stop -- the outcome the forever-retry was rejected for,
/// arrived at from the other side. @diogofriggo on #82.
///
/// A count alone does not span any real time, though. The derived back-off
/// starts at a fortieth of the poll and is capped at a quarter of it, so on a
/// 60 s heartbeat three refused rounds take about a second, and a challenge on
/// every gateway stopped the daemon almost at once. @diogofriggo on #145. So
/// the refusals must also have lasted [`Relayer::refusal_window`], one
/// heartbeat, before the daemon stops: see there.
const REFUSALS_BEFORE_STOPPING: u32 = 3;

/// What a submission is allowed for getting from due to in a block, against a
/// feed's window: two blocks of a v0.3 sequencer, which lands one every ten to
/// fifteen seconds. Inclusion only: how old the round already is when it is
/// published is [`ROUND_AGE_MS`], counted separately.
pub const INCLUSION_ALLOWANCE_MS: u64 = 30_000;

/// How old a round can already be when the relayer publishes it, against its
/// own slot: a gateway first serves a round up to about ten seconds after its
/// slot (10.1 s the oldest measured, `FEEDS.md`, *How old a round is when it is
/// served*), and it stays the newest for the ten seconds until the next one.
/// The price account carries the slot, so the window starts that much before
/// the submission is even sent. @diogofriggo on #120.
///
/// Ten seconds is the nominal interval, deliberately, not the worst `FEEDS.md`
/// records: a skipped round stays the newest for twenty or thirty. The skips
/// were measured on gateway 1 alone, gateway 2 served every round in the same
/// capture, and the relayer races both, so most of them are one gateway's rather
/// than RedStone's; how many are upstream's is unmeasured. One upstream skip
/// adds ten seconds, which the defaults' ten seconds of margin absorb exactly;
/// two put a heartbeat ten seconds past the window, and `kanon freshness`, which
/// warns at thirty seconds left, is what catches it. @diogofriggo on #122.
pub const ROUND_AGE_MS: u64 = 20_000;

/// The daemon, holding what an operator configured.
#[derive(Debug)]
pub struct Relayer {
    config: RelayerConfig,
    /// `[chain] zone_id`, decoded once: the configuration has validated it.
    zone: Option<[u8; 32]>,
    /// Each gateway entry's key as the rounds have read it, by its position in
    /// the configuration, for a round whose re-read fails. See
    /// [`Self::round_gateways`].
    keys: std::sync::Mutex<Vec<KeyRead>>,
}

/// One gateway entry's key, as the rounds have read it.
#[derive(Debug, Clone, Default)]
struct KeyRead {
    /// The gateway as last read cleanly, key included.
    good: Option<gateway::Gateway>,
    /// When re-reads started failing, if they have; cleared by a clean read.
    ///
    /// `std`'s clock, not tokio's: the module's dry run asks for the keys from
    /// a synchronous call with no runtime in context. @diogofriggo on #146.
    failing_since: Option<std::time::Instant>,
}

/// The longest a key file that stopped reading has its last good key sent,
/// whatever the poll: a rotation takes seconds. See
/// [`Relayer::key_fallback_window`].
pub const KEY_FALLBACK_CAP: std::time::Duration = std::time::Duration::from_secs(30);

/// What one entry's key comes to this round.
enum KeyChoice {
    /// Read from its file now.
    Read(gateway::Gateway),
    /// Not readable now; the key last read from it, inside the fallback window.
    Fallback {
        gateway: gateway::Gateway,
        error: ConfigError,
        since: std::time::Instant,
    },
    /// Nothing to send: exposed, never read, or unreadable past the window.
    Unusable {
        error: ConfigError,
        since: std::time::Instant,
    },
}

impl KeyRead {
    /// What `read`, this round's read of the file, comes to given what was
    /// read before, and the state to keep after it. Pure, so the dry run can
    /// ask the same question without changing the answer the next round gets.
    fn choose(
        &self,
        read: Result<gateway::Gateway, ConfigError>,
        window: std::time::Duration,
        now: std::time::Instant,
    ) -> (KeyChoice, Self) {
        match read {
            Ok(gateway) => (
                KeyChoice::Read(gateway.clone()),
                Self {
                    good: Some(gateway),
                    failing_since: None,
                },
            ),
            Err(error) => {
                let since = self.failing_since.unwrap_or(now);
                // An exposed file's key may have been read by someone else, so
                // it is forgotten rather than sent again.
                let good = self
                    .good
                    .clone()
                    .filter(|_| !matches!(error, ConfigError::GatewayKeyExposed(_)));
                let next = Self {
                    good: good.clone(),
                    failing_since: Some(since),
                };
                let choice = match good.filter(|_| now.duration_since(since) < window) {
                    Some(gateway) => KeyChoice::Fallback {
                        gateway,
                        error,
                        since,
                    },
                    None => KeyChoice::Unusable { error, since },
                };
                (choice, next)
            }
        }
    }
}

impl Relayer {
    /// Takes a validated configuration.
    #[must_use]
    pub fn new(config: RelayerConfig) -> Self {
        Self {
            zone: config
                .chain
                .zone_id
                .as_deref()
                .and_then(kanon_chain::account_bytes),
            config,
            keys: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Starts from the gateways `config.gateways()` read at startup, so the
    /// first round has a last good key to fall back on if a rotation lands
    /// just before it. Without this the startup read was validation only, and
    /// a file caught mid-rewrite on the first round left its entry out.
    /// @diogofriggo on #144.
    #[must_use]
    pub fn with_keys(self, gateways: Vec<gateway::Gateway>) -> Self {
        let keys = gateways
            .into_iter()
            .map(|gateway| KeyRead {
                good: Some(gateway),
                failing_since: None,
            })
            .collect();
        Self {
            keys: std::sync::Mutex::new(keys),
            ..self
        }
    }

    /// How long a key file that stopped reading keeps its last good key: the
    /// poll, capped at [`KEY_FALLBACK_CAP`].
    ///
    /// Its own bound, not [`Self::refusal_window`]. The fallback is for a
    /// rotation in progress, which takes seconds; on F7's fifteen-minute
    /// heartbeat the refusal window kept a key file deleted to retire its key
    /// in use for a quarter of an hour. @diogofriggo on #146. In practice it
    /// covers the round that caught the rewrite: the next poll finds the file
    /// written again, or leaves the entry out.
    #[must_use]
    pub fn key_fallback_window(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.config.poll_ms()).min(KEY_FALLBACK_CAP)
    }

    /// This round's gateways, each key read from its file again so a rotated
    /// key is picked up without a restart.
    ///
    /// A re-read that fails falls back to that entry's last good key, logged at
    /// error level. Ordinary rotation passes through states that fail to read
    /// -- a non-atomic rewrite, a file removed and written again -- and failing
    /// the round over them made a rotation count toward stopping the daemon.
    /// @diogofriggo on #144.
    ///
    /// Two limits, from @diogofriggo's reviews of #144 and #146:
    ///
    /// - **Not for an exposed file.** A key file anyone else can read may have
    ///   been read by them, so the key is forgotten rather than sent again, and
    ///   the entry is left out until the file is fixed: `RELAYER.md` tells the
    ///   operator to rotate it.
    /// - **For [`Self::key_fallback_window`] at most.** A key file deleted to
    ///   retire its key must stop being sent; one still unreadable that much
    ///   later is not a rotation in progress.
    ///
    /// An entry with no key to use is left out of the round, and only the others
    /// are asked. The second value says whether any entry was, so a round with
    /// nothing left to ask can say the keys are why.
    fn round_gateways(&self) -> (Vec<gateway::Gateway>, bool) {
        let mut left_out = false;
        let gateways = self
            .keys_now()
            .into_iter()
            .filter_map(|key| {
                left_out |= key.is_err();
                key.ok()
            })
            .collect();
        (gateways, left_out)
    }

    /// Each entry's key for this round, recorded for the next and logged.
    fn keys_now(&self) -> Vec<Result<gateway::Gateway, ConfigError>> {
        let entries = &self.config.data_service.gateways;
        let window = self.key_fallback_window();
        let now = std::time::Instant::now();
        let mut keys = self
            .keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        keys.resize(entries.len(), KeyRead::default());
        entries
            .iter()
            .zip(keys.iter_mut())
            .map(|(entry, key)| {
                let (choice, next) = key.choose(entry.read(), window, now);
                *key = next;
                match choice {
                    KeyChoice::Read(gateway) => Ok(gateway),
                    KeyChoice::Fallback {
                        gateway,
                        error,
                        since,
                    } => {
                        tracing::error!(
                            gateway = %entry.name(),
                            reason = "gateway_key_unusable",
                            detail = %error,
                            unusable_for_ms = millis(now.duration_since(since)),
                            "a gateway's key file cannot be read now; using the key last read \
                             from it for this round"
                        );
                        Ok(gateway)
                    }
                    KeyChoice::Unusable { error, since } => {
                        tracing::error!(
                            gateway = %entry.name(),
                            reason = "gateway_key_unusable",
                            detail = %error,
                            unusable_for_ms = millis(now.duration_since(since)),
                            "a gateway's key cannot be used, so it is not asked this round"
                        );
                        Err(error)
                    }
                }
            })
            .collect()
    }

    /// Each configured gateway entry, in order, as the next round would use it
    /// if it started now: its key read again, or the last good one as
    /// [`Self::round_gateways`] allows, or why it has none.
    ///
    /// For the Logos Core module's dry run, which sends the keys the next round
    /// would rather than reading the files by its own rules. @diogofriggo on
    /// #144. It changes nothing and logs nothing: a dry run during a rotation
    /// must not start the fallback's clock, forget a key, or put round-shaped
    /// errors in the log that no round produced. @diogofriggo on #146.
    ///
    /// # Errors
    ///
    /// Each entry's own: a [`ConfigError`] naming its key file, never the key.
    pub fn keys_preview(&self) -> Vec<Result<gateway::Gateway, ConfigError>> {
        let entries = &self.config.data_service.gateways;
        let window = self.key_fallback_window();
        let now = std::time::Instant::now();
        let keys = self
            .keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let known = keys.get(index).cloned().unwrap_or_default();
                match known.choose(entry.read(), window, now).0 {
                    KeyChoice::Read(gateway) | KeyChoice::Fallback { gateway, .. } => Ok(gateway),
                    KeyChoice::Unusable { error, .. } => Err(error),
                }
            })
            .collect()
    }

    /// What the operator configured.
    #[must_use]
    pub const fn config(&self) -> &RelayerConfig {
        &self.config
    }

    /// One round: fetch and reconstruct for each configured feed.
    ///
    /// **It neither decides nor submits.** [`triggers::decide`] is not called
    /// from here and cannot be: a decision needs the feed account, for the signer
    /// set and threshold, and the price account, for what is already published,
    /// and nothing here can read either. So a round ends at a reconstructed
    /// package and a log line saying what is missing, not at a decision --
    /// [`RoundOutcome::due`] is always zero. An earlier version of this comment
    /// claimed the round decided, which is the claim Copilot checked against the
    /// code on #82 and found false.
    ///
    /// That gap, and the submission behind it, is the whole distance between this
    /// daemon and a working relayer, and no task in the plan defines it.
    ///
    /// Nothing is remembered between rounds, and nothing needs to be: what is
    /// published lives on the chain, so the comparison a trigger needs is a read
    /// rather than a memory. That is why a restart costs nothing to recover, and
    /// why [`triggers`] is not called from here -- it cannot be, until something
    /// can read the feed and price accounts. See [`Self::run`].
    async fn round(&self, client: &reqwest::Client) -> RoundOutcome {
        // Gateways are dropped from this list as they disqualify themselves, and
        // the round retries with the rest. Without that, a gateway answering 200
        // with something unparseable wins the race, cancels the others, and fails
        // the round on its own -- one broken gateway defeating the redundancy the
        // parallel fetch exists to provide. Copilot on #82.
        //
        // The keys are read here, every round, as the signing key is: a rotated
        // key is picked up without a restart (`round_gateways`). Only when no
        // gateway is left to ask because no key ever read does the round count
        // toward stopping: that is the operator's to fix, not weather.
        let (mut remaining, left_out) = self.round_gateways();
        if remaining.is_empty() && left_out {
            tracing::error!(
                reason = "gateway_key_unusable",
                "no gateway's key can be read, so nothing can be fetched"
            );
            return RoundOutcome {
                fetch_failed: true,
                verdict: Verdict::EndpointRefused,
                ..RoundOutcome::default()
            };
        }

        // One deadline for the whole round rather than a fresh timeout per
        // attempt. Each disqualified gateway sends the loop round again, and
        // giving every pass the full timeout made a round cost up to N times it
        // -- while validation budgets exactly one, so a round could outlast the
        // heartbeat it belongs to and postpone the recovery the back-off exists
        // to schedule. Copilot on #82.
        //
        // Split, because the round has two phases and the first was spending the
        // second's time. A gateway answering at 95% of the budget left the chain
        // reads 5% of it, so a round whose *fetch succeeded* returned with
        // `assessed == 0` -- counted as a failed round, backed off, and nothing
        // in the log said the fetch had been fine. @diogofriggo on #84.
        //
        // Split rather than extended: `RoundOutlastsPoll` budgets exactly one
        // `fetch_timeout` plus the back-off inside the poll interval, so a second
        // budget would mean re-deriving every default and refusing configurations
        // that validated yesterday. This way the round still costs what the
        // operator configured, and the guarantee is the one that was missing --
        // the chain phase gets its quarter whatever the gateways did.
        //
        // The cost is that a gateway answering in the last quarter now times out
        // where it used to squeak through. That round produced no price either;
        // it just failed for a reason the log did not name, and `timeout_ms` is
        // the lever for it in both readings.
        let budget = self.config.fetch_timeout();
        let started = tokio::time::Instant::now();
        let gateway_deadline = started + budget - budget / CHAIN_PHASE_SHARE;
        let round_deadline = started + budget;

        // Why each gateway disqualified itself, so the round can say whether
        // retrying could ever clear it. Unconditionally transient was wrong:
        // `PackageUnverifiable` and the malformed-value reasons are declared
        // permanent by `reject::Reason`, and a service serving only those would
        // have been retried politely forever. Copilot on #82.
        let mut refusals: Vec<reject::Reason> = Vec::new();

        // Tracked apart from `refusals`, rather than pushed into it as a reason.
        // A body that would not parse has no reason code -- there is no variant
        // that means "truncated, or their API changed, and nothing here can tell
        // which" -- and inventing one would put a guess into a taxonomy that is
        // an interface. A flag keeps the benefit of the doubt explicit and makes
        // it compose: one unparseable body keeps the whole round weather however
        // many other gateways refused permanently.
        let mut unparseable = false;

        // Carried across passes: what the round did, and the signer, whose
        // nonce advances with each submission.
        let mut outcome = RoundOutcome::default();
        let mut signing = Signing::Unknown;

        // A second pass, and more, is for the feeds whose round the winning
        // gateway served unusable: see `unusable` below. `None` on the first.
        let mut retry_only: Option<Vec<String>> = None;
        let mut unusable: Vec<String> = Vec::new();
        // The program and the chain's clock, read on the first pass that gets
        // that far and kept for the others: a retry pass is for a gateway's
        // round, and re-reading the clock spent the chain phase's budget on
        // exactly the rounds already short of it. @diogofriggo on #147.
        let mut chain_now = None;

        'pass: loop {
            let first_pass = retry_only.is_none();
            let (winner, winner_from, reconstructed) = loop {
                if remaining.is_empty() {
                    // `DataUnusable` at worst, never `EndpointRefused`. Everything
                    // reaching here is about what the gateways *served*, not about
                    // whether they can be reached, so none of it is evidence that the
                    // configuration is wrong -- and the daemon must not exit over it.
                    //
                    // Weather still wins where anything could clear: an empty list of
                    // reasons is a feed simply not served this minute, and a body that
                    // would not parse may be a truncated response as easily as a
                    // changed API. `unparseable` is tracked separately for that, which
                    // is what makes the exemption hold however many *other* gateways
                    // recorded a permanent reason -- @diogofriggo on #82 caught the
                    // comment claiming it while the expression did not.
                    let verdict = if refusals.is_empty()
                        || unparseable
                        || refusals.iter().any(|reason| reason.is_transient())
                    {
                        Verdict::Weather
                    } else {
                        Verdict::DataUnusable
                    };
                    tracing::error!(
                        reason = "no_gateway_served_a_usable_body",
                        verdict = verdict.code(),
                        refusals = refusals.len(),
                        unparseable,
                        "every gateway either failed or served something unreadable"
                    );
                    if !first_pass {
                        break 'pass;
                    }
                    return RoundOutcome {
                        fetch_failed: true,
                        verdict,
                        ..RoundOutcome::default()
                    };
                }

                let left = gateway_deadline.saturating_duration_since(tokio::time::Instant::now());
                if left.is_zero() {
                    // Weather, and deliberately: the round ran out of time, which
                    // says nothing about whether the gateways still standing are
                    // healthy. The back-off is the response.
                    tracing::error!(
                        reason = "round_deadline_exhausted",
                        untried = remaining.len(),
                        "the round spent its whole timeout before any gateway served \
                     something usable"
                    );
                    if !first_pass {
                        break 'pass;
                    }
                    return RoundOutcome {
                        fetch_failed: true,
                        verdict: Verdict::Weather,
                        ..RoundOutcome::default()
                    };
                }

                let answered = match gateway::fetch_first_success(
                    client,
                    &remaining,
                    &self.config.data_service.name,
                    left,
                )
                .await
                {
                    Ok(answered) => answered,
                    Err(round) => {
                        // The one path that can reach `EndpointRefused`: nothing
                        // answered usefully and the reasons are about the endpoints
                        // themselves -- a wrong URL, a revoked credential, a path
                        // that is gone. Even here it takes several consecutive rounds
                        // to stop the daemon; see `REFUSALS_BEFORE_STOPPING`.
                        //
                        // What the round already learned is consulted first, and that
                        // is the correction @diogofriggo brought on #82 with a repro.
                        // The `unparseable` flag was written so the benefit of the
                        // doubt would compose, and it reached only the other exit:
                        // this arm decided from `round.failures` alone, so one
                        // gateway serving an unreadable body and another returning
                        // 403 -- a WAF's interstitial on one host and its refusal on
                        // the other, which is *one* event -- read as a wrong URL and
                        // ended the run.
                        //
                        // Stated generally, because the flag was the narrow case of
                        // it: a gateway that was reached and served bytes this round
                        // is evidence that the endpoints are reachable, whatever was
                        // wrong with the bytes, and a later pass failing at the fetch
                        // level does not retract that evidence. `refusals` is
                        // non-empty only after a body parsed, so it carries the same
                        // proof.
                        let verdict = if unparseable
                            || !refusals.is_empty()
                            || round
                                .failures
                                .iter()
                                .any(|error| reject::Reason::from(error).is_transient())
                        {
                            Verdict::Weather
                        } else {
                            Verdict::EndpointRefused
                        };
                        reject::log_fetch_failures(&round);
                        if !first_pass {
                            break 'pass;
                        }
                        return RoundOutcome {
                            fetch_failed: true,
                            verdict,
                            ..RoundOutcome::default()
                        };
                    }
                };

                match gateway::parse_latest(
                    &answered.body,
                    |feed_id| self.config.feeds.iter().any(|feed| feed.id == feed_id),
                    |feed_id| self.config.decimals_for(feed_id),
                ) {
                    Ok(reconstructed) => {
                        // A body that parses but carries no usable package for any
                        // configured feed is as useless as one that does not parse,
                        // and disqualifies its gateway the same way. Otherwise a
                        // gateway whose packages all fail reconstruction wins the
                        // race, cancels the healthy ones, and fails the round alone.
                        // Copilot on #82.
                        if self
                            .config
                            .feeds
                            .iter()
                            .any(|feed| reconstructed.kept.contains_key(&feed.id))
                        {
                            break (answered.gateway, answered.from, reconstructed);
                        }
                        tracing::warn!(
                            gateway = %answered.gateway,
                            reason = "gateway_served_no_usable_feed",
                            rejected = reconstructed.rejected.len(),
                            "the gateway served nothing usable for any configured feed; trying the others"
                        );
                        reject::log_rejections(&answered.gateway, &reconstructed.rejected);
                        refusals.extend(
                            reconstructed
                                .rejected
                                .iter()
                                .map(|(_, error)| reject::Reason::from(error)),
                        );
                        remaining.retain(|gateway| *gateway != answered.from);
                    }
                    Err(error) => {
                        tracing::warn!(
                            gateway = %answered.gateway,
                            reason = "gateway_body_malformed",
                            detail = %error,
                            "the gateway's response was not the documented shape; trying the others"
                        );
                        // Recorded, not merely omitted. Leaving it out of `refusals`
                        // kept the round transient only while nothing *else* had
                        // recorded a reason -- and the loop exists to visit several
                        // gateways, so one truncated body plus one gateway serving
                        // permanently-bad packages read as permanent. A truncated
                        // response must not become permanent because a different
                        // gateway was independently broken. @diogofriggo on #82.
                        unparseable = true;
                        remaining.retain(|gateway| *gateway != answered.from);
                    }
                }
            };

            reject::log_rejections(&winner, &reconstructed.rejected);

            // Everything the per-feed decision needs, read once for the round rather
            // than once per feed: the program the accounts derive from, and the
            // chain's own time. A round that cannot establish either assesses its
            // feeds and decides none of them, which is honest -- and `assessed`
            // still counts, so this is not mistaken for a round that fetched nothing.
            if chain_now.is_none() {
                let Some(program) = submit::program_id(&self.config.chain.program_id) else {
                    tracing::error!(
                        reason = "program_id_malformed",
                        "the configured program id is not 32 bytes of hex, so no account derives"
                    );
                    return outcome;
                };
                let Some((now_ms, clock_data)) = self.chain_clock(client, round_deadline).await
                else {
                    // A failed round rather than a successful one that decided nothing,
                    // and `assessed` deliberately stays zero. The packages reconstructed,
                    // but nothing was *assessed*: without the chain's time there is no
                    // heartbeat to compare against, so no feed got a decision. Counting
                    // it as a good round would clear an outage streak on a round that
                    // produced no price -- the same masquerade `RoundOutcome::failed`
                    // exists to refuse.
                    return outcome;
                };
                chain_now = Some((program, now_ms, clock_data));
            }
            let Some((program, now_ms, clock_data)) = chain_now.clone() else {
                return outcome;
            };

            // One nonce read for the whole round, incremented locally as submissions
            // are accepted. Read per feed, two feeds due in the same round collide:
            // the first transaction is only in the mempool when the second read
            // happens, so unless `getAccountsNonces` counts pending transactions the
            // second reuses the nonce and the block builder drops it -- invisibly,
            // because `Ok` from `sendTransaction` means queued rather than executed.
            // Incrementing locally sidesteps the question of which way the sequencer
            // behaves rather than betting on it. @diogofriggo on #84.
            //
            // It also takes two of the three per-feed round trips out of the round,
            // which is half of why the round was no longer bounded by anything
            // validation checks.
            //
            // `Unknown` until a feed is actually due: see [`Signing`].
            for feed in self.config.feeds.iter().filter(|feed| {
                retry_only
                    .as_ref()
                    .is_none_or(|only| only.contains(&feed.id))
            }) {
                // Marked again below only for what this gateway served: a feed
                // skipped for the sequencer's sake (a price or registration it
                // could not read) is no reason to drop another gateway.
                // @diogofriggo on #147.
                unusable.retain(|id| *id != feed.id);
                let Some(packages) = reconstructed.kept.get(&feed.id) else {
                    tracing::warn!(
                        feed = %feed.id,
                        reason = "feed_not_served",
                        "the gateway served no usable package for a configured feed"
                    );
                    // On a retry pass this gateway was asked for the feed and
                    // did not serve it, which is the gateway's.
                    if !first_pass {
                        unusable.push(feed.id.clone());
                    }
                    continue;
                };
                // Counted once: a later pass re-assesses a feed the first counted.
                if first_pass {
                    outcome.assessed = outcome.assessed.saturating_add(1);
                }

                // `validate()` refuses an id past 32 bytes, so this cannot be
                // `None` through `RelayerConfig::parse` -- logged and skipped rather
                // than truncated, because `RelayerConfig`'s fields are public and a
                // caller can assemble one that never went through validation. The
                // copy that used to live here truncated silently, which would derive
                // a different account and publish this feed's price onto it.
                let Some(feed_id) = kanon_chain::padded_feed_id(&feed.id) else {
                    tracing::error!(
                        feed = %feed.id,
                        reason = "feed_id_too_long",
                        "the feed id is longer than the 32 bytes it is padded into on chain"
                    );
                    continue;
                };
                let decimals = self.config.decimals_for(&feed.id);
                let Some(candidate) = candidate_price(packages, &feed.id, decimals) else {
                    tracing::warn!(
                        feed = %feed.id,
                        reason = "no_candidate_price",
                        "the packages carried no value for this feed that converts to a price"
                    );
                    continue;
                };

                // The decision the round used to fake. Copilot caught the previous
                // version calling `decide` with a zero candidate, no published price
                // and a zero clock, so every feed came back `FirstPublication`
                // whatever the packages said. Both reads are real now.
                //
                // A read that *fails* skips the feed rather than deciding without it.
                // `decide` maps a missing published price to `FirstPublication`, so
                // treating an unreadable account as "nothing published" turns a
                // sequencer wobble into a submission per feed per poll.
                // @diogofriggo on #84.
                let published = match self
                    .published(client, program, &feed_id, round_deadline)
                    .await
                {
                    Ok(published) => published,
                    Err(error) => {
                        tracing::warn!(
                            feed = %feed.id,
                            reason = error.code(),
                            detail = %error,
                            "the price account could not be read, so this feed is not decided \
                             this round"
                        );
                        continue;
                    }
                };
                let decision = triggers::Triggers::for_feed(&self.config, feed)
                    .decide(published, candidate, now_ms);

                if !decision.submits() {
                    tracing::info!(
                        feed = %feed.id,
                        decision = decision.code(),
                        "holding"
                    );
                    continue;
                }
                if first_pass {
                    outcome.due = outcome.due.saturating_add(1);
                }

                // The first feed that is due pays for the signer; the rest of the
                // round reuses it.
                if signing == Signing::Unknown {
                    signing = self.establish_signer(client, round_deadline).await;
                }

                // Three outcomes rather than two, and the distinction is the
                // operator's: "no signer" is the configured default and "no nonce" is
                // a sequencer they should go and look at. Collapsing them reported a
                // fault for the ordinary case, which a test caught.
                let (key, next, zone) = match signing {
                    Signing::Ready { key, nonce, zone } => (key, nonce, zone),
                    Signing::NotConfigured => {
                        // No submission follows, but a heartbeat that outlasts
                        // the feed's window is worth saying before submission is
                        // switched on: observe mode is how a configuration gets
                        // checked. One read, once per heartbeat per feed.
                        // @diogofriggo on #108.
                        if let Ok(registration) = self
                            .registration(client, program, &feed_id, round_deadline)
                            .await
                        {
                            self.check_window(feed, &registration);
                        }
                        tracing::info!(
                            feed = %feed.id,
                            decision = decision.code(),
                            packages = packages.len(),
                            reason = "no_signer_configured",
                            "a submission is due and no [signer] is configured, so nothing was sent"
                        );
                        continue;
                    }
                    Signing::Unavailable(unready) => {
                        outcome.wrong_zone |= matches!(unready, Unready::ZoneMismatch);
                        tracing::warn!(
                            feed = %feed.id,
                            decision = decision.code(),
                            reason = unready.code(),
                            "{}",
                            unready.message()
                        );
                        continue;
                    }
                    // Just established above, so this cannot be reached; `continue`
                    // rather than `unreachable!` because a daemon that panics stops
                    // publishing prices and a daemon that skips a feed does not.
                    Signing::Unknown => continue,
                };

                // The registration, read only once a submission is both due and
                // signable: most rounds hold, and this is a round trip. A paused or
                // retired feed is skipped here rather than sent, because the
                // program would refuse it and v0.3 charges for a refused one.
                let registration = match self
                    .registration(client, program, &feed_id, round_deadline)
                    .await
                {
                    Ok(registration) if registration.paused => {
                        tracing::info!(
                            feed = %feed.id,
                            decision = decision.code(),
                            reason = "feed_paused",
                            "a submission is due and the feed is paused, so nothing was sent"
                        );
                        continue;
                    }
                    Ok(registration) => registration,
                    Err(reason) => {
                        tracing::warn!(
                            feed = %feed.id,
                            decision = decision.code(),
                            reason,
                            "a submission is due and the feed's registration could not be read, \
                             so nothing was sent"
                        );
                        continue;
                    }
                };

                self.check_window(feed, &registration);

                // Only the roster's packages are sent. The program refuses a whole
                // payload over one stranger, and v0.3 charges for the refusal, so a
                // signer RedStone adds would otherwise cost a refusal every round.
                // Each stranger is named, because a signer the gateway serves and
                // the roster lacks is a divergence an operator acts on.
                //
                // The candidate price above was taken over every package served,
                // because the registration is read only once a feed is due, and
                // reading it every poll is the cost this skip exists to avoid. What
                // is published is the roster's median. The two can differ in a
                // direction that matters: a move confined to the roster's signers
                // can leave the all-signers median inside `deviation_bps`, so the
                // deviation trigger stays quiet and the move waits for the
                // heartbeat. A muted trigger, never a wrong price, and only while
                // the gateway serves strangers -- which the warning below says.
                // @diogofriggo on #110.
                //
                // Since `usable_round`, rounds too: the candidate spans every
                // round the gateway served, and what is sent is the newest one
                // the roster completed. So a stale round served beside the
                // current one can mute the trigger, or fire it spuriously, as
                // strangers can; still never a wrong price, and the heartbeat
                // still bounds it. Narrowing the candidate to the newest round
                // without the roster would let one package, from anyone, with
                // a newer timestamp set it alone, which is worse.
                // @diogofriggo on #147.
                let on_roster = gateway::on_roster(packages, &registration.signers);
                for stranger in &on_roster.strangers {
                    tracing::warn!(
                        feed = %feed.id,
                        signer = %address_hex(stranger),
                        reason = "package_from_unregistered_signer",
                        "the gateway served a package from a signer the feed's roster does not \
                         hold; it is left out of the submission"
                    );
                }
                if on_roster.signers() < usize::from(registration.threshold) {
                    tracing::warn!(
                        feed = %feed.id,
                        decision = decision.code(),
                        signers = on_roster.signers(),
                        threshold = registration.threshold,
                        reason = "roster_short_of_threshold",
                        "a submission is due and too few of the roster's signers were served \
                         to reach the threshold, so nothing was sent"
                    );
                    // A round the chain would refuse, like those `usable_round`
                    // finds: another gateway may serve the whole of it.
                    unusable.push(feed.id.clone());
                    continue;
                }

                // The round the chain would take, or nothing: checked here, before
                // signing, as `kanon submit` checks it. Without this the daemon
                // signed whatever the gateway served -- packages from two rounds
                // (603), the round already published (703), a round past the
                // feed's window (reverted and charged its whole limit) -- and sent
                // it again every poll, each one paid for, while the round counted
                // as good. logos-co/audit-reports#432, K-02, and #346 before it.
                let round = match self.usable_round(
                    &on_roster.kept,
                    &registration,
                    published,
                    &clock_data,
                ) {
                    Ok(round) => round,
                    Err(reason) => {
                        tracing::warn!(
                            feed = %feed.id,
                            gateway = %winner,
                            decision = decision.code(),
                            reason = reason.code(),
                            detail = %reason,
                            "a submission is due and the gateway's round would be refused on chain, \
                             so nothing was sent"
                        );
                        unusable.push(feed.id.clone());
                        continue;
                    }
                };

                let due = Due {
                    feed: &feed.id,
                    registration,
                    packages: &round,
                    decision,
                    key,
                    nonce: next,
                    zone,
                };
                if self.submit(client, program, &due, round_deadline).await {
                    // Only a transaction the sequencer took consumes one. A refused
                    // send left the nonce unspent, and skipping it would strand every
                    // later submission in the round behind a gap the chain will not
                    // accept.
                    signing = Signing::Ready {
                        key,
                        nonce: next.saturating_add(1),
                        zone,
                    };
                }
            }

            // One gateway stuck on an old round must not beat healthy ones every
            // round: it won the race, so without this the others were never asked.
            // Each pass drops the gateway that served the unusable round and asks
            // the rest for those feeds alone, within the same deadline, until a
            // round is usable or no gateway is left. logos-co/audit-reports#432, K-02.
            outcome.unusable = unusable.len();
            if unusable.is_empty() {
                break 'pass;
            }
            remaining.retain(|gateway| *gateway != winner_from);
            if remaining.is_empty() {
                break 'pass;
            }
            tracing::warn!(
                gateway = %winner,
                reason = "gateway_served_unusable_round",
                feeds = ?unusable,
                untried = remaining.len(),
                "the gateway served a round the chain would refuse; asking the other gateways"
            );
            retry_only = Some(unusable.clone());
        }

        if outcome.due > 0 && outcome.unusable >= outcome.due {
            outcome.verdict = Verdict::DataUnusable;
        }
        if outcome.wrong_zone {
            outcome.verdict = Verdict::EndpointRefused;
        }
        outcome
    }

    /// Reads the wallet balance and says what an operator should make of it.
    ///
    /// Silent when no `[wallet]` section is configured, which is the default and
    /// is announced once at startup instead -- see
    /// [`wallet::log_monitoring_disabled`].
    ///
    /// A balance that cannot be read is a warning rather than anything stronger.
    /// The sequencer's balance read is not the price path: a daemon that
    /// stopped, or backed off, because a balance could not be read would be down
    /// for a reason unrelated to publishing prices.
    ///
    /// The fetch timeout is reused rather than given a knob of its own. It is
    /// sized for a 1.8 MB gateway body and a JSON-RPC number is not that, so it
    /// is a ceiling rather than a budget -- and validation already guarantees it
    /// leaves room inside the heartbeat.
    async fn check_wallet(&self, client: &reqwest::Client) {
        let Some(wallet) = &self.config.wallet else {
            return;
        };
        let Some(account) = config::account_bytes(&wallet.account) else {
            // Unreachable through `RelayerConfig::parse`, which refuses this.
            // Logged rather than ignored because `RelayerConfig`'s fields are
            // public, so a caller can assemble one that never went through
            // validation -- and ignoring it leaves monitoring silently off while
            // an operator believes it is on, which is the failure mode the
            // startup announcement exists to prevent.
            tracing::error!(
                account = %wallet.account,
                reason = "wallet_account_malformed",
                "the wallet account is not 32 bytes of hex, so no balance can be read"
            );
            return;
        };

        match chain::account_balance(
            client,
            &self.config.chain.sequencer_url,
            &account,
            self.config.fetch_timeout(),
        )
        .await
        {
            Ok(balance) => {
                wallet::log_balance(&wallet.account, balance, wallet::assess(balance, wallet));
            }
            Err(error) => tracing::warn!(
                account = %wallet.account,
                reason = error.code(),
                detail = %error,
                "the wallet balance could not be read, so monitoring is blind this tick"
            ),
        }
    }

    /// The key to sign with and the nonce to sign at, or why neither is there.
    ///
    /// Called once per round, on the first feed that turns out to be due -- not
    /// at the top of the round, because most rounds have nothing due and this
    /// costs a file read, a key derivation and two sequencer round trips.
    /// See the call site for why one nonce per round is a correctness matter and
    /// not only a saved round trip.
    ///
    /// Every failure is a [`Signing`] variant rather than an error: a round that
    /// cannot establish a signer submits nothing and says so per due feed, which
    /// is not a fault of the round itself.
    async fn establish_signer(
        &self,
        client: &reqwest::Client,
        deadline: tokio::time::Instant,
    ) -> Signing {
        let key = match self.config.signing_key() {
            Ok(Some(key)) => key,
            Ok(None) => return Signing::NotConfigured,
            Err(error) => {
                tracing::error!(
                    reason = "signer_key_unusable",
                    detail = %error,
                    "the signing key cannot be read, so nothing can be submitted"
                );
                return Signing::Unavailable(Unready::Nonce);
            }
        };
        let Ok(signer) = submit::signing_account(&key) else {
            tracing::error!(
                reason = "submission_key_invalid",
                "the signing key is not a valid key"
            );
            return Signing::Unavailable(Unready::Nonce);
        };

        let zone = match chain::zone_id(
            client,
            &self.config.chain.sequencer_url,
            match remaining(deadline) {
                Some(left) => left,
                None => return Signing::Unavailable(Unready::Zone),
            },
        )
        .await
        {
            Ok(zone) => zone,
            Err(error) => {
                tracing::warn!(
                    reason = error.code(),
                    detail = %error,
                    "the chain's zone could not be read, so nothing is submitted this round"
                );
                return Signing::Unavailable(Unready::Zone);
            }
        };
        // A signature is valid on whichever chain its zone names, so a
        // sequencer answering another chain's zone would be handed signatures
        // valid there. The configuration's zone, when given, is the check.
        // QA #432.
        if let Some(expected) = self.zone.filter(|expected| *expected != zone) {
            tracing::error!(
                reason = Unready::ZoneMismatch.code(),
                served = %chain::hex(&zone),
                configured = %chain::hex(&expected),
                "the sequencer answers a zone other than the configured one, so nothing is \
                 signed for it"
            );
            return Signing::Unavailable(Unready::ZoneMismatch);
        }

        match chain::account_nonces(
            client,
            &self.config.chain.sequencer_url,
            std::slice::from_ref(&signer),
            match remaining(deadline) {
                Some(left) => left,
                None => return Signing::Unavailable(Unready::Nonce),
            },
        )
        .await
        {
            Ok(nonces) => nonces
                .first()
                .copied()
                .map_or(Signing::Unavailable(Unready::Nonce), |nonce| {
                    Signing::Ready { key, nonce, zone }
                }),
            Err(error) => {
                tracing::warn!(
                    reason = error.code(),
                    detail = %error,
                    "the signer's nonce could not be read, so nothing is submitted this round"
                );
                Signing::Unavailable(Unready::Nonce)
            }
        }
    }

    /// Builds, signs and sends one feed's submission.
    ///
    /// Silent-but-for-a-line when no `[signer]` is configured: the daemon reads
    /// and decides, and says what it would have sent. That is the default,
    /// deliberately -- a relayer that starts submitting because a dependency was
    /// upgraded is worse than one that says it is not configured to.
    ///
    /// Nothing is concluded from the send. `Ok` from `sendTransaction` means the
    /// bytes were queued, not that they executed: a failing transaction still
    /// returns a hash and leaves every account untouched. What a submission did
    /// is the *next* round's read of the price account, which is why this logs an
    /// acceptance rather than a publication.
    async fn submit(
        &self,
        client: &reqwest::Client,
        program: lee::AccountId,
        due: &Due<'_>,
        deadline: tokio::time::Instant,
    ) -> bool {
        let Due {
            feed,
            registration,
            packages,
            decision,
            key,
            nonce,
            zone,
        } = due;
        let (decision, nonce) = (*decision, *nonce);

        let call = kanon_sdk::call::submit_price(
            &program,
            &registration.feed_id,
            gateway::payload(packages),
        );
        let transaction = match submit::signed(
            &call,
            lee_core::account::Nonce(nonce),
            key,
            submit::Fees::for_gas(self.config.chain.gas_limit(registration.signers.len())),
            zone,
        ) {
            Ok(transaction) => transaction,
            Err(error) => {
                tracing::error!(
                    feed = %feed,
                    reason = error.code(),
                    detail = %error,
                    "the submission could not be built"
                );
                return false;
            }
        };

        let Some(left) = remaining(deadline) else {
            tracing::warn!(
                feed = %feed,
                reason = "round_deadline_exhausted",
                "the round ran out of time before this submission could be sent"
            );
            return false;
        };

        match chain::send_transaction(client, &self.config.chain.sequencer_url, &transaction, left)
            .await
        {
            Ok(hash) => {
                tracing::info!(
                    feed = %feed,
                    decision = decision.code(),
                    packages = packages.len(),
                    nonce,
                    hash = %hash,
                    "submission accepted into the mempool; whether it executed is the next \
                     round's read"
                );
                true
            }
            Err(error) => {
                tracing::warn!(
                    feed = %feed,
                    decision = decision.code(),
                    reason = error.code(),
                    detail = %error,
                    "the submission was not accepted"
                );
                false
            }
        }
    }

    /// The chain's own milliseconds, from the clock program's state on the
    /// clock account: the time the chain holds a submission's
    /// window to.
    ///
    /// The host's clock is not this. A price is stale against the chain's time,
    /// and a relayer deciding a heartbeat against its own would drift from the
    /// program that judges it -- ADR 13 is the whole argument.
    ///
    /// The account's bytes come back too, so a round is verified against the
    /// clock the program will read (`usable_round`). logos-co/audit-reports#432.
    async fn chain_clock(
        &self,
        client: &reqwest::Client,
        deadline: tokio::time::Instant,
    ) -> Option<(u64, Vec<u8>)> {
        let data = chain::account_data(
            client,
            &self.config.chain.sequencer_url,
            &kanon_sdk::clock_actor(),
            remaining(deadline)?,
        )
        .await
        .map_err(|error| {
            tracing::warn!(
                reason = error.code(),
                detail = %error,
                "the chain clock could not be read, so no feed can be decided this round"
            );
        })
        .ok()??;

        kanon_clock::LezClock::from_account(&kanon_clock::CLOCK_ACCOUNT_ID, &data)
            .map(|clock| (clock.timestamp_ms(), data))
            .map_err(|error| {
                tracing::warn!(
                    reason = "clock_account_undecodable",
                    detail = ?error,
                    "the clock account did not decode; refusing to guess the time"
                );
            })
            .ok()
    }

    /// The round a due feed's submission should carry, from the roster's
    /// `kept` packages: the newest round enough of the roster signed, newer
    /// than what is published, and verified as the program will verify it,
    /// against the registration and the chain's clock. Why not, otherwise.
    ///
    /// `kanon submit` has checked this way since iftech/qa-audits#73; the
    /// daemon did not, and sent what the chain refused (#432, K-02).
    fn usable_round(
        &self,
        kept: &[gateway::SignedPackage],
        registration: &aggregator_program::FeedAccount,
        published: Option<triggers::Published>,
        clock_data: &[u8],
    ) -> Result<Vec<gateway::SignedPackage>, UnusableRound> {
        let round = gateway::newest_round(kept, usize::from(registration.threshold))
            .ok_or(UnusableRound::NoCompleteRound)?;
        let round_ms = round.first().map_or(0, |package| package.timestamp_ms);
        if let Some(published) = published {
            if round_ms <= published.at_ms {
                return Err(UnusableRound::NotNewer {
                    round_ms,
                    published_ms: published.at_ms,
                });
            }
        }
        let signers: Vec<verifier_core::SignerAddress> = registration
            .signers
            .iter()
            .copied()
            .map(verifier_core::SignerAddress)
            .collect();
        let checked = kanon_sdk::Feed {
            feed_id: &registration.feed_id,
            assets: verifier_core::AssetPair::new(
                registration.base_asset,
                registration.quote_asset,
            ),
            decimals: registration.decimals,
            max_age_ms: registration.max_age_ms,
            signers: &signers,
            threshold: registration.threshold,
        };
        kanon_sdk::pull::verify(
            &gateway::payload(&round),
            &checked,
            &self.config.data_service.name,
            kanon_sdk::clock_actor().account_id.value(),
            clock_data,
        )
        .map_err(|error| UnusableRound::Unverifiable {
            code: aggregator_program::SubmitError::Verify(error).code(),
            detail: error.to_string(),
        })?;
        Ok(round)
    }

    /// Says so when `feed`'s registered window is shorter than the heartbeat
    /// plus the time a submission takes to land: its published price would
    /// age out between publications, and consumers refuse it as stale for part
    /// of every heartbeat while nothing else looks wrong. Said, not refused:
    /// submitting late is still better than not at all. @diogofriggo on #105.
    fn check_window(&self, feed: &config::Feed, registration: &aggregator_program::FeedAccount) {
        // The oldest the price gets before its replacement lands: the heartbeat
        // as the relayer can keep it, polling rather than watching, from a price
        // already a round's age old when it was published, plus the time the
        // replacement takes to land. Checked against the bare heartbeat, a poll
        // that does not divide it published stale every cycle with nothing
        // said; without the round's age, the check was optimistic by it.
        let heartbeat_ms = self.config.heartbeat_ms_for(feed);
        let worst_age_ms = self.config.worst_price_age_ms_for(feed, ROUND_AGE_MS);
        if worst_age_ms.saturating_add(INCLUSION_ALLOWANCE_MS) > registration.max_age_ms {
            tracing::warn!(
                feed = %feed.id,
                heartbeat_ms,
                poll_ms = self.config.poll_ms(),
                round_age_ms = ROUND_AGE_MS,
                worst_price_age_ms = worst_age_ms,
                max_age_ms = registration.max_age_ms,
                reason = "heartbeat_outlasts_window",
                "the price can reach the end of the window the feed is registered with \
                 before its replacement lands: the heartbeat kept at whole polls, from a \
                 round already some seconds old, plus the time a submission takes to \
                 land; lower heartbeat_ms, or pick a poll_ms that divides it"
            );
        }
    }

    /// The feed as the chain stores it, which a submission has to carry.
    ///
    /// `Err` carries the reason code for the log line: the read's own, or why
    /// what was read is not a live registration.
    async fn registration(
        &self,
        client: &reqwest::Client,
        program: lee::AccountId,
        feed_id: &[u8; 32],
        deadline: tokio::time::Instant,
    ) -> Result<aggregator_program::FeedAccount, &'static str> {
        use kanon_sdk::push::RegistrationError;

        let left = remaining(deadline).ok_or("round_deadline_exhausted")?;
        let data = chain::account_data(
            client,
            &self.config.chain.sequencer_url,
            &kanon_sdk::push::feed_actor(&program, feed_id),
            left,
        )
        .await
        .map_err(|error| error.code())?
        .unwrap_or_default();
        kanon_sdk::push::registration(&data).map_err(|error| match error {
            RegistrationError::Unregistered => "feed_not_registered",
            RegistrationError::Retired => "feed_retired",
            RegistrationError::Undecodable => "feed_account_undecodable",
        })
    }

    /// What the chain already publishes for a feed, if anything.
    ///
    /// `Ok(None)` for an account nothing has written, which is the
    /// first-publication case rather than a failure.
    ///
    /// A read that *fails* is an `Err`, and the caller skips the feed. It used to
    /// be `None` too, under a doc comment saying that deciding against an unknown
    /// published price would submit on every tick -- which is exactly what it
    /// then did, because `decide` maps `None` to `FirstPublication`. A sequencer
    /// wobble became a submission per feed per poll, at the moment the chain is
    /// least able to absorb it. @diogofriggo on #84.
    async fn published(
        &self,
        client: &reqwest::Client,
        program: lee::AccountId,
        feed_id: &[u8; 32],
        deadline: tokio::time::Instant,
    ) -> Result<Option<triggers::Published>, PublishedError> {
        use borsh::BorshDeserialize as _;

        let price = kanon_sdk::push::price_actor(&program, feed_id);

        let data = chain::account_data(
            client,
            &self.config.chain.sequencer_url,
            &price,
            remaining(deadline).ok_or_else(|| {
                PublishedError::Read(RpcError::Malformed {
                    url: self.config.chain.sequencer_url.clone(),
                    detail: "the round ran out of time before this feed".to_owned(),
                })
            })?,
        )
        .await
        .map_err(PublishedError::Read)?;

        let Some(data) = data else {
            return Ok(None);
        };

        // A decode failure is **not** "never published", and the distinction is
        // the same one finding 4 fixed one layer up: the account exists and has
        // data, borsh simply could not read it. Dropping that into `None` makes
        // `decide` say `FirstPublication`, and the feed submits on every poll --
        // four times more often than before this branch. Borsh also rejects
        // trailing bytes, so padding or a schema change reaches here rather than
        // only corruption. @diogofriggo on #84, twice now.
        aggregator_program::kanon_idl::OraclePriceAccount::try_from_slice(&data)
            .map(|published| {
                Some(triggers::Published {
                    price: Q64::from_q64_64(published.price),
                    at_ms: published.timestamp,
                })
            })
            .map_err(|error| PublishedError::Undecodable(error.to_string()))
    }

    /// How long every gateway must keep refusing before the daemon stops: the
    /// shortest heartbeat, as well as [`REFUSALS_BEFORE_STOPPING`] rounds.
    ///
    /// The heartbeat because it is the operator's own figure for how long a feed
    /// may go without a submission. A challenge, a WAF rule or a path change that
    /// clears inside it costs at most one late heartbeat, which retrying already
    /// accepts, and the daemon is still running when it clears (R.4,
    /// iftech/qa-audits#70). One that outlasts it has already made a feed late,
    /// and a key the gateway will never accept surfaces within a heartbeat of
    /// starting: a minute on the shipped example, fifteen on F7's. Not the poll,
    /// which at a quarter of the heartbeat is shorter than a provider's challenge
    /// is likely to be. @diogofriggo on #145.
    #[must_use]
    pub fn refusal_window(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.config.shortest_heartbeat_ms())
    }

    /// Runs until `shutdown` resolves.
    ///
    /// The tick interval is the heartbeat, because the heartbeat is the longest a
    /// feed may go without a submission and so the slowest the loop may run.
    /// Deviation (M4-04) will shorten the wait, never lengthen it.
    ///
    /// Shutdown is checked in the same `select!` as the tick rather than between
    /// ticks, so a stop arriving during a wait is honoured immediately instead of
    /// after up to one heartbeat -- which at a fifteen-minute heartbeat is the
    /// difference between a clean restart and an operator reaching for `kill -9`.
    pub async fn run<S>(&self, shutdown: S) -> RunOutcome
    where
        S: Future<Output = ()> + Send,
    {
        self.run_observed(shutdown, |_| {}).await
    }

    /// [`Self::run`], telling `observe` about every round as it completes.
    ///
    /// For a host that shows the loop as it runs rather than only how it ended:
    /// the Logos Core module (`kanon-module/`) turns each [`Tick`] into an event a
    /// UI subscribes to. The daemon passes nothing, through [`Self::run`].
    ///
    /// Every round is observed, the one that ends the run included. That is why
    /// the streak is updated before the branch rather than inside it: the branch
    /// that stops the daemon over repeated refusals returns early, and an
    /// observer told about every round but the last would miss the one that
    /// matters most.
    ///
    /// `observe` runs on the loop's own task, between rounds, so it is on the
    /// critical path of the next one. Keep it to recording and handing off.
    pub async fn run_observed<S, O>(&self, shutdown: S, mut observe: O) -> RunOutcome
    where
        S: Future<Output = ()> + Send,
        O: FnMut(&Tick<'_>) + Send,
    {
        let mut ticks = 0_u64;
        let mut refused_in_a_row = 0_u32;
        // When the current run of refused rounds began, so the stop can wait for
        // it to outlast `refusal_window` as well as `REFUSALS_BEFORE_STOPPING`.
        let mut refused_since: Option<tokio::time::Instant> = None;
        let refusal_window = self.refusal_window();
        let mut streak = retry::Streak::new();
        let backoff = retry::Backoff::new(&self.config);
        let mut jitter = retry::Jitter::from_process_entropy();

        // Not an `expect`: this is a daemon's run loop, and a TLS stack that will
        // not build is a reason to stop with a message rather than to panic. The
        // outcome says it stopped for a reason nobody asked for, which is what
        // `stopped_on_request` exists to make visible -- and `main` turns that
        // into a non-zero exit so a supervisor restarts it.
        // `kanon_chain::client()` rather than a second `Client::builder()` here.
        // The shared crate exists so the relayer and the CLI reach a sequencer
        // the same way, and this was the one place the daemon still built its
        // own -- with no `reason` on the failure, so the one path in `run` that
        // can end the process before a single tick emitted nothing a log
        // pipeline could group by. @diogofriggo on #85, on the pattern.
        let client = match kanon_chain::client() {
            Ok(client) => client,
            Err(error) => {
                tracing::error!(
                    reason = error.code(),
                    detail = %error,
                    "cannot build an HTTPS client, so nothing can be fetched"
                );
                return RunOutcome {
                    ticks: 0,
                    stopped_on_request: false,
                    failures: 0,
                    endpoints_refused: false,
                };
            }
        };

        if self.config.wallet.is_none() {
            wallet::log_monitoring_disabled();
        }

        tracing::info!(
            data_service = %self.config.data_service.name,
            gateways = self.config.data_service.gateways.len(),
            feeds = self.config.feeds.len(),
            heartbeat_ms = self.config.triggers.heartbeat_ms,
            deviation_bps = self.config.triggers.deviation_bps,
            "relayer started"
        );

        // An explicit deadline rather than a `tokio::interval`, and the reason is
        // the whole of M4-05. An interval schedules its next tick before the round
        // runs, and the configuration guarantees `timeout + max_ms < heartbeat` --
        // so a back-off slept between ticks always finished before the next one
        // fired, and the exponential delay never moved a retry by a millisecond.
        // Retries were heartbeat-paced whatever the back-off said. Copilot on #82.
        //
        // With a deadline the back-off *is* the pacing: a failed round sets the
        // next attempt to now plus the delay, a good one sets it to now plus the
        // heartbeat.
        // The *poll* interval paces the loop, not the heartbeat. They were one
        // value until submission landed, and that made `deviation_bps` dead
        // configuration: the loop looked once a heartbeat, so `elapsed >=
        // heartbeat` was always true by the time it looked and `decide` returned
        // `Heartbeat` before it ever examined the price move. Looking more often
        // than publishing is the whole point of a deviation threshold.
        let poll = std::time::Duration::from_millis(self.config.poll_ms());
        // Immediately, not after a heartbeat. A daemon that waited one would be
        // silent for a quarter of an hour after a crash on F7's heartbeat, which
        // is exactly the window the restart was supposed to close -- Copilot on
        // #82. The old argument for waiting was that starting up must not
        // republish whatever is already there, and that is the trigger's job: a
        // round decides, and a decision with nothing to say costs a fetch.
        let mut next_attempt = tokio::time::Instant::now();

        tokio::pin!(shutdown);

        loop {
            tokio::select! {
                () = &mut shutdown => {
                    tracing::info!(ticks, "shutdown requested, stopping");
                    return RunOutcome {
                        ticks,
                        stopped_on_request: true,
                        failures: streak.failures(),
                        endpoints_refused: false,
                    };
                }
                () = tokio::time::sleep_until(next_attempt) => {
                    // The deadline that just fired, kept so a good round can be
                    // scheduled from it rather than from whenever it finished.
                    let fired_at = next_attempt;

                    // The round races the shutdown rather than running to
                    // completion first. A fetch can take as long as the configured
                    // timeout, and an operator who asked a daemon to stop should
                    // not wait out a gateway -- or a sequencer.
                    let outcome = tokio::select! {
                        () = &mut shutdown => {
                            tracing::info!(ticks, "shutdown requested mid-round, abandoning it");
                            return RunOutcome {
                                ticks,
                                stopped_on_request: true,
                                failures: streak.failures(),
                                endpoints_refused: false,
                            };
                        }
                        outcome = async {
                            // Together rather than one after the other. Both are
                            // bounded by `fetch_timeout`, and run in sequence they
                            // could spend two of them inside a heartbeat that
                            // validation budgeted one for -- a tick that outlasts
                            // its own heartbeat. Copilot on #82. They share no
                            // state and neither needs the other's answer, so the
                            // tick costs the longer of the two rather than the
                            // sum, and an operator still gets the balance line
                            // whether or not the round produced any.
                            let (_, outcome) =
                                tokio::join!(self.check_wallet(&client), self.round(&client));
                            outcome
                        } => outcome,
                    };

                    // Counted here rather than on entry, so `ticks` means what
                    // `RunOutcome` says it means: the round abandoned above is
                    // not one that happened. Copilot on #81.
                    ticks = ticks.saturating_add(1);

                    // Before the branch, so the observer sees every round -- see
                    // `run_observed` for why the last one is the reason.
                    let failures = if outcome.failed() {
                        streak.record_failure()
                    } else {
                        streak.record_success();
                        0
                    };
                    observe(&Tick {
                        number: ticks,
                        outcome: &outcome,
                        failures,
                    });

                    next_attempt = if outcome.failed() {

                        // Asked of the verdict rather than compared against one
                        // variant. The comparison and `Verdict::is_transient`
                        // both encoded which verdicts are worth stopping for, and
                        // nothing kept the two in agreement -- @diogofriggo on
                        // #82. There is one now, and it is the method.
                        if outcome.verdict.is_transient() {
                            refused_in_a_row = 0;
                            refused_since = None;
                        } else {
                            refused_in_a_row = refused_in_a_row.saturating_add(1);
                            refused_since.get_or_insert(fired_at);
                        }
                        let refused_for = refused_since.map_or(
                            std::time::Duration::ZERO,
                            |since| tokio::time::Instant::now().duration_since(since),
                        );

                        // Decided before anything is logged, because the log is an
                        // interface. The previous order emitted a populated
                        // `retry_in_ms` and *then* stopped, so anything reading
                        // that field -- a dashboard, or a human at 3am -- was told
                        // about a retry that never happened. @diogofriggo on #82.
                        if refused_in_a_row >= REFUSALS_BEFORE_STOPPING
                            && refused_for >= refusal_window
                        {
                            tracing::error!(
                                tick = ticks,
                                reason = "round_permanently_failing",
                                refused_in_a_row,
                                refused_for_ms = millis(refused_for),
                                "the endpoints refused, or the sequencer answered a zone \
                                 other than the configured one, for at least a heartbeat and \
                                 {REFUSALS_BEFORE_STOPPING} rounds running; no retry clears \
                                 either, so stopping"
                            );
                            return RunOutcome {
                                ticks,
                                stopped_on_request: false,
                                failures,
                                endpoints_refused: true,
                            };
                        }

                        let delay = backoff.jittered(failures, jitter.roll());
                        tracing::warn!(
                            tick = ticks,
                            failures,
                            verdict = outcome.verdict.code(),
                            refused_in_a_row,
                            refused_for_ms = millis(refused_for),
                            assessed = outcome.assessed,
                            retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                            "the round produced nothing; backing off before the next attempt"
                        );
                        tokio::time::Instant::now() + delay
                    } else {
                        // R4's actual requirement: one good round and the daemon is
                        // back where it started. The streak was cleared above.
                        refused_in_a_row = 0;
                        refused_since = None;
                        // Anchored to the deadline that fired, not to now. Adding
                        // the heartbeat to the *completion* folds every round's
                        // own duration into the interval, so a 200 ms round on a
                        // one-second heartbeat publishes every 1.2 seconds and
                        // drifts further with each one -- against a heartbeat
                        // documented as the longest a feed may go without a
                        // submission. Copilot on #82.
                        //
                        // A round that outlasts its heartbeat puts this in the
                        // past and the next one fires at once, which is the right
                        // answer and not a spin: the round itself takes real
                        // time, and validation keeps its budget inside the
                        // heartbeat in the first place.
                        fired_at + poll
                    };
                }
            }
        }
    }
}
