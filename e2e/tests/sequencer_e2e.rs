//! The push path across a real standalone LEZ sequencer (M2-19), for all five of
//! F7's feeds (M2-11, M2-12).
//!
//! `scripts/lez-sequencer.sh` stands one up; the CI job of the same name runs it
//! and this alongside. Locally, `start` it first — with nothing listening these
//! tests fail rather than skip, because a skipped end-to-end test reports the
//! same green as a passing one and is the reason this task exists at all.
//!
//! # What this adds over the host suite
//!
//! The host tests call the pure functions with accounts they built themselves.
//! They are the ones that cover the failure modes, and they cover them better
//! than a chain can: every rejection is reachable by construction. What they
//! cannot do is establish that LEZ agrees — that the post-states the program
//! returns are ones the state machine accepts, that the addresses the generated
//! validators check are the ones a caller derives, and that an instruction the
//! host accepts is one the block builder executes rather than drops.
//!
//! So the assertion here is always on **account state read back from the chain**,
//! never on what `sendTransaction` returned. `Ok` from that call means the
//! transaction was accepted into the mempool, not that it executed: a failing
//! transaction still returns a hash, leaves every account untouched, and reports
//! its reason only in `target/lez-sequencer/sequencer.log`. A test asserting the
//! send is inert, and an inert end-to-end test is worse than none.
//!
//! # The one deviation from production: whose keys sign
//!
//! The five feeds are registered with **this test's signing keys**, not
//! RedStone's. That is forced rather than chosen. A live chain reads the clock in
//! real time, `MAX_MAX_AGE_MS` caps a feed's window at fifteen minutes, and the
//! committed captures are weeks old — so RedStone's own signatures cannot be
//! submitted to a running sequencer at all, and no `maxAge` a feed may legally
//! register would admit them.
//!
//! What their real signatures do verify is `verifier-core`'s conformance suite,
//! against those captures, with their keys and their published addresses. So:
//!
//! | | signatures | timestamps | chain |
//! | --- | --- | --- | --- |
//! | conformance (M1-21) | RedStone's | as captured | none |
//! | here (M2-11, M2-12) | this test's | live | real |
//!
//! The combination neither covers is real signatures on a live chain, which needs
//! live gateway data at submit time. That is the relayer's (M4) and testnet's
//! (M5), and it is why F7 stays `partial` on the strength of this file: the five
//! feeds are registered and publishing, but on a standalone sequencer rather than
//! the devnet or testnet the requirement names.
//!
//! # Re-running against a chain that already has state
//!
//! Every run deploys the aggregator to a fresh program header, and on LEZ v0.3
//! the header's account *is* the program's id, so every address the run derives
//! is new and nothing a previous run left behind is in the way. The admin key is
//! fixed, because the guest compiles its account in; it is funded from a genesis
//! account each run, since every transaction pays.

use aggregator_program::{
    admin::AdminAccount, kanon_idl::OraclePriceAccount, publish::REDSTONE_SOURCE_ID, FeedAccount,
    RETIRED,
};
#[path = "support/chain.rs"]
mod chain;
#[path = "support/gateway.rs"]
mod gateway;
use aggregator_program::event::{AdminInitialised, Event, FeedRegistered, PricePublished};
use chain::{
    account_of, chain_now_ms, chain_now_past, decode, deploy, fresh_key, fund, shard_now,
    shard_when, GENESIS_PAYER,
};
use lee_core::account::AccountId;
use verifier_core::test_support::{address_of, signing_key, PayloadBuilder};

/// The admin key this end-to-end test holds.
///
/// Fixed rather than random, because the guest compiles the *account id* of this
/// key in as `KANON_GENESIS_ADMIN` and a fresh key each run would mean a fresh
/// image id and a rebuilt guest each run. Worthless: it signs for one account on
/// a throwaway local sequencer and controls nothing anywhere else.
const TEST_ADMIN_KEY: [u8; 32] = [0x11; 32];

/// The account id the guest must carry as `KANON_GENESIS_ADMIN`.
///
/// Written out because it has to appear in a CI job's `env` and on a command
/// line, neither of which can call a function. `require_a_configured_build`
/// derives it from [`TEST_ADMIN_KEY`] and refuses to run if the two disagree,
/// so it is a cache of that derivation rather than a second source of truth.
const EXPECTED_GENESIS: &str = "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392";

fn test_admin() -> AccountId {
    account_of(&TEST_ADMIN_KEY)
}

/// What the admin is funded with each run: every transaction it signs pays.
const ADMIN_FUNDING: u128 = 100_000_000_000;

/// Fails the test rather than letting it fail obscurely downstream.
///
/// The guest compiles the genesis key in, so the *build* has to carry it -- the
/// test cannot set it for itself. Read through `option_env!` here because this
/// file is compiled by the same cargo invocation as the guest, so it sees the
/// same environment the build did.
fn require_a_configured_build() {
    // Derived first, because the constant is a copied string and the env var can
    // agree with a wrong one. That case is not hypothetical in its consequences:
    // the guest would carry a genesis authority nobody here holds, every
    // administrative instruction would be refused, and the first symptom would be
    // `the authority is established` timing out sixty seconds later -- exactly the
    // unclear downstream failure this function exists to pre-empt. @frenzox
    // raised it on #58.
    let derived = hex::encode(test_admin().value());
    assert_eq!(
        EXPECTED_GENESIS, derived,
        "EXPECTED_GENESIS is not the account id of TEST_ADMIN_KEY. One of the two \
         was edited without the other; the derived value is the correct one, and it \
         also has to be updated in the `sequencer` CI job's KANON_GENESIS_ADMIN"
    );

    let configured = option_env!("KANON_GENESIS_ADMIN").unwrap_or("");
    assert_eq!(
        configured, EXPECTED_GENESIS,
        "this test needs a guest built with the test genesis key. Run it as:\n    \
         KANON_GENESIS_ADMIN={EXPECTED_GENESIS} cargo test --manifest-path e2e/Cargo.toml"
    );
}

// ---------------------------------------------------------------------------
// The five feeds this test registers (M2-11, M2-12).
// ---------------------------------------------------------------------------

/// Five signers registered, three of them signing.
///
/// The shape production has: `FEEDS.md` records one roster of five signers across
/// all five feeds, and RFP-020's default threshold is three. `signed_payload`
/// signs with the first three, so two registered signers are silent on every
/// submission and the threshold is the binding constraint rather than decoration
/// -- a price published here is a median over a genuine subset.
const SIGNER_SEEDS: [u8; 5] = [1, 2, 3, 4, 5];
const THRESHOLD: u8 = 3;

const DECIMALS: u8 = 8;

/// Five minutes. Well inside `MAX_MAX_AGE_MS`, and wide enough that the payload
/// stays current across the fifteen seconds or so between the clock reading and
/// the block that executes the submission.
const MAX_AGE_MS: u64 = 300_000;

/// One of F7's five feeds.
///
/// The ids are RedStone's own, from `redstone-primary-prod` -- the same five
/// `FEEDS.md` confirmed and the conformance vectors were captured for. The asset
/// pairs are this test's: LEZ account ids for real assets are a deployment input
/// nobody has issued yet, and what matters here is that the five differ, so a
/// feed writing another's account fails rather than passes unnoticed.
struct Feed {
    id: &'static [u8],
    base: [u8; 32],
    quote: [u8; 32],
    /// A plausible price at eight decimals, distinct per feed so that a price
    /// account holding the wrong feed's number is visible.
    value: u64,
}

/// F7's five, in the order `FEEDS.md` lists them.
const FEEDS: [Feed; 5] = [
    Feed {
        id: b"BTC",
        base: [0xB7; 32],
        quote: [0x05; 32],
        value: 6_500_000_000_000,
    },
    Feed {
        id: b"ETH",
        base: [0xE7; 32],
        quote: [0x05; 32],
        value: 320_000_000_000,
    },
    Feed {
        id: b"SOL",
        base: [0x50; 32],
        quote: [0x05; 32],
        value: 18_000_000_000,
    },
    Feed {
        id: b"XMR",
        base: [0x8B; 32],
        quote: [0x05; 32],
        value: 22_000_000_000,
    },
    Feed {
        id: b"ZEC",
        base: [0x2E; 32],
        quote: [0x05; 32],
        value: 5_500_000_000,
    },
];

impl Feed {
    /// The id right-padded to the wire's field width, which is how a feed id is
    /// both stored and used as the account's PDA seed.
    fn padded_id(&self) -> [u8; 32] {
        let mut id = [0u8; 32];
        id[..self.id.len()].copy_from_slice(self.id);
        id
    }

    fn label(&self) -> &'static str {
        core::str::from_utf8(self.id).unwrap_or("??")
    }
}

/// The second round's value for BTC, enough above its first that an update is
/// visible.
const BTC_SECOND_VALUE: u64 = 6_600_000_000_000;

/// The payload `feed`'s signer set would publish for `timestamp_ms`.
///
/// Full-width big-endian values, which is what RedStone puts on the wire.
/// `Value::from_be_slice` right-aligns a shorter one, so a narrow value is
/// readable but is not what a real package carries.
///
/// Signed by keys this test holds rather than by RedStone's. That is the one
/// deviation from production in this file and it is forced: a live chain reads
/// the clock in real time, `MAX_MAX_AGE_MS` caps a feed's window at fifteen
/// minutes, and the committed captures are weeks old, so RedStone's own
/// signatures cannot be submitted here at all. What their real signatures do
/// verify is `verifier-core`'s conformance suite, against those captures, with
/// their keys. The two together leave one untested combination -- real
/// signatures on a live chain -- which needs live gateway data at submit time
/// and is the relayer's (M4) and testnet's (M5).
fn signed_payload(feed: &Feed, timestamp_ms: u64, value_scaled: u64) -> Vec<u8> {
    let mut value = [0u8; 32];
    value[24..].copy_from_slice(&value_scaled.to_be_bytes());

    // The first `THRESHOLD` of the registered five, not all of them. Registering
    // five and then signing with five makes quorum 5-of-5 and leaves `THRESHOLD`
    // never binding -- which is what the first version of this did while claiming
    // a median over a subset. Signing with exactly three makes the claim true and
    // the subset real: two registered signers stay silent and the price is still
    // published.
    let mut builder = PayloadBuilder::default();
    for seed in SIGNER_SEEDS.iter().take(usize::from(THRESHOLD)) {
        builder = builder.signed_package(&signing_key(*seed), &[(feed.id, &value)], timestamp_ms);
    }
    builder.build()
}

/// What `publish` must have written for a scaled value, computed here rather
/// than read from the crate under test.
///
/// `to_q64_64` is `value << 64 / 10^decimals`, and this is that arithmetic done
/// independently: asserting against the program's own conversion would only
/// establish that it agrees with itself.
fn expected_price(value_scaled: u64) -> u128 {
    (u128::from(value_scaled) << 64) / 10u128.pow(u32::from(DECIMALS))
}

// ---------------------------------------------------------------------------
// The deployment.
// ---------------------------------------------------------------------------

/// The program deployed for this run, and its admin.
struct Deployment {
    program: AccountId,
    admin: AccountId,
}

/// Deploys the aggregator to a fresh header, funds the admin, and establishes
/// the authority.
async fn deploy_the_aggregator() -> Deployment {
    let program = deploy(kanon_methods::AGGREGATOR_ELF, &fresh_key()).await;
    let admin = test_admin();
    fund(&GENESIS_PAYER, &TEST_ADMIN_KEY, ADMIN_FUNDING).await;

    // Through `kanon init` rather than the SDK, so the command an operator
    // runs is the one this chain is established with. @diogofriggo on #100.
    let key = admin_key_file();
    let (code, out, err) = kanon(
        &kanon_binary(),
        &chain::sequencer_url(),
        &program_hex(program),
        &["init", "--key-file", key.to_str().expect("a utf-8 path")],
    );
    assert_eq!(code, 0, "kanon init failed: {err}{out}");
    let config: AdminAccount = shard_when(
        program,
        aggregator_program::admin_config_id(&program),
        "the authority is established",
        decode,
    )
    .await;
    assert_eq!(
        config,
        AdminAccount {
            admin: Some(*admin.value()),
            pending: None,
        },
        "the config account holds an authority other than the genesis key this build carries"
    );

    // What `kanon program` exists to establish: the header the loader wrote
    // names the image id of this very build. The loader recomputes it from
    // the segments, so this is the deployed bytecode, not a claim about it.
    // @diogofriggo on #106.
    let (code, out, err) = kanon(
        &kanon_binary(),
        &chain::sequencer_url(),
        &program_hex(program),
        &["program", "--json"],
    );
    assert_eq!(code, 0, "kanon program failed: {err}{out}");
    let header: serde_json::Value = serde_json::from_str(&out).expect("--json prints one object");
    assert_eq!(
        header["image_id"],
        serde_json::json!(kanon_methods::AGGREGATOR_ID),
        "the deployed header's image id is not this build's AGGREGATOR_ID"
    );
    assert_eq!(header["immutable"], false, "the header is deployed mutable");
    Deployment { program, admin }
}

/// Sends an SDK call, signed and paid for by the admin.
async fn send_call(_program: AccountId, call: &kanon_sdk::Call) {
    chain::send_call(call, &[TEST_ADMIN_KEY]).await;
}

/// The registration this test asks for.
fn registration(feed: &Feed) -> FeedAccount {
    FeedAccount {
        feed_id: feed.padded_id(),
        base_asset: feed.base,
        quote_asset: feed.quote,
        decimals: DECIMALS,
        max_age_ms: MAX_AGE_MS,
        signers: SIGNER_SEEDS
            .iter()
            .map(|seed| address_of(&signing_key(*seed)).0)
            .collect(),
        threshold: THRESHOLD,
        paused: false,
    }
}

/// Registers one feed through the SDK, and reads it back.
async fn register(chain: &Deployment, feed: &Feed) -> FeedAccount {
    let expected = registration(feed);
    let roster: Vec<verifier_core::SignerAddress> = expected
        .signers
        .iter()
        .map(|address| verifier_core::SignerAddress(*address))
        .collect();
    let call = kanon_sdk::call::register_feed(
        &chain.program,
        chain.admin,
        &kanon_sdk::Feed {
            feed_id: &expected.feed_id,
            assets: verifier_core::AssetPair::new(feed.base, feed.quote),
            decimals: DECIMALS,
            max_age_ms: MAX_AGE_MS,
            signers: &roster,
            threshold: THRESHOLD,
        },
    );
    send_call(chain.program, &call).await;

    let stored: FeedAccount = shard_when(
        chain.program,
        aggregator_program::feed_account_id(&chain.program, &expected.feed_id),
        "the feed is registered",
        decode,
    )
    .await;
    assert_eq!(
        stored,
        expected,
        "{}: the registered feed is not the configuration this test asked for",
        feed.label()
    );
    stored
}

fn price_of(chain: &Deployment, feed: &Feed) -> AccountId {
    aggregator_program::price_account_id_for_feed(&chain.program, &feed.padded_id())
}

/// Submits a payload signed for `round` through the SDK, and returns the price
/// account it wrote.
///
/// Waits on `timestamp == round`, which is what makes it an observation rather
/// than a re-read: the round comes from the chain's clock during this run.
async fn submit_and_read_back(
    chain: &Deployment,
    feed: &Feed,
    registered: &FeedAccount,
    round: u64,
    value_scaled: u64,
) -> OraclePriceAccount {
    let call = kanon_sdk::call::submit_price(
        &chain.program,
        &registered.feed_id,
        signed_payload(feed, round, value_scaled),
    );
    send_call(chain.program, &call).await;
    shard_when(
        chain.program,
        price_of(chain, feed),
        "the submission is published",
        |shard| decode::<OraclePriceAccount>(shard).filter(|price| price.timestamp == round),
    )
    .await
}

fn published(feed: &Feed, value_scaled: u64, timestamp: u64) -> OraclePriceAccount {
    OraclePriceAccount {
        base_asset: AccountId::new(feed.base),
        quote_asset: AccountId::new(feed.quote),
        price: expected_price(value_scaled),
        timestamp,
        source_id: REDSTONE_SOURCE_ID,
        confidence_interval: 0,
    }
}

// ---------------------------------------------------------------------------
// The tests.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_sequencer_is_there_and_producing_blocks() {
    // The precondition every other test here rests on, asserted first so a
    // failure downstream is about the adaptor rather than about the harness.
    chain::call("checkHealth", serde_json::json!([])).await;
    let block = chain::call("getLastBlockId", serde_json::json!([]))
        .await
        .as_u64()
        .expect("a block id");
    assert!(
        block > 0,
        "the sequencer has produced no blocks, so nothing submitted here could land"
    );
}

/// The balance call the relayer's wallet monitor makes, against a real
/// sequencer, on an account that has one.
///
/// On LEZ v0.3 every submission pays, so this is the number the monitor
/// exists to watch, and the genesis payer's is known to be non-zero.
#[tokio::test]
async fn the_balance_call_the_relayer_makes_answers_a_real_balance() {
    let balance: u128 = chain::balance(account_of(&GENESIS_PAYER)).await;
    assert!(balance > 0, "the funded genesis account reads {balance}");
}

/// M2's done-gate line, and F7's five feeds: verify and publish, end to end, on a
/// standalone sequencer, for BTC, ETH, SOL, XMR and ZEC.
///
/// One test rather than several: the steps are ordered, and they share one
/// chain and one signer, so as separate tests they would take each other's
/// nonces.
#[tokio::test]
async fn the_push_path_verifies_and_publishes_across_a_real_sequencer() {
    require_a_configured_build();
    let chain = deploy_the_aggregator().await;

    let mut written = Vec::new();
    for feed in &FEEDS {
        let registered = register(&chain, feed).await;
        let round = chain_now_ms().await;
        let price = submit_and_read_back(&chain, feed, &registered, round, feed.value).await;
        assert_eq!(
            price,
            published(feed, feed.value, round),
            "{}: the published account is not the one this payload and this registration \
             describe",
            feed.label()
        );
        written.push((registered, price));
    }

    // Five feeds, five accounts, each holding its own feed's price, re-read
    // after all five published: only a read after the last one can see a
    // submission that wrote through to another feed's account.
    let addresses: std::collections::BTreeSet<_> = FEEDS
        .iter()
        .map(|feed| *price_of(&chain, feed).value())
        .collect();
    assert_eq!(
        addresses.len(),
        FEEDS.len(),
        "the five feeds share a price account"
    );
    for (feed, (_, price)) in FEEDS.iter().zip(&written) {
        let current: OraclePriceAccount =
            decode(&shard_now(chain.program, price_of(&chain, feed)).await)
                .expect("still a price account");
        assert_eq!(
            current,
            *price,
            "{}'s account no longer holds its own feed's price after all five published",
            feed.label()
        );
    }

    // An update on BTC, found by its literal id so reordering FEEDS cannot
    // point this phase at another feed: a newer round moves the price and the
    // timestamp and nothing else.
    let (btc, (btc_registered, btc_published)) = FEEDS
        .iter()
        .zip(&written)
        .find(|(feed, _)| feed.id == b"BTC")
        .expect("BTC is one of the five feeds");
    let next_round = chain_now_past(btc_published.timestamp).await;
    let updated =
        submit_and_read_back(&chain, btc, btc_registered, next_round, BTC_SECOND_VALUE).await;
    assert_eq!(
        updated,
        OraclePriceAccount {
            price: expected_price(BTC_SECOND_VALUE),
            timestamp: next_round,
            ..*btc_published
        },
        "an update moved something other than the price and the timestamp"
    );

    // Once more through the relayer's own signing and transport, which is what
    // makes F8's "runs headless end to end" a fact: the wire value the daemon
    // would have POSTed, fee declaration and all, executed by a real chain.
    let relayer_round = chain_now_past(next_round).await;
    let call = kanon_sdk::call::submit_price(
        &chain.program,
        &btc_registered.feed_id,
        signed_payload(btc, relayer_round, BTC_SECOND_VALUE),
    );
    let nonce = chain::nonces(&[chain.admin]).await[0];
    let wire = kanon_relayer::submit::signed(
        &call,
        nonce,
        &TEST_ADMIN_KEY,
        kanon_relayer::submit::Fees::for_gas(chain::GAS_LIMIT),
    )
    .expect("the relayer signs and encodes its own submission");
    chain::send_wire(&wire).await;
    let by_the_relayer = shard_when(
        chain.program,
        price_of(&chain, btc),
        "the relayer's own submission is published",
        |shard| {
            decode::<OraclePriceAccount>(shard).filter(|price| price.timestamp == relayer_round)
        },
    )
    .await;
    assert_eq!(by_the_relayer.price, expected_price(BTC_SECOND_VALUE));

    // A refusal pays for what it ran, not for what it declared (ADR M5-00:01,
    // decision 11). A price written straight to the price account, by the
    // transaction rather than by its feed, is refused before anything else
    // runs (110), at a few tens of thousands of cycles. Had the program
    // panicked, LEZ would have charged the whole declared limit; a tenth of it
    // is the line between the two, and the base fee cannot move tenfold in the
    // blocks between.
    let price_actor = kanon_sdk::push::price_actor(&chain.program, &btc_registered.feed_id);
    let misordered = kanon_sdk::Call {
        to: price_actor,
        message: aggregator_program::Message::Publish(OraclePriceAccount {
            timestamp: by_the_relayer.timestamp + 1,
            ..by_the_relayer
        }),
        actors: vec![price_actor],
    };
    let base_fee = chain::base_fee_exec().await;
    let nonce_before = chain::nonces(&[chain.admin]).await;
    let balance_before = chain::balance(chain.admin).await;
    send_call(chain.program, &misordered).await;
    assert_eq!(
        chain::nonces(&[chain.admin]).await[0].0,
        nonce_before[0].0 + 1,
        "the refused submission was not included and executed: its signer's nonce did not move"
    );
    let charged = balance_before - chain::balance(chain.admin).await;
    let whole_limit = u128::from(chain::GAS_LIMIT) * u128::from(base_fee);
    assert!(
        charged > 0 && charged * 10 < whole_limit,
        "the refusal was charged {charged}, against {whole_limit} for the whole declared \
         limit: a refusal that panics instead of exiting pays all of it"
    );
    assert_eq!(
        decode::<OraclePriceAccount>(&shard_now(chain.program, price_of(&chain, btc)).await),
        Some(by_the_relayer),
        "a refused submission moved the price"
    );

    // And U3's own half: the six `kanon` commands, against this chain.
    the_cli_registers_submits_reads_and_retires(&chain).await;

    // Which leaves a feed that published under one pair and was then retired:
    // the state a later apply refuses in, after an earlier one wrote.
    a_refusal_in_a_later_apply_discards_an_earlier_write(&chain).await;

    // Last, because it moves the authority, and back.
    the_authority_hands_over_in_two_steps_and_back(&chain).await;
}

/// A refusal in a later delivery undoes what an earlier one wrote (ADR
/// M5-00:01, decision 11).
///
/// A registration's deliveries run in a chain: the admin's actor, the admin
/// config, then the feed -- which writes the new registration -- then the
/// price account, which refuses a pair other than the one it has already
/// published (`PairChanged`, 903). `CLITEST` is retired and its price account
/// holds `aa..`/`bb..`, so registering it again under `bb..`/`aa..` writes in
/// the third delivery and exits in the fourth. If LEZ kept an earlier
/// delivery's write when a later one exits, the feed would read as registered
/// afterwards; it must still read as retired. @diogofriggo on #99.
async fn a_refusal_in_a_later_apply_discards_an_earlier_write(chain: &Deployment) {
    let mut feed_id = [0_u8; 32];
    feed_id[..CLI_FEED.len()].copy_from_slice(CLI_FEED.as_bytes());
    let feed_account = aggregator_program::feed_account_id(&chain.program, &feed_id);
    let price_account = aggregator_program::price_account_id(&chain.program, &feed_account);
    assert_eq!(
        shard_now(chain.program, feed_account).await,
        RETIRED,
        "the CLI section should have left its feed retired"
    );
    let price_before = shard_now(chain.program, price_account).await;
    assert!(
        !price_before.is_empty(),
        "the CLI's feed never published, so no pair guards it"
    );

    let roster: Vec<verifier_core::SignerAddress> = CLI_SIGNER_SEEDS
        .iter()
        .map(|seed| address_of(&signing_key(*seed)))
        .collect();
    let call = kanon_sdk::call::register_feed(
        &chain.program,
        chain.admin,
        &kanon_sdk::Feed {
            feed_id: &feed_id,
            // The pair the CLI registered, the other way round.
            assets: verifier_core::AssetPair::new([0xBB; 32], [0xAA; 32]),
            decimals: 8,
            max_age_ms: 300_000,
            signers: &roster,
            threshold: 2,
        },
    );
    let nonce_before = chain::nonces(&[chain.admin]).await;
    send_call(chain.program, &call).await;
    assert_eq!(
        chain::nonces(&[chain.admin]).await[0].0,
        nonce_before[0].0 + 1,
        "the re-registration was not included and executed: its signer's nonce did not move"
    );
    assert_eq!(
        shard_now(chain.program, feed_account).await,
        RETIRED,
        "the feed shard the second apply wrote survived the third apply's refusal"
    );
    assert_eq!(
        shard_now(chain.program, price_account).await,
        price_before,
        "a refused re-registration moved the price account"
    );
}

/// `kanon nominate` then `kanon accept`, to a second key and back again
/// (`[M2-06:01]`). The two-step handover is the flow where a mistake is
/// terminal, so it runs end to end; `revoke` cannot without ending the run.
/// Each step is read back from the admin config, never from what the CLI
/// printed. @diogofriggo on #100.
async fn the_authority_hands_over_in_two_steps_and_back(chain: &Deployment) {
    let config_account = aggregator_program::admin_config_id(&chain.program);
    let binary = kanon_binary();
    let (url, program) = (chain::sequencer_url(), program_hex(chain.program));
    let successor_key = fresh_key();
    let successor = account_of(&successor_key);
    fund(&GENESIS_PAYER, &successor_key, ADMIN_FUNDING).await;
    let keys = [
        (chain.admin, admin_key_file()),
        (successor, key_file("successor.key", &successor_key)),
    ];

    for (from, to) in [(0, 1), (1, 0)] {
        let (holder, holder_key) = &keys[from];
        let (nominee, nominee_key) = &keys[to];
        let nominee_hex = hex::encode(nominee.value());
        let (code, out, err) = kanon(
            &binary,
            &url,
            &program,
            &[
                "nominate",
                &nominee_hex,
                "--key-file",
                holder_key.to_str().expect("utf-8"),
            ],
        );
        assert_eq!(code, 0, "kanon nominate failed: {err}{out}");
        shard_when(
            chain.program,
            config_account,
            "the nomination is on the chain",
            |shard| {
                decode::<AdminAccount>(shard).filter(|config| {
                    config.admin == Some(*holder.value())
                        && config.pending == Some(*nominee.value())
                })
            },
        )
        .await;

        let (code, out, err) = kanon(
            &binary,
            &url,
            &program,
            &["accept", "--key-file", nominee_key.to_str().expect("utf-8")],
        );
        assert_eq!(code, 0, "kanon accept failed: {err}{out}");
        shard_when(
            chain.program,
            config_account,
            "the acceptance is on the chain",
            |shard| {
                decode::<AdminAccount>(shard).filter(|config| {
                    *config
                        == AdminAccount {
                            admin: Some(*nominee.value()),
                            pending: None,
                        }
                })
            },
        )
        .await;
    }
}

/// F7 and M2-11 against a **public LEZ chain**: deploy, establish the
/// authority, register BTC, ETH, SOL, XMR and ZEC.
///
/// Ignored, and that is the safety interlock: this writes to a chain other
/// people share, so it runs only when asked for by name, and
/// `KANON_SEQUENCER_URL` is required rather than defaulted. On v0.3 each run
/// deploys a new program header and pays for it; the genesis payer here is
/// the local debug key, so a public chain needs `KANON_E2E_PAYER_KEY` too.
#[tokio::test]
#[ignore = "writes to a shared public chain; run deliberately with KANON_SEQUENCER_URL set"]
async fn the_five_feeds_register_on_the_public_testnet() {
    require_a_configured_build();
    assert!(
        std::env::var("KANON_SEQUENCER_URL").is_ok(),
        "set KANON_SEQUENCER_URL to the chain you mean to write to -- this test refuses to \
         default to localhost"
    );
    let chain = deploy_the_aggregator().await;
    println!(
        "program (header account): {}",
        hex::encode(chain.program.value())
    );
    println!(
        "admin account           : {}",
        hex::encode(chain.admin.value())
    );
    for feed in &FEEDS {
        register(&chain, feed).await;
        println!(
            "registered {:<3}          : {}",
            feed.label(),
            hex::encode(
                aggregator_program::feed_account_id(&chain.program, &feed.padded_id()).value()
            )
        );
    }
}

// ---------------------------------------------------------------------------
// Events, read back through LEZ's indexer (ADR M5-00:02, decision 13).
// ---------------------------------------------------------------------------

/// The indexer of an indexed stack (`KANON_SEQUENCER_MODE=indexed
/// scripts/lez-sequencer.sh start` writes it to the state directory's
/// `indexer`). Required, never defaulted: the sequencer serves no events, so
/// without an indexer there is nothing this test could check.
fn indexer_url() -> String {
    std::env::var("KANON_INDEXER_URL").expect(
        "set KANON_INDEXER_URL to an indexer following this sequencer's channel; \
         `KANON_SEQUENCER_MODE=indexed scripts/lez-sequencer.sh start` runs one",
    )
}

async fn indexer_call(method: &str, params: serde_json::Value) -> serde_json::Value {
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let text = chain::http()
        .post(indexer_url())
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap_or_else(|error| panic!("{method}: the indexer did not answer: {error}"))
        .text()
        .await
        .unwrap_or_else(|error| panic!("{method}: the indexer's answer did not arrive: {error}"));
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|error| {
        panic!("{method}: the indexer's answer is not JSON ({error}): {text}")
    });
    // `"error": null` beside a result is an answer, not a refusal; the test is
    // of the call, not of whether the serialiser writes the key. @diogofriggo
    // on #128.
    let refused = answer.get("error").filter(|error| !error.is_null());
    assert!(refused.is_none(), "{method} was refused: {answer}");
    answer["result"].clone()
}

/// Every event of type `E` the indexer holds for `program`, decoded, oldest
/// first, once at least `want` have been indexed: the indexer follows
/// Bedrock, so an event is there only after its block is.
async fn events_of<E: Event + borsh::BorshDeserialize>(program: AccountId, want: usize) -> Vec<E> {
    use base64::Engine as _;
    for _ in 0..120 {
        let tip = indexer_call("getLastFinalizedBlockId", serde_json::json!([]))
            .await
            .as_u64()
            .expect("a block id");
        let records = indexer_call(
            "getEvents",
            serde_json::json!([{
                // The indexer's most per query; half an hour of chain at a
                // block every two seconds, and every run's chain is fresh
                // (`stop` takes Bedrock down with its volumes).
                "from_block": tip.saturating_sub(999).max(1),
                "to_block": tip,
                "program_account_id": program.to_string(),
                "selector": hex::encode(E::SELECTOR),
            }]),
        )
        .await;
        let events: Vec<E> = records
            .as_array()
            .expect("a list of events")
            .iter()
            .map(|record| {
                let data = base64::engine::general_purpose::STANDARD
                    .decode(record["data"].as_str().expect("base64 data"))
                    .expect("base64");
                E::try_from_slice(&data)
                    .unwrap_or_else(|error| panic!("a {} that does not decode: {error}", E::NAME))
            })
            .collect();
        if events.len() >= want {
            return events;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    panic!("the indexer never held {want} {} for {program}", E::NAME);
}

#[tokio::test]
#[ignore = "needs an indexed stack; run with KANON_INDEXER_URL set"]
async fn the_aggregators_events_reach_the_indexer() {
    require_a_configured_build();
    let indexer = indexer_url();
    let chain = deploy_the_aggregator().await;
    let feed = &FEEDS[0];
    let registered = register(&chain, feed).await;
    let round = chain_now_ms().await;
    let price = submit_and_read_back(&chain, feed, &registered, round, feed.value).await;

    // Asked of this run's program only, so a chain other runs have written to
    // cannot satisfy it; and each decoded, so a selector alone is not enough.
    let [ref initialised] = events_of::<AdminInitialised>(chain.program, 1).await[..] else {
        panic!("more than one AdminInitialised for one program");
    };
    assert_eq!(initialised.admin, *chain.admin.value());

    let [ref registration] = events_of::<FeedRegistered>(chain.program, 1).await[..] else {
        panic!("more than one FeedRegistered for one registration");
    };
    assert_eq!(registration.registration, registered);

    let [ref published] = events_of::<PricePublished>(chain.program, 1).await[..] else {
        panic!("more than one PricePublished for one submission");
    };
    let feed_account = aggregator_program::feed_account_id(&chain.program, &registered.feed_id);
    assert_eq!(published.feed, *feed_account.value());
    assert_eq!(
        published.price, price,
        "the event is not the price account this submission wrote"
    );
    println!("read back from {indexer}: AdminInitialised, FeedRegistered, PricePublished");
}

// ---------------------------------------------------------------------------
// U3: the CLI, against this chain (M4-13 to M4-16).
// ---------------------------------------------------------------------------

/// The feed the CLI section owns.
///
/// Its own id rather than one of `FEEDS`, for two reasons. It is registered and
/// then **deregistered** here, so sharing one with the push loop would retire a
/// feed that loop depends on; and a run that ends here with the feed gone is a
/// run the next one can repeat exactly, which is the same idempotence every
/// setup step above is written for.
const CLI_FEED: &str = "CLITEST";

/// Two signers, both of which must sign.
///
/// Threshold equal to the roster, so a missing signature is a failure rather
/// than a margin. Seeds outside `SIGNER_SEEDS` so this roster cannot be
/// satisfied by a package the push loop signed.
const CLI_SIGNER_SEEDS: [u8; 2] = [11, 12];
const CLI_THRESHOLD: u8 = 2;

/// 65000 at [`DECIMALS`], which is the kind of number BTC actually carries.
const CLI_VALUE: u64 = 6_500_000_000_000;

/// Where the binary under test is.
///
/// An environment variable rather than `CARGO_BIN_EXE_kanon`, which only exists
/// for tests inside `kanon-cli`'s own package -- and `kanon-cli` is a separate
/// workspace precisely so its `reqwest` and `lee` stay out of the delivered
/// lockfile. Failing loudly rather than skipping, for the reason this file's
/// header gives: a skipped end-to-end test reports the same green as a passing
/// one.
fn kanon_binary() -> std::path::PathBuf {
    let Some(path) = std::env::var_os("KANON_BIN") else {
        panic!(
            "this test needs the CLI built. Run it as:\n    \
             cargo build --manifest-path kanon-cli/Cargo.toml\n    \
             KANON_BIN=$PWD/kanon-cli/target/debug/kanon KANON_GENESIS_ADMIN={EXPECTED_GENESIS} \
             cargo test --manifest-path e2e/Cargo.toml"
        );
    };
    let path = std::path::PathBuf::from(path);
    assert!(
        path.is_file(),
        "KANON_BIN points at {}, which is not a file",
        path.display()
    );
    path
}

/// The admin key, in the file `kanon` will read it from.
///
/// `chmod 600`, because the CLI refuses anything wider -- which is a property
/// this exercises rather than works around.
fn admin_key_file() -> std::path::PathBuf {
    key_file("admin.key", &TEST_ADMIN_KEY)
}

/// `key` in a file of its own, `chmod 600`, as `--key-file` takes it.
fn key_file(name: &str, key: &[u8; 32]) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!("kanon-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a writable temporary directory");
    let path = dir.join(name);
    std::fs::write(&path, hex::encode(key)).expect("the key file is writable");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .expect("the mode is settable");
    path
}

/// The program as `TESTNET.md` spells it, which is what `--program` takes: its
/// header account, hex.
fn program_hex(program: AccountId) -> String {
    hex::encode(program.value())
}

/// Runs `kanon` and returns its exit code, stdout and stderr.
fn kanon(
    binary: &std::path::Path,
    url: &str,
    program: &str,
    args: &[&str],
) -> (i32, String, String) {
    let output = std::process::Command::new(binary)
        .env_clear()
        .arg(args[0])
        .args(&args[1..])
        .args(["--sequencer", url, "--program", program])
        .output()
        .expect("the CLI runs");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// The six commands, in the order an operator would meet them.
///
/// # What this establishes that the host suite cannot
///
/// `kanon-cli`'s own tests run the binary against a sequencer on loopback that
/// records rather than executes. They prove it builds the right call and refuses
/// the right arguments. What they cannot prove is the done gate's own words --
/// "SDK/CLI exercise both modes against sequencer" -- because a fixture accepts
/// an instruction the block builder would drop, an account order the generated
/// validator would refuse, and a feed the program would not register.
///
/// So every assertion here is on **account state read back from the chain**,
/// never on what the CLI printed alone, for the reason this file's header gives:
/// `Ok` from `sendTransaction` means queued, not executed.
///
/// # Its own feed, and why the gateway is a fixture
///
/// The gateway serves packages signed by *this test's* keys at the chain's own
/// clock. RedStone's cannot reach a live chain at all -- the header sets that out
/// -- so this is the same deviation the push loop makes, in the same place, for
/// the same reason. What is real here is the chain, the program, the derivation
/// and the execution.
async fn the_cli_registers_submits_reads_and_retires(chain: &Deployment) {
    let binary = kanon_binary();
    let key_file = admin_key_file();
    let key = key_file.to_str().expect("a utf-8 temporary path");
    let url = chain::sequencer_url();
    let program = program_hex(chain.program);

    let feed_id = {
        let mut id = [0_u8; 32];
        id[..CLI_FEED.len()].copy_from_slice(CLI_FEED.as_bytes());
        id
    };
    let feed_account = aggregator_program::feed_account_id(&chain.program, &feed_id);
    let price_id = aggregator_program::price_account_id(&chain.program, &feed_account);

    let signers: Vec<String> = CLI_SIGNER_SEEDS
        .iter()
        .map(|seed| format!("0x{}", hex::encode(address_of(&signing_key(*seed)).0)))
        .collect();

    // 1. register
    let (base, quote) = ("aa".repeat(32), "bb".repeat(32));
    let mut register: Vec<&str> = vec![
        "register",
        CLI_FEED,
        "--base",
        base.as_str(),
        "--quote",
        quote.as_str(),
        "--decimals",
        "8",
        "--max-age-ms",
        "300000",
        "--threshold",
        "2",
        "--key-file",
        key,
    ];
    for signer in &signers {
        register.push("--signer");
        register.push(signer.as_str());
    }
    let (code, out, err) = kanon(&binary, &url, &program, &register);
    assert_eq!(code, 0, "kanon register failed: {err}{out}");

    // Read back from the chain, not from what it printed. This is the first
    // assertion that the program accepted the instruction at all.
    let registered: FeedAccount = shard_when(
        chain.program,
        feed_account,
        "the CLI's registration is on the chain",
        decode,
    )
    .await;
    assert_eq!(registered.threshold, CLI_THRESHOLD);
    assert_eq!(
        registered.signers.len(),
        CLI_SIGNER_SEEDS.len(),
        "the roster the CLI sent is not the one the chain stored"
    );
    assert_eq!(registered.max_age_ms, 300_000);

    // The pair, and not because it is one more field. `--base` and `--quote` are
    // adjacent and identically typed, so swapping them produces a transaction the
    // sequencer accepts, a registration that looks right, and a consumer that
    // fails much later with an asset mismatch. The two values above are
    // deliberately distinguishable so this can tell them apart, and it was the
    // one thing this test passed those values without ever checking.
    // @diogofriggo on #87.
    //
    // Checked against a running sequencer rather than argued: with
    // `AssetPair::new` swapped in `kanon-cli`, this assertion is what fails, and
    // it reports `bbbb...` against `aaaa...`.
    //
    // It is the *only* thing that fails on a clean chain, which is what CI gets.
    // `register` does have a second guard -- `RegisterError::PairChanged`, which
    // compares against the pair the price account already holds -- but the price
    // account is written by the first *publication*, not by the registration, so
    // on a feed id that has never published there is nothing to compare with. The
    // same swap on this machine's chain, where an earlier run had already
    // published `CLITEST`, was refused by that guard instead, before reaching
    // here: a retirement does not touch the price account, so it outlives the
    // registration that wrote it. Two different failures for one mistake,
    // depending on whether the id has ever published. Only one of them is
    // available the first time, which is when a feed is registered.
    assert_eq!(
        hex::encode(registered.base_asset),
        base,
        "the base asset the chain stored is not the one --base named"
    );
    assert_eq!(
        hex::encode(registered.quote_asset),
        quote,
        "the quote asset the chain stored is not the one --quote named; swapped, this \
         registers cleanly and fails in a consumer"
    );

    // 2. submit, through a gateway serving packages this test signed
    let round = chain_now_ms().await;
    let keys: Vec<_> = CLI_SIGNER_SEEDS
        .iter()
        .map(|seed| signing_key(*seed))
        .collect();
    let packages: Vec<gateway::Package<'_>> = keys
        .iter()
        .map(|key| gateway::Package {
            key,
            value: u128::from(CLI_VALUE),
        })
        .collect();
    let serving = gateway::serving(gateway::body(CLI_FEED, &packages, DECIMALS, round));

    let (code, out, err) = kanon(
        &binary,
        &url,
        &program,
        &[
            "submit",
            CLI_FEED,
            "--gateway",
            &serving.url,
            "--key-file",
            key,
        ],
    );
    assert_eq!(code, 0, "kanon submit failed: {err}{out}");
    assert_eq!(
        serving.paths(),
        vec!["/data-packages/latest/redstone-primary-prod".to_owned()],
        "the CLI asked the gateway for something other than the latest packages"
    );

    // The assertion the whole section exists for: a price the CLI put there.
    let published: OraclePriceAccount = shard_when(
        chain.program,
        price_id,
        "the CLI's submission is published",
        |shard| decode::<OraclePriceAccount>(shard).filter(|price| price.timestamp == round),
    )
    .await;
    assert_eq!(
        published.price,
        expected_price(CLI_VALUE),
        "the CLI's submission executed and wrote a price nobody sent"
    );

    // 3. query reads back what submit wrote
    let (code, out, err) = kanon(&binary, &url, &program, &["query", CLI_FEED]);
    assert_eq!(code, 0, "kanon query failed: {err}");
    assert!(
        out.contains(&published.price.to_string()),
        "kanon query did not print the price the chain holds: {out}"
    );
    assert!(
        out.contains(&round.to_string()),
        "kanon query did not print the observation the chain holds: {out}"
    );

    // 4. dry-run, which is the pull half of the done gate: the same packages,
    //    verified against the feed as registered and the chain's own clock.
    let (code, out, err) = kanon(
        &binary,
        &url,
        &program,
        &["dry-run", CLI_FEED, "--gateway", &serving.url],
    );
    assert_eq!(code, 0, "kanon dry-run failed: {err}{out}");
    assert!(out.contains("verified   yes"), "{out}");
    assert!(
        out.contains("2 of 2 authorised, threshold 2"),
        "the quorum pull mode reports is not the one registered: {out}"
    );

    // U1's property, on a chain: switching modes leaves payload handling
    // unchanged. These are the packages `submit` pushed a moment ago, and push
    // put a price on the account through the aggregator's own verification.
    // `dry-run` reaches `kanon_sdk::pull::verify` -- the SDK's pull half, whose
    // only caller this is -- against the same feed account and the same clock.
    // One payload, two modes, so one price: a pull that scaled at a different
    // exponent, or converted to `Q64.64` differently, would verify and disagree.
    //
    // Checked here rather than through reference consumer B, which settles
    // through `pull-lib` directly and must: F9 requires a pull-only consumer to
    // reach no aggregator crate, and `kanon-sdk` depends on `aggregator-program`.
    //
    // Compared as integers, from `--json`, rather than by finding the number in
    // the text: a substring match would pass for a pulled price whose digits
    // merely ended with the published ones. @diogofriggo on #88.
    let (code, json, err) = kanon(
        &binary,
        &url,
        &program,
        &["dry-run", CLI_FEED, "--gateway", &serving.url, "--json"],
    );
    assert_eq!(code, 0, "kanon dry-run --json failed: {err}{json}");
    let parsed: serde_json::Value = serde_json::from_str(&json)
        .unwrap_or_else(|error| panic!("dry-run --json did not print JSON ({error}): {json}"));
    let pulled: u128 = parsed["price_q64_64"]
        .as_str()
        .and_then(|text| text.parse().ok())
        .unwrap_or_else(|| panic!("dry-run --json carried no Q64.64 price: {json}"));
    assert_eq!(
        pulled, published.price,
        "pull verified a different price from the one push published for the same \
         packages"
    );

    // 5. signers replaces the roster
    let (code, out, err) = kanon(
        &binary,
        &url,
        &program,
        &[
            "signers",
            CLI_FEED,
            "--signer",
            signers[0].as_str(),
            "--threshold",
            "1",
            "--key-file",
            key,
        ],
    );
    assert_eq!(code, 0, "kanon signers failed: {err}{out}");

    let replaced: FeedAccount = shard_when(
        chain.program,
        feed_account,
        "the CLI's new signer set is on the chain",
        |shard| decode::<FeedAccount>(shard).filter(|feed| feed.threshold == 1),
    )
    .await;
    assert_eq!(
        replaced.signers.len(),
        1,
        "the set was added to rather than replaced, which is the one thing `signers` \
         promises it does not do"
    );

    // 5b. pause, then unpause: the lever that changes nothing else, read back
    // as the flag and only the flag.
    let before: FeedAccount = decode(&shard_now(chain.program, feed_account).await)
        .expect("the CLI's feed is registered");
    for (command, paused) in [("pause", true), ("unpause", false)] {
        let (code, out, err) = kanon(
            &binary,
            &url,
            &program,
            &[command, CLI_FEED, "--key-file", key],
        );
        assert_eq!(code, 0, "kanon {command} failed: {err}{out}");
        let now: FeedAccount = shard_when(
            chain.program,
            feed_account,
            &format!("the CLI's {command} is on the chain"),
            |shard| decode::<FeedAccount>(shard).filter(|feed| feed.paused == paused),
        )
        .await;
        assert_eq!(
            now,
            FeedAccount {
                paused,
                ..before.clone()
            },
            "kanon {command} moved something other than the paused flag"
        );
    }

    // 6. deregister retires it, and leaves the chain as the next run expects
    let (code, out, err) = kanon(
        &binary,
        &url,
        &program,
        &["deregister", CLI_FEED, "--key-file", key],
    );
    assert_eq!(code, 0, "kanon deregister failed: {err}{out}");

    shard_when(
        chain.program,
        feed_account,
        "the CLI's deregistration is on the chain",
        |shard| (shard == RETIRED).then_some(()),
    )
    .await;

    // And the CLI says so in the way a script reads: exit 3, the chain answered
    // and there is nothing there.
    let (code, _, _) = kanon(
        &binary,
        &url,
        &program,
        &["dry-run", CLI_FEED, "--gateway", &serving.url],
    );
    assert_eq!(
        code, 3,
        "a deregistered feed is not a verification failure, it is nothing to verify against"
    );
}
