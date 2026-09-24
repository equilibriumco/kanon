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
//! `lez-sequencer.sh start` gives a clean chain, which is what CI gets. Locally a
//! second run meets the accounts the first one created, so each setup step here
//! is conditional on the state it would create — `initialise_admin` and the
//! account claim each succeed exactly once. The final assertion is not
//! conditional on anything: every run signs a payload timestamped at the chain's
//! own clock, which is strictly newer than whatever is stored, so every run has
//! to move the price account or fail.

use aggregator_program::{
    admin::{AdminAccount, ADMIN_CONFIG_SEED},
    feed_account::FeedAccount,
    kanon_idl::{self, OraclePriceAccount},
    publish::REDSTONE_SOURCE_ID,
    Instruction,
};
#[path = "support/chain.rs"]
mod chain;
#[path = "support/gateway.rs"]
mod gateway;
use chain::{
    account_now, account_when, chain_now_ms, chain_now_past, client, decode, deploy_guest,
    ensure_the_account_is_owned, send_to_program,
};
use lee_core::program::ProgramId;
use sequencer_service_rpc::{RpcClient as _, SequencerClient};
use spel_framework::pda::{compute_pda, seed_from_str};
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

fn test_admin() -> (lee::PrivateKey, lee::AccountId) {
    let key = lee::PrivateKey::try_new(TEST_ADMIN_KEY).expect("a valid secp256k1 key");
    let id = lee::AccountId::from(&lee::PublicKey::new_from_private_key(&key));
    (key, id)
}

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
    let (_, admin_id) = test_admin();
    let derived = hex::encode(admin_id.value());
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
// Reading the chain.
// ---------------------------------------------------------------------------

/// The chain, the program deployed on it, and the key that signs as its admin.
///
/// Bundled because these four travel together through every step and threading
/// them individually put `submit_and_read_back` over clippy's argument limit
/// once a feed joined them. Built after the deployment, which is where the
/// program id comes from.
///
/// Not in `chain.rs` with the transport, and not named `Chain` any more, both
/// for the same reason: it is this suite's shape rather than the harness's. The
/// pull suite signs with two keys -- an authority and an order's owner -- so a
/// bundle carrying one `key` and one `admin_id` does not fit it, and a `Chain`
/// beside a `mod chain` would read as the module's own type.
struct Deployment {
    client: SequencerClient,
    program: ProgramId,
    key: lee::PrivateKey,
    admin_id: lee::AccountId,
}

// ---------------------------------------------------------------------------
// The steps.
// ---------------------------------------------------------------------------

/// Establishes the authority, and returns the config account's address.
async fn ensure_the_authority_is_established(chain: &Deployment) -> lee::AccountId {
    let Deployment {
        client,
        program,
        key,
        admin_id,
    } = chain;
    let (program, admin_id) = (*program, *admin_id);
    let config_id =
        lee::AccountId::new(*compute_pda(&program, &[&seed_from_str(ADMIN_CONFIG_SEED)]).value());

    let established = decode::<AdminAccount>(&account_now(client, config_id).await.data)
        .is_some_and(|config| config.admin == Some(*admin_id.value()));

    if !established {
        send_to_program(
            client,
            program,
            vec![config_id, admin_id],
            key,
            admin_id,
            &Instruction::InitialiseAdmin,
        )
        .await;
    }

    // Asserted whether or not this run wrote it: the point is the state, and a
    // run that skipped the write still has to find the authority there.
    let config: AdminAccount = account_when(
        client,
        config_id,
        "the authority is established",
        |account| decode(&account.data),
    )
    .await;

    assert_eq!(
        config,
        AdminAccount {
            admin: Some(*admin_id.value()),
            pending: None,
        },
        "the config account holds an authority other than the genesis key this build carries"
    );

    config_id
}

/// Registers one feed, and returns its account address.
///
/// Takes no config or price-account address any more: the SDK derives both from
/// the program id and the feed id, which is the whole point of routing the call
/// through it.
async fn ensure_the_feed_is_registered(chain: &Deployment, feed: &Feed) -> lee::AccountId {
    let Deployment {
        client,
        program,
        key,
        admin_id,
    } = chain;
    let (program, admin_id) = (*program, *admin_id);
    let id = feed.padded_id();
    let feed_account_id = into_lee(aggregator_program::feed_account_id(&program, &id));

    let signers: Vec<[u8; 20]> = SIGNER_SEEDS
        .iter()
        .map(|seed| address_of(&signing_key(*seed)).0)
        .collect();

    let expected = FeedAccount {
        feed_id: id,
        base_asset: feed.base,
        quote_asset: feed.quote,
        decimals: DECIMALS,
        max_age_ms: MAX_AGE_MS,
        signers: signers.clone(),
        threshold: THRESHOLD,
        paused: false,
    };

    let registered = decode::<FeedAccount>(&account_now(client, feed_account_id).await.data)
        .as_ref()
        == Some(&expected);

    if !registered {
        // Through the SDK, like the submission below. This is the call with the
        // most accounts to get wrong -- four, and the config and the price account
        // are both PDAs a caller cannot guess -- so it is the one most worth
        // having a validator check rather than only the IDL.
        let roster: Vec<verifier_core::SignerAddress> = signers
            .iter()
            .map(|address| verifier_core::SignerAddress(*address))
            .collect();
        let call = kanon_sdk::call::register_feed(
            &program,
            into_lee_core(admin_id),
            &kanon_sdk::Feed {
                feed_id: &id,
                assets: verifier_core::AssetPair::new(feed.base, feed.quote),
                decimals: DECIMALS,
                max_age_ms: MAX_AGE_MS,
                signers: &roster,
                threshold: THRESHOLD,
            },
        );
        send_to_program(
            client,
            program,
            call.accounts.iter().copied().map(into_lee).collect(),
            key,
            admin_id,
            &call.instruction,
        )
        .await;
    }

    let stored: FeedAccount = account_when(
        client,
        feed_account_id,
        "the feed is registered",
        |account| decode(&account.data),
    )
    .await;

    assert_eq!(
        stored,
        expected,
        "{}: the registered feed is not the configuration this test asked for",
        feed.label()
    );

    // The feed account is the program's own, and a submission is required to
    // refuse one it does not own -- an account a caller owns would decode as a
    // feed with a signer set of the caller's choosing.
    assert_eq!(
        account_now(client, feed_account_id).await.program_owner,
        program,
        "{}: the feed account is not owned by the aggregator, so the claim in the \
         registration did not land",
        feed.label()
    );

    feed_account_id
}

/// `for_public_pda(program, sha256(feed_account_id || zero_pad_32(seed)))`, as
/// `aggregator-program` derives it.
///
/// Derived rather than read back from anywhere, because that is what a caller
/// has to do: the generated validator refuses any other address. It used to be
/// derived *here*, which made this suite one of the eleven places that wrote the
/// formula out; the program publishes it now, so a wrong derivation is wrong in
/// one place rather than in one more.
fn price_account_id(program: ProgramId, feed_account_id: lee::AccountId) -> lee::AccountId {
    into_lee(aggregator_program::price_account_id(
        &program,
        &lee_core::account::AccountId::new(*feed_account_id.value()),
    ))
}

/// The RPC client and the program crates each carry an `AccountId`, and they are
/// different types from different crates. One conversion, here, rather than a
/// `lee::AccountId::new(*x.value())` at every call site.
fn into_lee(id: lee_core::account::AccountId) -> lee::AccountId {
    lee::AccountId::new(*id.value())
}

/// And back, for the accounts a caller supplies rather than derives.
fn into_lee_core(id: lee::AccountId) -> lee_core::account::AccountId {
    lee_core::account::AccountId::new(*id.value())
}

/// Submits a payload signed for `round`, and returns the account it wrote.
///
/// Waits on `timestamp == round`, which is the part that makes this a real
/// observation rather than a re-read: no previous run can have written this
/// round, because it comes from the chain's clock during this one.
async fn submit_and_read_back(
    chain: &Deployment,
    feed: &Feed,
    feed_account_id: lee::AccountId,
    round: u64,
    value_scaled: u64,
) -> OraclePriceAccount {
    let Deployment {
        client,
        program,
        key,
        admin_id,
    } = chain;
    let (program, admin_id) = (*program, *admin_id);
    let price_id = price_account_id(program, feed_account_id);

    // Built by the SDK rather than assembled here, which is the point of the
    // assertion: the account list is positional and the program's, and until now
    // this suite wrote it out itself. If `kanon_sdk` ordered them wrongly, or
    // derived an address the validator refuses, this send fails -- so a chain is
    // what checks the SDK, not a fixture.
    let call = kanon_sdk::call::submit_price(
        &program,
        &feed.padded_id(),
        signed_payload(feed, round, value_scaled),
    );
    send_to_program(
        client,
        program,
        call.accounts.iter().copied().map(into_lee).collect(),
        key,
        admin_id,
        &call.instruction,
    )
    .await;

    account_when(client, price_id, "the submission is published", |account| {
        decode::<OraclePriceAccount>(&account.data).filter(|price| price.timestamp == round)
    })
    .await
}

// ---------------------------------------------------------------------------
// The tests.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_sequencer_is_there_and_producing_blocks() {
    // The precondition every other test here rests on, asserted first so a
    // failure downstream is about the adaptor rather than about the harness.
    let client = client();

    client
        .check_health()
        .await
        .expect("the sequencer answers checkHealth");

    let block = client
        .get_last_block_id()
        .await
        .expect("the sequencer answers getLastBlockId");
    assert!(
        block > 0,
        "the sequencer has produced no blocks, so nothing submitted here could land"
    );
}

/// The relayer's hand-rolled transaction envelope, against the one `common` builds.
///
/// `kanon-relayer` cannot depend on `common`: it pulls the whole Bedrock node and
/// the seven git sources `deny.toml` marks `# harness-only`, which
/// `traceability/tests/source_boundary.rs` keeps out of every lockfile for
/// something delivered. So the relayer builds the envelope itself -- borsh behind
/// base64, which is what `common::borsh_base64` does -- and that leaves exactly
/// one thing unproven: whether the bytes agree.
///
/// This is where they can be compared, because this is the only workspace that
/// has both. A pure unit test in the relayer could only compare its encoder
/// against itself.
///
/// No sequencer is needed, so this is not ignored and runs on every push.
#[test]
fn the_relayers_envelope_is_the_one_common_builds() {
    let (key, _) = test_admin();
    let program: lee::ProgramId = [7; 8];
    let nonces = vec![lee_core::account::Nonce(3)];

    // A `Call` the relayer would make, with a payload that is not empty so the
    // instruction's own encoding is part of what is compared.
    let call = kanon_sdk::call::submit_price(&program, &[1; 32], vec![0xAB; 96]);

    let message = lee::public_transaction::Message::try_new(
        program,
        call.accounts.clone(),
        nonces.clone(),
        &call.instruction,
    )
    .expect("the instruction encodes");
    let witness = lee::public_transaction::WitnessSet::for_message(&message, &[&key]);
    let transaction = lee::PublicTransaction::new(message, witness);

    // What `common` puts on the wire: its `Serialize` is `borsh_base64`, so a
    // JSON string is the encoding, quotes and all.
    let theirs = serde_json::to_string(&common::transaction::LeeTransaction::Public(
        transaction.clone(),
    ))
    .expect("common serialises its own envelope");
    let theirs = theirs.trim_matches('"');

    let ours = kanon_relayer::submit::encode(&transaction).expect("the relayer encodes");

    assert_eq!(
        ours, theirs,
        "the relayer's envelope and `common`'s have diverged, which a sequencer \
         would report as a transaction it could not decode"
    );
}

/// The one call `kanon-relayer` hand-rolls, exercised against a real sequencer.
///
/// M4-07 reads the wallet balance with `getAccountBalance` over JSON-RPC it
/// writes itself, because LEZ's typed client cannot go in a delivered lockfile --
/// `kanon-relayer/src/chain.rs` has the whole argument. The cost of that is a
/// wire format pinned by a string in a unit test, which a reviewer has to trust
/// was copied from a live answer and which a sequencer-side rename would sail
/// straight past. @diogofriggo on #81.
///
/// This is the guard. It runs against the standalone sequencer CI already starts,
/// so it is not ignored: if a LEZ bump renames the method or changes what it
/// answers, the typed client stops agreeing here and the relayer's hand-rolled
/// copy is told before an operator is.
#[tokio::test]
async fn the_balance_call_the_relayer_hand_rolls_still_exists() {
    let client = client();
    let (_, admin_id) = test_admin();

    // The annotation is doing the work, and it is deliberate. `u128` is the width
    // `chain.rs` parses the answer at, so a LEZ bump that narrowed or widened it
    // stops this compiling. The call itself is the other half: the method must
    // exist and take one account id.
    let _balance: u128 = client
        .get_account_balance(admin_id)
        .await
        .expect("the sequencer answers getAccountBalance");

    // The value is deliberately not asserted. Nothing spends a balance at the
    // pinned LEZ, so it is zero on every chain this can run against, and a test
    // demanding a number would be asserting on the absence of fees rather than
    // on the call -- and would start failing the day fees arrive, which is the
    // one day this test should keep working.
}

/// M2's done-gate line, and F7's five feeds: verify and publish, end to end, on a
/// standalone sequencer, for BTC, ETH, SOL, XMR and ZEC.
///
/// One test rather than several, and that is not a stylistic choice: cargo runs
/// tests in a thread pool, the steps here are ordered, and they share one chain
/// and one signer. As separate tests they would interleave transactions from the
/// same account and take each other's nonces.
///
/// There is no separate "the guest deploys" test either, because it would be
/// inert -- `getProgramIds` answers with the sequencer's built-ins only, so a
/// deployment cannot be read back, and what establishes that it landed is that
/// the instructions below execute at all.
#[tokio::test]
async fn the_push_path_verifies_and_publishes_across_a_real_sequencer() {
    require_a_configured_build();
    let client = client();
    let (key, admin_id) = test_admin();

    let program = deploy_guest(
        &client,
        kanon_methods::AGGREGATOR_ELF,
        kanon_methods::AGGREGATOR_ID,
    )
    .await;
    ensure_the_account_is_owned(&client, &key, admin_id).await;

    let chain = Deployment {
        client,
        program,
        key,
        admin_id,
    };
    let client = &chain.client;
    // Establishing the authority is a precondition rather than a value now: the
    // SDK derives the config account, so nothing downstream needs its address.
    ensure_the_authority_is_established(&chain).await;

    // M2-11 and M2-12: every one of F7's five feeds, registered and then
    // published, on a chain. One loop rather than five tests, for the reason the
    // doc comment gives -- they share a chain and a signer.
    let mut written: Vec<(lee::AccountId, lee::AccountId, OraclePriceAccount)> = Vec::new();

    for feed in &FEEDS {
        let feed_account_id = ensure_the_feed_is_registered(&chain, feed).await;
        let price_id = price_account_id(program, feed_account_id);

        // Timestamped at the chain's own clock, which is what makes the run
        // unconditional: whatever a previous run left behind, this round is newer.
        let stored_before = decode::<OraclePriceAccount>(&account_now(client, price_id).await.data);
        let round = chain_now_ms(client).await;
        if let Some(before) = &stored_before {
            assert!(
                round > before.timestamp,
                "{}: the chain clock ({round}) is not ahead of the stored observation ({}), \
                 so this submission could not be an update",
                feed.label(),
                before.timestamp
            );
        }

        let published =
            submit_and_read_back(&chain, feed, feed_account_id, round, feed.value).await;

        assert_eq!(
            published,
            OraclePriceAccount {
                base_asset: kanon_idl::AccountId::new(feed.base),
                quote_asset: kanon_idl::AccountId::new(feed.quote),
                price: expected_price(feed.value),
                timestamp: round,
                source_id: REDSTONE_SOURCE_ID,
                confidence_interval: 0,
            },
            "{}: the published account is not the one this payload and this registration \
             describe",
            feed.label()
        );

        // The account is the program's own, which is what makes it the canonical
        // one rather than something a caller could have written.
        assert_eq!(
            account_now(client, price_id).await.program_owner,
            program,
            "{}: the price account is not owned by the aggregator",
            feed.label()
        );

        written.push((feed_account_id, price_id, published));
    }

    // Five feeds, five accounts, each holding its own feed's price. A derivation
    // that ignored the feed id, or a `publish` that wrote through to the wrong
    // account, fails here rather than in review.
    //
    // Deliberately *not* called R3. R3 is about an upstream error for one feed
    // leaving pushes for the others alone, and this loop is happy-path only --
    // no upstream failure is introduced anywhere in it. @frenzox pointed that
    // out on #62; an earlier version of this comment and of F7's note claimed
    // R3's name for a different property. The failure R3 describes needs a
    // relayer to produce it, so it stays M4's.
    let addresses: std::collections::BTreeSet<_> =
        written.iter().map(|(_, price_id, _)| *price_id).collect();
    assert_eq!(
        addresses.len(),
        FEEDS.len(),
        "the five feeds do not have five distinct price accounts: {addresses:?}"
    );

    // Re-read from the chain rather than re-checking what the loop already
    // asserted. The first version compared the snapshot taken during the loop
    // against the same expression that snapshot had already been asserted equal
    // to, so it could not fail -- and it missed exactly the case it names: if
    // ZEC's submission had also written BTC's account, BTC's snapshot was taken
    // four submissions earlier and still held BTC's price. Only a read after all
    // five have published can see that.
    for (feed, (_, price_id, _)) in FEEDS.iter().zip(&written) {
        let current: OraclePriceAccount = account_when(
            client,
            *price_id,
            "the price account is still readable after all five published",
            |account| decode(&account.data),
        )
        .await;

        assert_eq!(
            current,
            OraclePriceAccount {
                base_asset: kanon_idl::AccountId::new(feed.base),
                quote_asset: kanon_idl::AccountId::new(feed.quote),
                price: expected_price(feed.value),
                timestamp: current.timestamp,
                source_id: REDSTONE_SOURCE_ID,
                confidence_interval: 0,
            },
            "{}'s account no longer holds its own feed's price after all five \
             published, so a submission crossed feeds",
            feed.label()
        );
    }

    // The other half of the write path, on BTC: an update at a newer round,
    // moving the price and the timestamp and nothing else.
    // Found by the literal id, so reordering `FEEDS` cannot point this phase at
    // another feed. Two earlier versions could: `written[0]` was position zero
    // outright, and searching for `BTC.id` was circular, because that constant
    // was itself `&FEEDS[0]` -- moving ETH to the first slot would have made
    // `BTC` mean ETH and the search find ETH. @frenzox caught both on #62.
    let (btc, (btc_feed_account, _, btc_published)) = FEEDS
        .iter()
        .zip(&written)
        .find(|(feed, _)| feed.id == b"BTC")
        .expect("BTC is one of the five feeds");
    let next_round = chain_now_past(client, btc_published.timestamp).await;
    let updated =
        submit_and_read_back(&chain, btc, *btc_feed_account, next_round, BTC_SECOND_VALUE).await;

    assert_eq!(
        updated,
        OraclePriceAccount {
            price: expected_price(BTC_SECOND_VALUE),
            timestamp: next_round,
            ..*btc_published
        },
        "an update moved something other than the price and the timestamp"
    );
    assert_ne!(
        updated.price, btc_published.price,
        "the second round carried a different value, so a price that did not move means the \
         update was not applied"
    );

    // And once more through the relayer's own path, which is the only thing that
    // makes F8's "runs headless end to end" a fact rather than an intention.
    //
    // Everything above builds the transaction with `send_to_program`, the
    // harness's own helper over LEZ's typed client. The relayer cannot use either:
    // `common` and `sequencer_service_rpc` bring the Bedrock node and the
    // `# harness-only` sources that `source_boundary.rs` keeps out of anything
    // delivered. So it signs with `lee` and encodes the envelope itself.
    //
    // `the_relayers_envelope_is_the_one_common_builds` proves those bytes equal
    // `common`'s. This proves the chain *executes* them: the wire value is fed
    // back through `common`'s own deserialiser -- so what is sent is exactly the
    // base64 the daemon would have POSTed -- and the price account is read back
    // afterwards. `sendTransaction` returning a hash proves neither, which is the
    // rule this file opens with.
    let relayer_round = chain_now_past(client, next_round).await;
    let call = kanon_sdk::call::submit_price(
        &program,
        &btc.padded_id(),
        signed_payload(btc, relayer_round, BTC_SECOND_VALUE),
    );
    // The relayer's own transport, not the typed client this suite uses
    // elsewhere. Its `getAccountsNonces` and `sendTransaction` are hand-rolled
    // JSON-RPC for the same reason the envelope is, and sending through the typed
    // client here would leave both unexercised against a real chain -- which is
    // most of what could be wrong.
    let http = reqwest::Client::builder()
        .build()
        .expect("an HTTP client with default settings");
    let url = chain::sequencer_url();
    let timeout = std::time::Duration::from_secs(30);

    let nonces = kanon_relayer::chain::account_nonces(
        &http,
        &url,
        std::slice::from_ref(admin_id.value()),
        timeout,
    )
    .await
    .expect("the relayer reads the signer's nonce")
    .into_iter()
    .map(lee_core::account::Nonce)
    .collect();

    let wire = kanon_relayer::submit::signed(program, &call, nonces, &TEST_ADMIN_KEY)
        .expect("the relayer signs and encodes its own submission");

    // Read back through `common`'s deserialiser first, so a failure downstream is
    // about execution rather than about bytes `common` could not parse.
    let _: common::transaction::LeeTransaction =
        serde_json::from_value(serde_json::Value::String(wire.clone()))
            .expect("the relayer's base64 is a transaction `common` can read back");

    kanon_relayer::chain::send_transaction(&http, &url, &wire, timeout)
        .await
        .expect("the sequencer accepts the relayer's transaction");

    let by_the_relayer = account_when(
        client,
        price_account_id(program, *btc_feed_account),
        "the relayer's own submission is published",
        |account| {
            decode::<OraclePriceAccount>(&account.data)
                .filter(|price| price.timestamp == relayer_round)
        },
    )
    .await;

    assert_eq!(
        by_the_relayer.price,
        expected_price(BTC_SECOND_VALUE),
        "the relayer's submission executed, but wrote a price nobody sent"
    );

    // And U3's own half: the six `kanon` commands, against this chain.
    the_cli_registers_submits_reads_and_retires(&chain).await;
}

/// F7 and M2-11 against the **public LEZ testnet**: deploy, establish the
/// authority, register BTC, ETH, SOL, XMR and ZEC.
///
/// #148's fourth deliverable in its own words -- "BTC/ETH/SOL/XMR/ZEC vs USD
/// registered on devnet/testnet" -- and F7's "registered on LEZ devnet/testnet as
/// part of the deliverable". The five are the USD pairs by name; `FEEDS.md`
/// records M2-00 confirming all five on `redstone-primary-prod`.
///
/// Ignored, and that is the safety interlock rather than a convention: this
/// writes to a chain other people share and cannot be reset, so it runs only when
/// someone asks for it by name. `KANON_SEQUENCER_URL` decides which chain and is
/// asserted rather than defaulted -- without it this would quietly rehearse
/// against `127.0.0.1` and report a green that meant nothing.
///
/// Every step is idempotent, so a re-run continues rather than repeats, which is
/// what makes it safe to point at a chain that already holds a previous run's
/// accounts.
///
/// No price is submitted. Registration is what the deliverable names; publishing
/// is `the_push_path_verifies_and_publishes_across_a_real_sequencer`'s, and
/// keeping them apart means a failure names which half broke.
///
/// The authority is [`TEST_ADMIN_KEY`], which is committed: anyone reading this
/// repository can sign as it. That is acceptable for a registration that is
/// *reproducible* rather than custodial -- the evidence is the program id, which
/// is the guest's image id and rebuildable from source -- and it is why this is
/// not the operated deployment. See `TESTNET.md`.
#[tokio::test]
#[ignore = "writes to a shared public chain; run deliberately with KANON_SEQUENCER_URL set"]
async fn the_five_feeds_register_on_the_public_testnet() {
    require_a_configured_build();
    assert!(
        std::env::var("KANON_SEQUENCER_URL").is_ok(),
        "set KANON_SEQUENCER_URL to the chain you mean to write to, e.g. \
         https://testnet.lez.logos.co -- this test refuses to default to localhost"
    );

    let client = client();
    let (key, admin_id) = test_admin();

    let program = deploy_guest(
        &client,
        kanon_methods::AGGREGATOR_ELF,
        kanon_methods::AGGREGATOR_ID,
    )
    .await;
    ensure_the_account_is_owned(&client, &key, admin_id).await;

    let chain = Deployment {
        client,
        program,
        key,
        admin_id,
    };
    let config_id = ensure_the_authority_is_established(&chain).await;

    // Printed first, because it is the evidence: the program id is the guest's
    // image id, and the containerised guest build makes that reproducible from
    // source, so a reviewer can rebuild this commit and confirm the program on the
    // chain is the one in this repository. Every address below is a PDA of it,
    // which nothing else can produce.
    println!(
        "program (image id): {}",
        hex::encode(
            program
                .iter()
                .flat_map(|limb| limb.to_le_bytes())
                .collect::<Vec<u8>>()
        )
    );
    println!("admin account     : {}", hex::encode(admin_id.value()));
    println!("config account    : {}", hex::encode(config_id.value()));

    let mut registered = Vec::new();
    for feed in &FEEDS {
        let feed_account_id = ensure_the_feed_is_registered(&chain, feed).await;

        // Read back through the same decode path the local suite uses, so a pass
        // here means the same thing it means there.
        let stored: FeedAccount = account_when(
            &chain.client,
            feed_account_id,
            "the feed is registered on the testnet",
            |account| decode(&account.data),
        )
        .await;
        assert_eq!(
            stored.feed_id,
            feed.padded_id(),
            "the account at {}'s address holds another feed's id",
            feed.label()
        );
        println!(
            "registered {:<3}     : {}",
            feed.label(),
            hex::encode(feed_account_id.value())
        );
        registered.push(feed_account_id);
    }

    // Five distinct accounts, asserted after the loop rather than inside it: two
    // feeds sharing an address would each pass their own read-back and still mean
    // the derivation collapsed.
    let mut distinct = registered.clone();
    distinct.sort_unstable_by_key(|id| *id.value());
    distinct.dedup_by_key(|id| *id.value());
    assert_eq!(
        distinct.len(),
        FEEDS.len(),
        "the five feeds did not land on five distinct accounts"
    );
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
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!("kanon-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a writable temporary directory");
    let path = dir.join("admin.key");
    std::fs::write(&path, hex::encode(TEST_ADMIN_KEY)).expect("the key file is writable");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .expect("the mode is settable");
    path
}

/// The program id as `TESTNET.md` spells it, which is what `--program` takes.
fn program_hex(program: ProgramId) -> String {
    hex::encode(
        program
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect::<Vec<u8>>(),
    )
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
    let client = &chain.client;

    let feed_id = {
        let mut id = [0_u8; 32];
        id[..CLI_FEED.len()].copy_from_slice(CLI_FEED.as_bytes());
        id
    };
    let feed_account = into_lee(aggregator_program::feed_account_id(
        &chain.program,
        &feed_id,
    ));
    let price_id = price_account_id(chain.program, feed_account);

    // Idempotence, the way every setup step above has it: a run that died partway
    // leaves the feed registered, and `register` would then fail on an account
    // that already exists. Retired first, ignoring the outcome -- if there was
    // nothing to retire, that is the state this wanted anyway.
    let _ = kanon(
        &binary,
        &url,
        &program,
        &["deregister", CLI_FEED, "--key-file", key],
    );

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
    let registered: FeedAccount = account_when(
        client,
        feed_account,
        "the CLI's registration is on the chain",
        |account| decode(&account.data),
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
    let round = chain_now_ms(client).await;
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
    let published: OraclePriceAccount = account_when(
        client,
        price_id,
        "the CLI's submission is published",
        |account| {
            decode::<OraclePriceAccount>(&account.data).filter(|price| price.timestamp == round)
        },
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

    let replaced: FeedAccount = account_when(
        client,
        feed_account,
        "the CLI's new signer set is on the chain",
        |account| decode::<FeedAccount>(&account.data).filter(|feed| feed.threshold == 1),
    )
    .await;
    assert_eq!(
        replaced.signers.len(),
        1,
        "the set was added to rather than replaced, which is the one thing `signers` \
         promises it does not do"
    );

    // 6. deregister retires it, and leaves the chain as the next run expects
    let (code, out, err) = kanon(
        &binary,
        &url,
        &program,
        &["deregister", CLI_FEED, "--key-file", key],
    );
    assert_eq!(code, 0, "kanon deregister failed: {err}{out}");

    account_when(
        client,
        feed_account,
        "the CLI's deregistration is on the chain",
        |account| decode::<FeedAccount>(&account.data).is_none().then_some(()),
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
