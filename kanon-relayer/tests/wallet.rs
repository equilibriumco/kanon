//! Levels, thresholds, and the one that must not page.
//!
//! The balance nothing spends today is still worth watching: fees arrive with
//! LEZ v0.2.5, and a relayer that learns its wallet is empty by having
//! submissions rejected has learned it in the one window where prices stop
//! updating.

use kanon_relayer::{
    config::Wallet,
    wallet::{assess, Level},
    ConfigError, RelayerConfig,
};

fn thresholds() -> Wallet {
    Wallet {
        account: "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392".to_owned(),
        warn_below: 1_000,
        critical_below: 100,
    }
}

#[test]
fn the_levels_are_reached_in_order_and_on_their_boundaries() {
    let t = thresholds();
    assert_eq!(assess(0, &t), Level::Empty);
    assert_eq!(assess(1, &t), Level::Critical);
    assert_eq!(assess(99, &t), Level::Critical);
    // Thresholds are exclusive: at the threshold you are not below it.
    assert_eq!(assess(100, &t), Level::Low);
    assert_eq!(assess(999, &t), Level::Low);
    assert_eq!(assess(1_000, &t), Level::Ample);
    assert_eq!(assess(u128::MAX, &t), Level::Ample);
}

#[test]
fn empty_is_its_own_level_rather_than_the_bottom_of_critical() {
    // Zero is the one value where the next submission certainly fails once fees
    // exist, and an operator scanning a dashboard should not have to compare two
    // numbers to see it.
    let t = thresholds();
    assert_ne!(assess(0, &t), assess(1, &t));
    assert!(
        assess(0, &t) > assess(1, &t),
        "empty is the worse of the two"
    );
}

#[test]
fn low_does_not_page_and_critical_does() {
    // If Low paged, the two thresholds would collapse into one and the warning
    // would stop being useful -- it exists so an operator can act in working
    // hours.
    assert!(!Level::Ample.pages());
    assert!(!Level::Low.pages());
    assert!(Level::Critical.pages());
    assert!(Level::Empty.pages());
}

#[test]
fn the_level_codes_are_stable() {
    // An alert built on one of these strings breaks silently if it is renamed.
    let codes: Vec<&str> = [Level::Ample, Level::Low, Level::Critical, Level::Empty]
        .iter()
        .map(|level| level.code())
        .collect();
    assert_eq!(codes, ["ample", "low", "critical", "empty"]);
}

/// A configuration with a `[wallet]` section appended.
fn with_wallet(section: &str) -> String {
    format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["https://oracle-gateway-1.a.redstone.finance"]

[chain]
sequencer_url = "https://testnet.lez.logos.co"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 900000
deviation_bps = 50

[[feed]]
id = "BTC"
{section}
"#
    )
}

#[test]
fn monitoring_is_off_when_no_thresholds_are_configured() {
    // Off rather than defaulted: there is no fee schedule to size a threshold
    // against, so any default would be a number invented to look responsible.
    let config = RelayerConfig::parse(&with_wallet("")).expect("no [wallet] is valid");
    assert!(config.wallet.is_none());
}

#[test]
fn a_critical_threshold_at_or_above_the_warning_one_is_refused() {
    // The warning could never fire on its own, and the two levels exist to be
    // reached in order.
    for critical_below in [1_000_u64, 1_001] {
        let text = with_wallet(&format!(
            "\n[wallet]\naccount = \"abc\"\nwarn_below = 1000\ncritical_below = {critical_below}\n"
        ));
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::WalletThresholdsInverted {
                warn_below: 1_000,
                critical_below,
            }),
            "critical_below = {critical_below} should be refused"
        );
    }
}

#[test]
fn a_wallet_section_without_an_account_or_with_a_zero_warning_is_refused() {
    let no_account =
        with_wallet("\n[wallet]\naccount = \"\"\nwarn_below = 1000\ncritical_below = 100\n");
    assert_eq!(
        RelayerConfig::parse(&no_account),
        Err(ConfigError::WalletAccountEmpty)
    );

    let zero_warn =
        with_wallet("\n[wallet]\naccount = \"abc\"\nwarn_below = 0\ncritical_below = 0\n");
    assert_eq!(
        RelayerConfig::parse(&zero_warn),
        Err(ConfigError::WalletWarnBelowZero)
    );
}

#[test]
fn the_level_that_pages_and_the_level_that_warns_are_not_the_same_severity() {
    // `Low` exists to be seen before anything pages. A pipeline filtered to
    // warnings and above -- which is most of them -- would drop it entirely if it
    // were logged at info, leaving an operator with no notice at all between
    // "fine" and "wake up". Copilot on #81.
    //
    // The severities themselves are not observable from here without capturing a
    // subscriber, so what this pins is the classification they are derived from:
    // three groups, not two.
    assert!(!Level::Ample.pages() && !Level::Low.pages());
    assert!(Level::Critical.pages() && Level::Empty.pages());
    assert_ne!(
        Level::Ample.code(),
        Level::Low.code(),
        "the two non-paging levels must stay distinguishable in a log"
    );
}
