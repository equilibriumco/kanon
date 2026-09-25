//! A program built on the two extensions, driven end to end over real RedStone
//! payloads.
//!
//! What this file owns is the hook, not the verification: whether a median is
//! right or a window is applied at the right edge is `verifier-core`'s, and
//! whether the authority and registration logic holds is the reference
//! consumers'. The questions here are the ones only a program using the
//! extensions can answer: does the call it makes return the price, does LEZ
//! accept what the instruction hands back, and does each refusal arrive as the
//! number the reference consumers publish for it.
//!
//! The instructions are called as the generated handlers of
//! `kanon_spel_sample`, the same functions its dispatcher calls.

use borsh::BorshDeserialize;
use kanon_spel_sample::{kanon_spel_sample as program, LastPrice, LAST_PRICE_SEED};
use nssa_core::account::{Account, AccountId, AccountWithMetadata, Data, Nonce};
use nssa_core::program::{validate_execution, AccountPostState, ProgramId};
use reference_consumer_aggregator_read::read::price_account_address;
use reference_consumer_pull::pull_lib::verifier_core::value::median;
use reference_consumer_pull::pull_lib::CLOCK_ACCOUNT_ID;
use reference_consumer_pull::{authority as pull_authority, padded, trust};
use spel_framework::context::ProgramContext;
use spel_framework::error::SpelError;
use spel_framework::pda::{compute_pda, seed_from_str};

#[path = "../../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use vectors::Vector;

/// This program.
const OURS: ProgramId = [7u32; 8];
/// The aggregator it reads in push mode.
const AGG: ProgramId = [11u32; 8];
const WALLET: ProgramId = [42u32; 8];
const CLOCK_PROGRAM: ProgramId = [88u32; 8];
const DEFAULT: ProgramId = [0u32; 8];

/// The key the registrations below are made by. The extensions' own genesis
/// key is compiled in, so these tests establish the authority through the
/// library the extension instruction wraps, with a key of their own.
const GENESIS: [u8; 32] = [0x61; 32];

const DECIMALS: u8 = 8;
const MAX_AGE_MS: u64 = 60_000;
const THRESHOLD: u8 = 3;
const SERVICE: &str = "redstone-primary-prod";

fn ctx() -> ProgramContext {
    ProgramContext::new(OURS, DEFAULT)
}

fn account(owner: ProgramId, data: Vec<u8>, id: AccountId) -> AccountWithMetadata {
    AccountWithMetadata {
        account: Account {
            program_owner: owner,
            balance: 0,
            data: Data::try_from(data).expect("fits"),
            nonce: Nonce(0),
        },
        is_authorized: false,
        account_id: id,
    }
}

fn key(id: [u8; 32]) -> AccountWithMetadata {
    let mut key = account(WALLET, Vec::new(), AccountId::new(id));
    key.account.balance = 500;
    key.account.nonce = Nonce(3);
    key.is_authorized = true;
    key
}

fn untouched(at: AccountId) -> AccountWithMetadata {
    AccountWithMetadata {
        account: Account::default(),
        is_authorized: false,
        account_id: at,
    }
}

/// An account as LEZ leaves it after applying `post`: owned by `owner`.
fn applied(post: &AccountPostState, owner: ProgramId, at: AccountId) -> AccountWithMetadata {
    let mut account = post.account().clone();
    account.program_owner = owner;
    AccountWithMetadata {
        account,
        is_authorized: false,
        account_id: at,
    }
}

fn clock_at(ms: u64) -> AccountWithMetadata {
    clock_account(CLOCK_ACCOUNT_ID, ms)
}

fn clock_account(id: [u8; 32], ms: u64) -> AccountWithMetadata {
    let mut data = [0u8; 16];
    data[8..].copy_from_slice(&ms.to_le_bytes());
    account(CLOCK_PROGRAM, data.to_vec(), AccountId::new(id))
}

fn feed_id(v: &Vector) -> [u8; 32] {
    padded(v.feed_id.as_bytes())
}

fn last_address(feed: &[u8; 32]) -> AccountId {
    compute_pda(&OURS, &[feed, &seed_from_str(LAST_PRICE_SEED)])
}

/// The raw number a refusal carries, as the reference consumers publish it.
fn code(err: &SpelError) -> u32 {
    match err {
        SpelError::Custom { code, .. } => *code,
        other => panic!("expected a typed refusal, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Pull
// ---------------------------------------------------------------------------

fn pull_config() -> AccountWithMetadata {
    let at = pull_authority::config_address(&OURS);
    let posts = pull_authority::establish(untouched(at), key(GENESIS), &GENESIS, OURS)
        .expect("the genesis key establishes the authority");
    applied(&posts[0], OURS, at)
}

/// The feed's trust account, holding the roster that actually signed the
/// capture, priced as `feed/USD`.
fn trusted(v: &Vector) -> AccountWithMetadata {
    let feed = feed_id(v);
    let at = trust::trust_address(&OURS, &feed);
    let posts = trust::register(
        untouched(at),
        key(GENESIS),
        pull_config(),
        SERVICE.to_owned(),
        feed,
        feed,
        padded(b"USD"),
        DECIMALS,
        MAX_AGE_MS,
        v.signers.iter().map(|s| s.0).collect(),
        THRESHOLD,
        OURS,
    )
    .expect("a usable registration");
    applied(&posts[0], OURS, at)
}

/// What the capture's packages agree on, on the `Q64.64` scale.
fn median_price(v: &Vector) -> u128 {
    let mut values = v.values.clone();
    median(&mut values)
        .expect("five values have a median")
        .to_q64_64(DECIMALS)
        .expect("a RedStone price fits Q64.64")
}

#[test]
fn a_program_records_the_price_a_captured_payload_verifies_to() {
    // Every captured feed, through the program's own instruction: the one call
    // the extension gives it, and the program's own write after it.
    for v in vectors::all() {
        let feed = feed_id(&v);
        let last = untouched(last_address(&feed));
        let trust = trusted(&v);
        let clock = clock_at(v.timestamp_ms);

        let out = program::record_pulled_price(
            ctx(),
            last.clone(),
            trust.clone(),
            clock.clone(),
            feed,
            feed,
            padded(b"USD"),
            v.payload.clone(),
        )
        .unwrap_or_else(|err| panic!("{}: {err:?}", v.feed_id));

        let recorded = LastPrice::try_from_slice(out.post_states[0].account().data.as_ref())
            .expect("the record decodes");
        assert_eq!(recorded.price_q64, median_price(&v), "{}", v.feed_id);

        // LEZ's own check of what an instruction hands back: one post-state per
        // account, in order, the read accounts unchanged, and the record claimed
        // for this program on its first write.
        validate_execution(&[last, trust, clock], &out.post_states, OURS)
            .unwrap_or_else(|err| panic!("{}: LEZ refuses the output: {err:?}", v.feed_id));
    }
}

#[test]
fn a_program_that_expects_another_pair_is_refused_with_the_verifiers_code() {
    // The pair is the program's, held against the payload's, so a feed priced
    // under another pair is refused rather than recorded. 1603 is
    // `AssetMismatch`, reference consumer B's number.
    let v = vectors::named("BTC");
    let feed = feed_id(&v);
    let err = program::record_pulled_price(
        ctx(),
        untouched(last_address(&feed)),
        trusted(&v),
        clock_at(v.timestamp_ms),
        feed,
        padded(b"ETH"),
        padded(b"USD"),
        v.payload.clone(),
    )
    .expect_err("another pair must not verify");
    assert_eq!(code(&err), 1603, "{err:?}");
}

#[test]
fn a_clock_the_caller_chose_is_refused_before_anything_is_verified() {
    // A clock account at any address but the pinned one: the caller choosing its
    // own time. 1902 is `WrongAccount` in reference consumer B's clock block.
    let v = vectors::named("BTC");
    let feed = feed_id(&v);
    let err = program::record_pulled_price(
        ctx(),
        untouched(last_address(&feed)),
        trusted(&v),
        clock_account([0x99; 32], v.timestamp_ms),
        feed,
        feed,
        padded(b"USD"),
        v.payload.clone(),
    )
    .expect_err("a chosen clock must not verify");
    assert_eq!(code(&err), 1902, "{err:?}");
}

#[test]
fn a_feed_nobody_registered_is_refused_as_unregistered() {
    // The trust account at the right address but never written: nothing the
    // authority said, so nothing to verify against.
    let v = vectors::named("BTC");
    let feed = feed_id(&v);
    let err = program::record_pulled_price(
        ctx(),
        untouched(last_address(&feed)),
        untouched(trust::trust_address(&OURS, &feed)),
        clock_at(v.timestamp_ms),
        feed,
        feed,
        padded(b"USD"),
        v.payload.clone(),
    )
    .expect_err("an unregistered feed must not verify");
    let expected = reference_consumer_pull::TrustError::NotRegistered.code();
    assert_eq!(code(&err), expected, "{err:?}");
}

#[test]
fn another_feeds_registration_cannot_vouch_for_this_one() {
    // BTC's trust account and BTC's payload, offered for ETH. Without the feed
    // check the payload verifies against BTC's roster and the program records
    // BTC's price as ETH's. The dispatcher's PDA constraint keeps this account
    // out on chain, but `verify` is a library call, and a program is free to
    // declare the account without the constraint.
    let v = vectors::named("BTC");
    let eth = padded(b"ETH");
    let err = program::record_pulled_price(
        ctx(),
        untouched(last_address(&eth)),
        trusted(&v),
        clock_at(v.timestamp_ms),
        eth,
        feed_id(&v),
        padded(b"USD"),
        v.payload.clone(),
    )
    .expect_err("another feed's registration must not verify this one");
    let expected = reference_consumer_pull::TrustError::FeedMismatch.code();
    assert_eq!(code(&err), expected, "{err:?}");
}

// ---------------------------------------------------------------------------
// Push
// ---------------------------------------------------------------------------

const BASE: [u8; 32] = [1u8; 32];
const QUOTE: [u8; 32] = [2u8; 32];

fn push_config() -> AccountWithMetadata {
    use reference_consumer_aggregator_read::authority;
    let at = authority::config_address(&OURS);
    let posts = authority::establish(untouched(at), key(GENESIS), &GENESIS, OURS)
        .expect("the genesis key establishes the authority");
    applied(&posts[0], OURS, at)
}

/// The price account for the capture's feed, as the aggregator's own
/// submission leaves it.
fn published(v: &Vector) -> AccountWithMetadata {
    use aggregator_program::{submit, FeedAccount};
    let feed = feed_id(v);
    let stored = FeedAccount {
        feed_id: feed,
        base_asset: BASE,
        quote_asset: QUOTE,
        decimals: DECIMALS,
        max_age_ms: MAX_AGE_MS,
        signers: v.signers.iter().map(|s| *s.as_bytes()).collect(),
        threshold: THRESHOLD,
        paused: false,
    };
    let feed_account = account(
        AGG,
        borsh::to_vec(&stored).expect("serialises"),
        compute_pda(&AGG, &[&feed, &seed_from_str("KANON_FEED_ACCOUNT")]),
    );
    let at = price_account_address(&AGG, &feed);
    let posts = submit::submit_price(
        feed_account,
        account(DEFAULT, Vec::new(), at),
        clock_at(v.timestamp_ms),
        &v.payload,
        AGG,
    )
    .expect("the aggregator publishes the captured payload");
    applied(&posts[1], AGG, at)
}

/// This program's registration of the aggregator's feed.
fn sourced(v: &Vector) -> AccountWithMetadata {
    use reference_consumer_aggregator_read::source;
    let feed = feed_id(v);
    let at = source::source_address(&OURS, &feed);
    let posts = source::register(
        untouched(at),
        key(GENESIS),
        push_config(),
        feed,
        AGG,
        BASE,
        QUOTE,
        MAX_AGE_MS,
        OURS,
    )
    .expect("a usable source");
    applied(&posts[0], OURS, at)
}

#[test]
fn a_program_records_the_price_the_aggregator_published() {
    // The price the program records is the one the aggregator wrote, which is
    // the median of the capture: push and pull, one payload, one price.
    for v in vectors::all() {
        let feed = feed_id(&v);
        let last = untouched(last_address(&feed));
        let source = sourced(&v);
        let price = published(&v);
        let clock = clock_at(v.timestamp_ms);

        let out = program::record_pushed_price(
            ctx(),
            last.clone(),
            source.clone(),
            price.clone(),
            clock.clone(),
            feed,
            BASE,
            QUOTE,
        )
        .unwrap_or_else(|err| panic!("{}: {err:?}", v.feed_id));

        let recorded = LastPrice::try_from_slice(out.post_states[0].account().data.as_ref())
            .expect("the record decodes");
        assert_eq!(recorded.price_q64, median_price(&v), "{}", v.feed_id);

        validate_execution(&[last, source, price, clock], &out.post_states, OURS)
            .unwrap_or_else(|err| panic!("{}: LEZ refuses the output: {err:?}", v.feed_id));
    }
}

#[test]
fn a_push_program_that_expects_another_pair_is_refused() {
    // 1304, reference consumer A's number for an expectation the registration
    // does not meet.
    let v = vectors::named("BTC");
    let feed = feed_id(&v);
    let err = program::record_pushed_price(
        ctx(),
        untouched(last_address(&feed)),
        sourced(&v),
        published(&v),
        clock_at(v.timestamp_ms),
        feed,
        QUOTE,
        BASE,
    )
    .expect_err("a swapped pair must not be recorded");
    assert_eq!(code(&err), 1304, "{err:?}");
}

#[test]
fn another_feeds_source_cannot_be_read_for_this_one() {
    // The push counterpart: BTC's source and BTC's price account, offered for
    // ETH, for the reason the pull test gives.
    let v = vectors::named("BTC");
    let eth = padded(b"ETH");
    let err = program::record_pushed_price(
        ctx(),
        untouched(last_address(&eth)),
        sourced(&v),
        published(&v),
        clock_at(v.timestamp_ms),
        eth,
        BASE,
        QUOTE,
    )
    .expect_err("another feed's source must not be read for this one");
    let expected = reference_consumer_aggregator_read::source::SourceError::FeedMismatch.code();
    assert_eq!(code(&err), expected, "{err:?}");
}

// ---------------------------------------------------------------------------
// The extensions' own instructions
// ---------------------------------------------------------------------------

#[test]
fn a_build_without_a_genesis_key_can_establish_no_authority() {
    // This test binary is built without `KANON_SPEL_PULL_GENESIS_AUTHORITY` or
    // `KANON_SPEL_PUSH_GENESIS_AUTHORITY`, so both extensions carry the all-zero
    // key, and both refuse it: a forgotten key is a program nobody can
    // configure, not one whoever moves first can. 1205 is `NoGenesisAuthority`.
    assert!(
        option_env!("KANON_SPEL_PULL_GENESIS_AUTHORITY").is_none()
            && option_env!("KANON_SPEL_PUSH_GENESIS_AUTHORITY").is_none(),
        "this test assumes a build with no genesis key configured"
    );

    let pull = kanon_spel_pull::kanon_pull_establish_authority(
        ctx(),
        untouched(pull_authority::config_address(&OURS)),
        key([0u8; 32]),
    )
    .expect_err("the all-zero key must not establish anything");
    assert_eq!(code(&pull), 1205, "{pull:?}");

    let push = kanon_spel_push::kanon_push_establish_authority(
        ctx(),
        untouched(reference_consumer_aggregator_read::authority::config_address(&OURS)),
        key([0u8; 32]),
    )
    .expect_err("the all-zero key must not establish anything");
    assert_eq!(code(&push), 1205, "{push:?}");
}
