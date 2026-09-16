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
        let mut remaining: Vec<String> = self.config.data_service.gateways.clone();

        // One deadline for the whole round rather than a fresh timeout per
        // attempt. Each disqualified gateway sends the loop round again, and
        // giving every pass the full timeout made a round cost up to N times it
        // -- while validation budgets exactly one, so a round could outlast the
        // heartbeat it belongs to and postpone the recovery the back-off exists
        // to schedule. Copilot on #82.
        let deadline = tokio::time::Instant::now() + self.config.fetch_timeout();

        // Why each gateway disqualified itself, so the round can say whether
        // retrying could ever clear it. Unconditionally transient was wrong:
        // `PackageUnverifiable` and the malformed-value reasons are declared
        // permanent by `reject::Reason`, and a service serving only those would
        // have been retried politely forever. Copilot on #82.
        let mut refusals: Vec<reject::Reason> = Vec::new();

        let (winner, reconstructed) = loop {
            if remaining.is_empty() {
                // Transient unless every reason says otherwise. A gateway serving
                // nothing usable *for a feed* may be a gap that closes, so an
                // empty list of reasons stays weather -- a daemon that stopped on
                // a missing feed would take itself down over a data gap. But when
                // reasons were recorded and none of them can clear, saying
                // "transient" is a claim the taxonomy contradicts.
                let transient =
                    refusals.is_empty() || refusals.iter().any(|reason| reason.is_transient());
                tracing::error!(
                    reason = "no_gateway_served_a_usable_body",
                    transient,
                    refusals = refusals.len(),
                    "every gateway either failed or served something unreadable"
                );
                return RoundOutcome {
                    fetch_failed: true,
                    transient,
                    ..RoundOutcome::default()
                };
            }

            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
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
                return RoundOutcome {
                    fetch_failed: true,
                    transient: true,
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
                        break (answered.gateway, reconstructed);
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
                    remaining.retain(|gateway| gateway != &answered.gateway);
                }
                Err(error) => {
                    tracing::warn!(
                        gateway = %answered.gateway,
                        reason = "gateway_body_malformed",
                        detail = %error,
                        "the gateway's response was not the documented shape; trying the others"
                    );
                    // Left out of `refusals`, which keeps the round transient on
                    // this path alone. A body that does not parse may be a
                    // truncated response as easily as a changed API, and there is
                    // no reason code that distinguishes them -- so this is the one
                    // place the benefit of the doubt is given deliberately rather
                    // than by omission.
                    remaining.retain(|gateway| gateway != &answered.gateway);
                }
            }
        };

        reject::log_rejections(&winner, &reconstructed.rejected);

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

            // No decision is taken here, and pretending otherwise was worse than
            // taking none. The previous version called `decide` with a zero
            // candidate, no published price and a zero clock, so every feed came
            // back `FirstPublication` whatever the packages said -- a decision
            // shaped like one but derived from nothing. Copilot on #82.
            //
            // A real one needs two reads this daemon cannot make: the feed
            // account, for the signer set and threshold a verification is against,
            // and the price account, for what is already published. Both arrive
            // with the submission no task defines.
            tracing::info!(
                feed = %feed.id,
                packages = packages.len(),
                decimals = self.config.decimals_for(&feed.id),
                "reconstructed a round; deciding needs the feed and price accounts"
            );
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
        let mut streak = retry::Streak::new();
        let backoff = retry::Backoff::new(&self.config);
        let mut jitter = retry::Jitter::from_process_entropy();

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
                            // The distinction M4-06 built, acted on rather than
                            // merely logged. A wrong URL or a revoked credential
                            // is not weather: retrying it politely forever
                            // generates traffic, never recovers, and never tells
                            // the supervisor anything. Stopping is what surfaces
                            // it -- the exit is non-zero, and an operator sees a
                            // daemon that will not start rather than one quietly
                            // publishing nothing. Copilot on #82.
                            tracing::error!(
                                tick = ticks,
                                reason = "round_permanently_failing",
                                "this round failed for a reason retrying cannot clear; stopping"
                            );
                            return RunOutcome {
                                ticks,
                                stopped_on_request: false,
                                failures,
                            };
                        }
                        tokio::time::Instant::now() + delay
                    } else {
                        // R4's actual requirement: one good round and the daemon is
                        // back where it started.
                        streak.record_success();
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
                        fired_at + heartbeat
                    };
                }
            }
        }
    }
}
