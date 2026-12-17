//! `kanon dry-run`, and the promise M3-04 makes about its error codes (M4-16).
//!
//! The payloads here are the committed capture, which is real `RedStone` data
//! signed by real `RedStone` keys. That matters: a dry run over a fabricated
//! payload would exercise the plumbing and none of the verification, and
//! verification is the command.
//!
//! The clock the fixture serves is set to the capture's own timestamp, so a
//! package is zero milliseconds old. Staleness is then something a test turns on
//! deliberately rather than something that arrives when the capture ages.

#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use std::process::{Command, Output};

use fake_sequencer::Answer;

const PROGRAM: &str = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7";
const SERVED: &str = include_str!("../../kanon-relayer/tests/fixtures/gateway-latest.json");

/// When every package in the capture was signed.
const CAPTURED_AT_MS: u64 = 1_789_384_820_000;

/// The five addresses that signed the capture's BTC packages.
const ROSTER: [&str; 5] = [
    "0xDD682daEC5A90dD295d14DA4b0bec9281017b5bE",
    "0x8BB8F32Df04c8b654987DAaeD53D6B6091e3B774",
    "0x51Ce04Be4b3E32572C4Ec9135221d0691Ba7d202",
    "0x9c5AE89C4Af6aA32cE58588DBaF90d18a855B6de",
    "0xdEB22f54738d54976C4c0fe5ce6d408E40d88499",
];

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

fn program() -> lee::AccountId {
    kanon_chain::submit::program_id(PROGRAM).expect("the published id is hex")
}

fn address(hex: &str) -> [u8; 20] {
    let digits = hex.strip_prefix("0x").unwrap_or(hex);
    let bytes = digits.as_bytes();
    let mut out = [0_u8; 20];
    for (index, byte) in out.iter_mut().enumerate() {
        let high = char::from(bytes[index * 2]).to_digit(16).expect("hex");
        let low = char::from(bytes[index * 2 + 1]).to_digit(16).expect("hex");
        *byte = u8::try_from(high * 16 + low).expect("a byte");
    }
    out
}

/// A sequencer serving a feed registered with `signers` at `threshold`, and a
/// clock reading `now_ms`.
fn chain_with(signers: &[&str], threshold: u8, now_ms: u64) -> fake_sequencer::FakeSequencer {
    chain_at(signers, threshold, now_ms, 8)
}

/// The same, at a chosen scale.
fn chain_at(
    signers: &[&str],
    threshold: u8,
    now_ms: u64,
    decimals: u8,
) -> fake_sequencer::FakeSequencer {
    use borsh::BorshSerialize as _;

    let feed_id = kanon_chain::padded_feed_id("BTC").expect("a short feed id");
    let account = aggregator_program::FeedAccount {
        feed_id,
        base_asset: [0xaa; 32],
        quote_asset: [0xbb; 32],
        decimals,
        max_age_ms: 180_000,
        signers: signers.iter().map(|hex| address(hex)).collect(),
        threshold,
        paused: false,
    };
    let mut registered = Vec::new();
    account
        .serialize(&mut registered)
        .expect("a feed account borshes");

    let feed_account = kanon_sdk::feed_account_id(&program(), &feed_id);
    let clock_account = kanon_sdk::clock_actor().account_id;

    fake_sequencer::serving(Answer::PerAccount(vec![
        (fake_sequencer::wire(feed_account.value()), registered),
        (
            fake_sequencer::wire(clock_account.value()),
            fake_sequencer::clock_data(now_ms),
        ),
    ]))
}

/// A payload built from the first `packages` of the capture's BTC packages.
///
/// Fewer than five is how a threshold is missed without anything else changing:
/// the packages are real and their signatures verify, there are simply not
/// enough of them.
fn payload_file(name: &str, packages: usize) -> std::path::PathBuf {
    let reconstructed = kanon_sdk::payload::parse_latest(SERVED, |id| id == "BTC", |_| 8)
        .expect("the committed capture parses");
    let kept = reconstructed.kept.get("BTC").expect("the capture has BTC");
    assert!(
        packages <= kept.len(),
        "the capture has {} BTC packages, not {packages}",
        kept.len()
    );
    let bytes = kanon_sdk::payload::payload(&kept[..packages]);

    let dir = std::env::temp_dir().join(format!(
        "kanon-cli-dry-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).expect("a writable temporary directory");
    let path = dir.join("payload.bin");
    std::fs::write(&path, bytes).expect("the payload file is writable");
    path
}

#[test]
fn a_payload_that_meets_the_registered_threshold_verifies() {
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--gateway",
        &gateway.url,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    let printed = stdout(&output);
    assert!(printed.contains("verified   yes"), "{printed}");

    // The median of the capture's five BTC values is 77772.695, and that is the
    // price line: rounded to the feed's eight registered places, it is the number
    // that was signed. The stored value is not that. 77772.695 has no exact binary
    // representation, so converting 7777269500000 at eight decimals to `Q64.64`
    // truncates and the stored value is strictly below it; the `(exact)` line
    // prints it digit by digit, which is the whole reason `decimal` does not go
    // through an `f64`.
    //
    // Computed rather than pasted back from a failing run:
    //   raw   = 7777269500000 * 2^64 / 10^8 = 1434653000587670476417925
    //   frac  = raw mod 2^64, taken a digit at a time
    //   at 8  = Python `decimal`, halves up: 77772.695
    assert!(
        printed.contains("price      77772.695\n"),
        "the price at the registered decimals: {printed}"
    );
    assert!(
        printed.contains("77772.694999999999999999 (exact)"),
        "the exact stored value, not the decimal it was scaled from: {printed}"
    );
    assert!(
        printed.contains("1434653000587670476417925 (Q64.64)"),
        "{printed}"
    );
    assert!(
        printed.contains("5 of 5 authorised, threshold 3"),
        "the quorum is the thing pull mode exists to show: {printed}"
    );
}

#[test]
fn a_fetched_payload_is_the_rosters_packages_and_names_the_rest() {
    // What `submit` would send. The capture carries five signers and the feed
    // registers two: forwarded whole, the program refuses the payload over the
    // other three (SEC1), which here would be exit 5 rather than 0.
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(&ROSTER[..2], 2, CAPTURED_AT_MS);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--gateway",
        &gateway.url,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("2 of 2 authorised, threshold 2"),
        "{}",
        stdout(&output)
    );

    let said = stderr(&output);
    for stranger in &ROSTER[2..] {
        assert!(
            said.contains(&format!(
                "left out a package from {}",
                stranger.to_lowercase()
            )),
            "{stranger} was not named: {said}"
        );
    }
}

#[test]
fn a_roster_that_shares_no_signer_with_the_service_exits_three_rather_than_five() {
    // Every package the gateway serves is a stranger to this roster. 5 would
    // say the payload failed verification; there is no payload, because the
    // roster has nothing in common with the service. @diogofriggo on #110.
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(
        &["0x1111111111111111111111111111111111111111"],
        1,
        CAPTURED_AT_MS,
    );

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--gateway",
        &gateway.url,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("none of the 5 packages the gateway served for BTC"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn a_payload_short_of_the_threshold_exits_five_with_the_chains_own_code() {
    // The promise M3-04 makes: the number here is the number a rejected
    // submission carries. 602 is `VerifyError::ThresholdNotMet` in
    // `aggregator_program::SubmitError::code`, and this asserts the value rather
    // than the mapping so a renumbering has to be deliberate.
    let path = payload_file("short", 2);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 5, "stdout: {}", stdout(&output));
    let said = stderr(&output);
    assert!(said.contains("chain code 602"), "{said}");
    // A sentence, not the variant's Debug form: the counts and what to do.
    // iftech/qa-audits#67.
    assert!(
        said.contains("only 2 of the 3 required"),
        "the counts are what an operator acts on: {said}"
    );
    assert!(said.contains("check the roster"), "{said}");
    assert!(
        !said.contains("ThresholdNotMet"),
        "the Debug form leaked: {said}"
    );
}

#[test]
fn a_package_older_than_the_feeds_max_age_is_the_chains_stale_code() {
    // A second code through the same path, and the one failure that resolves on
    // its own: the clock is moved past `max_age_ms`, nothing else changes.
    let path = payload_file("stale", 5);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS + 180_001);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 5, "stdout: {}", stdout(&output));
    let said = stderr(&output);
    assert!(
        said.contains("chain code 605"),
        "StalePackage is 605: {said}"
    );
}

#[test]
fn a_rejection_under_json_carries_the_chain_code_as_a_field() {
    let path = payload_file("json", 2);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
        "--json",
    ]);

    assert_eq!(code(&output), 5);
    let parsed: serde_json::Value = serde_json::from_str(&stderr(&output))
        .unwrap_or_else(|error| panic!("stderr is not JSON under --json: {error}"));
    assert_eq!(parsed["code"], 5, "the exit code");
    assert_eq!(
        parsed["chain_code"], 602,
        "the chain's own number, as a field"
    );
}

#[test]
fn a_feed_that_is_not_registered_exits_three_rather_than_blaming_the_payload() {
    // Exit 3, not 5. Nothing is wrong with the payload; there is no feed to
    // check it against, and saying "did not verify" would send an operator to
    // the gateway.
    let path = payload_file("unregistered", 5);
    let chain = fake_sequencer::serving(Answer::Empty);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("not registered"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_gateway_and_a_payload_together_are_refused() {
    // Two sources for one question. clap refuses it, and this pins that the
    // flags are declared as conflicting rather than silently preferring one.
    let path = payload_file("both", 5);
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--gateway",
        &gateway.url,
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(chain.methods().is_empty(), "the chain was touched anyway");
}

#[test]
fn a_fetched_payload_is_reconstructed_at_the_registered_scale() {
    // The scale was `--decimals` until #86 made `submit` read it from the feed
    // account; this is the same fix here, and the same discriminating
    // observation. The capture's signatures cover integers at 8, so a feed
    // registered at 6 reconstructs nothing -- which under the old flag would have
    // verified, because nothing asked the chain.
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_at(&ROSTER, 3, CAPTURED_AT_MS, 6);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--gateway",
        &gateway.url,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    // 3, not 5: the gateway served nothing usable at that scale, so there was no
    // payload to fail verification. Blaming the payload would send an operator
    // to the signers.
    assert_eq!(code(&output), 3, "stdout: {}", stdout(&output));
}

#[test]
fn a_payload_file_too_large_to_be_one_is_refused_rather_than_read() {
    // The gateway path streams to a ceiling; this one read whatever was there,
    // so pointing --payload at something large was an OOM rather than a
    // diagnostic. @diogofriggo on #87.
    let dir = std::env::temp_dir().join(format!(
        "kanon-cli-huge-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).expect("a writable temporary directory");
    let path = dir.join("huge.bin");
    // One byte past the ceiling, so this is the bound and not an approximation.
    std::fs::write(&path, vec![0_u8; 8 * 1024 * 1024 + 1]).expect("the file is writable");

    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);
    let output = kanon(&[
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 2, "stdout: {}", stdout(&output));
    assert!(
        stderr(&output).contains("past the"),
        "the ceiling is not named: {}",
        stderr(&output)
    );

    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_gateway_body_that_is_not_the_documented_shape_is_not_retryable() {
    // The status table is shared through `gateway::fetch`; this call site was
    // not, so a service that changed its API was exit 1 — "retrying may help" —
    // on `dry-run` after it had been fixed on `submit`. @diogofriggo on #86 and
    // again on #87.
    let gateway = fake_gateway::serving(200, "not json at all");
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--gateway",
        &gateway.url,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 2, "stdout: {}", stdout(&output));
}

#[test]
fn a_gateway_status_no_retry_can_clear_is_two_on_dry_run_as_well() {
    // The half the extraction did carry: `gateway::fetch` is shared, so the
    // table reaches both callers.
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);
    for (status, expected) in [(404_u16, 2), (503, 1)] {
        let gateway = fake_gateway::serving(status, "{}");
        let output = kanon(&[
            "dry-run",
            "BTC",
            "--gateway",
            &gateway.url,
            "--sequencer",
            &chain.url,
            "--program",
            PROGRAM,
        ]);
        assert_eq!(
            code(&output),
            expected,
            "{status}; stderr: {}",
            stderr(&output)
        );
    }
}

/// A sequencer serving the clock and no feed: a pull consumer's chain, where
/// nothing is registered with the aggregator.
fn chain_with_no_feed(now_ms: u64) -> fake_sequencer::FakeSequencer {
    let clock_account = kanon_sdk::clock_actor().account_id;
    fake_sequencer::serving(Answer::PerAccount(vec![(
        fake_sequencer::wire(clock_account.value()),
        fake_sequencer::clock_data(now_ms),
    )]))
}

const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const QUOTE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// The consumer's own terms, on top of the common arguments.
fn consumer_terms<'a>(base: &'a str, max_age_ms: &'a str) -> Vec<&'a str> {
    let mut args = vec!["--base", base, "--quote", QUOTE, "--max-age-ms", max_age_ms];
    for signer in ROSTER {
        args.extend(["--signer", signer]);
    }
    args.extend(["--threshold", "3"]);
    args
}

#[test]
fn a_pull_consumers_own_terms_verify_a_feed_nobody_registered() {
    // U3: the dry run takes the tuple a pull consumer uses. F9 lets that consumer
    // work with no registration, so the roster, window and pair come from it.
    // iftech/qa-audits#72.
    let path = payload_file("consumer-terms", 5);
    let chain = chain_with_no_feed(CAPTURED_AT_MS);
    let mut args = vec![
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ];
    args.extend(consumer_terms(BASE, "180000"));

    let output = kanon(&args);

    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("verified   yes"),
        "{}",
        stdout(&output)
    );
    assert!(
        stdout(&output).contains("5 of 5 authorised, threshold 3"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn a_pair_the_registration_does_not_price_is_the_chains_asset_mismatch() {
    // The feed is registered for aa../bb..; a consumer expecting another base
    // gets 607, which the dry run could not reach while it took the pair from
    // the registration it compares against. iftech/qa-audits#72.
    let path = payload_file("wrong-pair", 5);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);
    let wrong_base = "cc".repeat(32);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
        "--base",
        &wrong_base,
    ]);

    assert_eq!(code(&output), 5, "stdout: {}", stdout(&output));
    let said = stderr(&output);
    assert!(
        said.contains("chain code 607"),
        "AssetMismatch is 607: {said}"
    );
    assert!(said.contains("check the pair"), "{said}");
}

#[test]
fn the_consumers_window_replaces_the_registered_one() {
    // A package a minute old passes the registered three minutes and fails a
    // consumer's thirty seconds.
    let path = payload_file("short-window", 5);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS + 60_000);
    let common = [
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ];

    assert_eq!(code(&kanon(&common)), 0, "inside the registered window");
    let mut tighter = common.to_vec();
    tighter.extend(["--max-age-ms", "30000"]);
    let output = kanon(&tighter);
    assert_eq!(code(&output), 5, "stdout: {}", stdout(&output));
    assert!(
        stderr(&output).contains("chain code 605"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn an_unregistered_feed_without_terms_still_exits_three() {
    // `--base` alone is not a roster: with no registration and no `--signer`,
    // there is nothing to verify against, and that is exit 3 as before.
    let path = payload_file("pair-only", 5);
    let chain = chain_with_no_feed(CAPTURED_AT_MS);

    let output = kanon(&[
        "dry-run",
        "BTC",
        "--payload",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
        "--base",
        BASE,
    ]);

    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
}

#[test]
fn an_exported_gateway_and_key_file_do_not_stop_a_payload_dry_run() {
    // `doc-packets/cli.md` lists KANON_GATEWAY and KANON_GATEWAY_KEY_FILE to
    // export, and clap counts an environment value as given: with
    // `conflicts_with = "payload"` this exited 2 before checking anything. The
    // gateway does not resolve and the key file does not exist, so this also
    // holds that `--payload` uses neither. @diogofriggo on #144.
    let path = payload_file("exported-key", 2);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);

    let output = Command::new(env!("CARGO_BIN_EXE_kanon"))
        .env_clear()
        .env("KANON_GATEWAY", "https://gateway.invalid")
        .env("KANON_GATEWAY_KEY_FILE", "/nonexistent/redstone.key")
        .args([
            "dry-run",
            "BTC",
            "--payload",
            path.to_str().expect("a utf-8 path"),
            "--sequencer",
            &chain.url,
            "--program",
            PROGRAM,
        ])
        .output()
        .expect("the binary this test built runs");

    assert_eq!(code(&output), 5, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("chain code 602"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn an_exported_gateway_is_fetched_from_when_no_flag_names_one() {
    // The other half of reading KANON_GATEWAY by hand: without `--payload` it
    // is still where the fresh payload comes from.
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);

    let output = Command::new(env!("CARGO_BIN_EXE_kanon"))
        .env_clear()
        .env("KANON_GATEWAY", &gateway.url)
        .args([
            "dry-run",
            "BTC",
            "--sequencer",
            &chain.url,
            "--program",
            PROGRAM,
        ])
        .output()
        .expect("the binary this test built runs");

    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("verified   yes"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn a_consumers_roster_keeps_the_registered_scale() {
    // `--signer` replaces the roster, not the scale: a feed registered at 6
    // still reconstructs at 6, and the capture's integers at 8 then give
    // nothing usable (exit 3). With a default of 8 standing in for the
    // registration's, this verified at the wrong scale. @diogofriggo on #145.
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = chain_at(&ROSTER, 3, CAPTURED_AT_MS, 6);
    let mut args = vec![
        "dry-run",
        "BTC",
        "--gateway",
        &gateway.url,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
        "--threshold",
        "3",
    ];
    for signer in ROSTER {
        args.extend(["--signer", signer]);
    }

    let output = kanon(&args);
    assert_eq!(code(&output), 3, "stdout: {}", stdout(&output));

    args.extend(["--decimals", "8"]);
    let replaced = kanon(&args);
    assert_eq!(code(&replaced), 0, "stderr: {}", stderr(&replaced));
}

#[test]
fn an_exported_gateway_that_is_not_utf8_is_refused_rather_than_ignored() {
    // Read by hand, a non-UTF-8 value was treated as unset, where clap's `env`
    // refused it: the run went on to "no payload" with the variable's real
    // problem unsaid. @diogofriggo on #144.
    use std::os::unix::ffi::OsStrExt as _;
    let chain = chain_with(&ROSTER, 3, CAPTURED_AT_MS);
    for name in ["KANON_GATEWAY", "KANON_GATEWAY_KEY_FILE"] {
        let output = Command::new(env!("CARGO_BIN_EXE_kanon"))
            .env_clear()
            .env(name, std::ffi::OsStr::from_bytes(b"https://gw\xff.example"))
            .args([
                "dry-run",
                "BTC",
                "--sequencer",
                &chain.url,
                "--program",
                PROGRAM,
            ])
            .output()
            .expect("the binary this test built runs");

        assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains(name) && stderr(&output).contains("UTF-8"),
            "{}",
            stderr(&output)
        );
    }
}
