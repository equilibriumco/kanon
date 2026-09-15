//! Every rule `RelayerConfig::validate` enforces, one test each.
//!
//! Validation exists so a misconfiguration fails at startup with a reason instead
//! of at the first tick, or worse, silently: `deny_unknown_fields` means a
//! misspelled key is an error rather than a default quietly staying in place.

use kanon_relayer::{ConfigError, RelayerConfig};

/// A configuration that passes, so each test below can break exactly one thing.
fn valid() -> String {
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

[[feed]]
id = "ETH"
"#
    .to_owned()
}

#[test]
fn the_example_configuration_is_accepted() {
    let config = RelayerConfig::parse(&valid()).expect("the baseline config is valid");
    assert_eq!(config.data_service.name, "redstone-primary-prod");
    assert_eq!(config.feeds.len(), 2, "both feeds parsed");
    assert_eq!(config.triggers.heartbeat_ms, 900_000);
}

#[test]
fn a_misspelled_key_is_refused_rather_than_defaulted() {
    // The whole reason for `deny_unknown_fields`: `heartbeat_ns` would otherwise
    // leave `heartbeat_ms` missing, and a daemon running on a default nobody chose
    // looks like it is working.
    let text = valid().replace("heartbeat_ms", "heartbeat_ns");
    assert!(matches!(
        RelayerConfig::parse(&text),
        Err(ConfigError::Syntax(_))
    ));
}

#[test]
fn a_data_service_with_no_gateways_is_refused() {
    let text = valid().replace(
        r#"gateways = ["https://oracle-gateway-1.a.redstone.finance"]"#,
        "gateways = []",
    );
    assert_eq!(RelayerConfig::parse(&text), Err(ConfigError::NoGateways));
}

#[test]
fn a_plaintext_gateway_is_refused_but_loopback_is_allowed() {
    let insecure = valid().replace(
        "https://oracle-gateway-1.a.redstone.finance",
        "http://gateway.example",
    );
    assert_eq!(
        RelayerConfig::parse(&insecure),
        Err(ConfigError::InsecureGateway(
            "http://gateway.example".to_owned()
        ))
    );

    // The exemption a test gateway needs, and deliberately loopback only.
    let loopback = valid().replace(
        "https://oracle-gateway-1.a.redstone.finance",
        "http://127.0.0.1:8080",
    );
    assert!(RelayerConfig::parse(&loopback).is_ok());
}

#[test]
fn a_relayer_with_no_feeds_is_refused() {
    let text = valid();
    let without_feeds = &text[..text.find("[[feed]]").expect("the fixture has feeds")];
    assert_eq!(
        RelayerConfig::parse(without_feeds),
        Err(ConfigError::NoFeeds)
    );
}

#[test]
fn the_same_feed_twice_is_refused_rather_than_silently_deduplicated() {
    let text = valid().replace(r#"id = "ETH""#, r#"id = "BTC""#);
    assert_eq!(
        RelayerConfig::parse(&text),
        Err(ConfigError::DuplicateFeed("BTC".to_owned()))
    );
}

#[test]
fn a_feed_id_longer_than_the_on_chain_padding_is_refused() {
    // 33 bytes: one past what a padded feed id can hold, so it could never match
    // an account and the daemon would relay into nothing.
    let long = "X".repeat(33);
    let text = valid().replace(r#"id = "ETH""#, &format!(r#"id = "{long}""#));
    assert_eq!(
        RelayerConfig::parse(&text),
        Err(ConfigError::FeedIdTooLong(long, 33))
    );
}

#[test]
fn a_zero_heartbeat_is_refused() {
    let text = valid().replace("heartbeat_ms = 900000", "heartbeat_ms = 0");
    assert_eq!(RelayerConfig::parse(&text), Err(ConfigError::ZeroHeartbeat));
}

#[test]
fn a_deviation_threshold_that_can_never_be_crossed_is_refused() {
    for (bps, text) in [
        (
            0_u32,
            valid().replace("deviation_bps = 50", "deviation_bps = 0"),
        ),
        (
            10_000,
            valid().replace("deviation_bps = 50", "deviation_bps = 10000"),
        ),
    ] {
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::DeviationOutOfRange(bps)),
            "deviation_bps = {bps} should be refused"
        );
    }
}

#[test]
fn the_timeout_defaults_when_an_operator_omits_it() {
    // Optional, because nobody can pick this on day one -- but never absent, since
    // reqwest applies no timeout of its own.
    let config = RelayerConfig::parse(&valid()).expect("the baseline omits timeout_ms");
    assert_eq!(config.data_service.timeout_ms, 30_000);
}

#[test]
fn a_zero_timeout_is_refused() {
    let text = valid().replace("[chain]", "timeout_ms = 0\n\n[chain]");
    assert_eq!(RelayerConfig::parse(&text), Err(ConfigError::ZeroTimeout));
}

#[test]
fn a_timeout_that_could_outlast_the_round_it_is_for_is_refused() {
    // A fetch still running when the next round is due. Equal is refused too: a
    // timeout exactly one heartbeat long leaves no time to do anything with what
    // it fetched.
    for timeout_ms in [900_000_u64, 900_001] {
        let text = valid().replace("[chain]", &format!("timeout_ms = {timeout_ms}\n\n[chain]"));
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::TimeoutOutlastsHeartbeat {
                timeout_ms,
                heartbeat_ms: 900_000,
            }),
            "timeout_ms = {timeout_ms} should be refused against a 900000 ms heartbeat"
        );
    }
}

#[test]
fn retry_settings_default_when_an_operator_says_nothing() {
    let config = RelayerConfig::parse(&valid()).expect("the baseline omits [retry]");
    assert_eq!(config.retry.base_ms, 1_000);
    assert_eq!(config.retry.max_ms, 60_000);
}

#[test]
fn a_zero_retry_base_is_refused() {
    let text = valid() + "\n[retry]\nbase_ms = 0\nmax_ms = 60000\n";
    assert_eq!(RelayerConfig::parse(&text), Err(ConfigError::ZeroRetryBase));
}

#[test]
fn a_ceiling_below_the_first_wait_is_refused() {
    let text = valid() + "\n[retry]\nbase_ms = 5000\nmax_ms = 1000\n";
    assert_eq!(
        RelayerConfig::parse(&text),
        Err(ConfigError::RetryCeilingBelowBase {
            base_ms: 5_000,
            max_ms: 1_000
        })
    );
}

#[test]
fn a_back_off_that_could_swallow_a_round_is_refused() {
    // A ceiling at or past the heartbeat does not delay a round, it skips one:
    // the published price ages out while the daemon waits on a gateway that is
    // answering again.
    for max_ms in [900_000_u64, 900_001] {
        let text = valid() + &format!("\n[retry]\nbase_ms = 1000\nmax_ms = {max_ms}\n");
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::RetryCeilingOutlastsHeartbeat {
                max_ms,
                heartbeat_ms: 900_000
            }),
            "max_ms = {max_ms} should be refused against a 900000 ms heartbeat"
        );
    }
}
