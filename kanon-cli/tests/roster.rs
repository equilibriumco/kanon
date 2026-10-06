//! `kanon roster`, the signer-roster watch (M5-14).
//!
//! The gateway is the committed capture: five real `RedStone` signers on BTC, each
//! recovered from its own signature. What varies is the roster the feed is
//! registered with, so each test is a drift a scheduler should, or should not,
//! alert on. The capture is one round, so these watch one; a second round never
//! comes, which is how the not-keeping-up case is made.

#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use std::process::{Command, Output};

use fake_sequencer::Answer;

const PROGRAM: &str = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7";
const SERVED: &str = include_str!("../../kanon-relayer/tests/fixtures/gateway-latest.json");

/// The five addresses that signed the capture's BTC packages, lower-case as the
/// report prints them.
const CAPTURED: [&str; 5] = [
    "0xdd682daec5a90dd295d14da4b0bec9281017b5be",
    "0x8bb8f32df04c8b654987daaed53d6b6091e3b774",
    "0x51ce04be4b3e32572c4ec9135221d0691ba7d202",
    "0x9c5ae89c4af6aa32ce58588dbaf90d18a855b6de",
    "0xdeb22f54738d54976c4c0fe5ce6d408e40d88499",
];

/// A signer that never signs anything here: a roster member gone quiet.
const QUIET: &str = "0x1111111111111111111111111111111111111111";

fn kanon(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kanon"))
        .env_clear()
        .args(args)
        .output()
        .expect("the binary this test built runs")
}

fn address(hex: &str) -> [u8; 20] {
    let digits = hex.strip_prefix("0x").unwrap_or(hex);
    let mut out = [0_u8; 20];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16).expect("hex");
    }
    out
}

/// A sequencer whose BTC feed is registered with `roster` at `threshold`.
fn chain_with(roster: &[&str], threshold: u8) -> fake_sequencer::FakeSequencer {
    use borsh::BorshSerialize as _;

    let feed_id = kanon_chain::padded_feed_id("BTC").expect("a short feed id");
    let account = aggregator_program::FeedAccount {
        feed_id,
        base_asset: [0xaa; 32],
        quote_asset: [0xbb; 32],
        decimals: 8,
        max_age_ms: 900_000,
        signers: roster.iter().map(|hex| address(hex)).collect(),
        threshold,
        paused: false,
    };
    let mut registered = Vec::new();
    account
        .serialize(&mut registered)
        .expect("a feed account borshes");
    let program = kanon_chain::submit::program_id(PROGRAM).expect("the published id is hex");
    let feed_account = kanon_sdk::feed_account_id(&program, &feed_id);
    fake_sequencer::serving(Answer::PerAccount(vec![(
        fake_sequencer::wire(feed_account.value()),
        registered,
    )]))
}

fn watch(chain: &fake_sequencer::FakeSequencer, gateway: &str, extra: &[&str]) -> Output {
    let mut args = vec![
        "roster",
        "BTC",
        "--gateway",
        gateway,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ];
    if !extra.contains(&"--rounds") {
        args.extend_from_slice(&["--rounds", "1"]);
    }
    args.extend_from_slice(extra);
    kanon(&args)
}

fn report(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not the JSON report ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

#[test]
fn a_roster_the_gateway_serves_exactly_is_no_drift() {
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(&CAPTURED, 3);

    let output = watch(&chain, &gateway.url, &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("strangers  none"), "{stdout}");
    assert!(stdout.contains("silent     none"), "{stdout}");
    assert!(
        stdout.contains("on roster  at least 5 per round"),
        "{stdout}"
    );
}

#[test]
fn signers_the_roster_does_not_hold_are_strangers_and_exit_six() {
    // A roster of two against five served: what RedStone adding signers looks
    // like, or a roster kept deliberately narrow.
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(&CAPTURED[..2], 2);

    let output = watch(&chain, &gateway.url, &["--json"]);
    assert_eq!(output.status.code(), Some(6), "{output:?}");
    let report = report(&output);
    let strangers: Vec<&str> = report["strangers"]
        .as_array()
        .expect("strangers")
        .iter()
        .map(|s| s.as_str().expect("an address"))
        .collect();
    // In address order, which the three left out of the roster already are.
    assert_eq!(strangers, CAPTURED[2..].to_vec());
    assert_eq!(report["silent"], serde_json::json!([]));
    assert_eq!(report["drift"], true);
}

#[test]
fn a_roster_signer_that_never_signs_is_silent_and_exit_six() {
    // The direction that matters: a signer RedStone removed still holds a vote
    // here, and the only sign of it is that it stops appearing.
    let gateway = fake_gateway::serving(200, SERVED);
    let roster = [
        CAPTURED[0],
        CAPTURED[1],
        CAPTURED[2],
        CAPTURED[3],
        CAPTURED[4],
        QUIET,
    ];
    let chain = chain_with(&roster, 3);

    let output = watch(&chain, &gateway.url, &["--json"]);
    assert_eq!(output.status.code(), Some(6), "{output:?}");
    let report = report(&output);
    assert_eq!(report["silent"], serde_json::json!([QUIET]));
    assert_eq!(report["strangers"], serde_json::json!([]));
    assert_eq!(report["rounds"][0]["on_roster"], 5);
}

#[test]
fn a_gateway_that_serves_no_new_round_in_time_is_not_keeping_up() {
    // The capture never changes, so a second round never arrives: exit 1, the
    // gateway's problem and worth a retry, not drift.
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(&CAPTURED, 3);

    let output = watch(&chain, &gateway.url, &["--rounds", "2", "--timeout-s", "3"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("is not keeping up"), "{stderr}");
}

#[test]
fn watching_no_rounds_is_refused() {
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(&CAPTURED, 3);

    let output = watch(&chain, &gateway.url, &["--rounds", "0"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn a_package_that_does_not_reconstruct_is_reported_as_dropped_not_only_as_silence() {
    // One signer's value altered after signing: the signature no longer
    // recovers to that signer at any scale, so the package is dropped and the
    // signer is missing from the round. That reads as a removal unless the
    // drop is said too. @diogofriggo on #117.
    let mut served: serde_json::Value = serde_json::from_str(SERVED).expect("the capture parses");
    let packages = served["BTC"].as_array_mut().expect("BTC packages");
    let altered = packages
        .iter_mut()
        .find(|package| {
            package["signerAddress"]
                .as_str()
                .map(str::to_lowercase)
                .as_deref()
                == Some(CAPTURED[4])
        })
        .expect("the fifth signer's package");
    altered["dataPoints"][0]["value"] = serde_json::json!(1.0);
    let body: &'static str = Box::leak(served.to_string().into_boxed_str());

    let gateway = fake_gateway::serving(200, body);
    let chain = chain_with(&CAPTURED, 3);
    let output = watch(&chain, &gateway.url, &["--json"]);

    assert_eq!(output.status.code(), Some(6), "{output:?}");
    let report = report(&output);
    assert_eq!(report["silent"], serde_json::json!([CAPTURED[4]]));
    assert_eq!(report["dropped"], 1);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("kanon: BTC: a package was dropped:"),
        "{stderr}"
    );
}
