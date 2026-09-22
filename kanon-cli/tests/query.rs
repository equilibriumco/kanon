//! `kanon query`, run as a caller runs it (M4-14).
//!
//! @diogofriggo on #85: the only tests here were over `decimal` and
//! `padded_feed_id`, two pure functions, while `run()`, the account derivation,
//! `--json` and the exit-code mapping had none -- and the exit codes are what
//! this command argues hardest for, checked by hand against the public testnet
//! rather than by CI. `traceability/matrix.toml` cited exactly those two tests
//! as U3's evidence.
//!
//! These run the built binary as a child process rather than calling a function.
//! That is the point: an exit code is not observable from inside the program,
//! and neither is what actually reaches stdout. `CARGO_BIN_EXE_kanon` is the
//! binary this test's own build produced, so there is no path to get wrong.

#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use std::process::{Command, Output};

use fake_sequencer::Answer;

/// The aggregator `TESTNET.md` publishes.
const PROGRAM: &str = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7";

/// The price account `kanon query BTC` should derive against [`PROGRAM`].
///
/// Derived here the same way the binary derives it, which is deliberate: what
/// this pins is that the binary asks about *this* account and not another one,
/// and the fixture records what it was asked. A literal would pin the
/// derivation's current output instead, which is `kanon-sdk`'s test to own.
fn price_account(feed: &str) -> [u8; 32] {
    let program = kanon_chain::submit::program_id(PROGRAM).expect("the published id is hex");
    let feed_id = kanon_chain::padded_feed_id(feed).expect("a short feed id");
    let feed_account = kanon_sdk::feed_account_id(&program, &feed_id);
    *kanon_sdk::price_account_id(&program, &feed_account).value()
}

/// A price account holding `price` whole units, observed at `timestamp`.
fn price_account_data(price: u128, timestamp: u64) -> Vec<u8> {
    use aggregator_program::kanon_idl::{AccountId, OraclePriceAccount};
    use borsh::BorshSerialize as _;

    let account = OraclePriceAccount {
        base_asset: AccountId::new([0; 32]),
        quote_asset: AccountId::new([0; 32]),
        price: price << 64,
        timestamp,
        source_id: AccountId::new([0; 32]),
        confidence_interval: 0,
    };
    let mut out = Vec::new();
    account
        .serialize(&mut out)
        .expect("a price account borshes");
    out
}

/// Runs the built binary with the given arguments and nothing inherited.
///
/// `env_clear` matters: `--sequencer` and `--program` both read from the
/// environment, so a developer with `KANON_SEQUENCER_URL` set would otherwise
/// get different results from CI.
fn kanon(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kanon"))
        .env_clear()
        .args(args)
        .output()
        .expect("the binary this test built runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap_or(-1)
}

#[test]
fn a_published_price_is_read_from_the_account_the_derivation_names() {
    let chain =
        fake_sequencer::serving(Answer::Data(price_account_data(65_000, 1_800_000_000_000)));
    let output = kanon(&[
        "query",
        "BTC",
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    // The derivation, asserted where it is observable: which account the
    // sequencer was asked about.
    assert_eq!(
        chain.asked(),
        vec![fake_sequencer::wire(&price_account("BTC"))],
        "the binary asked about a different account than `kanon query BTC` derives"
    );

    let printed = stdout(&output);
    assert!(printed.contains("65000"), "the price is missing: {printed}");
    assert!(
        printed.contains("1800000000000"),
        "the observation time is missing: {printed}"
    );
}

#[test]
fn the_json_rendering_is_an_object_a_script_can_parse() {
    let chain =
        fake_sequencer::serving(Answer::Data(price_account_data(65_000, 1_800_000_000_000)));
    let output = kanon(&[
        "query",
        "BTC",
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
        "--json",
    ]);

    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    let parsed: serde_json::Value =
        serde_json::from_str(&stdout(&output)).expect("`--json` prints one JSON object");
    assert_eq!(parsed["feed"], "BTC");
    assert_eq!(parsed["price"], "65000");
    assert_eq!(parsed["timestamp_ms"], 1_800_000_000_000_u64);
    assert_eq!(
        parsed["account"],
        serde_json::Value::String(
            price_account("BTC")
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        )
    );
}

#[test]
fn a_feed_that_was_never_published_exits_three_and_not_one() {
    // 3 rather than 1, and the distinction is the whole argument for having it:
    // an unwritten account is a true answer to the question asked, not a network
    // problem, and a feed registered an hour ago will publish later.
    let chain = fake_sequencer::serving(Answer::Empty);
    let output = kanon(&[
        "query",
        "BTC",
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
    assert!(stdout(&output).is_empty(), "nothing was published to print");
}

#[test]
fn a_sequencer_that_refuses_exits_one() {
    let chain = fake_sequencer::serving(Answer::Refusal);
    let output = kanon(&[
        "query",
        "BTC",
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("refused"),
        "the refusal is not named: {}",
        stderr(&output)
    );
}

#[test]
fn a_malformed_program_id_exits_two_without_asking_the_chain() {
    let chain = fake_sequencer::serving(Answer::Empty);
    let output = kanon(&[
        "query",
        "BTC",
        "--sequencer",
        &chain.url,
        "--program",
        "nope",
    ]);

    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        chain.asked().is_empty(),
        "an argument that cannot be right was carried to the network anyway"
    );
}

#[test]
fn a_feed_id_too_long_to_store_exits_two_without_asking_the_chain() {
    // The half of the shared `padded_feed_id` that matters here: truncating
    // would derive a different account and report its price as this feed's.
    let chain = fake_sequencer::serving(Answer::Empty);
    let long = "X".repeat(33);
    let output = kanon(&[
        "query",
        &long,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(chain.asked().is_empty());
}

#[test]
fn a_sequencer_this_will_not_talk_to_is_refused_before_any_request() {
    // The rule the daemon holds its sequencer to, applied here because the price
    // account id on the wire says which feed is being asked about. Each of these
    // is a case the relayer already refuses.
    for sequencer in [
        "http://sequencer.example",
        "https://user:pass@sequencer.example",
        "http://127.0.0.1.evil.tld",
        "ftp://sequencer.example",
        "https://",
    ] {
        let output = kanon(&[
            "query",
            "BTC",
            "--sequencer",
            sequencer,
            "--program",
            PROGRAM,
        ]);
        assert_eq!(
            code(&output),
            2,
            "{sequencer} was not refused; stderr: {}",
            stderr(&output)
        );
    }

    // And the exemption that makes the tests above possible is still there.
    let chain = fake_sequencer::serving(Answer::Empty);
    assert!(chain.url.starts_with("http://127.0.0.1:"), "{}", chain.url);
    let output = kanon(&[
        "query",
        "BTC",
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    assert_eq!(
        code(&output),
        3,
        "loopback http is the deliberate exemption"
    );
}

#[test]
fn a_failure_under_json_is_a_json_object_rather_than_a_sentence() {
    // Exit 3 is a normal answer to a script's question, so `--json` has to mean
    // one thing on both paths. @diogofriggo on #85.
    let chain = fake_sequencer::serving(Answer::Empty);
    let output = kanon(&[
        "query",
        "BTC",
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
        "--json",
    ]);

    assert_eq!(code(&output), 3);
    let parsed: serde_json::Value = serde_json::from_str(&stderr(&output))
        .unwrap_or_else(|error| panic!("stderr is not JSON under --json: {error}"));
    assert_eq!(parsed["code"], 3);
    assert!(
        parsed["error"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "the object carries no message: {parsed}"
    );
}
