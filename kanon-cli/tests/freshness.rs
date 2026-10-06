//! `kanon freshness`, the feed freshness watch (M5-11).
//!
//! The sequencer is a fixture holding, per feed, a registration with a
//! fifteen-minute window and a price account observed some time before the
//! chain's clock. Each test is a state a scheduler should, or should not, alert
//! on, and the edges are pinned where a consumer's own check draws them: a price
//! exactly its window old is still accepted, one millisecond more is not.

#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use std::process::{Command, Output};

use fake_sequencer::Answer;

const PROGRAM: &str = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7";

/// The chain's time in every fixture.
const NOW_MS: u64 = 1_800_000_000_000;
/// The window every feed here is registered with: fifteen minutes.
const WINDOW_MS: u64 = 900_000;

/// How a feed is set up: paused or not, and how old its price is, if it has one.
struct Feed {
    name: &'static str,
    paused: bool,
    age_ms: Option<u64>,
}

const fn feed(name: &'static str, age_ms: Option<u64>) -> Feed {
    Feed {
        name,
        paused: false,
        age_ms,
    }
}

fn chain(feeds: &[Feed]) -> fake_sequencer::FakeSequencer {
    use aggregator_program::kanon_idl::{AccountId, OraclePriceAccount};
    use borsh::BorshSerialize as _;

    let program = kanon_chain::submit::program_id(PROGRAM).expect("the published id is hex");
    let mut accounts = vec![(
        fake_sequencer::wire(kanon_sdk::clock_selector().account_id.value()),
        fake_sequencer::clock_data(NOW_MS),
    )];
    for feed in feeds {
        let feed_id = kanon_chain::padded_feed_id(feed.name).expect("a short feed id");
        let registration = aggregator_program::FeedAccount {
            feed_id,
            base_asset: [0xaa; 32],
            quote_asset: [0xbb; 32],
            decimals: 8,
            max_age_ms: WINDOW_MS,
            signers: vec![[1; 20], [2; 20], [3; 20]],
            threshold: 3,
            paused: feed.paused,
        };
        let mut bytes = Vec::new();
        registration.serialize(&mut bytes).expect("borshes");
        let feed_account = kanon_sdk::feed_account_id(&program, &feed_id);
        accounts.push((fake_sequencer::wire(feed_account.value()), bytes));

        if let Some(age) = feed.age_ms {
            let price = OraclePriceAccount {
                base_asset: AccountId::new([0xaa; 32]),
                quote_asset: AccountId::new([0xbb; 32]),
                price: 65_000 << 64,
                timestamp: NOW_MS - age,
                source_id: AccountId::new([0; 32]),
                confidence_interval: 0,
            };
            let mut bytes = Vec::new();
            price.serialize(&mut bytes).expect("borshes");
            let price_account = kanon_sdk::price_account_id(&program, &feed_account);
            accounts.push((fake_sequencer::wire(price_account.value()), bytes));
        }
    }
    fake_sequencer::serving(Answer::PerAccount(accounts))
}

fn freshness(chain: &fake_sequencer::FakeSequencer, args: &[&str]) -> Output {
    let mut all = vec!["freshness"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--sequencer", &chain.url, "--program", PROGRAM, "--json"]);
    Command::new(env!("CARGO_BIN_EXE_kanon"))
        .env_clear()
        .args(&all)
        .output()
        .expect("the binary this test built runs")
}

fn report(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not the JSON report ({error}): {} / {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn states(output: &Output) -> Vec<String> {
    report(output)["feeds"]
        .as_array()
        .expect("feeds")
        .iter()
        .map(|feed| feed["state"].as_str().expect("a state").to_owned())
        .collect()
}

#[test]
fn a_feed_well_inside_its_window_is_fresh_and_exits_zero() {
    let chain = chain(&[feed("BTC", Some(400_000))]);
    let output = freshness(&chain, &["BTC"]);

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report = report(&output);
    assert_eq!(report["now_ms"], NOW_MS);
    assert_eq!(report["feeds"][0]["state"], "fresh");
    assert_eq!(report["feeds"][0]["age_ms"], 400_000);
    assert_eq!(report["feeds"][0]["remaining_ms"], WINDOW_MS - 400_000);
}

#[test]
fn every_state_is_reported_and_any_alerting_one_exits_seven() {
    let paused = Feed {
        name: "ZEC",
        paused: true,
        age_ms: Some(3_600_000),
    };
    let chain = chain(&[
        feed("BTC", Some(400_000)),
        feed("ETH", Some(WINDOW_MS - 20_000)),
        feed("SOL", Some(WINDOW_MS + 100_000)),
        feed("XMR", None),
        paused,
    ]);
    let output = freshness(&chain, &["BTC", "ETH", "SOL", "XMR", "ZEC"]);

    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert_eq!(
        states(&output),
        ["fresh", "going_stale", "stale", "unpublished", "paused"]
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("ETH going stale"), "{stderr}");
    assert!(stderr.contains("SOL STALE"), "{stderr}");
    assert!(stderr.contains("XMR never published"), "{stderr}");
    assert!(
        !stderr.contains("ZEC"),
        "a paused feed is not an alert: {stderr}"
    );
}

#[test]
fn a_paused_feed_is_reported_and_not_alerted_on() {
    let paused = Feed {
        name: "ZEC",
        paused: true,
        age_ms: Some(3_600_000),
    };
    let chain = chain(&[paused]);
    let output = freshness(&chain, &["ZEC"]);

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(states(&output), ["paused"]);
}

#[test]
fn a_feed_never_published_is_an_alert() {
    let chain = chain(&[feed("XMR", None)]);
    let output = freshness(&chain, &["XMR"]);

    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert_eq!(states(&output), ["unpublished"]);
}

#[test]
fn the_window_edge_is_where_a_consumer_draws_it() {
    // A consumer refuses a price older than its window, not one exactly as old
    // (`kanon_sdk::push::read_price`). With no warning margin, exactly the
    // window is fresh and one millisecond more is stale.
    let chain = chain(&[
        feed("BTC", Some(WINDOW_MS)),
        feed("ETH", Some(WINDOW_MS + 1)),
    ]);
    let output = freshness(&chain, &["BTC", "ETH", "--warn-ms", "0"]);

    assert_eq!(states(&output), ["fresh", "stale"]);
    assert_eq!(output.status.code(), Some(7));
}

#[test]
fn going_stale_turns_on_the_warning_margin_exactly() {
    // Twenty seconds left: going stale under the default thirty, fresh under a
    // margin of twenty, since only less than the margin warns.
    let chain = chain(&[feed("ETH", Some(WINDOW_MS - 20_000))]);

    let default = freshness(&chain, &["ETH"]);
    assert_eq!(states(&default), ["going_stale"]);
    assert_eq!(default.status.code(), Some(7));

    let at_margin = freshness(&chain, &["ETH", "--warn-ms", "20000"]);
    assert_eq!(states(&at_margin), ["fresh"]);
    assert_eq!(at_margin.status.code(), Some(0));

    let past_margin = freshness(&chain, &["ETH", "--warn-ms", "20001"]);
    assert_eq!(states(&past_margin), ["going_stale"]);
}

#[test]
fn the_warning_default_is_the_relayers_inclusion_allowance() {
    // The module says the default is "the time a submission is allowed to
    // land", which is `kanon_relayer::INCLUSION_ALLOWANCE_MS`, the figure the
    // relayer holds its heartbeat against. `kanon-cli` cannot import it, so both
    // are read out of their sources and held equal. @diogofriggo on #118.
    let relayer = include_str!("../../kanon-relayer/src/lib.rs");
    let allowance = relayer
        .split_once("pub const INCLUSION_ALLOWANCE_MS: u64 = ")
        .and_then(|(_, rest)| rest.split_once(';'))
        .map(|(figure, _)| figure.replace('_', ""))
        .expect("the relayer defines its inclusion allowance");
    let freshness = include_str!("../src/freshness.rs");
    let default = freshness
        .split_once("pub warn_ms: u64")
        .map(|(before, _)| before)
        .and_then(|before| before.rsplit_once("default_value_t = "))
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(figure, _)| figure.replace('_', ""))
        .expect("--warn-ms has a default");
    assert_eq!(default, allowance);
}
