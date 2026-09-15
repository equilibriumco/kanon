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
//! M4-02 has landed: [`gateway`] fetches a data service's latest packages and
//! recovers the exact integers their signatures cover. The tick does not call it
//! yet -- deciding *when* to submit is M4-04.
//!
//! M4-03 too: [`gateway::fetch_first_success`] asks every configured gateway at
//! once and takes the first that answers, cancelling the rest.
//!
//! M4-04 is the [`triggers`] policy: heartbeat and deviation, decided from three
//! numbers and nothing else. It is not wired into the tick, because there is
//! nothing to submit yet -- and no task defines submission, which is worth
//! raising rather than inventing.
//!
//! Not here yet, each with its own task: heartbeat and deviation triggers (M4-04), retry and
//! back-off (M4-05), structured reject reasons (M4-06), wallet-balance monitoring
//! (M4-07), and crash recovery (M4-08). The tick below says so out loud rather
//! than looking like it is relaying.
#![forbid(unsafe_code)]

pub mod config;
pub mod gateway;
pub mod reject;
pub mod retry;
pub mod triggers;

use std::future::Future;

pub use config::{ConfigError, RelayerConfig};
pub use gateway::{Answered, FetchError, PackageError, Reconstructed, SignedPackage};
pub use reject::Reason;
pub use retry::{Backoff, Streak};
pub use triggers::{Decision, Published, Scaled, TriggerError, Triggers};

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
