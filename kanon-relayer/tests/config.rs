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
fn a_gateway_with_a_query_or_a_fragment_is_refused() {
    // The fetch appends `/data-packages/latest/<service>` to the URL as
    // written, so `?x=` would carry that path into a query on whatever the
    // URL names. logos-co/audit-reports#432, K-06.
    for url in [
        "http://127.0.0.1:8080/admin/reset?x=",
        "https://oracle-gateway-1.a.redstone.finance#here",
    ] {
        let text = valid().replace("https://oracle-gateway-1.a.redstone.finance", url);
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::GatewayUrlNotABase(url.to_owned())),
            "{url}"
        );
    }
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
fn an_omitted_timeout_is_derived_from_the_heartbeat_and_always_fits_inside_it() {
    // A fixed default could not be used at all below its own value: validation
    // refuses a timeout that could outlast the round it is for, so a thirty-second
    // constant was a default a short-heartbeat deployment had to override before
    // the daemon would start. Deriving it removes the configuration rather than
    // documenting it. @diogofriggo on #77.
    let long = RelayerConfig::parse(&valid()).expect("the baseline omits timeout_ms");
    assert_eq!(
        long.fetch_timeout(),
        std::time::Duration::from_secs(30),
        "half the derived poll interval -- 112.5 s -- is past the ceiling, so the \
         ceiling applies"
    );

    // Below about forty milliseconds a round cannot fit at all, which the sum rule
    // says plainly; nothing sane configures one, and the derivation is not asked to
    // rescue it. The floor was ten until the poll interval became its own value:
    // looking four times as often needs four times the headroom, which is the
    // price of `deviation_bps` doing anything.
    for heartbeat_ms in [40_u64, 100, 20_000, 60_000, 900_000] {
        let text = valid().replace(
            "heartbeat_ms = 900000",
            &format!("heartbeat_ms = {heartbeat_ms}"),
        );
        let config = RelayerConfig::parse(&text)
            .unwrap_or_else(|error| panic!("a {heartbeat_ms} ms heartbeat should parse: {error}"));
        let timeout = u64::try_from(config.fetch_timeout().as_millis()).expect("fits");
        assert!(
            timeout < config.poll_ms(),
            "a derived timeout of {timeout} ms does not fit inside a {} ms poll interval",
            config.poll_ms()
        );
        assert!(timeout > 0, "a zero timeout would let nothing answer");
    }
}

#[test]
fn an_explicit_timeout_is_still_the_operators_to_choose() {
    let text = valid().replace("[chain]", "timeout_ms = 1234\n\n[chain]");
    let config = RelayerConfig::parse(&text).expect("an explicit timeout is accepted");
    assert_eq!(config.data_service.timeout_ms, Some(1_234));
    assert_eq!(
        config.fetch_timeout(),
        std::time::Duration::from_millis(1_234)
    );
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
            Err(ConfigError::TimeoutOutlastsPoll {
                timeout_ms,
                poll_ms: 225_000,
            }),
            "timeout_ms = {timeout_ms} should be refused against a 900000 ms heartbeat"
        );
    }
}

#[test]
fn a_hostile_host_that_merely_starts_with_a_loopback_name_is_not_loopback() {
    // `http://127.0.0.1.evil.tld` is a perfectly ordinary DNS name. Prefix
    // matching accepted it, and the plaintext exemption exists only for a test
    // gateway on the machine itself. @diogofriggo on #77.
    for hostile in [
        "http://127.0.0.1.evil.tld",
        "http://localhost.attacker.com",
        "http://127.0.0.1evil.example",
        "http://localhost-evil.example/data",
        // Userinfo, which is the same trick one level up. Everything before the
        // `@` is credentials, so the host here is `evil.example` and the
        // loopback name is only the username -- the old check read the text
        // before the first `:` and called it loopback. Copilot on #81.
        "http://localhost:80@evil.example",
        "http://127.0.0.1@evil.example",
        "http://user:pass@evil.example",
        // The same hole through the bracket branch, which used to return on
        // whatever was inside the brackets without reading the rest.
        "http://[::1]@evil.example",
        "http://[::1]evil.example",
        // Refused under https too. The transport is not the problem there, but
        // the shape is, and a URL that carries credentials is not one an
        // operator means for either endpoint.
        "https://127.0.0.1@evil.example",
        // A scheme is not an address. These all satisfied the https branch,
        // which looked no further than the prefix, and failed at the first
        // request instead of at load. Copilot on #81.
        "https://",
        "https://?x",
        "https://:8080",
        "https://#fragment",
        "http://",
        "http://:8080/data",
    ] {
        let text = valid().replace("https://oracle-gateway-1.a.redstone.finance", hostile);
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::InsecureGateway(hostile.to_owned())),
            "{hostile} is not loopback"
        );
    }

    // And the genuine exemptions still pass, with and without a port or path.
    for allowed in [
        "http://127.0.0.1",
        "http://127.0.0.1:8080",
        "http://localhost:3000/data",
        "http://[::1]:8080",
        "http://[::1]",
        "https://oracle-gateway-2.b.redstone.finance/v1",
        // A path may contain an `@` freely: the rule is about the authority, and
        // refusing this would be refusing a perfectly ordinary URL.
        "http://127.0.0.1:8080/data@latest",
    ] {
        let text = valid().replace("https://oracle-gateway-1.a.redstone.finance", allowed);
        assert!(
            RelayerConfig::parse(&text).is_ok(),
            "{allowed} should still be allowed"
        );
    }
}

#[test]
fn a_feeds_own_scale_wins_over_the_services_and_the_service_is_the_fallback() {
    // ADR 17: RedStone's feeds need not share an exponent, so the per-feed
    // override is the thing that makes `decimals_for` more than a constant. It
    // had no test at all, and a regression returning the service's exponent for
    // every feed would have stayed green while every overridden feed
    // reconstructed against the wrong scale. Copilot on #82.
    let text = valid()
        .replace("[chain]", "decimals = 6\n\n[chain]")
        .replace("id = \"ETH\"", "id = \"ETH\"\ndecimals = 18");
    let config = RelayerConfig::parse(&text).expect("a per-feed override is valid");

    assert_eq!(config.decimals_for("ETH"), 18, "the feed's own exponent");
    assert_eq!(
        config.decimals_for("BTC"),
        6,
        "no override, so the service's"
    );
    assert_eq!(
        config.decimals_for("NOT-CONFIGURED"),
        6,
        "a feed nobody configured still falls back rather than panicking"
    );
}

#[test]
fn the_default_scale_is_the_one_the_shipped_service_publishes_at() {
    let config = RelayerConfig::parse(&valid()).expect("the baseline omits decimals");
    assert_eq!(
        config.decimals_for("BTC"),
        8,
        "redstone-primary-prod publishes at eight, and a wrong default reconstructs \
         every value against the wrong exponent"
    );
}

#[test]
fn a_scale_the_price_conversion_cannot_represent_is_refused() {
    // Bounded by what `Value::to_q64_64` supports, not by what a `u8` holds: it
    // has a table up to MAX_DECIMALS and answers `None` above it, so a scale past
    // that produces no canonical price at all. Both ends are checked because the
    // rule was wrong in both directions once already.
    let max = verifier_core::value::MAX_DECIMALS;

    for decimals in [0, 1, max] {
        let service = valid().replace("[chain]", &format!("decimals = {decimals}\n\n[chain]"));
        assert!(
            RelayerConfig::parse(&service).is_ok(),
            "a service scale of {decimals} is inside the table and should be accepted"
        );
        let feed = valid().replace(
            "id = \"ETH\"",
            &format!("id = \"ETH\"\ndecimals = {decimals}"),
        );
        assert!(
            RelayerConfig::parse(&feed).is_ok(),
            "a feed scale of {decimals} is inside the table and should be accepted"
        );
    }

    let past = max + 1;
    let service = valid().replace("[chain]", &format!("decimals = {past}\n\n[chain]"));
    assert_eq!(
        RelayerConfig::parse(&service),
        Err(ConfigError::DecimalsOutOfRange(past)),
        "one past the table is not a scale any price can be read at"
    );
    let feed = valid().replace("id = \"ETH\"", &format!("id = \"ETH\"\ndecimals = {past}"));
    assert_eq!(
        RelayerConfig::parse(&feed),
        Err(ConfigError::DecimalsOutOfRange(past)),
        "a per-feed override is held to the same bound as the service's"
    );
}

#[test]
fn omitted_retry_settings_are_derived_and_fit_inside_every_heartbeat() {
    // Fixed defaults had the same flaw as the fixed timeout: a constant minute is
    // refused outright for any heartbeat of a minute or less, so the documented
    // default was one such a deployment had to override before starting.
    let long = RelayerConfig::parse(&valid()).expect("the baseline omits [retry]");
    assert_eq!(
        long.backoff_ms(),
        (1_000, 56_250),
        "a quarter of the derived poll interval, which is itself a quarter of the \
         heartbeat -- the ceilings bind only above that"
    );

    for heartbeat_ms in [40_u64, 100, 5_000, 60_000, 200_000, 900_000] {
        let text = valid().replace(
            "heartbeat_ms = 900000",
            &format!("heartbeat_ms = {heartbeat_ms}"),
        );
        let config = RelayerConfig::parse(&text)
            .unwrap_or_else(|error| panic!("a {heartbeat_ms} ms heartbeat should parse: {error}"));
        let (base_ms, max_ms) = config.backoff_ms();
        let timeout_ms = u64::try_from(config.fetch_timeout().as_millis()).expect("fits");
        assert!(
            base_ms > 0 && base_ms <= max_ms,
            "{heartbeat_ms}: {base_ms} vs {max_ms}"
        );
        assert!(
            timeout_ms + max_ms < heartbeat_ms,
            "at a {heartbeat_ms} ms heartbeat a failed round spends {timeout_ms} + {max_ms} ms, \
             so the next round is due before this one finished failing"
        );
    }
}

#[test]
fn a_round_that_could_outlast_its_heartbeat_is_refused_even_when_each_half_fits() {
    // The sum is what competes with the poll interval: a failed round spends the
    // timeout failing and then waits the back-off. @diogofriggo on #79.
    let text = valid().replace("[chain]", "timeout_ms = 120000\n\n[chain]")
        + "\n[retry]\nbase_ms = 1000\nmax_ms = 120000\n";
    assert!(
        matches!(
            RelayerConfig::parse(&text),
            Err(ConfigError::RoundOutlastsPoll { .. })
        ),
        "each half is under the 225000 ms poll interval but together they are over it"
    );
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
    // A ceiling at or past the *poll interval* does not delay a round, it skips
    // one: the daemon waits out a gateway that is answering again, and a price
    // move goes unnoticed for as long as it waits. Measured against the poll
    // rather than the heartbeat since the two became separate values -- the poll
    // is what paces rounds.
    for max_ms in [225_000_u64, 225_001] {
        let text = valid() + &format!("\n[retry]\nbase_ms = 1000\nmax_ms = {max_ms}\n");
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::RetryCeilingOutlastsPoll {
                max_ms,
                poll_ms: 225_000
            }),
            "max_ms = {max_ms} should be refused against a 225000 ms poll interval"
        );
    }
}

#[test]
fn the_worst_price_age_counts_the_rounds_age_and_whole_polls() {
    let with = |heartbeat: u64, poll: Option<u64>| {
        let mut config = RelayerConfig::parse(&valid()).expect("valid");
        config.triggers.heartbeat_ms = heartbeat;
        config.triggers.poll_ms = poll;
        config.worst_price_age_ms(20_000)
    };
    // The defaults: due 820 s after publication, at the fourth 210 s poll, 840 s,
    // plus the round's 20 s. With 30 s to land, 890 s of a 900 s window.
    assert_eq!(with(840_000, None), 860_000);
    // A 300 s poll: due at 820 s, caught at the third poll, 900 s, plus 20.
    assert_eq!(with(840_000, Some(300_000)), 920_000);
    // A heartbeat shorter than the round's age is still one poll away at best.
    assert_eq!(with(10_000, Some(5_000)), 25_000);
}

#[test]
fn a_data_service_that_names_none_is_redstone_primary_prod() {
    // F8: "configurable `dataServiceId` (default `redstone-primary-prod`)". A
    // configuration that gives only its gateways fetches the default.
    let text = valid().replace("name = \"redstone-primary-prod\"\n", "");
    assert!(!text.contains("name ="), "the name line is gone");
    let config = RelayerConfig::parse(&text).expect("a data service without a name is valid");
    assert_eq!(config.data_service.name, "redstone-primary-prod");
    assert_eq!(kanon_relayer::DEFAULT_DATA_SERVICE, "redstone-primary-prod");
}

#[test]
fn a_feeds_own_heartbeat_shorter_than_the_poll_is_refused() {
    // Appended lines belong to the last `[[feed]]`, ETH.
    let text = valid().replace("deviation_bps = 50", "deviation_bps = 50\npoll_ms = 60000")
        + "heartbeat_ms = 30000\n";
    assert_eq!(
        RelayerConfig::parse(&text),
        Err(ConfigError::InFeed {
            feed: "ETH".to_owned(),
            error: Box::new(ConfigError::PollOutlastsHeartbeat {
                poll_ms: 60_000,
                heartbeat_ms: 30_000
            })
        })
    );
}

#[test]
fn a_feeds_own_deviation_is_held_to_the_same_range() {
    let text = valid() + "deviation_bps = 10000\n";
    let refused = RelayerConfig::parse(&text).expect_err("10000 bps is out of range");
    assert_eq!(
        refused,
        ConfigError::InFeed {
            feed: "ETH".to_owned(),
            error: Box::new(ConfigError::DeviationOutOfRange(10_000))
        }
    );
    // The message names the feed, so the operator knows it is ETH's own
    // threshold and not `[triggers]`'s. @diogofriggo on #145.
    assert!(
        refused
            .to_string()
            .starts_with("feed ETH: deviation_bps is 10000"),
        "{refused}"
    );
}

#[test]
fn a_feeds_own_zero_heartbeat_is_named_even_when_the_poll_is_derived() {
    // A derived poll is a quarter of the shortest heartbeat, so a feed's own
    // `heartbeat_ms = 0` made it 1 ms, and a global rule about the poll refused
    // the file first without naming the feed. @diogofriggo on #145.
    let text = valid() + "heartbeat_ms = 0\n";
    assert_eq!(
        RelayerConfig::parse(&text),
        Err(ConfigError::InFeed {
            feed: "ETH".to_owned(),
            error: Box::new(ConfigError::ZeroHeartbeat)
        })
    );
}

#[test]
fn the_endpoints_read_takes_two_fields_and_opens_nothing() {
    // For the module's dashboard reads: no key file is opened and no other
    // rule is checked, so a configuration the daemon would refuse for an
    // unrelated reason still names its endpoints. @diogofriggo on #148.
    let text = r#"
[data_service]
gateways = ["https://a.example", { url = "https://b.example/", api_key_file = "/nonexistent/key" }]

[chain]
sequencer_url = "http://sequencer.example"

[signer]
key_file = "/nonexistent/signing.key"
"#;
    assert_eq!(
        RelayerConfig::endpoints(text),
        Ok(kanon_relayer::Endpoints {
            sequencer_url: "http://sequencer.example".to_owned(),
            gateways: vec![
                "https://a.example".to_owned(),
                "https://b.example/".to_owned()
            ],
        })
    );

    // A gateway that is not a base URL is still refused: the fetch appends
    // its path to the URL as written.
    let query = text.replace("https://a.example", "https://a.example/?x=");
    assert_eq!(
        RelayerConfig::endpoints(&query),
        Err(ConfigError::GatewayUrlNotABase(
            "https://a.example/?x=".to_owned()
        ))
    );
}
