//! The pull path across a real standalone LEZ sequencer (M3-07).
//!
//! The other half of what `sequencer_e2e.rs` does for the push path, and the
//! same discipline: every assertion is on account state read back from the
//! chain, never on what `sendTransaction` returned. `tests/support/chain.rs`
//! holds the plumbing both suites share and says why it is shaped that way.
//!
//! # What is different about this half
//!
//! **No aggregator anywhere.** Reference consumer B verifies a payload itself,
//! against a roster it registered under its own authority, so nothing here
//! deploys the push program, reads a price account, or names `aggregator-program`
//! at all. That is F9 on a running chain rather than in a dependency walk: the
//! closure job proves a pull consumer *cannot* reach the aggregator, and this
//! proves it does not *need* to. Nothing enforces the absence here: the closure
//! walk covers `pull-lib`, the consumer and its guest workspace, not `e2e`, where
//! `aggregator-program` is a dev-dependency the push suite legitimately uses. So
//! this paragraph is the only thing holding it — do not add the aggregator to this
//! file to reuse a fixture.
//!
//! **The roster moves.** A compiled roster would have made
//! `RotateSigners` unnecessary and a rotation impossible without a rebuild.
//! `[M3-06:02]` records why the roster is state instead, and the second half of
//! this test is that decision working on a chain: the authority rotates to a
//! disjoint signer set, and an order opened afterwards settles against a payload
//! only the new signers signed.
//!
//! # Re-running against a chain that already has state
//!
//! Every run deploys the consumer to a fresh program header, which on LEZ v0.3
//! is the program's id, so every address the run derives is new. The keys are
//! fixed, because the guest compiles the authority's account in, and funded
//! from a genesis account each run, because every transaction pays.
//!
//! # What v0.3 changed about settling
//!
//! A settlement carries the order and the feed's trust as the caller read
//! them, and the consumer's `plan` verifies against those; each account's
//! `apply` refuses anything but what is stored. This suite settles with what it
//! reads back from the chain, which is what a real caller does.
#[path = "support/chain.rs"]
mod chain;
use chain::{account_of, chain_now_ms, decode, deploy, fresh_key, fund, send, shard_when};
use lee_core::account::{AccountId, ProgramShardSelector};
use reference_consumer_pull::{
    config_address, order_address, trust_address, ConfigAccount, FeedTrust, Instruction,
    OrderAccount,
};
use verifier_core::test_support::{address_of, signing_key, PayloadBuilder};

/// The authority key this suite holds.
///
/// Deliberately not the push suite's `[0x11; 32]`, so a failure in one cannot
/// be explained by the other's state. Fixed rather than random, because the
/// guest compiles the *account id* of this key in as
/// `KANON_PULL_GENESIS_AUTHORITY`.
const TEST_AUTHORITY_KEY: [u8; 32] = [0x22; 32];

/// The account id the guest must carry as `KANON_PULL_GENESIS_AUTHORITY`.
/// `require_a_configured_build` derives it from [`TEST_AUTHORITY_KEY`] and
/// refuses to run if the two disagree.
const EXPECTED_GENESIS: &str = "8536b4cd1b24c4af1df73f6b509eadc2d26bebc1f94d10253658419fe643e197";

/// The owner that opens orders here: a second party, so the test cannot
/// confuse an order's owner with the program's authority.
const TEST_OWNER_KEY: [u8; 32] = [0x23; 32];

/// What each key is funded with each run.
const FUNDING: u128 = 100_000_000_000;

fn require_a_configured_build() {
    let derived = hex::encode(account_of(&TEST_AUTHORITY_KEY).value());
    assert_eq!(
        EXPECTED_GENESIS, derived,
        "EXPECTED_GENESIS is not the account id of TEST_AUTHORITY_KEY. One of the two \
         was edited without the other; the derived value is the correct one, and it \
         also has to be set in the `sequencer` CI job"
    );
    let configured = option_env!("KANON_PULL_GENESIS_AUTHORITY").unwrap_or("");
    assert_eq!(
        configured, EXPECTED_GENESIS,
        "this test needs a guest built with the test genesis authority. Run it as:\n    \
         KANON_PULL_GENESIS_AUTHORITY={EXPECTED_GENESIS} cargo test --manifest-path e2e/Cargo.toml"
    );
}

/// The roster registered first, and the disjoint one it rotates to. Disjoint on
/// purpose: an overlapping set would let a payload signed by the first roster
/// still meet a threshold under the second.
const FIRST_ROSTER: [u8; 3] = [1, 2, 3];
const SECOND_ROSTER: [u8; 3] = [4, 5, 6];
const THRESHOLD: u8 = 3;

const DATA_SERVICE_ID: &str = "redstone-primary-prod";
const DECIMALS: u8 = 8;
/// Five minutes: wide enough that a payload stays current across the blocks
/// between signing it and settling with it.
const MAX_AGE_MS: u64 = 300_000;
const BASE_ASSET: [u8; 32] = [0xB7; 32];
const QUOTE_ASSET: [u8; 32] = [0x05; 32];

/// `65_000.00000000` at eight decimals, as RedStone would scale it.
const MARKET_VALUE: u64 = 6_500_000_000_000;

/// A price on the `Q64.64` scale, computed here rather than through the crate
/// under test. Orders are opened at exactly this value: a settlement fills on
/// `price >= limit`, so a scale that moved in either direction stops clearing.
fn q64(value_scaled: u64) -> u128 {
    (u128::from(value_scaled) << 64) / 10u128.pow(u32::from(DECIMALS))
}

fn feed_id() -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..3].copy_from_slice(b"BTC");
    id
}

/// The payload `roster` would publish for `timestamp_ms`, full-width
/// big-endian, which is what RedStone puts on the wire.
fn signed_payload(roster: [u8; 3], timestamp_ms: u64, value_scaled: u64) -> Vec<u8> {
    let mut value = [0u8; 32];
    value[24..].copy_from_slice(&value_scaled.to_be_bytes());
    let mut builder = PayloadBuilder::default();
    for seed in roster {
        builder = builder.signed_package(&signing_key(seed), &[(b"BTC", &value)], timestamp_ms);
    }
    builder.build()
}

fn addresses_of(roster: [u8; 3]) -> Vec<[u8; 20]> {
    roster
        .iter()
        .map(|seed| address_of(&signing_key(*seed)).0)
        .collect()
}

fn ours(program: AccountId, account: AccountId) -> ProgramShardSelector {
    ProgramShardSelector::new(account, program)
}

fn signer(key: &[u8; 32]) -> ProgramShardSelector {
    ProgramShardSelector::native_balance(account_of(key))
}

async fn send_instruction(
    program: AccountId,
    accounts: Vec<ProgramShardSelector>,
    instruction: &Instruction,
    key: &[u8; 32],
) {
    send(
        program,
        accounts,
        borsh::to_vec(instruction).expect("the instruction encodes"),
        &[*key],
    )
    .await;
}

async fn establish_the_authority(program: AccountId) {
    let config = config_address(&program);
    send_instruction(
        program,
        vec![ours(program, config), signer(&TEST_AUTHORITY_KEY)],
        &Instruction::EstablishAuthority,
        &TEST_AUTHORITY_KEY,
    )
    .await;
    let held: ConfigAccount =
        shard_when(program, config, "the authority is established", decode).await;
    assert_eq!(
        held,
        ConfigAccount {
            authority: *account_of(&TEST_AUTHORITY_KEY).value(),
            pending: None,
        },
        "the config account holds an authority other than the genesis key this build carries"
    );
}

/// The trust accounts the three trust instructions take, the authority signing.
fn trust_accounts(program: AccountId) -> Vec<ProgramShardSelector> {
    vec![
        ours(program, trust_address(&program, &feed_id())),
        signer(&TEST_AUTHORITY_KEY),
        ours(program, config_address(&program)),
    ]
}

/// Waits for the feed's trust to hold `roster`, and returns it as stored.
async fn trust_holding(program: AccountId, roster: [u8; 3]) -> FeedTrust {
    let signers = addresses_of(roster);
    let held: FeedTrust = shard_when(
        program,
        trust_address(&program, &feed_id()),
        "the feed's roster is in force",
        |shard| decode::<FeedTrust>(shard).filter(|held| held.signers == signers),
    )
    .await;
    assert_eq!(held.threshold, THRESHOLD);
    assert_eq!(held.feed_id, feed_id());
    held
}

/// Opens an order at `limit`, and returns it as stored.
async fn open_an_order(program: AccountId, order_id: [u8; 32], limit: u128) -> OrderAccount {
    let address = order_address(&program, &order_id);
    send_instruction(
        program,
        vec![
            ours(program, address),
            signer(&TEST_OWNER_KEY),
            ours(program, trust_address(&program, &feed_id())),
        ],
        &Instruction::OpenOrder {
            order_id,
            feed_id: feed_id(),
            base_asset: BASE_ASSET,
            quote_asset: QUOTE_ASSET,
            decimals: DECIMALS,
            max_age_ms: MAX_AGE_MS,
            limit_price_q64: limit,
        },
        &TEST_OWNER_KEY,
    )
    .await;
    let opened: OrderAccount = shard_when(program, address, "the order is open", decode).await;
    assert_eq!(opened.owner, *account_of(&TEST_OWNER_KEY).value());
    assert_eq!(opened.feed_id, feed_id());
    assert_eq!(opened.limit_price_q64, limit);
    assert_eq!(opened.max_age_ms, MAX_AGE_MS);
    assert!(!opened.filled, "a new order is not filled");
    opened
}

/// Settles `order` with a payload `roster` signed now, carrying the order and
/// the trust as stored, and returns the order once it has filled.
async fn settle(
    program: AccountId,
    order_id: [u8; 32],
    order: &OrderAccount,
    trust: &FeedTrust,
    roster: [u8; 3],
) -> OrderAccount {
    let address = order_address(&program, &order_id);
    let round = chain_now_ms().await;
    // Permissionless: the owner pays, and co-signs without joining the accounts.
    send_instruction(
        program,
        vec![
            ours(program, address),
            ours(program, trust_address(&program, &feed_id())),
        ],
        &Instruction::Settle {
            order_id,
            order: order.clone(),
            trust: trust.clone(),
            payload: signed_payload(roster, round, MARKET_VALUE),
        },
        &TEST_OWNER_KEY,
    )
    .await;
    shard_when(program, address, "the order is filled", |shard| {
        decode::<OrderAccount>(shard).filter(|order| order.filled)
    })
    .await
}

/// M3-07: the pull path verifying and settling across a standalone sequencer.
///
/// One test rather than several: the steps are ordered and share one chain and
/// one signer, so as separate tests they would take each other's nonces.
#[tokio::test]
async fn the_pull_path_verifies_and_settles_across_a_real_sequencer() {
    require_a_configured_build();
    let program = deploy(kanon_methods::PULL_CONSUMER_ELF, &fresh_key()).await;
    fund(
        &chain::GENESIS_PAYER,
        account_of(&TEST_AUTHORITY_KEY),
        FUNDING,
    )
    .await;
    fund(&chain::GENESIS_PAYER, account_of(&TEST_OWNER_KEY), FUNDING).await;

    establish_the_authority(program).await;
    send_instruction(
        program,
        trust_accounts(program),
        &Instruction::RegisterFeedTrust {
            trust: FeedTrust {
                data_service_id: DATA_SERVICE_ID.to_owned(),
                feed_id: feed_id(),
                base_asset: BASE_ASSET,
                quote_asset: QUOTE_ASSET,
                decimals: DECIMALS,
                max_age_ms: MAX_AGE_MS,
                signers: addresses_of(FIRST_ROSTER),
                threshold: THRESHOLD,
            },
        },
        &TEST_AUTHORITY_KEY,
    )
    .await;
    let first_trust = trust_holding(program, FIRST_ROSTER).await;

    let mut first_id = [0u8; 32];
    first_id[0] = 1;
    let second_id = [2u8; 32];

    // A payload this consumer verifies itself, signed by the roster it
    // registered, timestamped at the chain's own clock. Nothing the aggregator
    // wrote is read, and no account of the aggregator's is named.
    let first = open_an_order(program, first_id, q64(MARKET_VALUE)).await;
    let filled = settle(program, first_id, &first, &first_trust, FIRST_ROSTER).await;
    assert_eq!(
        filled,
        OrderAccount {
            filled: true,
            ..first
        },
        "a settlement moved something other than `filled`"
    );

    // The roster is the consumer's own and it moves. A disjoint set means a
    // payload the first roster signed can no longer meet the threshold, so an
    // order settled after this could only have been filled under the new one.
    send_instruction(
        program,
        trust_accounts(program),
        &Instruction::RotateSigners {
            feed_id: feed_id(),
            signers: addresses_of(SECOND_ROSTER),
            threshold: THRESHOLD,
        },
        &TEST_AUTHORITY_KEY,
    )
    .await;
    let second_trust = trust_holding(program, SECOND_ROSTER).await;
    let second = open_an_order(program, second_id, q64(MARKET_VALUE)).await;
    settle(program, second_id, &second, &second_trust, SECOND_ROSTER).await;
}
