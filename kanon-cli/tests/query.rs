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

/// The feed account `kanon query` reads for the registered decimals, derived the
/// same way.
fn feed_account(feed: &str) -> [u8; 32] {
    let program = kanon_chain::submit::program_id(PROGRAM).expect("the published id is hex");
    let feed_id = kanon_chain::padded_feed_id(feed).expect("a short feed id");
    *kanon_sdk::feed_account_id(&program, &feed_id).value()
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
    // Two reads, at once, so in either order: the price account, and the feed
    // account for the decimals the price is rounded to.
    let mut asked = chain.asked();
    asked.sort();
    let mut derived = vec![
        fake_sequencer::wire(&feed_account("BTC")),
        fake_sequencer::wire(&price_account("BTC")),
    ];
    derived.sort();
    assert_eq!(
        asked, derived,
        "the binary asked about different accounts than `kanon query BTC` derives"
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
    // The fixture answers the feed account with price-account bytes, which do not
    // decode as a registration, so there are no decimals to round by and `price`
    // is the exact rendering.
    assert_eq!(parsed["decimals"], serde_json::Value::Null);
    assert_eq!(parsed["price_exact"], "65000");
    assert_eq!(parsed["timestamp_ms"], 1_800_000_000_000_u64);
    assert_eq!(
        parsed["account"],
        serde_json::Value::String(price_account("BTC").iter().fold(
            String::new(),
            |mut text, byte| {
                use std::fmt::Write as _;
                write!(text, "{byte:02x}").expect("writing to a String");
                text
            }
        ))
    );
}

#[test]
fn a_price_is_rounded_to_the_decimals_the_feed_is_registered_at() {
    // BTC's median in the committed RedStone capture, at eight decimals, as the
    // aggregator stores it. Rendered exactly it reads 62818.956373469999999999,
    // one unit short of what was signed; at the registered eight places it is
    // the signed number again. The same two renderings the dashboard shows.
    use borsh::BorshSerialize as _;
    let registration = aggregator_program::FeedAccount {
        feed_id: kanon_chain::padded_feed_id("BTC").expect("a short feed id"),
        base_asset: [1; 32],
        quote_asset: [2; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: vec![[3; 20]],
        threshold: 1,
        paused: false,
    };
    let mut feed_data = Vec::new();
    registration
        .serialize(&mut feed_data)
        .expect("a feed account borshes");
    let mut price_data = price_account_data(0, 1_800_000_000_000);
    {
        use aggregator_program::kanon_idl::OraclePriceAccount;
        use borsh::BorshDeserialize as _;
        let mut account = OraclePriceAccount::try_from_slice(&price_data).expect("decodes");
        account.price = 1_158_805_211_198_926_588_953_539;
        price_data.clear();
        account
            .serialize(&mut price_data)
            .expect("a price account borshes");
    }
    let chain = fake_sequencer::serving(Answer::PerAccount(vec![
        (fake_sequencer::wire(&feed_account("BTC")), feed_data),
        (fake_sequencer::wire(&price_account("BTC")), price_data),
    ]));
    let run = |json: bool| {
        let mut args = vec![
            "query",
            "BTC",
            "--sequencer",
            &chain.url,
            "--program",
            PROGRAM,
        ];
        if json {
            args.push("--json");
        }
        let output = kanon(&args);
        assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
        stdout(&output)
    };

    let parsed: serde_json::Value = serde_json::from_str(&run(true)).expect("one JSON object");
    assert_eq!(parsed["price"], "62818.95637347");
    assert_eq!(parsed["price_exact"], "62818.956373469999999999");
    assert_eq!(parsed["decimals"], 8);
    assert_eq!(parsed["price_q64_64"], "1158805211198926588953539");

    let printed = run(false);
    assert!(printed.contains("62818.95637347 (8 decimals)"), "{printed}");
    assert!(
        printed.contains("62818.956373469999999999 (exact)"),
        "{printed}"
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

#[test]
fn program_reads_the_header_the_loader_holds() {
    // Encoded by the loader's own writer, so the fixture is what a chain holds
    // and cannot drift from it: a bare borsh header was right until LEZ #943
    // tagged the loader's state, and this test kept passing on the old shape.
    use program_loader_core::LoaderActorState as _;
    let header = lee_core::program::ProgramHeader {
        image_id: [1, 2, 3, 4, 5, 6, 7, 0xdead_beef],
        program_first_segment: lee_core::account::AccountId::new([0x5e; 32]),
        immutable: false,
    };
    let data = header.to_loader_actor_state();
    let chain = fake_sequencer::serving(Answer::Data(data));

    let output = kanon(&[
        "program",
        "--json",
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let answer: serde_json::Value =
        serde_json::from_str(&stdout(&output)).expect("--json prints one object");
    assert_eq!(
        answer["image_id"],
        serde_json::json!([1, 2, 3, 4, 5, 6, 7, 0xdead_beef_u32])
    );
    assert_eq!(answer["image_id_hex"].as_str().map(str::len), Some(64));
    assert!(
        answer["image_id_hex"]
            .as_str()
            .unwrap_or_default()
            .ends_with("efbeadde"),
        "the words are little-endian, as risc0's digest bytes are: {answer}"
    );
    assert_eq!(answer["first_segment"], "5e".repeat(32));
    assert_eq!(answer["immutable"], false);
    // Read at the program id itself: the header account is the program. (The
    // fake answers in whichever actor state is asked, so that the actor is the
    // loader's is held by the decode above, not by this.)
    let program = kanon_chain::account_bytes(PROGRAM).expect("hex");
    assert_eq!(chain.asked(), vec![fake_sequencer::wire(&program)]);
}

#[test]
fn program_refuses_a_segment_where_a_header_should_be() {
    // What the loader's tag is for: a segment's bytes are not a header, even
    // when they would decode as one untagged.
    use program_loader_core::LoaderActorState as _;
    let segment = program_loader_core::ProgramSegment {
        bytecode: vec![0xaa; 64],
        next_segment: None,
    };
    let chain = fake_sequencer::serving(Answer::Data(segment.to_loader_actor_state()));
    let output = kanon(&["program", "--sequencer", &chain.url, "--program", PROGRAM]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("is not a program header"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn program_where_nothing_is_deployed_exits_three() {
    let chain = fake_sequencer::serving(Answer::Empty);
    let output = kanon(&["program", "--sequencer", &chain.url, "--program", PROGRAM]);
    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("no program is deployed"),
        "{}",
        stderr(&output)
    );
}
