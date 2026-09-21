//! The submission path, which the commit that added it left untested.
//!
//! @diogofriggo on #84: `grep -rn key_file kanon-relayer/tests/` was empty, and
//! the fake sequencer's `submissions()` and `methods()` were added and never
//! called -- which the `#![allow(dead_code)]` on that fixture quietly absorbed.
//! So `Relayer::submit` and every one of `signing_key`'s refusals were reachable
//! only in production.
//!
//! The end-to-end test in `e2e/` proves the encoder and the transport against a
//! real chain. It calls `submit::signed` and `chain::send_transaction` directly
//! and never runs `Relayer::round`, so what it cannot show is that the daemon
//! *reaches* them, in the right order, with a key it read itself. That is what
//! is here.

#[path = "support/capture.rs"]
mod capture;
#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use std::time::Duration;

use kanon_relayer::{ConfigError, Relayer, RelayerConfig};

/// A real gateway response, so a round reaches the decision.
const SERVED: &str = include_str!("fixtures/gateway-latest.json");

/// A committed throwaway, and it never signs anything that reaches a chain: the
/// sequencer in these tests is a fixture that records rather than executes.
const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

/// Writes `contents` to a uniquely named file with `mode`.
///
/// Its own directory per call, because these run in parallel in one process and
/// a shared name would make one test's permissions another's.
fn key_file(name: &str, contents: &str, mode: u32) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!(
        "kanon-relayer-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).expect("a writable temporary directory");
    let path = dir.join("relayer.key");
    std::fs::write(&path, contents).expect("the key file is writable");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
        .expect("the mode is settable");
    path
}

fn config(gateway: &str, sequencer: &str, signer: &str) -> String {
    format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["{gateway}"]
timeout_ms = 100

[chain]
sequencer_url = "{sequencer}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 400
deviation_bps = 50
poll_ms = 400

[retry]
base_ms = 10
max_ms = 50
{signer}
[[feed]]
id = "BTC"
"#
    )
}

#[tokio::test]
async fn a_configured_signer_reads_a_nonce_and_then_sends() {
    // The order is the assertion. A submission that sent before reading a nonce
    // would carry whatever was last known, and the block builder drops a reused
    // nonce silently -- `Ok` from `sendTransaction` means queued, not executed.
    let path = key_file("sends", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    assert!(outcome.stopped_on_request);

    let methods = chain.methods();
    let nonce_at = methods
        .iter()
        .position(|method| method == "getAccountsNonces")
        .unwrap_or_else(|| panic!("the round never read a nonce: {methods:?}"));
    let send_at = methods
        .iter()
        .position(|method| method == "sendTransaction")
        .unwrap_or_else(|| panic!("the round never sent anything: {methods:?}"));
    assert!(
        nonce_at < send_at,
        "the nonce was read after the send: {methods:?}"
    );

    let submissions = chain.submissions();
    assert_eq!(
        submissions.len(),
        1,
        "one feed was due, so one transaction: {submissions:?}"
    );
    assert!(
        !submissions[0].is_empty(),
        "the transaction on the wire was empty"
    );
}

#[tokio::test]
async fn two_feeds_due_in_one_round_share_a_single_nonce_read() {
    // The collision @diogofriggo found on #84. Reading per feed, the first
    // transaction is only in the mempool when the second read happens -- so
    // unless `getAccountsNonces` counts pending transactions, the second reuses
    // the nonce and the block builder drops it. Invisibly, because `Ok` from
    // `sendTransaction` means queued rather than executed.
    //
    // Reading once and incrementing locally sidesteps the question of which way
    // the sequencer behaves. What this asserts is that property directly: one
    // read, two sends.
    let path = key_file("two-feeds", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    )
    .replace(
        "[[feed]]\nid = \"BTC\"",
        "[[feed]]\nid = \"BTC\"\n\n[[feed]]\nid = \"ETH\"",
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    assert!(outcome.stopped_on_request);

    let methods = chain.methods();
    let reads = methods.iter().filter(|m| *m == "getAccountsNonces").count();
    let sends = methods.iter().filter(|m| *m == "sendTransaction").count();

    assert_eq!(sends, 2, "both feeds were due: {methods:?}");
    assert_eq!(
        reads, 1,
        "the nonce was read {reads} times for {sends} submissions in one round, so the \
         second carries whatever the sequencer said before the first was queued: {methods:?}"
    );
}

#[tokio::test]
async fn without_a_signer_a_due_feed_is_decided_and_not_sent() {
    // The default, and the half that must keep working: everything up to the
    // send still runs, and the daemon says why it stopped there rather than
    // going quiet.
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let text = config(&gateway.url, &chain.url, "");
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let capture = capture::Capture::start();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    assert!(outcome.stopped_on_request);
    let event = capture.reason("no_signer_configured");
    assert_eq!(event.field("decision"), Some("first_publication"));
    assert!(
        chain.submissions().is_empty(),
        "nothing may be sent without a configured signer: {:?}",
        chain.submissions()
    );
    assert!(
        !chain.methods().iter().any(|m| m == "getAccountsNonces"),
        "a nonce was read for a submission that cannot happen: {:?}",
        chain.methods()
    );
}

#[tokio::test]
async fn a_price_account_that_cannot_be_read_is_not_a_price_that_was_never_published() {
    // `decide` maps a missing published price to `FirstPublication`, which
    // submits. So returning `None` for a read that *failed* turns a sequencer
    // wobble into a submission per feed per poll, at the moment the chain is
    // least able to absorb it -- and the function's own doc comment said that
    // was what it existed to avoid. @diogofriggo on #84.
    let path = key_file("badread", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::refusing_price_reads(1_800_000_000_000).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let capture = capture::Capture::start();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert!(
        chain.submissions().is_empty(),
        "a feed whose published price could not be read was submitted anyway: {:?}",
        chain.submissions()
    );
    let event = capture.reason("sequencer_refused_the_call");
    assert_eq!(event.level, tracing::Level::WARN);
}

#[test]
fn a_key_file_anybody_can_read_is_refused() {
    // The one I would least want to find wrong in production. A key that has
    // been readable is a key that has to be treated as disclosed, so this is a
    // refusal at load rather than a warning.
    for mode in [0o644, 0o640, 0o604, 0o666] {
        let path = key_file(&format!("mode{mode:o}"), KEY, mode);
        let text = config(
            "https://oracle-gateway-1.a.redstone.finance",
            "https://testnet.lez.logos.co",
            &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
        );
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::SignerKeyExposed(path.display().to_string())),
            "mode {mode:o} leaves the key readable by somebody other than its owner"
        );
    }

    // And the owner-only modes are accepted, or the check would be refusing
    // everything and passing this test for the wrong reason.
    for mode in [0o600, 0o400] {
        let path = key_file(&format!("ok{mode:o}"), KEY, mode);
        let text = config(
            "https://oracle-gateway-1.a.redstone.finance",
            "https://testnet.lez.logos.co",
            &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
        );
        assert!(
            RelayerConfig::parse(&text).is_ok(),
            "mode {mode:o} is the operator's alone and should be accepted"
        );
    }
}

#[test]
fn a_key_file_that_is_missing_empty_or_not_a_key_is_refused_at_load() {
    let base = |signer: &str| {
        config(
            "https://oracle-gateway-1.a.redstone.finance",
            "https://testnet.lez.logos.co",
            signer,
        )
    };

    assert_eq!(
        RelayerConfig::parse(&base("\n[signer]\nkey_file = \"\"\n")),
        Err(ConfigError::SignerKeyFileEmpty)
    );

    let missing = "/nonexistent/kanon-relayer/relayer.key";
    assert!(
        matches!(
            RelayerConfig::parse(&base(&format!("\n[signer]\nkey_file = \"{missing}\"\n"))),
            Err(ConfigError::SignerKeyUnreadable { .. })
        ),
        "a key file that is not there has to fail at load, not at the first \
         submission"
    );

    for (name, contents) in [("short", "abc"), ("nothex", &"z".repeat(64)), ("empty", "")] {
        let path = key_file(name, contents, 0o600);
        assert_eq!(
            RelayerConfig::parse(&base(&format!(
                "\n[signer]\nkey_file = \"{}\"\n",
                path.display()
            ))),
            Err(ConfigError::SignerKeyMalformed(path.display().to_string())),
            "{name:?} is not 64 hex characters"
        );
    }
}

#[test]
fn the_key_is_read_with_surrounding_whitespace_trimmed() {
    // A key file written by `echo` ends in a newline, which is the overwhelmingly
    // common way one gets created.
    let path = key_file("trailing", &format!("{KEY}\n"), 0o600);
    let text = config(
        "https://oracle-gateway-1.a.redstone.finance",
        "https://testnet.lez.logos.co",
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let config = RelayerConfig::parse(&text).expect("a trailing newline is not a malformed key");
    assert!(config.signing_key().expect("the key reads").is_some());
}
