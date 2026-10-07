//! The shipped example parses, and says what the repository says elsewhere.
//!
//! An example configuration that has drifted out of date is worse than none: an
//! operator copies it, the daemon refuses it, and the first impression of the
//! deliverable is that it does not work. So the file is read from disk here
//! rather than duplicated, and the two values that are claims about the rest of
//! the repository are asserted rather than trusted.

use kanon_relayer::RelayerConfig;

fn example() -> RelayerConfig {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("relayer.example.toml");
    let text = std::fs::read_to_string(&path).expect("the example config ships with the crate");
    RelayerConfig::parse(&text).expect("the shipped example is a configuration the daemon accepts")
}

#[test]
fn the_shipped_example_is_accepted() {
    let config = example();
    assert_eq!(config.data_service.name, "redstone-primary-prod");
    assert!(
        config.data_service.gateways.len() > 1,
        "the example should show more than one gateway: one gateway makes the parallel \
         fetch look like a fallback order, which is the misreading M4-03 has to avoid"
    );
}

#[test]
fn the_example_carries_f7s_five_feeds() {
    // The five `FEEDS.md` records and M2-11 registered. An example listing three
    // of them would quietly teach an operator the wrong day-one set.
    let config = example();
    let ids: Vec<&str> = config.feeds.iter().map(|feed| feed.id.as_str()).collect();
    assert_eq!(ids, ["BTC", "ETH", "SOL", "XMR", "ZEC"]);
}

#[test]
fn the_example_heartbeat_fits_inside_the_window_this_repository_registers() {
    // A heartbeat longer than a feed's own `max_age_ms` lets the published price
    // age out of validity between submissions. Held against the window the
    // deploy script actually registers -- not the fifteen-minute ceiling any
    // feed may, which is what this used to check, and passed at 900,000 against
    // feeds registered with 180,000. @diogofriggo on #105.
    use kanon_relayer::{INCLUSION_ALLOWANCE_MS, ROUND_AGE_MS};

    // The script's one default, by name, so a second default cannot drift
    // past this unread. @diogofriggo on #108.
    let script = include_str!("../../scripts/deploy-aggregator.sh");
    let mut defaults = script
        .lines()
        .filter_map(|line| line.strip_prefix("readonly DEFAULT_MAX_AGE_MS="));
    let registered: u64 = defaults
        .next()
        .and_then(|digits| digits.trim().parse().ok())
        .expect("the deploy script states `readonly DEFAULT_MAX_AGE_MS=`");
    assert!(
        defaults.next().is_none(),
        "the deploy script states its default window twice"
    );
    assert_eq!(
        script.matches("MAX_AGE_MS:-").count(),
        script.matches("MAX_AGE_MS:-$DEFAULT_MAX_AGE_MS}").count(),
        "a MAX_AGE_MS fallback in the deploy script is not the shared default"
    );
    // The oldest the price gets before its replacement is sent: the heartbeat
    // kept at whole polls, from a round already ROUND_AGE_MS old.
    let heartbeat = example().worst_price_age_ms(ROUND_AGE_MS);
    assert!(
        heartbeat + INCLUSION_ALLOWANCE_MS <= registered,
        "the example's price can reach {heartbeat} ms before its replacement is sent; with \
         {INCLUSION_ALLOWANCE_MS} ms for a submission to land, that outlasts the \
         {registered} ms window the deploy script registers, so the published price would \
         go stale between rounds"
    );
}

#[test]
fn the_example_timeout_is_shorter_than_its_heartbeat() {
    // The rule the daemon enforces, asserted on the file an operator copies: an
    // example that could not be loaded is the worst kind of example.
    let config = example();
    let timeout = u64::try_from(config.fetch_timeout().as_millis()).expect("fits");
    assert!(
        timeout < config.triggers.heartbeat_ms,
        "the example would be refused by its own validation"
    );
}
