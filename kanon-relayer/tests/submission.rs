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

/// The nonces inside a recorded `sendTransaction` parameter.
///
/// The wire value is `borsh::to_vec` of the `LeeTransaction` enum behind a
/// standard base64, and `Public` is variant zero -- so one leading byte comes off
/// and what is left is a `PublicTransaction`. Decoded rather than trusted,
/// because the property under test is a number *inside* the envelope and
/// counting sends does not see it. @diogofriggo on #84.
fn nonces_in(envelope: &str) -> Vec<u128> {
    use base64::Engine as _;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(envelope)
        .expect("the relayer sends standard base64");
    let (variant, body) = bytes.split_first().expect("an envelope is not empty");
    assert_eq!(*variant, 0, "LeeTransaction::Public is the first variant");
    let transaction: lee::PublicTransaction =
        borsh::from_slice(body).expect("the envelope is a borsh PublicTransaction");
    transaction
        .message()
        .nonces
        .values()
        .map(|nonce| nonce.0)
        .collect()
}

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
# Room for the round's local verification of each due feed, which a debug
# build does slowly: at 100 ms the chain phase had 25 ms, and the second feed's
# reads timed out behind the first's signature recoveries.
timeout_ms = 300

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

/// The chain's time in these tests: five seconds after the round the gateway
/// capture carries (1789384820000), inside every window the fake registers.
/// The daemon now verifies a round against the chain's clock before sending
/// it, as the program will; at the 1800000000000 these tests used to run at,
/// the capture's round was 123 days old and every send was one the chain
/// would have reverted and charged (logos-co/audit-reports#432, K-02).
const CHAIN_NOW_MS: u64 = 1_789_384_825_000;

#[tokio::test]
async fn a_configured_signer_reads_a_nonce_and_then_sends() {
    // The order is the assertion. A submission that sent before reading a nonce
    // would carry whatever was last known, and the block builder drops a reused
    // nonce silently -- `Ok` from `sendTransaction` means queued, not executed.
    let path = key_file("sends", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(CHAIN_NOW_MS).await;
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
    // read, two sends -- and, by decoding them, that the second carries `n + 1`.
    // Counting sends was not enough: an increment that never happened, or one
    // applied to the wrong variable, leaves the count at two and both
    // transactions at `n`, which is exactly the collision this test is named
    // after. @diogofriggo on #84.
    let path = key_file("two-feeds", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(CHAIN_NOW_MS).await;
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

    let submissions = chain.submissions();
    let sent: Vec<Vec<u128>> = submissions.iter().map(|tx| nonces_in(tx)).collect();
    let [first, second] = sent.as_slice() else {
        panic!("two submissions were recorded, not {sent:?}");
    };
    // One nonce per signer, not one per account in the call -- the block builder
    // refuses any other count, invisibly, at the send.
    assert_eq!(first.len(), 1, "one nonce per signer: {first:?}");
    assert_eq!(second.len(), 1, "one nonce per signer: {second:?}");
    assert_eq!(
        second[0],
        first[0] + 1,
        "the second submission of the round must carry the next nonce, not {second:?} \
         against the first's {first:?}; equal nonces are the collision this guards"
    );
}

#[tokio::test]
async fn without_a_signer_a_due_feed_is_decided_and_not_sent() {
    // The default, and the half that must keep working: everything up to the
    // send still runs, and the daemon says why it stopped there rather than
    // going quiet.
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(CHAIN_NOW_MS).await;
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
async fn a_chain_without_a_zone_is_named_as_that_and_not_as_a_nonce() {
    // A sequencer that does not answer `getZoneId` stops every submission, and
    // the per-feed line is the one `RELAYER.md` sends the operator to: it must
    // name the zone, not the nonce, which was never asked for. @diogofriggo on
    // #141.
    let path = key_file("nozone", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::without_a_zone(CHAIN_NOW_MS).await;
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
    let event = capture.reason("no_zone_this_round");
    assert_eq!(event.field("decision"), Some("first_publication"));
    assert_eq!(event.level, tracing::Level::WARN);
    assert!(
        capture
            .events()
            .iter()
            .all(|event| event.field("reason") != Some("no_nonce_this_round")),
        "a missing zone was reported as a missing nonce"
    );
    assert!(
        chain.submissions().is_empty(),
        "a submission went out without a zone to sign for: {:?}",
        chain.submissions()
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
    let chain = fake_sequencer::refusing_price_reads(CHAIN_NOW_MS).await;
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

    // A file far past a key is said to be that, not that it lacks 64 hex
    // characters, which is true and does not tell the operator what to fix.
    // @diogofriggo on #149.
    let path = key_file("large", &format!("{KEY}\n{}", " ".repeat(2048)), 0o600);
    assert_eq!(
        RelayerConfig::parse(&base(&format!(
            "\n[signer]\nkey_file = \"{}\"\n",
            path.display()
        ))),
        Err(ConfigError::SignerKeyTooLarge(path.display().to_string())),
    );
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

#[tokio::test]
async fn a_send_answered_without_a_hash_is_not_an_accepted_submission() {
    // `result.as_str().unwrap_or_default()` read any non-string answer as an
    // accepted submission with an empty hash -- so a `null` result logged
    // `hash=""` at info, consumed a nonce, and left an operator looking for a
    // transaction the chain never had. @diogofriggo on #84.
    //
    // Two feeds, because the consumed nonce is the observable half: with the
    // send treated as failed, the second submission of the round must reuse `n`
    // rather than move to `n + 1`.
    let path = key_file("no-hash", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::answering_sends_without_a_hash(CHAIN_NOW_MS).await;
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

    let events = capture::Capture::start();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;
    let logged = events.events();

    assert!(outcome.stopped_on_request);

    let sent: Vec<Vec<u128>> = chain.submissions().iter().map(|tx| nonces_in(tx)).collect();
    let [first, second] = sent.as_slice() else {
        panic!("both feeds were due, so two transactions, not {sent:?}");
    };
    assert_eq!(
        second, first,
        "neither send was accepted, so neither consumed a nonce; the second must \
         reuse {first:?} rather than advance to {second:?}"
    );

    assert!(
        !logged.iter().any(|event| event
            .message
            .contains("submission accepted into the mempool")),
        "a result that is not a transaction hash was reported as accepted: {logged:?}"
    );
    assert!(
        logged.iter().any(|event| {
            event.field("reason") == Some("sequencer_answer_malformed")
                && event.level == tracing::Level::WARN
        }),
        "nothing said the sequencer's answer was unusable: {logged:?}"
    );
}

/// The round budget for the phase-split test, in milliseconds.
///
/// Large enough that the three-quarter cut-off at 300 ms and the gateway's 360 ms
/// delay are 60 ms apart in both directions, which is the slack a shared CI
/// runner needs before this measures scheduling rather than the split.
const SPLIT_BUDGET_MS: u64 = 400;

#[tokio::test]
async fn a_gateway_may_not_spend_the_chain_phase_s_share_of_the_round() {
    // The round has two phases against one budget, and the first was free to
    // spend all of it: a gateway answering at 95% of `timeout_ms` left the clock
    // read, the price reads, the nonce and the sends 5% between them. The round
    // then returned `assessed == 0`, which the loop counts as a failed round and
    // backs off from -- with nothing in the log saying the fetch had been fine.
    // @diogofriggo on #84.
    //
    // The guarantee is now structural: the gateway phase ends at three quarters
    // whatever it is doing, so the chain phase always has the last quarter. What
    // that looks like from outside is this -- a gateway answering at 90% of
    // `timeout_ms`, comfortably inside the budget an operator configured, is cut
    // off anyway and named `gateway_timeout`, instead of being let through to
    // starve everything after it.
    //
    // That is the whole of the mutation check too: drop the `- budget /
    // CHAIN_PHASE_SHARE` and 360 ms fits inside 400 ms, the round runs to a
    // submission, and both assertions below fail.
    let path = key_file("phase-split", KEY, 0o600);
    let gateway =
        fake_gateway::fixed(200, SERVED, Duration::from_millis(SPLIT_BUDGET_MS * 9 / 10)).await;
    let chain = fake_sequencer::at(CHAIN_NOW_MS).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    )
    .replace(
        "timeout_ms = 100",
        &format!("timeout_ms = {SPLIT_BUDGET_MS}"),
    )
    .replace("heartbeat_ms = 400", "heartbeat_ms = 2000")
    .replace("poll_ms = 400", "poll_ms = 2000");
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let events = capture::Capture::start();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(SPLIT_BUDGET_MS * 2)).await })
        .await;
    let logged = events.events();

    assert!(outcome.stopped_on_request);
    assert!(
        chain.submissions().is_empty(),
        "the gateway answered past its share and the round submitted anyway, so the \
         chain phase is still running on whatever the fetch left it"
    );
    assert!(
        logged.iter().any(|event| {
            event.field("reason") == Some("gateway_timeout")
                && event.field("transient") == Some("true")
        }),
        "the gateway answered inside {SPLIT_BUDGET_MS} ms and was still not cut off at its \
         three-quarter share, or was cut off under some other name: {logged:?}"
    );
}

#[tokio::test]
async fn a_round_with_nothing_due_establishes_no_signer_at_all() {
    // Establishing a signer costs a `stat`, a file read, a hex decode, a
    // secp256k1 derivation and a sequencer round trip. Doing it at the top of
    // every round paid all of that whether or not anything was going to be
    // submitted -- and since the poll interval became its own value, that is
    // four times per heartbeat rather than once. @diogofriggo on #84.
    //
    // So it happens on the first feed that turns out to be due, and a round
    // where none is does not touch the key or the sequencer's nonce endpoint.
    let path = key_file("nothing-due", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::holding(CHAIN_NOW_MS, 77_770).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let events = capture::Capture::start();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;
    let logged = events.events();

    assert!(outcome.stopped_on_request);

    // The premise first: if the feed were due after all, the assertion below
    // would pass for the wrong reason.
    assert!(
        logged
            .iter()
            .any(|event| event.field("decision") == Some("hold")),
        "the published price was meant to be fresh and close enough to hold: {logged:?}"
    );

    let methods = chain.methods();
    assert!(
        !methods.iter().any(|method| method == "getAccountsNonces"),
        "nothing was due and the round asked for a nonce anyway: {methods:?}"
    );
    assert!(
        chain.submissions().is_empty(),
        "nothing was due and something was submitted"
    );
}

#[tokio::test]
async fn a_price_account_that_does_not_decode_is_not_a_price_that_was_never_published() {
    // The second half of the first blocking finding on #84. The sibling test
    // above covers a read that *failed*; this covers one that succeeded and
    // handed back bytes borsh could not read. Both used to become `None`, which
    // `decide` maps to `FirstPublication` -- so a schema change, padding, or a
    // corrupt account would submit on every poll, four times a heartbeat,
    // against an account that already holds a price.
    let path = key_file("undecodable", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::serving_undecodable_price_accounts(CHAIN_NOW_MS).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let events = capture::Capture::start();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;
    let logged = events.events();

    assert!(outcome.stopped_on_request);
    assert!(
        chain.submissions().is_empty(),
        "an account holding unreadable bytes was treated as an unwritten one, so the \
         feed published over it"
    );
    assert!(
        logged.iter().any(|event| {
            event.field("reason") == Some("price_account_undecodable")
                && event.level == tracing::Level::WARN
        }),
        "nothing named the account that would not decode: {logged:?}"
    );
}

#[test]
fn a_program_id_that_is_not_32_bytes_of_hex_is_refused_at_load() {
    // `RELAYER.md` said this was refused at load while nothing refused it, and a
    // typo here is the worst kind of quiet: the daemon comes up, every round
    // returns before the assessment loop with `assessed == 0`, so it counts as
    // failed and backs off -- with `Verdict::Weather`, so `refused_in_a_row`
    // never rises and it never stops. @diogofriggo on #84.
    for id in ["", "abc", &"z".repeat(64), &"a".repeat(63), &"a".repeat(65)] {
        let text = config(
            "https://oracle-gateway-1.a.redstone.finance",
            "https://testnet.lez.logos.co",
            "",
        )
        .replace(
            "program_id = \"9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7\"",
            &format!("program_id = \"{id}\""),
        );
        assert_eq!(
            RelayerConfig::parse(&text).err(),
            Some(ConfigError::ProgramIdMalformed(id.to_owned())),
            "{id:?} is not a program id"
        );
    }
}

/// The transaction inside a recorded `sendTransaction` parameter.
fn transaction_in(envelope: &str) -> lee::PublicTransaction {
    use base64::Engine as _;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(envelope)
        .expect("the relayer sends standard base64");
    borsh::from_slice(&bytes[1..]).expect("the envelope is a borsh PublicTransaction")
}

#[tokio::test]
async fn a_submission_pays_its_fee_and_is_sent_to_the_feed_it_read() {
    // A transaction without a fee declaration is refused at the door, and on
    // LEZ 0.4 a submission is a message to the feed's actor, which verifies
    // against the registration it holds; the round reads that registration
    // only to size the gas and filter the roster.
    let path = key_file("fees", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(CHAIN_NOW_MS).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    )
    .replace(
        "program_id = \"9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7\"",
        "program_id = \"9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7\"\n\
         gas_limit = 5000000",
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));
    relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    let submissions = chain.submissions();
    assert_eq!(submissions.len(), 1, "{submissions:?}");
    let transaction = transaction_in(&submissions[0]);
    let message = transaction.message();

    let signer =
        kanon_chain::submit::signing_account(&kanon_chain::account_bytes(KEY).expect("hex"))
            .expect("a key");
    let fee = message.fee.expect("a fee declaration");
    assert_eq!(*fee.payer.value(), signer, "the signing key pays");
    assert_eq!(
        fee.gas_limit, 5_000_000,
        "the configured limit, not the default"
    );
    assert!(lee::is_fee_authorized(message));

    // Signed for the zone the chain answered with, as the sequencer checks it:
    // a relayer that signed for a zone of its own would be refused by every
    // chain, without a reason.
    let entry = &transaction.witness_set().entries()[0];
    let (current, signature) =
        lee::signature::current_key(None, lee::AccountId::new(signer), &entry.auth_data)
            .expect("the key is the signer's");
    let bound = message.message_with_keys(&fake_sequencer::ZONE, &[entry.next]);
    assert!(
        lee::signature::authenticate(&current, &bound, signature, &entry.next).is_ok(),
        "not signed for the chain's zone"
    );

    let sent: aggregator_program::Message =
        borsh::from_slice(&message.execution.root.message).expect("an aggregator message");
    assert!(
        matches!(sent, aggregator_program::Message::SubmitPrice { .. }),
        "not a submission: {sent:?}"
    );
    let program = kanon_chain::submit::program_id(
        "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7",
    )
    .expect("the fixture program");
    assert_eq!(
        message.execution.root.to,
        kanon_sdk::push::feed_actor(&program, &kanon_chain::padded_feed_id("BTC").expect("fits")),
        "sent to BTC's feed"
    );
}

#[tokio::test]
async fn without_a_configured_limit_a_submission_declares_what_its_roster_needs() {
    // The limit is what a block reserves and what running out is charged, so
    // the default is the roster's need rather than a flat ceiling. The fake
    // serves the capture's five-signer registration.
    let path = key_file("roster-gas", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(CHAIN_NOW_MS).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));
    relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    let submissions = chain.submissions();
    assert_eq!(submissions.len(), 1, "{submissions:?}");
    let fee = transaction_in(&submissions[0])
        .message()
        .fee
        .expect("a fee declaration");
    assert_eq!(fee.gas_limit, kanon_sdk::call::submission_gas(5));
    assert!(
        fee.gas_limit < 4_000_000,
        "a five-signer submission declared {}, which leaves no second one room in a block",
        fee.gas_limit
    );
}

#[tokio::test]
async fn a_feed_the_chain_would_refuse_does_not_hold_up_the_others() {
    // R3: an upstream error on one feed does not affect push mode for the
    // others on the same node. Both feeds are due in one round; BTC is paused
    // on chain, so the program would refuse it and the round skips it. ETH
    // must still go out. A round that gave up at the first unsendable feed,
    // or that let BTC's skip leak into ETH's, sends nothing or the wrong feed.
    let path = key_file("one-paused", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::pausing(CHAIN_NOW_MS, &["BTC"]).await;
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
    let captured = capture::Capture::start();

    relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    let program = kanon_chain::submit::program_id(
        "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7",
    )
    .expect("the fixture program");
    let actor = |feed| {
        kanon_sdk::push::feed_actor(&program, &kanon_chain::padded_feed_id(feed).expect("fits"))
    };
    let sent_to: Vec<_> = chain
        .submissions()
        .iter()
        .map(|tx| transaction_in(tx).message().execution.root.to)
        .collect();
    assert!(!sent_to.is_empty(), "ETH was held up by BTC's pause");
    assert!(
        sent_to.iter().all(|to| *to == actor("ETH")),
        "only ETH may be sent, BTC being paused: {sent_to:?}"
    );
    assert_eq!(
        captured.reason("feed_paused").field("feed"),
        Some("BTC"),
        "BTC's skip is logged against BTC"
    );
}

#[tokio::test]
async fn a_paused_feed_is_decided_and_not_sent() {
    // v0.3 charges for a refused transaction, so the daemon does not send what
    // the program would refuse (103).
    let path = key_file("paused", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::serving_paused_feeds(CHAIN_NOW_MS).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));
    relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    assert!(
        chain.submissions().is_empty(),
        "a paused feed was sent a submission"
    );
    assert!(
        chain
            .methods()
            .iter()
            .any(|method| method == "getAccountView"),
        "the round never read the chain"
    );
}

#[test]
fn a_gas_limit_no_block_can_run_is_refused_at_load() {
    for (limit, refused) in [
        (0, true),
        (1, false),
        (10_000_000, false),
        (10_000_001, true),
    ] {
        let text = config(
            "https://oracle-gateway-1.a.redstone.finance",
            "https://testnet.lez.logos.co",
            "",
        )
        .replace(
            "program_id = \"9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7\"",
            &format!(
                "program_id = \"9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7\"\n\
                 gas_limit = {limit}"
            ),
        );
        assert_eq!(
            RelayerConfig::parse(&text).err(),
            refused.then_some(ConfigError::GasLimitOutOfRange(limit)),
            "gas_limit = {limit}"
        );
    }
}

#[tokio::test]
async fn a_heartbeat_longer_than_the_feeds_window_is_said() {
    // The fixture's heartbeat is 400 ms; a 10-second window leaves less than
    // the 30 seconds a submission is allowed to land in. The submission still
    // goes: late is better than not at all.
    let path = key_file("window", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::serving_feeds_with_window(CHAIN_NOW_MS, 10_000).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let capture = capture::Capture::start();
    relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    let event = capture.reason("heartbeat_outlasts_window");
    assert_eq!(event.field("max_age_ms"), Some("10000"));
    assert!(
        !chain.submissions().is_empty(),
        "the late submission must still be sent"
    );
}

/// One relayer run against feeds registered with `max_age_ms`, with or without
/// a signer; whether it warned that the heartbeat outlasts the window.
async fn warns_about_window(max_age_ms: u64, signer: bool) -> bool {
    warns_about_window_with(max_age_ms, signer, 400, 400).await
}

/// Whether a round warns `heartbeat_outlasts_window` for a feed registered with
/// `max_age_ms`, under the given heartbeat and poll. The check runs on the first
/// submission, which is due at once, so a long heartbeat costs no test time.
async fn warns_about_window_with(
    max_age_ms: u64,
    signer: bool,
    heartbeat_ms: u64,
    poll_ms: u64,
) -> bool {
    let path = key_file(
        &format!("window-{max_age_ms}-{signer}-{heartbeat_ms}-{poll_ms}"),
        KEY,
        0o600,
    );
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::serving_feeds_with_window(CHAIN_NOW_MS, max_age_ms).await;
    let extra = if signer {
        format!("\n[signer]\nkey_file = \"{}\"\n", path.display())
    } else {
        String::new()
    };
    let text = config(&gateway.url, &chain.url, &extra)
        .replace(
            "heartbeat_ms = 400",
            &format!("heartbeat_ms = {heartbeat_ms}"),
        )
        .replace("poll_ms = 400", &format!("poll_ms = {poll_ms}"));
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));
    let capture = capture::Capture::start();
    relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;
    capture
        .events()
        .iter()
        .any(|event| event.field("reason") == Some("heartbeat_outlasts_window"))
}

#[tokio::test]
async fn the_window_check_turns_on_the_worst_price_age_plus_the_allowance_exactly() {
    // A 100 s heartbeat polled every 25 s, from a round already 20 s old: it
    // falls due 80 s after it was published, at the fourth poll, so the price
    // reaches 100 + 20 = 120 s, and 150 s once the replacement has had its 30 s
    // to land. A pair across that line pins the comparison itself, which a
    // window far away from it cannot. @diogofriggo on #108 and #120.
    let allowance = kanon_relayer::INCLUSION_ALLOWANCE_MS;
    assert_eq!(kanon_relayer::ROUND_AGE_MS, 20_000, "the arithmetic above");
    let edge = 120_000 + allowance;
    assert!(
        !warns_about_window_with(edge, true, 100_000, 25_000).await,
        "warned at exactly the edge"
    );
    assert!(
        warns_about_window_with(edge - 1, true, 100_000, 25_000).await,
        "silent one millisecond inside it"
    );
}

#[tokio::test]
async fn the_window_check_rounds_the_heartbeat_up_to_whole_polls() {
    // The same heartbeat polled every 30 s: due 80 s after publication, so at
    // the third poll, 90 s, and the price reaches 90 + 20 = 110 s; the edge is
    // 140 s. The bare heartbeat drew it at 130 s, a window this feed overruns.
    let allowance = kanon_relayer::INCLUSION_ALLOWANCE_MS;
    let edge = 110_000 + allowance;
    assert!(
        !warns_about_window_with(edge, true, 100_000, 30_000).await,
        "warned at exactly the edge"
    );
    assert!(
        warns_about_window_with(edge - 1, true, 100_000, 30_000).await,
        "silent one millisecond inside it"
    );
    assert!(
        warns_about_window_with(100_000 + allowance, true, 100_000, 30_000).await,
        "silent at the bare heartbeat's edge, which the feed overruns"
    );
}

#[tokio::test]
async fn observe_mode_says_the_heartbeat_outlasts_the_window_too() {
    // No [signer]: nothing is sent, and the misconfiguration is said anyway,
    // before submission is switched on and it costs something.
    assert!(warns_about_window(10_000, false).await);
}

/// The signers of every package in a submitted payload, recovered from their
/// signatures rather than read from anything the relayer says about them.
fn signers_in(payload: &[u8]) -> Vec<[u8; 20]> {
    use verifier_core::{backend::InProgramBackend, VerifierBackend as _};

    let decoded = verifier_core::decode::Payload::decode(payload).expect("the payload decodes");
    let backend = InProgramBackend;
    let mut signers = Vec::new();
    decoded
        .for_each_package(|package| {
            let digest = backend.keccak256(package.signable());
            let signer = backend
                .recover_signer(&digest, &package.signature)
                .expect("a captured signature recovers");
            signers.push(signer.0);
            Ok::<(), ()>(())
        })
        .expect("every package decodes")
        .expect("the visitor never refuses");
    signers
}

/// The payload of the one submission a round sent.
fn the_submission(chain: &fake_sequencer::FakeSequencer) -> Vec<u8> {
    let submissions = chain.submissions();
    assert_eq!(submissions.len(), 1, "{submissions:?}");
    let transaction = transaction_in(&submissions[0]);
    let sent: aggregator_program::Message =
        borsh::from_slice(&transaction.message().execution.root.message).expect("a message");
    let aggregator_program::Message::SubmitPrice { payload } = sent else {
        panic!("not a submission: {sent:?}");
    };
    payload
}

/// The capture's fifth BTC signer, which a four-signer roster leaves out.
const STRANGER: [u8; 20] = [
    0xde, 0xb2, 0x2f, 0x54, 0x73, 0x8d, 0x54, 0x97, 0x6c, 0x4c, 0x0f, 0xe5, 0xce, 0x6d, 0x40, 0x8e,
    0x40, 0xd8, 0x84, 0x99,
];

#[tokio::test]
async fn a_package_from_outside_the_roster_is_left_out_and_named() {
    // The program refuses a whole payload over one stranger (SEC1) and v0.3
    // charges for it, so forwarding everything the gateway serves would pay
    // for a refusal every round the day RedStone adds a signer.
    let capture = capture::Capture::start();
    let path = key_file("stranger", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::serving_a_narrower_roster(CHAIN_NOW_MS, 4, 3).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));
    relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    let payload = the_submission(&chain);
    let roster = fake_sequencer::roster_of("BTC", 4);
    let mut sent = signers_in(&payload);
    sent.sort_unstable();
    let mut expected = roster.clone();
    expected.sort_unstable();
    assert_eq!(roster.len(), 4, "the fixture registers four");
    assert_eq!(sent, expected, "exactly the roster's packages were sent");
    assert!(!sent.contains(&STRANGER));

    let named = capture.reason("package_from_unregistered_signer");
    assert_eq!(
        named.field("signer"),
        Some("0xdeb22f54738d54976c4c0fe5ce6d408e40d88499"),
        "{named:?}"
    );
}

#[tokio::test]
async fn a_roster_short_of_its_threshold_once_strangers_are_left_out_sends_nothing() {
    // Two of the roster's signers against a threshold of three: the program
    // would refuse it, and the refusal is charged.
    let capture = capture::Capture::start();
    let path = key_file("short", KEY, 0o600);
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::serving_a_narrower_roster(CHAIN_NOW_MS, 2, 3).await;
    let text = config(
        &gateway.url,
        &chain.url,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));
    relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    assert!(
        chain.submissions().is_empty(),
        "a submission short of its threshold was sent"
    );
    let short = capture.reason("roster_short_of_threshold");
    assert_eq!(short.field("signers"), Some("2"), "{short:?}");
    assert_eq!(short.field("threshold"), Some("3"), "{short:?}");
}

/// The round the gateway capture carries: what a chain that already took it
/// has published.
const CAPTURED_ROUND_MS: u64 = 1_789_384_820_000;

/// A relayer with a signer, asking `gateways` in the order given.
fn signing_relayer(gateways: &[&str], sequencer: &str, name: &str) -> Relayer {
    signing_relayer_with(gateways, sequencer, name, |text| text)
}

/// As [`signing_relayer`], with the configuration's text passed through `edit`.
fn signing_relayer_with(
    gateways: &[&str],
    sequencer: &str,
    name: &str,
    edit: impl FnOnce(String) -> String,
) -> Relayer {
    let path = key_file(name, KEY, 0o600);
    let list = gateways
        .iter()
        .map(|url| format!("{url:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let text = config(
        gateways[0],
        sequencer,
        &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
    )
    .replace(
        &format!("gateways = [{:?}]", gateways[0]),
        &format!("gateways = [{list}]"),
    );
    Relayer::new(RelayerConfig::parse(&edit(text)).expect("the fixture config is valid"))
}

#[tokio::test]
async fn a_round_no_newer_than_the_published_one_is_not_sent() {
    // The heartbeat is due, and the gateway still serves the round the chain
    // already holds. The program refuses it (703) after verifying it, and
    // charges for that; the daemon sent it every poll and counted each round
    // good. logos-co/audit-reports#432, K-02.
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::published_at(CHAIN_NOW_MS, CAPTURED_ROUND_MS, 77_000).await;
    let relayer = signing_relayer(&[&gateway.url], &chain.url, "not-newer");
    let captured = capture::Capture::start();

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_secs(1)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        chain.submissions().len(),
        0,
        "the already-published round was sent"
    );
    let said = captured.reason("round_not_newer");
    assert_eq!(said.field("feed"), Some("BTC"));
    assert!(
        outcome.failures > 0,
        "rounds that sent nothing and published nothing were counted good"
    );
}

#[tokio::test]
async fn a_round_outside_the_feeds_window_is_not_sent() {
    // The chain's clock 123 days past the capture's round: the window closed
    // long ago, so the chain reverts the submission after running it and
    // charges the whole declared limit. logos-co/audit-reports#432, K-02 and K-03.
    let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let relayer = signing_relayer(&[&gateway.url], &chain.url, "stale-window");
    let captured = capture::Capture::start();

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(300)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(chain.submissions().len(), 0, "a stale round was sent");
    let said = captured.reason("round_unverifiable");
    // The chain's own number for a package older than `maxAge`, not merely
    // the word "code", which the message carries whatever the number.
    // @diogofriggo on #147.
    let stale = aggregator_program::SubmitError::Verify(
        aggregator_program::verifier_core::error::VerifyError::StalePackage,
    )
    .code();
    assert!(
        said.field("detail")
            .is_some_and(|detail| detail.contains(&format!("the chain's code {stale})"))),
        "the refusal should carry the chain's code {stale}: {said:?}"
    );
    assert!(outcome.failures > 0, "the round was counted good");
}

#[tokio::test]
async fn a_gateway_serving_an_unusable_round_does_not_beat_a_healthy_one() {
    // The first gateway answers at once with a round two of the roster
    // signed, short of the threshold of three; the second answers 50 ms later
    // with the whole round. The first won the race and the second was never
    // asked, so one gateway serving a thin or old round kept the feed from
    // updating however healthy the others were. logos-co/audit-reports#432, K-02.
    let mut thin: serde_json::Value = serde_json::from_str(SERVED).expect("the capture");
    thin["BTC"]
        .as_array_mut()
        .expect("BTC's packages")
        .truncate(2);
    let thin: &'static str = Box::leak(thin.to_string().into_boxed_str());
    let short = fake_gateway::fixed(200, thin, Duration::ZERO).await;
    let whole = fake_gateway::fixed(200, SERVED, Duration::from_millis(50)).await;
    let chain = fake_sequencer::at(CHAIN_NOW_MS).await;
    // A round with room to spare, so a loaded runner does not turn the 50 ms
    // stagger into a missed deadline, and a poll long enough that the one
    // round is all the run holds. @diogofriggo on #147.
    let relayer = signing_relayer_with(&[&short.url, &whole.url], &chain.url, "fallback", |text| {
        text.replace("timeout_ms = 300", "timeout_ms = 2000")
            .replace("heartbeat_ms = 400", "heartbeat_ms = 60000")
            .replace("poll_ms = 400", "poll_ms = 60000")
    });
    let captured = capture::Capture::start();

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(1500)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        chain.submissions().len(),
        1,
        "the healthy gateway's round should have been sent: {:?}",
        chain.methods()
    );
    let said = captured.reason("gateway_served_unusable_round");
    assert!(
        said.field("gateway")
            .is_some_and(|gateway| gateway.contains(&short.url)),
        "{said:?}"
    );
    assert_eq!(outcome.failures, 0);
}

#[tokio::test]
async fn a_sequencer_answering_another_zone_than_the_configured_one_is_signed_nothing() {
    // A signature is valid on whichever chain its zone names, and the zone is
    // the sequencer's answer: an endpoint naming another chain's zone was
    // handed signatures valid there. A configured zone is checked first.
    // QA #432. The same configuration with the zone the sequencer does answer
    // sends, so the check is the zone and nothing else.
    //
    // And it is a failed round, not a skipped feed: no retry changes the zone,
    // so the daemon stops as it does for a gateway that refuses, rather than
    // reporting healthy rounds while publishing nothing. @diogofriggo on #149.
    let path = key_file("zone-pinned", KEY, 0o600);
    let run_with = |zone: [u8; 32], allowed: Duration| {
        let path = path.clone();
        async move {
            let gateway = fake_gateway::fixed(200, SERVED, Duration::ZERO).await;
            let chain = fake_sequencer::at(CHAIN_NOW_MS).await;
            let hex = kanon_relayer::chain::hex(&zone);
            let text = config(
                &gateway.url,
                &chain.url,
                &format!("\n[signer]\nkey_file = \"{}\"\n", path.display()),
            )
            .replace("[chain]\n", &format!("[chain]\nzone_id = \"{hex}\"\n"));
            let relayer =
                Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));
            let capture = capture::Capture::start();
            let outcome = relayer
                .run(async { tokio::time::sleep(allowed).await })
                .await;
            (chain.submissions().len(), outcome, capture)
        }
    };

    let (sent, outcome, capture) = run_with([0x2D; 32], Duration::from_secs(5)).await;
    assert_eq!(sent, 0, "signed for a zone other than the configured one");
    let said = capture.reason("zone_mismatch");
    assert_eq!(said.level, tracing::Level::ERROR);
    assert!(
        !outcome.stopped_on_request && outcome.endpoints_refused,
        "a sequencer answering another zone should stop the daemon: {outcome:?}"
    );
    let stopped = capture.reason("round_permanently_failing");
    assert_eq!(stopped.level, tracing::Level::ERROR);

    let (sent, outcome, _) = run_with(fake_sequencer::ZONE, Duration::from_millis(300)).await;
    assert_eq!(sent, 1, "the configured zone, answered, was not signed for");
    assert!(
        outcome.stopped_on_request && outcome.failures == 0,
        "{outcome:?}"
    );
}

#[test]
fn a_zone_id_that_is_not_32_bytes_of_hex_is_refused_at_load() {
    let text = config("https://gw.example", "http://127.0.0.1:1", "")
        .replace("[chain]\n", "[chain]\nzone_id = \"2c2c\"\n");
    assert_eq!(
        RelayerConfig::parse(&text),
        Err(ConfigError::ZoneIdMalformed("2c2c".to_owned()))
    );
}
