//! The three commands that sign, run as a caller runs them (M4-13, M4-15).
//!
//! Same shape as `query.rs`: the built binary as a child process, a sequencer on
//! loopback, and assertions on the exit code and on what the fixture was asked.
//!
//! # What these assert that counting requests would not
//!
//! Each signing test decodes the transaction the fixture recorded and compares it
//! to one built here from the SDK call the command *should* have made, signed
//! with the same key at the same nonce. That is what makes them tests of the
//! argument plumbing rather than of "something was sent": `--base` and `--quote`
//! are adjacent and identically typed, `--threshold` is a number beside another
//! number, and swapping any of them still produces a transaction the sequencer
//! accepts. It fails on chain later, as somebody else's problem.
//!
//! The comparison is on the transaction's **message** -- the program, the
//! accounts, the nonce and the instruction data -- and not on the bytes around
//! it. `lee` signs with a random nonce rather than RFC 6979, so two signatures
//! over identical messages differ; comparing whole envelopes would pin that
//! randomness and fail. Measured rather than assumed: the first version of these
//! tests compared base64 and the two differed only in the last 96 bytes.

#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use std::process::{Command, Output};

use fake_sequencer::{Answer, HASH, NONCE};

/// The aggregator `TESTNET.md` publishes.
const PROGRAM: &str = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7";

/// A committed throwaway. It signs nothing that reaches a chain: the sequencer in
/// these tests is a fixture that records rather than executes.
const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

/// A real gateway response, borrowed rather than copied.
///
/// One capture, read from where it already lives. Copying it into this crate
/// would give the repository two, and two captures of the same thing drift --
/// which is the argument this whole branch is made of. A path that breaks is a
/// compile error, which is loud.
const SERVED: &str = include_str!("../../kanon-relayer/tests/fixtures/gateway-latest.json");

/// Two addresses from `FEEDS.md`'s roster, and one that is not an address.
const SIGNER_A: &str = "0xDD682daEC5A90dD295d14DA4b0bec9281017b5bE";
const SIGNER_B: &str = "0x8BB8F32Df04c8b654987DAaeD53D6B6091e3B774";

/// The feed as `register` would have left it, borsh as the chain stores it.
///
/// `submit` reads its scale from here rather than from a flag, so a test that
/// serves an empty account is testing an unregistered feed, not a submission.
fn registered_feed(decimals: u8) -> Vec<u8> {
    registered_feed_at(decimals, 2)
}

/// As [`registered_feed`], at `threshold`.
fn registered_feed_at(decimals: u8, threshold: u8) -> Vec<u8> {
    use borsh::BorshSerialize as _;

    let account = aggregator_program::FeedAccount {
        feed_id: kanon_chain::padded_feed_id("BTC").expect("a short feed id"),
        base_asset: [0xaa; 32],
        quote_asset: [0xbb; 32],
        decimals,
        max_age_ms: 180_000,
        signers: vec![signer(SIGNER_A), signer(SIGNER_B)],
        threshold,
        paused: false,
    };
    let mut out = Vec::new();
    account.serialize(&mut out).expect("a feed account borshes");
    out
}

fn key_file(name: &str, contents: &str, mode: u32) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!(
        "kanon-cli-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).expect("a writable temporary directory");
    let path = dir.join("kanon.key");
    std::fs::write(&path, contents).expect("the key file is writable");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
        .expect("the mode is settable");
    path
}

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

fn key_bytes() -> [u8; 32] {
    kanon_chain::account_bytes(KEY).expect("the fixture key is hex")
}

fn program() -> lee::AccountId {
    kanon_chain::submit::program_id(PROGRAM).expect("the published id is hex")
}

/// The message inside a transaction the fixture recorded.
///
/// The wire value is `borsh::to_vec` of the `LeeTransaction` enum behind a
/// standard base64, and `Public` is variant zero -- one leading byte comes off
/// and what is left is a `PublicTransaction`.
fn message_of(envelope: &str) -> lee::public_transaction::Message {
    use base64::Engine as _;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(envelope)
        .expect("the CLI sends standard base64");
    let (variant, body) = bytes.split_first().expect("an envelope is not empty");
    assert_eq!(*variant, 0, "LeeTransaction::Public is the first variant");
    let transaction: lee::PublicTransaction =
        borsh::from_slice(body).expect("the envelope is a borsh PublicTransaction");
    transaction.message
}

/// The message the command should have sent, built from the SDK call, at the
/// gas the command should have declared.
fn expected(call: &kanon_sdk::Call, gas_limit: u64) -> lee::public_transaction::Message {
    message_of(
        &kanon_chain::submit::signed(
            call,
            lee_core::account::Nonce(NONCE),
            &key_bytes(),
            kanon_chain::submit::Fees::for_gas(gas_limit),
            &fake_sequencer::ZONE,
        )
        .expect("the fixture key signs"),
    )
}

// The CLI's documented defaults, stated rather than imported: the binary is not
// a library, and a changed default should fail here.

/// A submission against the fixture's two registered signers: 320,000 plus
/// 650,000 a signer (`CLI.md`).
const SUBMIT_GAS: u64 = 1_620_000;

/// Every other signed command (`CLI.md`).
const ADMIN_GAS: u64 = 1_000_000;

/// Every message the fixture was sent.
/// Whether a recorded envelope's signature holds for `zone`, checked as the
/// sequencer checks it: against the signer's key at the fixture's nonce, which
/// the chain holds once the account has signed before (here, `NONCE` times).
fn signed_for(envelope: &str, zone: &[u8; 32]) -> bool {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(envelope)
        .expect("the CLI sends standard base64");
    let transaction: lee::PublicTransaction =
        borsh::from_slice(&bytes[1..]).expect("the envelope is a borsh PublicTransaction");
    let signer = lee::AccountId::new(
        kanon_chain::submit::signing_account(&key_bytes()).expect("the fixture key derives"),
    );
    let entry = &transaction.witness_set().entries()[0];
    let stored = lee::signature::key_state(
        &lee::signature::PublicAccountSecret::new(key_bytes()),
        lee::signature::INITIAL_KEY_TYPE,
        lee_core::account::Nonce(fake_sequencer::NONCE),
    );
    let Ok((current, signature)) =
        lee::signature::current_key(Some(stored), signer, &entry.auth_data)
    else {
        return false;
    };
    let bound = transaction.message().message_with_keys(zone, &[entry.next]);
    lee::signature::authenticate(&current, &bound, signature, &entry.next).is_ok()
}

fn sent(chain: &fake_sequencer::FakeSequencer) -> Vec<lee::public_transaction::Message> {
    chain
        .submissions()
        .iter()
        .map(|envelope| message_of(envelope))
        .collect()
}

fn admin() -> lee_core::account::AccountId {
    lee_core::account::AccountId::new(
        kanon_chain::submit::signing_account(&key_bytes()).expect("the fixture key derives"),
    )
}

fn signer(hex: &str) -> [u8; 20] {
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

/// Asserts the fixture read a nonce before it was sent anything.
fn nonce_read_before_send(methods: &[String]) {
    let nonce_at = methods
        .iter()
        .position(|method| method == "getAccountsNonces")
        .unwrap_or_else(|| panic!("no nonce was read: {methods:?}"));
    let send_at = methods
        .iter()
        .position(|method| method == "sendTransaction")
        .unwrap_or_else(|| panic!("nothing was sent: {methods:?}"));
    assert!(
        nonce_at < send_at,
        "the transaction was sent before a nonce was read, so it carries whatever was last \
         known and the block builder drops it silently: {methods:?}"
    );
}

/// When every package in the capture was signed.
const CAPTURED_AT_MS: u64 = 1_789_384_820_000;

/// A sequencer serving the feed as registered and the chain's clock reading
/// `now_ms`, which `submit` reads to refuse a stale package before sending.
fn submit_chain(feed: Vec<u8>, now_ms: u64) -> fake_sequencer::FakeSequencer {
    let program = kanon_chain::submit::program_id(PROGRAM).expect("the published id is hex");
    let feed_id = kanon_chain::padded_feed_id("BTC").expect("a short feed id");
    let feed_account = kanon_sdk::feed_account_id(&program, &feed_id);
    let clock_account = kanon_sdk::clock_actor().account_id;
    fake_sequencer::serving(Answer::PerAccount(vec![
        (fake_sequencer::wire(feed_account.value()), feed),
        (
            fake_sequencer::wire(clock_account.value()),
            fake_sequencer::clock_data(now_ms),
        ),
    ]))
}

#[test]
fn submit_refuses_a_stale_package_and_sends_nothing() {
    // The audit's repro: a 180,000 ms window and a clock an hour after the
    // capture. The chain would refuse it and charge for the refusal, and an
    // accepted send is only queued, so `submit` used to print "submitted" and
    // exit 0. It is the stale-package code now, and no transaction.
    // iftech/qa-audits#73.
    let path = key_file("submit-stale", KEY, 0o600);
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = submit_chain(registered_feed(8), CAPTURED_AT_MS + 3_600_000);

    let output = kanon(&[
        "submit",
        "BTC",
        "--gateway",
        &gateway.url,
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 5, "stdout: {}", stdout(&output));
    let said = stderr(&output);
    assert!(said.contains("older than the feed's maxAge"), "{said}");
    assert!(said.contains("nothing was sent"), "{said}");
    assert!(said.contains("chain code 605"), "{said}");
    assert!(
        !chain
            .methods()
            .iter()
            .any(|method| method == "sendTransaction"),
        "a stale package was sent: {:?}",
        chain.methods()
    );
}

#[test]
fn submit_pushes_the_payload_the_gateway_served() {
    let path = key_file("submit", KEY, 0o600);
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = submit_chain(registered_feed(8), CAPTURED_AT_MS);

    let output = kanon(&[
        "submit",
        "BTC",
        "--gateway",
        &gateway.url,
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    assert_eq!(
        gateway.paths(),
        vec!["/data-packages/latest/redstone-primary-prod".to_owned()],
        "the default data service is what FEEDS.md records the roster against"
    );
    nonce_read_before_send(&chain.methods());

    // The payload, rebuilt from the same capture through the same SDK path. A
    // submission carrying the gateway's *rendered* values rather than the
    // recovered integers is accepted here and rejected on chain with nothing
    // said, so this is the assertion that matters.
    //
    // The roster's packages only: the fixture registers two of the capture's
    // five signers, and a payload carrying the other three is refused on chain
    // (SEC1), and charged.
    let reconstructed = kanon_sdk::payload::parse_latest(SERVED, |id| id == "BTC", |_| 8)
        .expect("the committed capture parses");
    let packages = reconstructed.kept.get("BTC").expect("the capture has BTC");
    let registration =
        kanon_sdk::push::registration(&registered_feed(8)).expect("the fixture is a feed");
    let on_roster = kanon_sdk::payload::on_roster(packages, &registration.signers);
    assert_eq!(
        on_roster.kept.len(),
        2,
        "the capture has one package per signer"
    );
    let call = kanon_sdk::call::submit_price(
        &program(),
        &registration.feed_id,
        kanon_sdk::payload::payload(&on_roster.kept),
    );
    assert_eq!(sent(&chain), vec![expected(&call, SUBMIT_GAS)]);
    // Signed for the zone the chain answered with, and only that one.
    let envelope = &chain.submissions()[0];
    assert!(signed_for(envelope, &fake_sequencer::ZONE));
    assert!(!signed_for(envelope, &[0; 32]));

    // The three left out are named, each once.
    let said = stderr(&output);
    let named = said
        .lines()
        .filter(|line| line.contains("left out a package from 0x"))
        .count();
    assert_eq!(named, 3, "stderr: {said}");

    assert!(stdout(&output).contains(HASH), "{}", stdout(&output));
}

#[test]
fn submit_short_of_the_threshold_once_strangers_are_left_out_exits_one_and_sends_nothing() {
    // Two roster signers served against a threshold of three: the program would
    // refuse it, and the refusal is charged. 1, because the next round may serve
    // enough.
    let path = key_file("submit-short", KEY, 0o600);
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = fake_sequencer::serving(Answer::Data(registered_feed_at(8, 3)));

    let output = kanon(&[
        "submit",
        "BTC",
        "--gateway",
        &gateway.url,
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(
        chain.submissions().is_empty(),
        "a submission short of its threshold was sent"
    );
    assert!(
        stderr(&output).contains("2 of BTC's roster signers and the threshold is 3"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn submit_of_a_feed_the_gateway_does_not_serve_exits_three() {
    // A true answer to the question asked, not a fault: the gateway answered.
    let path = key_file("submit-absent", KEY, 0o600);
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = fake_sequencer::serving(Answer::Data(registered_feed(8)));

    let output = kanon(&[
        "submit",
        "NOTAFEED",
        "--gateway",
        &gateway.url,
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
    assert!(
        chain.submissions().is_empty(),
        "nothing was served and something was submitted anyway"
    );
}

#[test]
fn submit_refuses_a_gateway_it_will_not_fetch_from() {
    let path = key_file("submit-plaintext", KEY, 0o600);
    let chain = fake_sequencer::serving(Answer::Empty);

    let output = kanon(&[
        "submit",
        "BTC",
        "--gateway",
        "http://gateway.example",
        "--key-file",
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
fn a_key_file_anybody_can_read_is_refused_before_anything_is_sent() {
    // The check is worth more here than in the daemon: a CLI key file is created
    // by hand, at a terminal, far more often than a daemon's is.
    let path = key_file("exposed", KEY, 0o644);
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = fake_sequencer::serving(Answer::Empty);

    let output = kanon(&[
        "submit",
        "BTC",
        "--gateway",
        &gateway.url,
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("chmod 600"),
        "the refusal does not say how to fix it: {}",
        stderr(&output)
    );
    assert!(gateway.paths().is_empty(), "the gateway was fetched anyway");
    assert!(chain.methods().is_empty(), "the chain was touched anyway");
}

#[test]
fn register_sends_the_feed_the_arguments_describe() {
    let path = key_file("register", KEY, 0o600);
    let chain = serving_admin(None);
    let base = "aa".repeat(32);
    let quote = "bb".repeat(32);

    let output = kanon(&[
        "register",
        "BTC",
        "--base",
        &base,
        "--quote",
        &quote,
        "--decimals",
        "8",
        "--max-age-ms",
        "180000",
        "--signer",
        SIGNER_A,
        "--signer",
        SIGNER_B,
        "--threshold",
        "2",
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    nonce_read_before_send(&chain.methods());

    let feed_id = kanon_chain::padded_feed_id("BTC").expect("a short feed id");
    let signers = [
        verifier_core::SignerAddress(signer(SIGNER_A)),
        verifier_core::SignerAddress(signer(SIGNER_B)),
    ];
    let feed = kanon_sdk::Feed {
        feed_id: &feed_id,
        assets: verifier_core::AssetPair::new(
            kanon_chain::account_bytes(&base).expect("hex"),
            kanon_chain::account_bytes(&quote).expect("hex"),
        ),
        decimals: 8,
        max_age_ms: 180_000,
        signers: &signers,
        threshold: 2,
    };
    let call = kanon_sdk::call::register_feed(&program(), admin(), &feed);

    // Base and quote are adjacent and identically typed: swapping them compiles,
    // registers, and fails much later in a consumer as `AssetMismatch`.
    assert_eq!(sent(&chain), vec![expected(&call, ADMIN_GAS)]);
}

#[test]
fn deregister_sends_the_retirement_for_the_feed_named() {
    let path = key_file("deregister", KEY, 0o600);
    let chain = serving_admin(None);

    let output = kanon(&[
        "deregister",
        "BTC",
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    let feed_id = kanon_chain::padded_feed_id("BTC").expect("a short feed id");
    let call = kanon_sdk::call::deregister_feed(&program(), admin(), feed_id);
    assert_eq!(sent(&chain), vec![expected(&call, ADMIN_GAS)]);
}

#[test]
fn signers_replaces_the_set_rather_than_adding_to_it() {
    let path = key_file("signers", KEY, 0o600);
    let chain = serving_admin(None);

    let output = kanon(&[
        "signers",
        "BTC",
        "--signer",
        SIGNER_A,
        "--threshold",
        "1",
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    let feed_id = kanon_chain::padded_feed_id("BTC").expect("a short feed id");
    let call =
        kanon_sdk::call::update_signer_set(&program(), admin(), feed_id, vec![signer(SIGNER_A)], 1);
    assert_eq!(
        sent(&chain),
        vec![expected(&call, ADMIN_GAS)],
        "one address and threshold 1 must reach the chain as exactly that"
    );
}

#[test]
fn a_threshold_no_roster_can_meet_is_refused_before_anything_is_sent() {
    // A feed whose threshold exceeds its roster accepts no price at all, and
    // fails as "not enough signatures" on every submission afterwards -- which
    // sends an operator looking at the gateway.
    let path = key_file("threshold", KEY, 0o600);
    let chain = fake_sequencer::serving(Answer::Empty);

    for threshold in ["0", "3"] {
        let output = kanon(&[
            "signers",
            "BTC",
            "--signer",
            SIGNER_A,
            "--signer",
            SIGNER_B,
            "--threshold",
            threshold,
            "--key-file",
            path.to_str().expect("a utf-8 path"),
            "--sequencer",
            &chain.url,
            "--program",
            PROGRAM,
        ]);
        assert_eq!(
            code(&output),
            2,
            "--threshold {threshold} against two signers; stderr: {}",
            stderr(&output)
        );
    }
    assert!(chain.submissions().is_empty());
}

#[test]
fn a_repeated_signer_is_refused_rather_than_deduplicated() {
    // Deduplicating would silently turn `--threshold 2` with one address given
    // twice into a quorum one signer can meet. Only the operator knows which they
    // meant, so neither reading is taken.
    let path = key_file("duplicate", KEY, 0o600);
    let chain = fake_sequencer::serving(Answer::Empty);

    let output = kanon(&[
        "signers",
        "BTC",
        "--signer",
        SIGNER_A,
        "--signer",
        SIGNER_A,
        "--threshold",
        "2",
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(chain.submissions().is_empty());
}

#[test]
fn submit_uses_the_scale_the_feed_is_registered_at() {
    // The scale used to be `--decimals`, defaulting to 8. A feed registered at 6
    // then failed as "the gateway served no usable package", which reads like the
    // gateway being down. @diogofriggo on #86.
    //
    // The capture's signatures cover integers at 8, so a feed registered at 6
    // reconstructs nothing — which is exactly the discriminating observation:
    // under the old flag this call succeeded, because nothing asked the chain.
    let path = key_file("submit-scale", KEY, 0o600);
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = fake_sequencer::serving(Answer::Data(registered_feed(6)));

    let output = kanon(&[
        "submit",
        "BTC",
        "--gateway",
        &gateway.url,
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
    assert!(
        chain.submissions().is_empty(),
        "nothing reconstructed at the registered scale and something was submitted anyway"
    );
}

#[test]
fn submit_of_an_unregistered_feed_stops_before_fetching_anything() {
    // Exit 3, and before the 1.8 MB the gateway would have served: there is no
    // feed to submit to, and the program would refuse it anyway.
    let path = key_file("submit-unregistered", KEY, 0o600);
    let gateway = fake_gateway::serving(200, SERVED);
    let chain = fake_sequencer::serving(Answer::Empty);

    let output = kanon(&[
        "submit",
        "BTC",
        "--gateway",
        &gateway.url,
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
    assert!(
        gateway.paths().is_empty(),
        "the gateway was fetched for a feed that does not exist"
    );

    // The message itself, because it is what the operator reads. Its `\`
    // continuation was once deleted in transit -- source generated through a
    // non-raw Python string, where backslash-newline is Python's own
    // continuation -- leaving eighteen spaces mid-sentence. Neither rustfmt nor
    // clippy looks inside a string literal, so only the output can catch it.
    // @diogofriggo on #86.
    let said = stderr(&output);
    assert!(
        said.contains("`kanon register` first, or check --program"),
        "the unregistered-feed message is not the sentence it should be: {said:?}"
    );
    assert!(
        !said.contains("  "),
        "the message carries a run of spaces, which is a lost line continuation: {said:?}"
    );
}

#[test]
fn a_gateway_status_no_retry_can_clear_is_two_and_one_that_can_is_one() {
    // The exit code is the machine-readable half of this interface, and 1 says
    // retrying may help. A 404 from a mistyped --data-service used to be exit 1
    // forever. @diogofriggo on #86.
    //
    // The table is the relayer's `classify_status`, so an operator running both
    // does not find the daemon backing off where the CLI says their arguments are
    // wrong.
    let path = key_file("status", KEY, 0o600);
    let chain = fake_sequencer::serving(Answer::Data(registered_feed(8)));

    for (status, expected, why) in [
        (404u16, 2, "a path that does not exist"),
        (403, 2, "a refusal"),
        (500, 1, "a server having a bad day"),
        (503, 1, "a server having a bad day"),
        (429, 1, "not now, rather than not ever"),
        (408, 1, "not now, rather than not ever"),
    ] {
        let gateway = fake_gateway::serving(status, "{}");
        let output = kanon(&[
            "submit",
            "BTC",
            "--gateway",
            &gateway.url,
            "--key-file",
            path.to_str().expect("a utf-8 path"),
            "--sequencer",
            &chain.url,
            "--program",
            PROGRAM,
        ]);
        assert_eq!(
            code(&output),
            expected,
            "{status} is {why}; stderr: {}",
            stderr(&output)
        );
    }
}

#[test]
fn a_body_that_is_not_the_documented_shape_is_not_retryable() {
    // A service that changed its API. No back-off clears it, so it is 2.
    let path = key_file("shape", KEY, 0o600);
    let gateway = fake_gateway::serving(200, "not json at all");
    let chain = fake_sequencer::serving(Answer::Data(registered_feed(8)));

    let output = kanon(&[
        "submit",
        "BTC",
        "--gateway",
        &gateway.url,
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
}

#[test]
fn an_argument_that_cannot_be_right_is_refused_before_the_key_is_read() {
    // A key kept in memory is a key in every core dump, and `--threshold 0` used
    // to pull one in and then refuse on a number. @diogofriggo on #86.
    //
    // Observable because the key file does not exist: if it were read first, the
    // message would name the file. It names the threshold.
    let chain = fake_sequencer::serving(Answer::Empty);
    let output = kanon(&[
        "register",
        "BTC",
        "--base",
        &"aa".repeat(32),
        "--quote",
        &"bb".repeat(32),
        "--decimals",
        "8",
        "--max-age-ms",
        "180000",
        "--signer",
        SIGNER_A,
        "--threshold",
        "0",
        "--key-file",
        "/nonexistent/kanon.key",
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 2);
    let said = stderr(&output);
    assert!(
        said.contains("--threshold 0"),
        "the threshold is not what was refused: {said}"
    );
    assert!(
        !said.contains("/nonexistent"),
        "the key file was opened before the arguments were judged: {said}"
    );
}

#[test]
fn signers_says_what_it_is_about_to_replace() {
    // The highest blast radius of the four, and until now the only guard was a
    // sentence in --help, which is not where the mistake happens.
    let path = key_file("signers-warns", KEY, 0o600);
    let chain = serving_admin(Some(registered_feed(8)));

    let output = kanon(&[
        "signers",
        "BTC",
        "--signer",
        SIGNER_A,
        "--threshold",
        "1",
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);

    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let printed = stdout(&output);
    assert!(
        printed.contains("replacing  2 signers, threshold 2"),
        "the set being replaced is not shown: {printed}"
    );
    assert!(
        printed
            .to_lowercase()
            .contains(&SIGNER_B.to_lowercase()[2..]),
        "the signer about to lose its authority is not named: {printed}"
    );
}

// ---------------------------------------------------------------------------
// Pausing, and the admin authority (M5-03).
// ---------------------------------------------------------------------------

/// Runs `kanon <args> --key-file <key> --sequencer <chain> --program <PROGRAM>`.
fn signed(name: &str, chain: &fake_sequencer::FakeSequencer, args: &[&str]) -> Output {
    let path = key_file(name, KEY, 0o600);
    let mut all: Vec<&str> = args.to_vec();
    let path = path.to_str().expect("a utf-8 path").to_owned();
    all.extend([
        "--key-file",
        &path,
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
    ]);
    kanon(&all)
}

/// The admin config the fixture serves, at the account the program derives.
fn serving_config(
    config: &aggregator_program::admin::AdminAccount,
) -> fake_sequencer::FakeSequencer {
    let account = aggregator_program::admin_config_id(&program());
    fake_sequencer::serving(Answer::PerAccount(vec![(
        fake_sequencer::wire(account.value()),
        borsh::to_vec(config).expect("a config encodes"),
    )]))
}

/// The fixture key's authority at the config account, and `feed` at BTC's
/// feed account if given: what a feed-scoped admin command reads first.
fn serving_admin(feed: Option<Vec<u8>>) -> fake_sequencer::FakeSequencer {
    let config = aggregator_program::admin_config_id(&program());
    let mut accounts = vec![(
        fake_sequencer::wire(config.value()),
        borsh::to_vec(&held_by_the_key()).expect("a config encodes"),
    )];
    if let Some(feed) = feed {
        let feed_id = kanon_chain::padded_feed_id("BTC").expect("a short feed id");
        let account = kanon_sdk::push::feed_actor(&program(), &feed_id).account_id;
        accounts.push((fake_sequencer::wire(account.value()), feed));
    }
    fake_sequencer::serving(Answer::PerAccount(accounts))
}

/// BTC's registration, paused or not.
fn registered_feed_paused(paused: bool) -> Vec<u8> {
    let mut feed: aggregator_program::FeedAccount =
        borsh::from_slice(&registered_feed(8)).expect("the fixture decodes");
    feed.paused = paused;
    borsh::to_vec(&feed).expect("a feed encodes")
}

/// An authority held by the fixture key, with nobody nominated.
fn held_by_the_key() -> aggregator_program::admin::AdminAccount {
    aggregator_program::admin::AdminAccount {
        admin: Some(*admin().value()),
        pending: None,
    }
}

/// Somebody who is not the fixture key.
const STRANGER: [u8; 32] = [0x5A; 32];

#[test]
fn pause_and_unpause_send_the_lever_for_the_feed_named() {
    let feed_id = kanon_chain::padded_feed_id("BTC").expect("a short feed id");
    for (command, call, paused_now) in [
        (
            "pause",
            kanon_sdk::call::pause_feed(&program(), admin(), feed_id),
            false,
        ),
        (
            "unpause",
            kanon_sdk::call::unpause_feed(&program(), admin(), feed_id),
            true,
        ),
    ] {
        let chain = serving_admin(Some(registered_feed_paused(paused_now)));
        let output = signed(command, &chain, &[command, "BTC"]);
        assert_eq!(code(&output), 0, "{command}: {}", stderr(&output));
        assert_eq!(sent(&chain), vec![expected(&call, ADMIN_GAS)], "{command}");
    }
}

#[test]
fn every_feed_command_by_a_key_that_is_not_the_admin_is_refused_before_anything_is_sent() {
    // The courtesy check reaches the feed commands too: on v0.3 being told no
    // on chain is charged. All five, not one: with the check removed from four
    // of them, a test running only `deregister` stayed green. @diogofriggo on
    // #100.
    let commands: [&[&str]; 5] = [
        &[
            "register",
            "BTC",
            "--base",
            &"aa".repeat(32),
            "--quote",
            &"bb".repeat(32),
            "--decimals",
            "8",
            "--max-age-ms",
            "180000",
            "--signer",
            SIGNER_A,
            "--threshold",
            "1",
        ],
        &["deregister", "BTC"],
        &["signers", "BTC", "--signer", SIGNER_A, "--threshold", "1"],
        &["pause", "BTC"],
        &["unpause", "BTC"],
    ];
    for args in commands {
        let chain = serving_config(&aggregator_program::admin::AdminAccount {
            admin: Some(STRANGER),
            pending: None,
        });
        let output = signed(&format!("{}-stranger", args[0]), &chain, args);
        assert_eq!(code(&output), 2, "{}: {}", args[0], stderr(&output));
        assert!(
            stderr(&output).contains("is not the admin"),
            "{}: {}",
            args[0],
            stderr(&output)
        );
        assert!(chain.submissions().is_empty(), "{}", args[0]);
    }
}

#[test]
fn a_lever_already_in_the_position_asked_for_is_refused_before_anything_is_sent() {
    for (command, paused_now) in [("pause", true), ("unpause", false)] {
        let chain = serving_admin(Some(registered_feed_paused(paused_now)));
        let output = signed(command, &chain, &[command, "BTC"]);
        assert_eq!(code(&output), 2, "{command}: {}", stderr(&output));
        assert!(
            stderr(&output).contains("is already"),
            "{command}: {}",
            stderr(&output)
        );
        assert!(chain.submissions().is_empty(), "{command}");
    }
}

#[test]
fn a_config_that_cannot_be_read_is_said_and_the_command_sends_anyway() {
    // The branch where the protection stops: the chain is the authority on its
    // own rules, so an unreadable config is a warning and not a refusal -- and
    // the warning is what an operator has to notice. @diogofriggo on #100.
    let chain = fake_sequencer::serving(Answer::Refusal);
    let successor = kanon_chain::submit::signing_account(&[0x22; 32]).expect("a key");
    let output = signed(
        "nominate-unread",
        &chain,
        &["nominate", &chain_hex(&successor)],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("could not be read, so it was not checked"),
        "{}",
        stderr(&output)
    );
    let call = kanon_sdk::call::nominate_admin(&program(), admin(), successor);
    assert_eq!(sent(&chain), vec![expected(&call, ADMIN_GAS)]);
}

#[test]
fn accept_with_nobody_nominated_says_so() {
    let chain = serving_config(&held_by_the_key());
    let output = signed("accept-unnominated", &chain, &["accept"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("nobody has been nominated"),
        "{}",
        stderr(&output)
    );
    assert!(chain.submissions().is_empty());
}

#[test]
fn init_establishes_the_authority_as_the_signing_key() {
    let chain = fake_sequencer::serving(Answer::Empty);
    let output = signed("init", &chain, &["init"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let call = kanon_sdk::call::initialise_admin(&program(), admin());
    assert_eq!(sent(&chain), vec![expected(&call, ADMIN_GAS)]);
}

#[test]
fn init_over_an_established_authority_is_refused_before_anything_is_sent() {
    let chain = serving_config(&held_by_the_key());
    let output = signed("init-again", &chain, &["init"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("already established"),
        "{}",
        stderr(&output)
    );
    assert!(
        chain.submissions().is_empty(),
        "a refusal the chain would charge was sent"
    );
}

#[test]
fn nominate_names_the_successor_and_signs_as_the_admin() {
    let chain = serving_config(&held_by_the_key());
    let successor = kanon_chain::submit::signing_account(&[0x22; 32]).expect("a key");
    let output = signed("nominate", &chain, &["nominate", &chain_hex(&successor)]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let call = kanon_sdk::call::nominate_admin(&program(), admin(), successor);
    assert_eq!(sent(&chain), vec![expected(&call, ADMIN_GAS)]);
}

#[test]
fn nominate_by_a_key_that_is_not_the_admin_is_refused_before_anything_is_sent() {
    let chain = serving_config(&aggregator_program::admin::AdminAccount {
        admin: Some(STRANGER),
        pending: None,
    });
    let output = signed(
        "nominate-stranger",
        &chain,
        &["nominate", &chain_hex(&[0x22; 32])],
    );
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("is not the admin"),
        "{}",
        stderr(&output)
    );
    assert!(chain.submissions().is_empty());
}

#[test]
fn the_zero_account_cannot_be_nominated() {
    let chain = fake_sequencer::serving(Answer::Empty);
    let output = signed("nominate-zero", &chain, &["nominate", &chain_hex(&[0; 32])]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(chain.asked().is_empty(), "refused after asking the chain");
}

#[test]
fn accept_signs_as_the_nominee_and_nobody_else_may() {
    let mut config = aggregator_program::admin::AdminAccount {
        admin: Some(STRANGER),
        pending: Some(*admin().value()),
    };
    let chain = serving_config(&config);
    let output = signed("accept", &chain, &["accept"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let call = kanon_sdk::call::accept_admin(&program(), admin());
    assert_eq!(sent(&chain), vec![expected(&call, ADMIN_GAS)]);

    config.pending = Some([0x33; 32]);
    let chain = serving_config(&config);
    let output = signed("accept-stranger", &chain, &["accept"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("not the pending nominee"),
        "{}",
        stderr(&output)
    );
    assert!(chain.submissions().is_empty());
}

#[test]
fn revoke_needs_permanently_and_then_sends_the_revocation() {
    let chain = serving_config(&held_by_the_key());
    let output = signed("revoke-unmeant", &chain, &["revoke"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(chain.asked().is_empty(), "refused after asking the chain");

    let output = signed("revoke", &chain, &["revoke", "--permanently"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let call = kanon_sdk::call::revoke_admin(&program(), admin());
    assert_eq!(sent(&chain), vec![expected(&call, ADMIN_GAS)]);
}

#[test]
fn revoke_by_a_key_that_is_not_the_admin_is_refused_before_anything_is_sent() {
    // The irreversible one. Held by its own test because nothing else reaches
    // its admin check: the revoke test above signs as the admin, and the
    // unestablished one stops before the check. @diogofriggo on #100.
    let chain = serving_config(&aggregator_program::admin::AdminAccount {
        admin: Some(STRANGER),
        pending: None,
    });
    let output = signed("revoke-stranger", &chain, &["revoke", "--permanently"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("is not the admin"),
        "{}",
        stderr(&output)
    );
    assert!(chain.submissions().is_empty());
}

#[test]
fn init_over_a_revoked_authority_is_refused_before_anything_is_sent() {
    // The terminal state: a revoked authority's config still exists, with no
    // admin, and must never be re-establishable.
    let chain = serving_config(&aggregator_program::admin::AdminAccount {
        admin: None,
        pending: None,
    });
    let output = signed("init-revoked", &chain, &["init"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("revoked"), "{}", stderr(&output));
    assert!(chain.submissions().is_empty());
}

#[test]
fn moving_an_authority_that_was_never_established_exits_three() {
    for args in [
        vec![
            "nominate",
            "2222222222222222222222222222222222222222222222222222222222222222",
        ],
        vec!["accept"],
        vec!["revoke", "--permanently"],
    ] {
        let chain = fake_sequencer::serving(Answer::Empty);
        let output = signed("unestablished", &chain, &args);
        assert_eq!(code(&output), 3, "{args:?}: {}", stderr(&output));
        assert!(
            stderr(&output).contains("kanon init"),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(chain.submissions().is_empty(), "{args:?}");
    }
}

fn chain_hex(bytes: &[u8; 32]) -> String {
    kanon_chain::hex(bytes)
}

#[test]
fn a_malformed_zone_is_refused_before_anything_is_asked() {
    // As the relayer refuses a malformed `zone_id` at load: checked where it
    // was used, `register` made its admin check and its registration read
    // first. @diogofriggo on #149.
    let path = key_file("register-bad-zone", KEY, 0o600);
    let chain = serving_admin(None);
    let output = kanon(&[
        "register",
        "BTC",
        "--base",
        &"aa".repeat(32),
        "--quote",
        &"bb".repeat(32),
        "--decimals",
        "8",
        "--max-age-ms",
        "180000",
        "--signer",
        SIGNER_A,
        "--threshold",
        "1",
        "--key-file",
        path.to_str().expect("a utf-8 path"),
        "--sequencer",
        &chain.url,
        "--program",
        PROGRAM,
        "--zone",
        "2c2c",
    ]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("zone id"), "{}", stderr(&output));
    assert!(chain.methods().is_empty(), "asked {:?}", chain.methods());
}

#[test]
fn submit_with_a_zone_the_sequencer_does_not_answer_signs_nothing() {
    // Each signature covers the zone the sequencer answers, so a sequencer
    // naming another chain's zone was handed a signature valid there. With
    // `--zone`, a command that signs refuses unless that is the zone. QA #432.
    // The same command with the zone the sequencer answers sends, so what is
    // refused is the zone and nothing else.
    let path = key_file("submit-zone", KEY, 0o600);
    let run = |zone: [u8; 32]| {
        let gateway = fake_gateway::serving(200, SERVED);
        let chain = submit_chain(registered_feed(8), CAPTURED_AT_MS);
        let zone = chain_hex(&zone);
        let output = kanon(&[
            "submit",
            "BTC",
            "--gateway",
            &gateway.url,
            "--key-file",
            path.to_str().expect("a utf-8 path"),
            "--sequencer",
            &chain.url,
            "--program",
            PROGRAM,
            "--zone",
            &zone,
        ]);
        (output, chain.submissions().len())
    };

    let (output, sent) = run([0x2D; 32]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("nothing was signed"),
        "{}",
        stderr(&output)
    );
    assert_eq!(sent, 0, "signed for a zone other than --zone");

    let (output, sent) = run(fake_sequencer::ZONE);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(sent, 1);
}
