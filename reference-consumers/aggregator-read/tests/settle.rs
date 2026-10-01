//! The consumer end to end on LEZ v0.3, over a price account the aggregator
//! really wrote.
//!
//! What this file owns is the seam. Whether a published price is correct
//! belongs to `aggregator-program`. Here the question is the one only a reading
//! consumer can answer: given an account somebody else wrote, does this program
//! act on it when it should and refuse when it should not?
//!
//! The price account is produced by running the aggregator's own `plan` and
//! `apply` over a payload from the committed RedStone capture, into the
//! aggregator's shard of the chain in `support::chain`.

mod support;

use aggregator_program::FeedAccount;
use reference_consumer_aggregator_read::kanon_idl::OraclePriceAccount;
use reference_consumer_aggregator_read::{
    price_account_address, Instruction, OrderAccount, PriceSource,
};
use support::chain::{Chain, AGGREGATOR, GENESIS, OTHER_AGGREGATOR, OUTSIDE_WINDOW, PROGRAM};

#[path = "../../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use vectors::Vector;

const OWNER: [u8; 32] = [0xA0; 32];
const ORDER_ID: [u8; 32] = [0x0D; 32];
const BASE: [u8; 32] = [1u8; 32];
const QUOTE: [u8; 32] = [2u8; 32];
const DECIMALS: u8 = 8;
/// The aggregator's window, which bounds a package's age at publication.
const AGG_MAX_AGE_MS: u64 = 60_000;
/// This consumer's, which bounds a published price's age at reading. Wider on
/// purpose: a price starts ageing once it is written.
const MAX_AGE_MS: u64 = 120_000;

fn padded(feed: &str) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..feed.len()].copy_from_slice(feed.as_bytes());
    id
}

/// The aggregator's registration for this capture's feed.
fn feed(v: &Vector) -> FeedAccount {
    FeedAccount {
        feed_id: padded(&v.feed_id),
        base_asset: BASE,
        quote_asset: QUOTE,
        decimals: DECIMALS,
        max_age_ms: AGG_MAX_AGE_MS,
        signers: v.signers.iter().map(|s| s.0).collect(),
        threshold: 3,
        paused: false,
    }
}

fn source(v: &Vector, aggregator: lee_core::account::AccountId) -> PriceSource {
    PriceSource {
        feed_id: padded(&v.feed_id),
        aggregator,
        base_asset: BASE,
        quote_asset: QUOTE,
        max_age_ms: MAX_AGE_MS,
    }
}

fn order(registered: &PriceSource, limit: u128) -> OrderAccount {
    OrderAccount {
        owner: OWNER,
        feed_id: registered.feed_id,
        base_asset: registered.base_asset,
        quote_asset: registered.quote_asset,
        max_age_ms: registered.max_age_ms,
        limit_price_q64: limit,
        filled: false,
    }
}

fn published(
    chain: &Chain,
    aggregator: lee_core::account::AccountId,
    v: &Vector,
) -> OraclePriceAccount {
    borsh::from_slice(&chain.shard_of(
        &aggregator,
        &price_account_address(&aggregator, &padded(&v.feed_id)),
    ))
    .expect("the aggregator published")
}

/// A chain at the capture's moment where the aggregator has published `v`,
/// this consumer believes it, and an order is open at `limit`.
fn open(v: &Vector, limit: u128) -> (Chain, PriceSource, OrderAccount) {
    let mut chain = Chain::administered(v.timestamp_ms);
    chain
        .publish(AGGREGATOR, &feed(v), &v.payload)
        .expect("the aggregator publishes");
    let registered = source(v, AGGREGATOR);
    chain.register(&registered).expect("a usable source");
    let opened = order(&registered, limit);
    chain.open(ORDER_ID, &opened).expect("opens");
    (chain, registered, opened)
}

#[test]
fn a_published_price_fills_an_order_the_market_has_reached() {
    for v in vectors::all() {
        let price = {
            let mut chain = Chain::at(v.timestamp_ms);
            chain
                .publish(AGGREGATOR, &feed(&v), &v.payload)
                .expect("publishes");
            published(&chain, AGGREGATOR, &v).price
        };
        let (mut chain, registered, opened) = open(&v, price);
        chain
            .settle(ORDER_ID, &opened, &registered, v.timestamp_ms)
            .unwrap_or_else(|code| panic!("{} should fill, got {code}", v.feed_id));
        assert_eq!(
            chain.order(&ORDER_ID),
            OrderAccount {
                filled: true,
                ..opened
            },
            "{}",
            v.feed_id
        );
        assert_eq!(
            chain.source(&registered.feed_id),
            registered,
            "{}",
            v.feed_id
        );
    }
}

#[test]
fn a_price_below_the_limit_leaves_the_order_open() {
    let v = vectors::named("BTC");
    let (mut chain, registered, _) = open(&v, 1);
    let price = published(&chain, AGGREGATOR, &v).price;

    let above = OrderAccount {
        limit_price_q64: price + 1,
        ..order(&registered, 0)
    };
    let id = [0x0E; 32];
    chain.open(id, &above).expect("opens");
    assert_eq!(
        chain.settle(id, &above, &registered, v.timestamp_ms),
        Err(1406)
    );
    assert!(!chain.order(&id).filled);
}

#[test]
fn an_order_fills_once() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    chain
        .settle(ORDER_ID, &opened, &registered, v.timestamp_ms)
        .expect("the first fill");
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &registered, v.timestamp_ms),
        Err(1403)
    );
}

#[test]
fn freshness_is_the_sources_window_and_the_chain_enforces_it() {
    let v = vectors::named("BTC");
    for (label, now, fills) in [
        (
            "the oldest instant still fresh",
            v.timestamp_ms + MAX_AGE_MS,
            true,
        ),
        (
            "one millisecond past the window",
            v.timestamp_ms + MAX_AGE_MS + 1,
            false,
        ),
    ] {
        let (mut chain, registered, opened) = open(&v, 1);
        chain.now_ms = now;
        let outcome = chain.settle(ORDER_ID, &opened, &registered, v.timestamp_ms);
        if fills {
            outcome.unwrap_or_else(|code| panic!("{label} has to fill, got {code}"));
        } else {
            assert_eq!(outcome, Err(OUTSIDE_WINDOW), "{label}");
        }
    }
}

#[test]
fn the_observation_a_settlement_claims_bounds_the_price_it_accepts() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &registered, v.timestamp_ms + 1),
        Err(2109),
        "a claim newer than what is stored"
    );
    // A claim older than what is stored is accepted: the price is only fresher,
    // and the window the claim implies is only stricter.
    chain
        .settle(ORDER_ID, &opened, &registered, v.timestamp_ms - 1)
        .expect("a newer stored price fills");
}

#[test]
fn a_feed_nothing_has_been_published_for_cannot_fill_an_order() {
    let v = vectors::named("BTC");
    let mut chain = Chain::administered(v.timestamp_ms);
    let registered = source(&v, AGGREGATOR);
    chain.register(&registered).expect("registers");
    let opened = order(&registered, 1);
    chain.open(ORDER_ID, &opened).expect("opens");
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &registered, v.timestamp_ms),
        Err(2102)
    );
}

#[test]
fn a_price_account_the_caller_chose_cannot_fill_an_order() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    let at = price_account_address(&AGGREGATOR, &registered.feed_id);
    let instruction = || Instruction::Settle {
        order_id: ORDER_ID,
        order: opened.clone(),
        source: registered.clone(),
        observed_ms: v.timestamp_ms,
    };
    let mut accounts = Chain::settle_accounts(&ORDER_ID, &opened, &registered);
    for (label, price) in [
        (
            "the right address in this consumer's own shard, which a caller could fill",
            Chain::meta_of(PROGRAM, at),
        ),
        (
            "the right address in another aggregator's shard",
            Chain::meta_of(OTHER_AGGREGATOR, at),
        ),
        (
            "another feed's price account",
            Chain::meta_of(
                AGGREGATOR,
                price_account_address(&AGGREGATOR, &padded("ETH")),
            ),
        ),
    ] {
        accounts[2] = price;
        assert_eq!(
            chain.run(accounts.clone(), instruction()),
            Err(2101),
            "{label}"
        );
    }
}

#[test]
fn a_price_account_that_is_not_redstones_or_prices_another_pair_is_refused() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    let at = price_account_address(&AGGREGATOR, &registered.feed_id);
    let genuine = published(&chain, AGGREGATOR, &v);
    for (label, stored, code) in [
        (
            "another source",
            OraclePriceAccount {
                source_id: lee_core::account::AccountId::new([0x5A; 32]),
                ..genuine.clone()
            },
            2105,
        ),
        (
            "another pair",
            OraclePriceAccount {
                base_asset: lee_core::account::AccountId::new([0xEE; 32]),
                ..genuine.clone()
            },
            2106,
        ),
    ] {
        let mut probe = chain.clone();
        probe.set_of(AGGREGATOR, at, borsh::to_vec(&stored).expect("encodes"));
        assert_eq!(
            probe.settle(ORDER_ID, &opened, &registered, v.timestamp_ms),
            Err(code),
            "{label}"
        );
    }
    chain
        .settle(ORDER_ID, &opened, &registered, v.timestamp_ms)
        .expect("and the genuine account fills");
}

#[test]
fn an_order_survives_the_aggregator_being_redeployed() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    chain
        .publish(OTHER_AGGREGATOR, &feed(&v), &v.payload)
        .expect("the new deployment publishes");
    chain
        .manage(
            GENESIS,
            &registered.feed_id,
            Instruction::UpdateAggregator {
                feed_id: registered.feed_id,
                aggregator: OTHER_AGGREGATOR,
            },
        )
        .expect("the authority follows it");
    let followed = chain.source(&registered.feed_id);
    assert_eq!(
        followed,
        PriceSource {
            aggregator: OTHER_AGGREGATOR,
            ..registered.clone()
        }
    );
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &registered, v.timestamp_ms),
        Err(2012),
        "the source as it was is not the one in force"
    );
    chain
        .settle(ORDER_ID, &opened, &followed, v.timestamp_ms)
        .expect("the order, opened before, fills under the new deployment");
}

#[test]
fn a_re_registration_on_other_terms_cannot_fill_an_order_priced_on_the_old_ones() {
    let v = vectors::named("BTC");
    for (label, changed, code) in [
        (
            "another pair",
            PriceSource {
                base_asset: [0xEE; 32],
                ..source(&v, AGGREGATOR)
            },
            1408,
        ),
        (
            "another window",
            PriceSource {
                max_age_ms: 5 * MAX_AGE_MS,
                ..source(&v, AGGREGATOR)
            },
            1407,
        ),
    ] {
        let (mut chain, registered, opened) = open(&v, 1);
        chain
            .manage(
                GENESIS,
                &registered.feed_id,
                Instruction::DeregisterPriceSource {
                    feed_id: registered.feed_id,
                },
            )
            .expect("retires");
        chain.register(&changed).expect("registers again");
        assert_eq!(
            chain.settle(ORDER_ID, &opened, &changed, v.timestamp_ms),
            Err(code),
            "{label}"
        );
    }
}

#[test]
fn a_retired_source_cannot_fill_an_order() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    chain
        .manage(
            GENESIS,
            &registered.feed_id,
            Instruction::DeregisterPriceSource {
                feed_id: registered.feed_id,
            },
        )
        .expect("retires");
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &registered, v.timestamp_ms),
        Err(2006)
    );
}

#[test]
fn the_claims_a_settlement_carries_are_held_to_what_is_stored() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, u128::MAX);
    let cheaper = OrderAccount {
        limit_price_q64: 1,
        ..opened.clone()
    };
    assert_eq!(
        chain.settle(ORDER_ID, &cheaper, &registered, v.timestamp_ms),
        Err(1409),
        "an order other than the one open"
    );
    let eth = PriceSource {
        feed_id: padded("ETH"),
        ..registered.clone()
    };
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &eth, v.timestamp_ms),
        Err(1404),
        "another feed's source"
    );
    let no_order = [0x0F; 32];
    assert_eq!(
        chain.settle(no_order, &opened, &registered, v.timestamp_ms),
        Err(1401)
    );
}

#[test]
fn a_settlement_to_the_wrong_accounts_is_refused() {
    use reference_consumer_aggregator_read::{order_address, source_address};

    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    let instruction = || Instruction::Settle {
        order_id: ORDER_ID,
        order: opened.clone(),
        source: registered.clone(),
        observed_ms: v.timestamp_ms,
    };
    let good = Chain::settle_accounts(&ORDER_ID, &opened, &registered);
    let elsewhere = Chain::meta(order_address(&PROGRAM, &[0xEE; 32]));
    let mut wrong_order = good.clone();
    wrong_order[0] = elsewhere.clone();
    let mut wrong_source = good.clone();
    wrong_source[1] = Chain::meta(source_address(&PROGRAM, &padded("ETH")));
    for (label, accounts, code) in [
        ("another order", wrong_order, 1102),
        ("another source", wrong_source, 1103),
        ("two accounts", good[..2].to_vec(), 1101),
    ] {
        assert_eq!(chain.run(accounts, instruction()), Err(code), "{label}");
    }
}

#[test]
fn an_order_is_refused_against_a_source_it_would_not_mean() {
    let v = vectors::named("BTC");
    let mut chain = Chain::administered(v.timestamp_ms);
    let registered = source(&v, AGGREGATOR);
    chain.register(&registered).expect("registers");
    for (label, wrong, code) in [
        (
            "a pair the owner did not expect",
            OrderAccount {
                base_asset: [0xEE; 32],
                ..order(&registered, 1)
            },
            1304,
        ),
        (
            "a window the source does not use",
            OrderAccount {
                max_age_ms: 1,
                ..order(&registered, 1)
            },
            1307,
        ),
        (
            "a feed with no source",
            OrderAccount {
                feed_id: padded("ETH"),
                ..order(&registered, 1)
            },
            2001,
        ),
    ] {
        assert_eq!(chain.open(ORDER_ID, &wrong), Err(code), "{label}");
    }
    chain.open(ORDER_ID, &order(&registered, 1)).expect("opens");
    assert_eq!(chain.open(ORDER_ID, &order(&registered, 1)), Err(1302));
}
