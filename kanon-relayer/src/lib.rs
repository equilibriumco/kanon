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
//! Nothing below is wired into the tick. The daemon fetches nothing and submits
//! nothing; each piece is a policy or a transport its caller does not exist for
//! yet, and no task in the plan defines submission.
#![forbid(unsafe_code)]

/// The scale `RedStone` publishes F7's feeds at.
///
/// A constant rather than configuration: it is a property of the data service,
/// and `FEEDS.md` records it alongside the roster.
const DECIMALS: u8 = 8;

pub mod config;
pub mod gateway;
pub mod reject;
pub mod retry;
pub mod triggers;
pub mod wallet;

use std::future::Future;

pub use config::{ConfigError, RelayerConfig};
pub use gateway::{Answered, FetchError, PackageError, Reconstructed, RoundFailed, SignedPackage};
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
}

/// How a run ended, and what it did.
///
/// Returned rather than logged so a test can assert the loop stopped because it
/// was asked to, and not because it fell out of its own accord. A daemon that
/// exits quietly on its own is the failure mode this type exists to make visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOutcome {
    /// Ticks completed before the shutdown signal arrived.
    pub ticks: u64,
    /// Whether the loop stopped because it was asked to.
    pub stopped_on_request: bool,
    /// Consecutive failed rounds at the moment it stopped.
    ///
    /// Not persisted anywhere, and deliberately: see [`Relayer::run`] on why a
    /// restart is allowed to forget it.
    pub failures: u32,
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

    /// One round: fetch, reconstruct, and decide for each configured feed.
    ///
    /// **It stops short of submitting**, because nothing here can submit and no
    /// task in the plan defines it. What the round produces is a decision per
    /// feed and a log line saying what would have been sent. That is the whole
    /// gap between this daemon and a working relayer, and it is stated here
    /// rather than left to be discovered.
    ///
    /// Nothing is remembered between rounds. What is published lives on the
    /// chain, so the comparison a trigger needs is a read rather than a memory --
    /// which is why `published` is `None` here for now, and why a restart costs
    /// nothing to recover. See [`Self::run`].
    async fn round(&self, client: &reqwest::Client, triggers: &triggers::Triggers) -> RoundOutcome {
        let gateways = &self.config.data_service.gateways;
        let answered = match gateway::fetch_first_success(
            client,
            gateways,
            &self.config.data_service.name,
            self.config.fetch_timeout(),
        )
        .await
        {
            Ok(answered) => answered,
            Err(round) => {
                reject::log_fetch_failures(&round);
                return RoundOutcome {
                    fetch_failed: true,
                    ..RoundOutcome::default()
                };
            }
        };

        let Ok(reconstructed) = gateway::parse_latest(&answered.body, DECIMALS) else {
            // A body that is not the documented shape is the gateway serving
            // something this daemon cannot read: a failed round, not an empty one.
            tracing::error!(
                gateway = %answered.gateway,
                reason = "gateway_body_malformed",
                "the gateway's response was not the documented shape"
            );
            return RoundOutcome {
                fetch_failed: true,
                ..RoundOutcome::default()
            };
        };
        reject::log_rejections(&reconstructed.rejected);

        let mut outcome = RoundOutcome::default();
        for feed in &self.config.feeds {
            let Some(packages) = reconstructed.kept.get(&feed.id) else {
                tracing::warn!(
                    feed = %feed.id,
                    reason = "feed_not_served",
                    "the gateway served no usable package for a configured feed"
                );
                continue;
            };
            outcome.assessed = outcome.assessed.saturating_add(1);

            // `published` is None until something reads the price account, so
            // every feed reads as a first publication. That is honest rather than
            // convenient: the read belongs with the submission, and neither
            // exists.
            let candidate = Q64::from_q64_64(0);
            let decision = triggers.decide(None, candidate, 0);
            if decision.submits() {
                outcome.due = outcome.due.saturating_add(1);
            }
            tracing::info!(
                feed = %feed.id,
                packages = packages.len(),
                decision = ?decision,
                "would submit, if submitting existed"
            );
        }
        outcome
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
        let mut streak = retry::Streak::new();
        let backoff = retry::Backoff::new(&self.config);
        let mut jitter = retry::Jitter::from_process_entropy();
        let triggers = triggers::Triggers::new(&self.config);
        // Not an `expect`: this is a daemon's run loop, and a TLS stack that will
        // not build is a reason to stop with a message rather than to panic. The
        // outcome says it stopped for a reason nobody asked for, which is what
        // `stopped_on_request` exists to make visible.
        let client = match reqwest::Client::builder().build() {
            Ok(client) => client,
            Err(error) => {
                tracing::error!(%error, "cannot build an HTTPS client, so nothing can be fetched");
                return RunOutcome {
                    ticks: 0,
                    stopped_on_request: false,
                    failures: 0,
                };
            }
        };

        if self.config.wallet.is_none() {
            wallet::log_monitoring_disabled();
        }
        let period = std::time::Duration::from_millis(self.config.triggers.heartbeat_ms);
        let mut heartbeat = tokio::time::interval(period);
        // The first tick of a tokio interval completes immediately; a relayer that
        // submits the instant it starts would republish whatever is already there.
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat.tick().await;

        tokio::pin!(shutdown);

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
                    return RunOutcome {
                        ticks,
                        stopped_on_request: true,
                        failures: streak.failures(),
                    };
                }
                _ = heartbeat.tick() => {
                    ticks = ticks.saturating_add(1);

                    // The round races the shutdown rather than running to
                    // completion first. A fetch can take as long as the configured
                    // timeout, and an operator who asked a daemon to stop should
                    // not wait out a gateway -- M4-08's clean shutdown is about
                    // the round as much as about the wait between rounds.
                    let outcome = tokio::select! {
                        () = &mut shutdown => {
                            tracing::info!(ticks, "shutdown requested mid-round, abandoning it");
                            return RunOutcome {
                                ticks,
                                stopped_on_request: true,
                                failures: streak.failures(),
                            };
                        }
                        outcome = self.round(&client, &triggers) => outcome,
                    };

                    if outcome.fetch_failed {
                        let failures = streak.record_failure();
                        let delay = backoff.jittered(failures, jitter.roll());
                        tracing::warn!(
                            tick = ticks,
                            failures,
                            retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                            "the round fetched nothing; backing off before the next attempt"
                        );
                        // The back-off races the shutdown too, for the same reason:
                        // at the ceiling this is a minute an operator would
                        // otherwise wait through.
                        tokio::select! {
                            () = &mut shutdown => {
                                tracing::info!(ticks, "shutdown requested during back-off");
                                return RunOutcome {
                                    ticks,
                                    stopped_on_request: true,
                                    failures: streak.failures(),
                                };
                            }
                            () = tokio::time::sleep(delay) => {}
                        }
                    } else {
                        // R4's actual requirement: one good round and the daemon is
                        // back where it started.
                        streak.record_success();
                    }
                }
            }
        }
    }
}
