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
fn the_example_heartbeat_does_not_exceed_the_longest_window_a_feed_may_register() {
    // MAX_MAX_AGE_MS is fifteen minutes. A heartbeat longer than a feed's own
    // `max_age_ms` lets the published price age out of validity between
    // submissions, so the example must not ship a value that does it.
    const MAX_MAX_AGE_MS: u64 = 15 * 60 * 1_000;
    let heartbeat = example().triggers.heartbeat_ms;
    assert!(
        heartbeat <= MAX_MAX_AGE_MS,
        "the example heartbeat is {heartbeat} ms, past the {MAX_MAX_AGE_MS} ms ceiling a feed \
         may legally register, so a price published on it could expire before the next round"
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
