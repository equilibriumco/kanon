//! Watching the balance the daemon submits from (M4-07).
//!
//! # What it means on LEZ v0.3
//!
//! F8 asks for wallet-balance monitoring, and on v0.3 the balance is what the
//! daemon spends: every submission declares a fee, paid by the signing key, and
//! a transaction without one is refused at the sequencer. A relayer that
//! discovers its wallet is empty by having its submissions refused has
//! discovered it too late, in the one window where prices stop updating, so the
//! point of this module is to say so first.
//!
//! # Off unless configured, deliberately
//!
//! There is still no default threshold. What a round spends depends on the
//! roster, the cadence and the fee market, none of which this crate can know,
//! and a default would be a number invented to look responsible. So
//! [`crate::config::Wallet`] is optional, monitoring is off when it is absent,
//! and the daemon says so at startup rather than staying quiet. `RELAYER.md`
//! says how to size one.

use crate::config;

/// How an operator should feel about the balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Above every threshold.
    Ample,
    /// Below the warning threshold. Top up when convenient.
    Low,
    /// Below the critical threshold. Top up now.
    Critical,
    /// Nothing left at all.
    Empty,
}

impl Level {
    /// The stable code, emitted as the `level` field.
    ///
    /// Pinned by a test for the reason [`crate::reject::Reason`]'s codes are: an
    /// alert built on one of these strings breaks silently if it is renamed.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Ample => "ample",
            Self::Low => "low",
            Self::Critical => "critical",
            Self::Empty => "empty",
        }
    }

    /// Whether this should wake somebody.
    ///
    /// `Low` deliberately does not. It is the level that exists so an operator
    /// can act during working hours; if it paged, the two thresholds would
    /// collapse into one and the warning would stop being useful.
    #[must_use]
    pub const fn pages(self) -> bool {
        match self {
            Self::Ample | Self::Low => false,
            Self::Critical | Self::Empty => true,
        }
    }
}

/// Assesses a balance against the operator's thresholds.
///
/// Empty is its own level rather than the bottom of critical, because zero is the
/// one value where the next submission certainly fails once fees exist, and an
/// operator scanning a dashboard should not have to compare two numbers to see
/// it.
#[must_use]
pub fn assess(balance: u128, thresholds: &config::Wallet) -> Level {
    if balance == 0 {
        return Level::Empty;
    }
    // Widened here rather than narrowing the balance: a balance above `u64::MAX`
    // is still a balance, and truncating it would read as empty.
    if balance < u128::from(thresholds.critical_below) {
        return Level::Critical;
    }
    if balance < u128::from(thresholds.warn_below) {
        return Level::Low;
    }
    Level::Ample
}

/// Emits the balance as fields, at a severity matching the level.
///
/// `balance` and `level` are their own fields, not prose, for the reason
/// `gateway` is in [`crate::reject`]: a shipper that kept only the fields has to
/// be able to chart the number and alert on the level.
pub fn log_balance(account: &str, balance: u128, level: Level) {
    // Three severities for four levels, and `Low` deliberately warns rather than
    // informs. It is the level an operator is meant to act on during working
    // hours, so a pipeline filtered to warnings and above -- which is most of them
    // -- would otherwise drop the only notice before the one that pages.
    // Copilot on #81.
    match level {
        Level::Ample => tracing::info!(
            account = %account,
            balance,
            level = level.code(),
            "wallet balance"
        ),
        Level::Low => tracing::warn!(
            account = %account,
            balance,
            level = level.code(),
            "the relayer's wallet is low; top it up when convenient"
        ),
        Level::Critical | Level::Empty => tracing::error!(
            account = %account,
            balance,
            level = level.code(),
            "the relayer's wallet needs topping up now"
        ),
    }
}

/// Says once, at startup, that nothing is being watched.
///
/// A monitor that is off and silent is indistinguishable from one that is on and
/// content -- and the second is what an operator will assume.
pub fn log_monitoring_disabled() {
    tracing::warn!(
        reason = "no_wallet_thresholds",
        "wallet monitoring is off: no [wallet] thresholds are configured. Every submission \
         pays its fee from the signing key, and nothing will warn before that balance runs \
         out and submissions stop"
    );
}
