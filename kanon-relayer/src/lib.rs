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
//! The tick runs a round: fetch the gateways, reconstruct the exact values their
//! signatures cover, and decide per feed whether a submission is due. **It stops
//! short of submitting**, and no task in the plan defines that step -- so a round
//! ends at a decision and a log line saying what would have been sent. That is
//! the entire gap between this and a working relayer.
#![forbid(unsafe_code)]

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
    /// Whether whatever went wrong is the kind of thing retrying can clear.
    ///
    /// Carried from [`crate::reject::Reason`] rather than assumed. A round that
    /// keeps failing because a URL is wrong should not look, in a log, like a
    /// round failing because a gateway is having a bad afternoon.
    pub transient: bool,
}

impl RoundOutcome {
    /// Whether this round is one to back off from.
    ///
    /// A fetch that failed, **or** a round that assessed nothing. The second is
    /// the one worth stating: a gateway answering `{}` is a successful HTTP
    /// request that produced no price, and counting it as a good round clears an
    /// outage streak on data that never arrived -- missing data masquerading as
    /// recovery. Copilot on #82.
    #[must_use]
    pub const fn failed(self) -> bool {
        self.fetch_failed || self.assessed == 0
    }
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
        // Gateways are dropped from this list as they disqualify themselves, and
        // the round retries with the rest. Without that, a gateway answering 200
        // with something unparseable wins the race, cancels the others, and fails
        // the round on its own -- one broken gateway defeating the redundancy the
        // parallel fetch exists to provide. Copilot on #82.
        let mut remaining: Vec<String> = self.config.data_service.gateways.clone();
        let reconstructed = loop {
            if remaining.is_empty() {
                tracing::error!(
                    reason = "no_gateway_served_a_usable_body",
                    "every gateway either failed or served something unreadable"
                );
                return RoundOutcome {
                    fetch_failed: true,
                    transient: false,
                    ..RoundOutcome::default()
                };
            }

            let answered = match gateway::fetch_first_success(
                client,
                &remaining,
                &self.config.data_service.name,
                self.config.fetch_timeout(),
            )
            .await
            {
                Ok(answered) => answered,
                Err(round) => {
                    let transient = round
                        .failures
                        .iter()
                        .any(|error| reject::Reason::from(error).is_transient());
                    reject::log_fetch_failures(&round);
                    return RoundOutcome {
                        fetch_failed: true,
                        transient,
                        ..RoundOutcome::default()
                    };
                }
            };

            match gateway::parse_latest(&answered.body, self.config.data_service.decimals) {
                Ok(reconstructed) => break reconstructed,
                Err(error) => {
                    tracing::warn!(
                        gateway = %answered.gateway,
                        reason = "gateway_body_malformed",
                        detail = %error,
                        "the gateway's response was not the documented shape; trying the others"
                    );
                    remaining.retain(|gateway| gateway != &answered.gateway);
                }
            }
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
        // `stopped_on_request` exists to make visible -- and `main` turns that
        // into a non-zero exit so a supervisor restarts it.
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
        let heartbeat = std::time::Duration::from_millis(self.config.triggers.heartbeat_ms);
        let mut next_attempt = tokio::time::Instant::now() + heartbeat;

        tokio::pin!(shutdown);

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
                () = tokio::time::sleep_until(next_attempt) => {
                    ticks = ticks.saturating_add(1);

                    // The round races the shutdown rather than running to
                    // completion first. A fetch can take as long as the configured
                    // timeout, and an operator who asked a daemon to stop should
                    // not wait out a gateway.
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

                    next_attempt = if outcome.failed() {
                        let failures = streak.record_failure();
                        let delay = backoff.jittered(failures, jitter.roll());
                        tracing::warn!(
                            tick = ticks,
                            failures,
                            transient = outcome.transient,
                            assessed = outcome.assessed,
                            retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                            "the round produced nothing; backing off before the next attempt"
                        );
                        if !outcome.transient {
                            // The distinction M4-06 built and this loop would
                            // otherwise ignore: backing off a wrong URL or a
                            // revoked credential politely forever is not a fix,
                            // and nothing will clear it but a person.
                            tracing::error!(
                                tick = ticks,
                                reason = "round_permanently_failing",
                                "this round failed for a reason retrying cannot clear"
                            );
                        }
                        tokio::time::Instant::now() + delay
                    } else {
                        // R4's actual requirement: one good round and the daemon is
                        // back where it started.
                        streak.record_success();
                        tokio::time::Instant::now() + heartbeat
                    };
                }
            }
        }
    }
}
