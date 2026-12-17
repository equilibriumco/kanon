//! The sample program, with both of Kanon's modes hooked in, through LEZ's
//! own executor: each half's authority and registrations, a price verified
//! from a captured RedStone payload and a bound the real aggregator asserts,
//! and the refusals that keep a forged answer or a foreign request out.

mod support;

#[path = "../../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use aggregator_program::{AssertError, FeedAccount};
use kanon_feeds_pull::{FeedTrust, Verified};
use kanon_feeds_push::{Asserted, PriceSource};
use kanon_feeds_sample::{Log, Message, PulledPrice, PushedBound};
use lee_core::account::{AccountId, Actor};
use support::chain::{
    Chain, AGGREGATOR, EXECUTOR, OUTSIDE_WINDOW, PULL_GENESIS, PUSH_GENESIS, SAMPLE,
};
use vectors::Vector;
use verifier_core::value::median;

const CALLER: [u8; 32] = [0xA0; 32];
const BASE: [u8; 32] = [1; 32];
const QUOTE: [u8; 32] = [2; 32];
const DECIMALS: u8 = 8;
const MAX_AGE_MS: u64 = 60_000;

fn feed_id(v: &Vector) -> [u8; 32] {
    kanon_feeds_pull::padded(v.feed_id.as_bytes())
}

fn ours(key: [u8; 32]) -> Actor {
    Actor::new(AccountId::new(key), SAMPLE)
}

/// An authority call of either half, as `key`, through `key`'s own actor.
fn authority(
    chain: &mut Chain,
    key: [u8; 32],
    bytes: &[u8],
    feed: Option<Actor>,
) -> Result<(), u32> {
    let config = if bytes.starts_with(&kanon_feeds_pull::TAG) {
        kanon_feeds_pull::config_actor(&SAMPLE)
    } else {
        kanon_feeds_push::config_actor(&SAMPLE)
    };
    let mut actors = vec![ours(key), config];
    actors.extend(feed);
    chain.deliver(ours(key), bytes, &[AccountId::new(key)], &actors)
}

fn trust(v: &Vector) -> FeedTrust {
    FeedTrust {
        data_service_id: "redstone-primary-prod".to_owned(),
        feed_id: feed_id(v),
        base_asset: BASE,
        quote_asset: QUOTE,
        decimals: DECIMALS,
        max_age_ms: MAX_AGE_MS,
        signers: v.signers.iter().map(|s| s.0).collect(),
        threshold: 3,
    }
}

/// A chain at the capture's moment, the pull half established and `v`'s
/// feed trusted.
fn pulling(v: &Vector) -> Chain {
    let mut chain = Chain::at(v.timestamp_ms);
    authority(
        &mut chain,
        PULL_GENESIS,
        &kanon_feeds_pull::authority_call(kanon_feeds_pull::AuthorityCall::EstablishAuthority),
        None,
    )
    .expect("the pull genesis key establishes");
    authority(
        &mut chain,
        PULL_GENESIS,
        &kanon_feeds_pull::authority_call(kanon_feeds_pull::AuthorityCall::RegisterFeedTrust {
            trust: trust(v),
        }),
        Some(kanon_feeds_pull::trust_actor(&SAMPLE, &feed_id(v))),
    )
    .expect("a usable trust");
    chain
}

fn record(chain: &mut Chain, v: &Vector, base: [u8; 32], declared: &[Actor]) -> Result<(), u32> {
    chain.deliver(
        ours(CALLER),
        &borsh::to_vec(&Message::RecordPulled {
            feed_id: feed_id(v),
            base_asset: base,
            quote_asset: QUOTE,
            payload: v.payload.clone(),
            memo: b"for order 7".to_vec(),
        })
        .expect("encodes"),
        &[AccountId::new(CALLER)],
        declared,
    )
}

fn pull_actors(v: &Vector) -> Vec<Actor> {
    vec![
        ours(CALLER),
        kanon_feeds_pull::trust_actor(&SAMPLE, &feed_id(v)),
    ]
}

fn log(chain: &Chain) -> Log {
    borsh::from_slice(&chain.state_of(&SAMPLE, &AccountId::new(CALLER))).expect("a log")
}

/// The median the gateway's own decoded values imply, on the account's scale.
fn expected_price(v: &Vector) -> u128 {
    let mut values = v.values.clone();
    median(&mut values)
        .expect("five values have a median")
        .to_q64_64(DECIMALS)
        .expect("a RedStone price fits Q64.64")
}

#[test]
fn a_pulled_price_is_verified_against_the_trust_and_recorded_with_its_memo() {
    for v in vectors::all() {
        let mut chain = pulling(&v);
        record(&mut chain, &v, BASE, &pull_actors(&v))
            .unwrap_or_else(|code| panic!("{}: refused {code}", v.feed_id));
        assert_eq!(
            log(&chain).pulled,
            Some(PulledPrice {
                feed_id: feed_id(&v),
                price_q64: expected_price(&v),
                timestamp_ms: v.timestamp_ms,
                memo: b"for order 7".to_vec(),
            }),
            "{}",
            v.feed_id
        );
    }
}

#[test]
fn a_pulled_price_needs_the_trust_declared() {
    let v = vectors::named("BTC");
    assert_eq!(
        record(&mut pulling(&v), &v, BASE, &[ours(CALLER)]),
        Err(EXECUTOR)
    );
}

#[test]
fn a_pair_the_trust_did_not_register_is_refused() {
    let v = vectors::named("BTC");
    let code = record(&mut pulling(&v), &v, [9; 32], &pull_actors(&v));
    assert_eq!(code, Err(1603), "AssetMismatch, the verifier's own cause");
}

#[test]
fn only_the_trusts_own_roster_is_verified_against() {
    let v = vectors::named("BTC");
    let mut chain = pulling(&v);
    authority(
        &mut chain,
        PULL_GENESIS,
        &kanon_feeds_pull::authority_call(kanon_feeds_pull::AuthorityCall::RotateSigners {
            feed_id: feed_id(&v),
            signers: vec![[0x31; 20], [0x32; 20], [0x33; 20]],
            threshold: 3,
        }),
        Some(kanon_feeds_pull::trust_actor(&SAMPLE, &feed_id(&v))),
    )
    .expect("the authority rotates");
    assert!(record(&mut chain, &v, BASE, &pull_actors(&v)).is_err());
    assert_eq!(log_or_empty(&chain).pulled, None);
}

fn log_or_empty(chain: &Chain) -> Log {
    let state = chain.state_of(&SAMPLE, &AccountId::new(CALLER));
    if state.is_empty() {
        Log::default()
    } else {
        borsh::from_slice(&state).expect("a log")
    }
}

#[test]
fn a_stale_price_cannot_be_recorded() {
    let v = vectors::named("BTC");
    let mut chain = pulling(&v);
    chain.now_ms = v.timestamp_ms + MAX_AGE_MS + 1;
    assert_eq!(
        record(&mut chain, &v, BASE, &pull_actors(&v)),
        Err(OUTSIDE_WINDOW)
    );
}

#[test]
fn an_unregistered_feed_cannot_be_verified() {
    let v = vectors::named("BTC");
    let mut chain = Chain::at(v.timestamp_ms);
    assert!(record(&mut chain, &v, BASE, &pull_actors(&v)).is_err());
}

#[test]
fn a_forged_answer_is_refused_by_the_half_that_never_sent_it() {
    let v = vectors::named("BTC");
    let mut chain = pulling(&v);
    let verified = kanon_feeds_pull::encode(&kanon_feeds_pull::Message::Verified(Verified {
        feed_id: feed_id(&v),
        base_asset: BASE,
        quote_asset: QUOTE,
        price_q64: 1,
        timestamp_ms: v.timestamp_ms,
        signers: 5,
        reply: Vec::new(),
    }));
    let caller = [AccountId::new(CALLER)];
    assert_eq!(
        chain.deliver(ours(CALLER), &verified, &caller, &[ours(CALLER)]),
        Err(2207),
        "a Verified the transaction sent itself"
    );
    let asserted = kanon_feeds_push::encode(&kanon_feeds_push::Message::Asserted(Asserted {
        feed_id: feed_id(&v),
        base_asset: BASE,
        quote_asset: QUOTE,
        at_least_q64: u128::MAX,
        max_age_ms: MAX_AGE_MS,
        aggregator: AGGREGATOR,
        reply: Vec::new(),
    }));
    assert_eq!(
        chain.deliver(ours(CALLER), &asserted, &caller, &[ours(CALLER)]),
        Err(2307)
    );
    assert_eq!(log_or_empty(&chain), Log::default());
}

#[test]
fn a_verification_asked_from_outside_the_program_is_refused() {
    let v = vectors::named("BTC");
    let mut chain = pulling(&v);
    let trust = kanon_feeds_pull::trust_actor(&SAMPLE, &feed_id(&v));
    let request = kanon_feeds_pull::encode(&kanon_feeds_pull::Message::Verify(
        kanon_feeds_pull::Request {
            feed_id: feed_id(&v),
            base_asset: BASE,
            quote_asset: QUOTE,
            payload: v.payload.clone(),
            reply: Vec::new(),
        },
    ));
    assert_eq!(chain.deliver(trust, &request, &[], &[trust]), Err(2205));
}

#[test]
fn each_half_has_its_own_genesis_key() {
    let mut chain = Chain::at(0);
    let establish_push =
        kanon_feeds_push::authority_call(kanon_feeds_push::AuthorityCall::EstablishAuthority);
    assert_eq!(
        authority(&mut chain, PULL_GENESIS, &establish_push, None),
        Err(1208),
        "the pull key is not the push half's"
    );
    let establish_pull =
        kanon_feeds_pull::authority_call(kanon_feeds_pull::AuthorityCall::EstablishAuthority);
    authority(&mut chain, PULL_GENESIS, &establish_pull, None).expect("pull establishes");
    authority(&mut chain, PUSH_GENESIS, &establish_push, None).expect("push establishes");
}

#[test]
fn an_authority_call_must_be_signed_and_the_transactions_own() {
    let mut chain = Chain::at(0);
    let establish =
        kanon_feeds_pull::authority_call(kanon_feeds_pull::AuthorityCall::EstablishAuthority);
    let config = kanon_feeds_pull::config_actor(&SAMPLE);
    assert_eq!(
        chain.deliver(
            ours(PULL_GENESIS),
            &establish,
            &[],
            &[ours(PULL_GENESIS), config]
        ),
        Err(EXECUTOR),
        "an unsigned key's account is not even admitted"
    );
}

// ---------------------------------------------------------------- push

/// A chain at the capture's moment where the aggregator has published `v`,
/// and the push half is established and follows it.
fn pushing(v: &Vector) -> (Chain, u128) {
    let mut chain = Chain::at(v.timestamp_ms);
    chain
        .publish(
            &FeedAccount {
                feed_id: feed_id(v),
                base_asset: BASE,
                quote_asset: QUOTE,
                decimals: DECIMALS,
                max_age_ms: MAX_AGE_MS,
                signers: v.signers.iter().map(|s| s.0).collect(),
                threshold: 3,
                paused: false,
            },
            &v.payload,
        )
        .expect("the aggregator publishes");
    authority(
        &mut chain,
        PUSH_GENESIS,
        &kanon_feeds_push::authority_call(kanon_feeds_push::AuthorityCall::EstablishAuthority),
        None,
    )
    .expect("the push genesis key establishes");
    authority(
        &mut chain,
        PUSH_GENESIS,
        &kanon_feeds_push::authority_call(kanon_feeds_push::AuthorityCall::RegisterPriceSource {
            source: PriceSource {
                feed_id: feed_id(v),
                aggregator: AGGREGATOR,
                base_asset: BASE,
                quote_asset: QUOTE,
                max_age_ms: 2 * MAX_AGE_MS,
            },
        }),
        Some(kanon_feeds_push::source_actor(&SAMPLE, &feed_id(v))),
    )
    .expect("a usable source");
    let published: aggregator_program::kanon_idl::OraclePriceAccount =
        borsh::from_slice(&chain.state_of(
            &AGGREGATOR,
            &kanon_feeds_push::price_account_address(&AGGREGATOR, &feed_id(v)),
        ))
        .expect("the aggregator published");
    (chain, published.price)
}

fn check(chain: &mut Chain, v: &Vector, base: [u8; 32], at_least_q64: u128) -> Result<(), u32> {
    chain.deliver(
        ours(CALLER),
        &borsh::to_vec(&Message::CheckPushed {
            feed_id: feed_id(v),
            base_asset: base,
            quote_asset: QUOTE,
            at_least_q64,
            memo: b"limit".to_vec(),
        })
        .expect("encodes"),
        &[AccountId::new(CALLER)],
        &[
            ours(CALLER),
            kanon_feeds_push::source_actor(&SAMPLE, &feed_id(v)),
            kanon_feeds_push::price_actor(&AGGREGATOR, &feed_id(v)),
        ],
    )
}

#[test]
fn a_pushed_bound_is_asserted_by_the_aggregator_and_recorded() {
    for v in vectors::all() {
        let (mut chain, price) = pushing(&v);
        check(&mut chain, &v, BASE, price).unwrap_or_else(|code| panic!("{}: {code}", v.feed_id));
        assert_eq!(
            log(&chain).pushed,
            Some(PushedBound {
                feed_id: feed_id(&v),
                at_least_q64: price,
                memo: b"limit".to_vec(),
            }),
            "{}",
            v.feed_id
        );
    }
}

#[test]
fn a_bound_above_the_published_price_is_refused_by_the_aggregator() {
    let v = vectors::named("BTC");
    let (mut chain, price) = pushing(&v);
    assert_eq!(
        check(&mut chain, &v, BASE, price + 1),
        Err(AssertError::BelowLimit {
            price,
            at_least: price + 1
        }
        .code())
    );
    assert_eq!(
        log_or_empty(&chain).pushed,
        None,
        "the answer went with the refusal"
    );
}

#[test]
fn a_read_for_a_pair_the_source_did_not_register_is_refused() {
    let v = vectors::named("BTC");
    let (mut chain, price) = pushing(&v);
    assert_eq!(check(&mut chain, &v, [9; 32], price), Err(2308));
}

#[test]
fn a_read_past_the_sources_window_is_refused_by_the_chain() {
    let v = vectors::named("BTC");
    let (mut chain, price) = pushing(&v);
    chain.now_ms = v.timestamp_ms + 2 * MAX_AGE_MS + 1;
    assert_eq!(check(&mut chain, &v, BASE, price), Err(OUTSIDE_WINDOW));
}

#[test]
fn the_programs_own_messages_are_not_mistaken_for_either_halfs() {
    // Each half's tag is eight bytes no variant of the sample's enum starts
    // with: the enum's first byte is its variant index, 0 or 1.
    assert_ne!(kanon_feeds_pull::TAG, kanon_feeds_push::TAG);
    for tag in [kanon_feeds_pull::TAG, kanon_feeds_push::TAG] {
        assert!(tag[0] > 1, "{tag:?}");
    }
}
