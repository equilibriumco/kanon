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
//! Nothing below is wired into the tick except wallet monitoring, which reads the
//! balance from the sequencer every tick when an operator configured thresholds.
//! The daemon still fetches no prices and submits nothing; the rest is a policy
//! or a transport whose caller does not exist yet, and no task in the plan
//! defines submission.
#![forbid(unsafe_code)]

pub mod chain;
pub mod config;
pub mod gateway;
pub mod reject;
pub mod retry;
pub mod triggers;
pub mod wallet;

use std::future::Future;

pub use chain::BalanceError;
pub use config::{ConfigError, RelayerConfig};
pub use gateway::{Answered, FetchError, PackageError, Reconstructed, RoundFailed, SignedPackage};
pub use reject::Reason;
pub use retry::{Backoff, Jitter, Streak};
pub use triggers::{Decision, Published, Triggers, Q64};
pub use wallet::Level;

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
}

/// The daemon, holding what an operator configured.
#[derive(Debug, Clone)]
pub struct Relayer {
    config: RelayerConfig,
}

impl Relayer {
    /// Takes a validated configuration.
    #[must_use]
    pub const fn new(config: RelayerConfig) -> Self {
        Self { config }
    }

    /// What the operator configured.
    #[must_use]
    pub const fn config(&self) -> &RelayerConfig {
        &self.config
    }

    /// Reads the wallet balance and says what an operator should make of it.
    ///
    /// Silent when no `[wallet]` section is configured, which is the default and
    /// is announced once at startup instead -- see
    /// [`wallet::log_monitoring_disabled`].
    ///
    /// A balance that cannot be read is a warning rather than anything stronger.
    /// The sequencer is not the price path: a daemon that stopped, or backed
    /// off, because a balance nothing spends could not be read would be down for
    /// a reason unrelated to publishing prices.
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
        let mut ticks = 0_u64;
        let period = std::time::Duration::from_millis(self.config.triggers.heartbeat_ms);
        let mut heartbeat = tokio::time::interval(period);
        // The first tick of a tokio interval completes immediately; a relayer that
        // submits the instant it starts would republish whatever is already there.
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat.tick().await;

        tokio::pin!(shutdown);

        // Not an `expect`: this is a daemon's run loop, and a TLS stack that will
        // not build is a reason to stop with a message rather than to panic. The
        // outcome says it stopped for a reason nobody asked for, which is what
        // `stopped_on_request` exists to make visible.
        let client = match reqwest::Client::builder().build() {
            Ok(client) => client,
            Err(error) => {
                tracing::error!(%error, "cannot build an HTTPS client, so nothing can be read");
                return RunOutcome {
                    ticks: 0,
                    stopped_on_request: false,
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

        loop {
            tokio::select! {
                () = &mut shutdown => {
                    tracing::info!(ticks, "shutdown requested, stopping");
                    return RunOutcome { ticks, stopped_on_request: true };
                }
                _ = heartbeat.tick() => {
                    // Raced against the shutdown rather than run to completion:
                    // the read can take as long as the configured timeout, and an
                    // operator who asked a daemon to stop should not wait out a
                    // sequencer that accepted the connection and went quiet.
                    tokio::select! {
                        () = &mut shutdown => {
                            tracing::info!(ticks, "shutdown requested mid-tick, abandoning it");
                            return RunOutcome { ticks, stopped_on_request: true };
                        }
                        () = self.check_wallet(&client) => {}
                    }

                    // Counted here rather than on entry, so `ticks` means what
                    // `RunOutcome` says it means: the abandoned tick above is not
                    // one that happened.
                    ticks = ticks.saturating_add(1);

                    // Said out loud every tick, deliberately. A skeleton that logged
                    // "relaying" would be indistinguishable from a working relayer in
                    // an operator's log, which is the worst way to discover M4-02 is
                    // not done.
                    tracing::warn!(
                        tick = ticks,
                        feeds = self.config.feeds.len(),
                        "no fetch yet: M4-02 (gateway fetch) is not implemented, so this tick \
                         submitted nothing"
                    );
                }
            }
        }
    }
}
