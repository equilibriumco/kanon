//! The submission path on LEZ v0.3, driven by the committed RedStone capture.
//!
//! Every case runs through `support::Chain`: the aggregator's `plan`, LEZ's own
//! `validate_plan`, the chain's timestamp window, then each account's `apply`.
//! What is RedStone's here is the packages and the signatures over them; the
//! envelope around them was assembled by `scripts/capture-redstone-vectors.py`.

use aggregator_program::address::{admin_config_id, feed_account_id, price_account_id};
use aggregator_program::publish::REDSTONE_SOURCE_ID;
use aggregator_program::{FeedAccount, Instruction, RETIRED};
use borsh::BorshDeserialize as _;
use kanon_idl::OraclePriceAccount;
use lee_core::account::AccountId;
use verifier_core::decode::{EMPTY_ENVELOPE_BYTES, REDSTONE_MARKER};
use verifier_core::feed::MAX_AHEAD_MS;
use verifier_core::test_support;
use verifier_core::value::median;

mod support;
#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use support::chain::{Chain, OUTSIDE_WINDOW, PROGRAM};
use vectors::Vector;

/// RedStone's scale for `redstone-primary-prod`, the constant the conformance
/// suite pins.
const DECIMALS: u8 = 8;
/// Wide enough that these vectors are never stale against a clock set to their
/// own round. Staleness has its own test, against a clock it moves.
const MAX_AGE_MS: u64 = 60_000;
const THRESHOLD: u8 = 3;
const BASE: [u8; 32] = [0xB7; 32];
const QUOTE: [u8; 32] = [0x05; 32];
const NO_GENESIS: [u8; 32] = [0; 32];

fn feed_state(v: &Vector) -> FeedAccount {
    let mut feed_id = [0u8; 32];
    feed_id[..v.feed_id.len()].copy_from_slice(v.feed_id.as_bytes());
    FeedAccount {
        feed_id,
        base_asset: BASE,
        quote_asset: QUOTE,
        decimals: DECIMALS,
        max_age_ms: MAX_AGE_MS,
        signers: v.signers.iter().map(|s| s.0).collect(),
        threshold: THRESHOLD,
        paused: false,
    }
}

fn feed_at(state: &FeedAccount) -> AccountId {
    feed_account_id(&PROGRAM, &state.feed_id)
}

fn price_at(state: &FeedAccount) -> AccountId {
    price_account_id(&PROGRAM, &feed_at(state))
}

/// A chain at `now_ms` with `stored` registered.
fn chain_with(stored: &FeedAccount, now_ms: u64) -> Chain {
    let mut chain = Chain::at(now_ms);
    chain.set(feed_at(stored), borsh::to_vec(stored).expect("encodes"));
    chain
}

/// Submits `payload` claiming `claimed`, to `claimed`'s feed and price accounts.
fn submit(chain: &mut Chain, claimed: &FeedAccount, payload: &[u8]) -> Result<(), u32> {
    chain.run(
        vec![
            Chain::meta(feed_at(claimed)),
            Chain::meta(price_at(claimed)),
        ],
        Instruction::SubmitPrice {
            registration: claimed.clone(),
            payload: payload.to_vec(),
        },
        &NO_GENESIS,
    )
}

fn published(chain: &Chain, state: &FeedAccount) -> OraclePriceAccount {
    OraclePriceAccount::try_from_slice(&chain.shard(&price_at(state))).expect("a price account")
}

/// The median the gateway's own decoded values imply, on the account's scale:
/// derived from the capture's `values`, not from anything this crate decodes.
fn expected_price(v: &Vector) -> u128 {
    let mut values = v.values.clone();
    median(&mut values)
        .expect("five values have a median")
        .to_q64_64(DECIMALS)
        .expect("a RedStone price fits Q64.64")
}

fn stored_price(timestamp: u64, confidence_interval: u128) -> OraclePriceAccount {
    OraclePriceAccount {
        base_asset: AccountId::new(BASE),
        quote_asset: AccountId::new(QUOTE),
        price: 1,
        timestamp,
        source_id: REDSTONE_SOURCE_ID,
        confidence_interval,
    }
}

#[test]
fn the_derived_addresses_have_not_moved() {
    // Pinned against numbers computed outside this crate, from LEZ v0.3's
    // formula: `sha256("/LEE/v0.2/AccountId/PDA/" + 8 zero bytes, program,
    // seed)`, with the seed `sha256(len(name) u32 LE, name, value)`. A test that
    // derives both sides agrees with itself however the formula moves.
    const PRICE_ACCOUNT_FOR_FEED_ACCOUNT_FE: [u8; 32] = [
        0x1A, 0xA0, 0x00, 0xFA, 0xF4, 0xA1, 0x1F, 0x6B, 0x51, 0x7B, 0x6B, 0x91, 0x7E, 0xDD, 0x25,
        0x47, 0x96, 0xE7, 0x50, 0x48, 0x38, 0xD5, 0x09, 0x5D, 0x38, 0xA1, 0xD8, 0x8D, 0xE7, 0x91,
        0xC3, 0xF8,
    ];
    assert_eq!(
        *price_account_id(&PROGRAM, &AccountId::new([0xFE; 32])).value(),
        PRICE_ACCOUNT_FOR_FEED_ACCOUNT_FE
    );
    let mut btc = [0u8; 32];
    btc[..3].copy_from_slice(b"BTC");
    assert_eq!(
        hex::encode(feed_account_id(&PROGRAM, &btc).value()),
        "60ee1fa4bf8f26612fbaadae24ddbb1a2d2f12d3aad2c890f8e2afd3eb506695"
    );
    assert_eq!(
        hex::encode(admin_config_id(&PROGRAM).value()),
        "e578b3f7b6259a64e238cb12f975e7b5fb01ecedb03f1edbe7ee9734aa112797"
    );
}

#[test]
fn a_captured_payload_creates_the_price_account_on_the_first_submission() {
    // Every vector, because the five feeds differ in value width.
    for v in vectors::all() {
        let state = feed_state(&v);
        let mut chain = chain_with(&state, v.timestamp_ms);
        submit(&mut chain, &state, &v.payload)
            .unwrap_or_else(|code| panic!("{} should publish, got {code}", v.feed_id));
        let account = published(&chain, &state);
        assert_eq!(*account.base_asset.value(), BASE, "{}", v.feed_id);
        assert_eq!(*account.quote_asset.value(), QUOTE, "{}", v.feed_id);
        assert_eq!(account.price, expected_price(&v), "{}", v.feed_id);
        assert_eq!(account.timestamp, v.timestamp_ms, "{}", v.feed_id);
        assert_eq!(account.source_id, REDSTONE_SOURCE_ID, "{}", v.feed_id);
        assert_eq!(account.confidence_interval, 0, "{}", v.feed_id);
    }
}

#[test]
fn a_submission_reads_the_feed_and_writes_only_the_price_account() {
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let mut chain = chain_with(&state, v.timestamp_ms);
    let feed_before = chain.shard(&feed_at(&state));
    submit(&mut chain, &state, &v.payload).expect("publishes");
    assert_eq!(
        chain.shard(&feed_at(&state)),
        feed_before,
        "the feed is read and not written"
    );
    assert!(!chain.shard(&price_at(&state)).is_empty());
}

#[test]
fn a_newer_round_updates_the_price_account() {
    // The capture holds one round per feed, so the update is reached by putting
    // an older observation in the account rather than by finding a newer payload.
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let mut chain = chain_with(&state, v.timestamp_ms);
    chain.set(
        price_at(&state),
        borsh::to_vec(&stored_price(v.timestamp_ms - 1, 0)).expect("encodes"),
    );
    submit(&mut chain, &state, &v.payload).expect("a newer round publishes");
    let account = published(&chain, &state);
    assert_eq!(account.price, expected_price(&v));
    assert_eq!(account.timestamp, v.timestamp_ms);
}

#[test]
fn an_update_moves_price_and_timestamp_and_nothing_else() {
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let mut chain = chain_with(&state, v.timestamp_ms);
    chain.set(
        price_at(&state),
        borsh::to_vec(&stored_price(v.timestamp_ms - 1, 7)).expect("encodes"),
    );
    submit(&mut chain, &state, &v.payload).expect("publishes");
    let account = published(&chain, &state);
    assert_eq!(*account.base_asset.value(), BASE);
    assert_eq!(*account.quote_asset.value(), QUOTE);
    assert_eq!(account.source_id, REDSTONE_SOURCE_ID);
    assert_eq!(
        account.confidence_interval, 7,
        "an update moves two fields, and the interval is not one of them"
    );
}

#[test]
fn replaying_the_same_payload_cannot_move_the_price() {
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let mut chain = chain_with(&state, v.timestamp_ms);
    submit(&mut chain, &state, &v.payload).expect("publishes");
    assert_eq!(
        submit(&mut chain, &state, &v.payload),
        Err(703),
        "the staleness window admits a payload the account has already recorded"
    );
}

#[test]
fn a_signer_outside_the_registered_set_cannot_publish() {
    let v = vectors::named("BTC");
    let mut state = feed_state(&v);
    state.signers[0] = [0xAA; 20];
    let mut chain = chain_with(&state, v.timestamp_ms);
    assert_eq!(submit(&mut chain, &state, &v.payload), Err(601));
}

#[test]
fn the_window_is_two_sided_both_edges_inclusive_and_the_chain_enforces_it() {
    // v0.2 read a clock account and verification refused (605 stale, 606
    // future). v0.3 states the window to the chain instead, which refuses the
    // transaction outright: verification itself runs against the payload's own
    // moment. `kanon dry-run` still answers 605 and 606, off chain.
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    for (label, now) in [
        (
            "the oldest instant still fresh",
            v.timestamp_ms + MAX_AGE_MS,
        ),
        (
            "the furthest ahead still allowed",
            v.timestamp_ms - MAX_AHEAD_MS,
        ),
    ] {
        let mut chain = chain_with(&state, now);
        submit(&mut chain, &state, &v.payload)
            .unwrap_or_else(|e| panic!("{label} has to publish, got {e}"));
    }
    for (label, now) in [
        (
            "one millisecond past the age limit",
            v.timestamp_ms + MAX_AGE_MS + 1,
        ),
        (
            "one millisecond further ahead than the tolerance",
            v.timestamp_ms - MAX_AHEAD_MS - 1,
        ),
    ] {
        let mut chain = chain_with(&state, now);
        assert_eq!(
            submit(&mut chain, &state, &v.payload),
            Err(OUTSIDE_WINDOW),
            "{label}"
        );
        assert!(
            chain.shard(&price_at(&state)).is_empty(),
            "{label}: nothing written"
        );
    }
}

#[test]
fn a_price_account_pricing_another_pair_is_refused() {
    // 607 on v0.2, where verification compared the price account's pair. v0.3's
    // plan cannot read the price account, so its apply refuses, as 701.
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let mut chain = chain_with(&state, v.timestamp_ms);
    let mut elsewhere = stored_price(v.timestamp_ms - 1, 0);
    elsewhere.base_asset = AccountId::new([0xEE; 32]);
    chain.set(
        price_at(&state),
        borsh::to_vec(&elsewhere).expect("encodes"),
    );
    assert_eq!(submit(&mut chain, &state, &v.payload), Err(701));
}

#[test]
fn a_price_account_another_source_populated_is_refused() {
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let mut chain = chain_with(&state, v.timestamp_ms);
    let mut theirs = stored_price(v.timestamp_ms - 1, 0);
    theirs.source_id = AccountId::new([0x5A; 32]);
    chain.set(price_at(&state), borsh::to_vec(&theirs).expect("encodes"));
    assert_eq!(submit(&mut chain, &state, &v.payload), Err(702));
}

#[test]
fn the_published_pair_outlives_the_registration_it_belonged_to() {
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let mut chain = chain_with(&state, v.timestamp_ms);
    submit(&mut chain, &state, &v.payload).expect("the first submission publishes");
    // Retire it (the shard a deregistration leaves), and register it again for
    // another pair, as a raw write: registration's own check is register_feed's
    // test. The price account keeps the pair it published.
    chain.set(feed_at(&state), RETIRED.to_vec());
    let other_pair = FeedAccount {
        base_asset: [0xEE; 32],
        ..state.clone()
    };
    chain.set(
        feed_at(&other_pair),
        borsh::to_vec(&other_pair).expect("encodes"),
    );
    assert_eq!(submit(&mut chain, &other_pair, &v.payload), Err(701));
}

#[test]
fn the_registration_a_submission_claims_has_to_be_the_one_stored() {
    // New on v0.3: plan verifies against the registration the instruction
    // carries, so a submitter could claim a roster the feed does not have. The
    // feed account's apply refuses anything but what is stored. Every field,
    // not one: the comparison is whole-struct today, and this is what holds it
    // there if it is ever written field by field. SEC2 rests on it.
    let v = vectors::named("BTC");
    let stored = feed_state(&v);
    // Claims the payload still verifies against, so only the claim check can
    // refuse them: each has to answer 107 exactly.
    let verifying = [
        (
            "a laxer threshold",
            FeedAccount {
                threshold: 1,
                ..stored.clone()
            },
        ),
        (
            "another scale",
            FeedAccount {
                decimals: 6,
                ..stored.clone()
            },
        ),
        (
            "a wider window",
            FeedAccount {
                max_age_ms: 5 * MAX_AGE_MS,
                ..stored.clone()
            },
        ),
        (
            "another base asset",
            FeedAccount {
                base_asset: [0xEE; 32],
                ..stored.clone()
            },
        ),
        (
            "another quote asset",
            FeedAccount {
                quote_asset: [0xEE; 32],
                ..stored.clone()
            },
        ),
        (
            "a roster with one more signer",
            FeedAccount {
                signers: [stored.signers.clone(), vec![[0xAA; 20]]].concat(),
                ..stored.clone()
            },
        ),
    ];
    for (label, claimed) in verifying {
        let mut chain = chain_with(&stored, v.timestamp_ms);
        assert_eq!(
            submit(&mut chain, &claimed, &v.payload),
            Err(107),
            "{label}"
        );
        assert!(
            chain.shard(&price_at(&stored)).is_empty(),
            "{label}: nothing written"
        );
    }
    // A roster missing one of the payload's signers fails verification first
    // (601), because every package for the feed is checked strictly; refused
    // either way, which is the property.
    let mut chain = chain_with(&stored, v.timestamp_ms);
    let fewer = FeedAccount {
        signers: stored.signers[..4].to_vec(),
        ..stored.clone()
    };
    assert_eq!(submit(&mut chain, &fewer, &v.payload), Err(601));
}

#[test]
fn a_paused_retired_or_unregistered_feed_publishes_nothing() {
    let v = vectors::named("BTC");
    let state = feed_state(&v);

    let paused = FeedAccount {
        paused: true,
        ..state.clone()
    };
    let mut chain = chain_with(&paused, v.timestamp_ms);
    assert_eq!(
        submit(&mut chain, &state, &v.payload),
        Err(103),
        "paused, claimed live"
    );
    assert_eq!(
        submit(&mut chain, &paused, &v.payload),
        Err(103),
        "paused, claimed paused"
    );

    let mut chain = Chain::at(v.timestamp_ms);
    chain.set(feed_at(&state), RETIRED.to_vec());
    assert_eq!(submit(&mut chain, &state, &v.payload), Err(106), "retired");

    let mut chain = Chain::at(v.timestamp_ms);
    assert_eq!(
        submit(&mut chain, &state, &v.payload),
        Err(101),
        "never registered"
    );
}

#[test]
fn a_submission_to_the_wrong_accounts_is_refused_before_verification() {
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let eth = feed_state(&vectors::named("ETH"));
    let mut chain = chain_with(&state, v.timestamp_ms);
    let instruction = || Instruction::SubmitPrice {
        registration: state.clone(),
        payload: v.payload.clone(),
    };
    assert_eq!(
        chain.run(
            vec![Chain::meta(feed_at(&eth)), Chain::meta(price_at(&state))],
            instruction(),
            &NO_GENESIS
        ),
        Err(109),
        "another feed's account"
    );
    assert_eq!(
        chain.run(
            vec![Chain::meta(feed_at(&state)), Chain::meta(price_at(&eth))],
            instruction(),
            &NO_GENESIS
        ),
        Err(110),
        "another feed's price account"
    );
    assert_eq!(
        chain.run(
            vec![Chain::meta(feed_at(&state))],
            instruction(),
            &NO_GENESIS
        ),
        Err(108),
        "too few accounts"
    );
}

/// The payload cut to its first `n` packages, with the envelope rewritten to
/// match: packages are a fixed stride apart, so a prefix of them is a
/// well-formed payload with real signatures over real packages.
fn payload_with(v: &Vector, n: usize) -> Vec<u8> {
    let body_len = v.payload.len() - EMPTY_ENVELOPE_BYTES;
    let count = v.signers.len();
    assert_eq!(body_len % count, 0, "packages are not a fixed stride apart");
    let stride = body_len / count;
    let mut out = v.payload[..n * stride].to_vec();
    out.extend_from_slice(&u16::try_from(n).expect("fits").to_be_bytes());
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&REDSTONE_MARKER);
    out
}

#[test]
fn a_signature_that_cannot_be_recovered_is_refused_by_the_submission_path() {
    // S3's invalid-signature rejection, over a payload RedStone signed. The
    // recovery id, the last byte of each package, is the byte to corrupt:
    // corrupting anything the signature covers recovers a different address.
    let v = vectors::named("BTC");
    let state = feed_state(&v);
    let stride = (v.payload.len() - EMPTY_ENVELOPE_BYTES) / v.signers.len();
    let mut corrupted = v.payload.clone();
    corrupted[stride - 1] ^= 0xFF;
    let mut chain = chain_with(&state, v.timestamp_ms);
    let code = submit(&mut chain, &state, &corrupted).expect_err("has to be refused");
    assert!(
        (501..=503).contains(&code),
        "expected a recovery failure, got {code}"
    );
}

#[test]
fn the_threshold_is_a_boundary_and_the_submission_path_holds_it() {
    let v = vectors::named("BTC");
    let three_packages = payload_with(&v, 3);
    let at_the_threshold = FeedAccount {
        threshold: 3,
        ..feed_state(&v)
    };
    let mut chain = chain_with(&at_the_threshold, v.timestamp_ms);
    submit(&mut chain, &at_the_threshold, &three_packages)
        .expect("three reports meet a threshold of three");

    let one_above = FeedAccount {
        threshold: 4,
        ..feed_state(&v)
    };
    let mut chain = chain_with(&one_above, v.timestamp_ms);
    assert_eq!(submit(&mut chain, &one_above, &three_packages), Err(602));
}

#[test]
fn no_registrable_scale_lets_a_captured_price_overflow_its_conversion() {
    for v in vectors::all() {
        let widest = FeedAccount {
            decimals: 0,
            ..feed_state(&v)
        };
        let mut chain = chain_with(&widest, v.timestamp_ms);
        submit(&mut chain, &widest, &v.payload)
            .unwrap_or_else(|e| panic!("{} at decimals = 0 has to convert, got {e}", v.feed_id));
    }
}

#[test]
fn a_submission_writes_only_its_own_feeds_price_account() {
    let btc = vectors::named("BTC");
    let eth = vectors::named("ETH");
    let (b, e) = (feed_state(&btc), feed_state(&eth));
    assert_ne!(
        feed_at(&b),
        feed_at(&e),
        "two feed ids derive two feed accounts"
    );
    assert_ne!(
        price_at(&b),
        price_at(&e),
        "two feeds derive two price accounts"
    );

    let mut chain = chain_with(&b, btc.timestamp_ms);
    chain.set(feed_at(&e), borsh::to_vec(&e).expect("encodes"));
    submit(&mut chain, &b, &btc.payload).expect("BTC publishes");
    assert!(
        chain.shard(&price_at(&e)).is_empty(),
        "ETH's price account untouched"
    );
    chain.now_ms = eth.timestamp_ms;
    submit(&mut chain, &e, &eth.payload).expect("ETH publishes");
    assert_eq!(published(&chain, &b).price, expected_price(&btc));
    assert_eq!(published(&chain, &e).price, expected_price(&eth));
}

#[test]
fn every_upstream_failure_refuses_with_its_own_cause_and_writes_nothing() {
    let v = vectors::named("BTC");
    let mut strangers = feed_state(&v);
    strangers.signers = vec![[0xAA; 20], [0xBB; 20], [0xCC; 20]];
    let cases: Vec<(&str, FeedAccount, Vec<u8>, u32)> = vec![
        (
            "a payload that is not a payload",
            feed_state(&v),
            v.payload[..v.payload.len() / 2].to_vec(),
            401,
        ),
        (
            "a roster that authorises none of the signers",
            strangers,
            v.payload.clone(),
            601,
        ),
    ];
    for (name, state, payload, expected) in cases {
        let mut chain = chain_with(&state, v.timestamp_ms);
        assert_eq!(
            submit(&mut chain, &state, &payload),
            Err(expected),
            "{name}"
        );
        assert!(
            chain.shard(&price_at(&state)).is_empty(),
            "{name}: nothing written"
        );
    }
}

#[test]
fn a_package_carrying_an_unusable_value_is_refused_by_the_submission_path() {
    let keys: Vec<_> = (1..=3u8).map(test_support::signing_key).collect();
    let signers: Vec<[u8; 20]> = keys.iter().map(|k| test_support::address_of(k).0).collect();
    let now = 1_700_000_000_000u64;
    let state = FeedAccount {
        signers,
        threshold: 3,
        ..feed_state(&vectors::named("BTC"))
    };
    let mut negative = vec![0u8; 32];
    negative[0] = 0x80;
    for (label, value) in [("zero", vec![0u8; 4]), ("negative", negative)] {
        let mut builder = test_support::PayloadBuilder::default();
        for key in &keys {
            builder = builder.signed_package(key, &[(b"BTC", &value)], now);
        }
        let mut chain = chain_with(&state, now);
        assert_eq!(
            submit(&mut chain, &state, &builder.build()),
            Err(608),
            "{label}"
        );
    }
}
