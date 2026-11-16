//! The consumer end to end on LEZ 0.4, over a price account the aggregator
//! really wrote.
//!
//! What this file owns is the seam. Whether a published price is correct
//! belongs to `aggregator-program`. Here the question is the one only a reading
//! consumer can answer: given an account somebody else wrote, does this program
//! act on it when it should and refuse when it should not?
//!
//! The price account is produced by running the aggregator's own handler over
//! a payload from the committed RedStone capture, into the aggregator's actor
//! state on the chain in `support::chain`, and a settlement has that same
//! handler assert the price on this consumer's behalf.

mod support;

use aggregator_program::FeedAccount;
use reference_consumer_aggregator_read::kanon_idl::OraclePriceAccount;
use reference_consumer_aggregator_read::{
    price_account_address, AuthorityCall, OrderAccount, PriceSource,
};
use support::chain::{
    Chain, AGGREGATOR, EXECUTOR, GENESIS, OTHER_AGGREGATOR, OUTSIDE_WINDOW, PROGRAM,
};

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
    borsh::from_slice(&chain.state_of(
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
            .settle(ORDER_ID)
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
        chain.settle(id),
        Err(1104),
        "the aggregator refuses the assertion: the price is below the limit"
    );
    assert!(!chain.order(&id).filled);
}

#[test]
fn an_order_fills_once() {
    let v = vectors::named("BTC");
    let (mut chain, _registered, _opened) = open(&v, 1);
    chain.settle(ORDER_ID).expect("the first fill");
    assert_eq!(chain.settle(ORDER_ID), Err(1403));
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
        let (mut chain, _registered, _opened) = open(&v, 1);
        chain.now_ms = now;
        let outcome = chain.settle(ORDER_ID);
        if fills {
            outcome.unwrap_or_else(|code| panic!("{label} has to fill, got {code}"));
        } else {
            assert_eq!(outcome, Err(OUTSIDE_WINDOW), "{label}");
        }
    }
}

#[test]
fn a_feed_nothing_has_been_published_for_cannot_fill_an_order() {
    let v = vectors::named("BTC");
    let mut chain = Chain::administered(v.timestamp_ms);
    let registered = source(&v, AGGREGATOR);
    chain.register(&registered).expect("registers");
    let opened = order(&registered, 1);
    chain.open(ORDER_ID, &opened).expect("opens");
    // The price account does not exist, so LEZ does not admit it and the
    // assertion is never delivered.
    assert_eq!(chain.settle(ORDER_ID), Err(EXECUTOR));
    assert!(!chain.order(&ORDER_ID).filled);
}

#[test]
fn a_price_account_the_caller_chose_cannot_fill_an_order() {
    // The source names the price account: the aggregator it believes, at the
    // address that aggregator derives for the order's feed. A caller that
    // declares any other in its place has the transaction refused.
    use lee_core::account::Actor;

    let v = vectors::named("BTC");
    let (mut chain, registered, _) = open(&v, 1);
    let at = price_account_address(&AGGREGATOR, &registered.feed_id);
    let genuine = chain.settle_actors(&ORDER_ID);
    let settle =
        borsh::to_vec(&reference_consumer_aggregator_read::Message::Settle { order_id: ORDER_ID })
            .expect("encodes");
    for (label, price) in [
        (
            "the right address in this consumer's own state, which a caller could fill",
            Actor::new(at, PROGRAM),
        ),
        (
            "the right address under another aggregator",
            Actor::new(at, OTHER_AGGREGATOR),
        ),
        (
            "another feed's price account",
            Actor::new(
                price_account_address(&AGGREGATOR, &padded("ETH")),
                AGGREGATOR,
            ),
        ),
    ] {
        let mut actors = genuine.clone();
        actors[2] = price;
        assert_eq!(
            chain.deliver(genuine[0], &settle, &[], &actors),
            Err(EXECUTOR),
            "{label}"
        );
        assert!(!chain.order(&ORDER_ID).filled, "{label}");
    }
}

#[test]
fn a_price_account_that_is_not_redstones_or_prices_another_pair_is_refused() {
    let v = vectors::named("BTC");
    let (mut chain, registered, _opened) = open(&v, 1);
    let at = price_account_address(&AGGREGATOR, &registered.feed_id);
    let genuine = published(&chain, AGGREGATOR, &v);
    for (label, stored, code) in [
        (
            "another source",
            OraclePriceAccount {
                source_id: lee_core::account::AccountId::new([0x5A; 32]),
                ..genuine.clone()
            },
            1102,
        ),
        (
            "another pair",
            OraclePriceAccount {
                base_asset: lee_core::account::AccountId::new([0xEE; 32]),
                ..genuine.clone()
            },
            1103,
        ),
    ] {
        let mut probe = chain.clone();
        probe.set_of(AGGREGATOR, at, borsh::to_vec(&stored).expect("encodes"));
        assert_eq!(probe.settle(ORDER_ID), Err(code), "{label}");
    }
    chain
        .settle(ORDER_ID)
        .expect("and the genuine account fills");
}

#[test]
fn an_order_survives_the_aggregator_being_redeployed() {
    let v = vectors::named("BTC");
    let (mut chain, registered, _opened) = open(&v, 1);
    chain
        .publish(OTHER_AGGREGATOR, &feed(&v), &v.payload)
        .expect("the new deployment publishes");
    chain
        .authority(
            GENESIS,
            AuthorityCall::UpdateAggregator {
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
    chain
        .settle(ORDER_ID)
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
        let (mut chain, registered, _opened) = open(&v, 1);
        chain
            .authority(
                GENESIS,
                AuthorityCall::DeregisterPriceSource {
                    feed_id: registered.feed_id,
                },
            )
            .expect("retires");
        chain.register(&changed).expect("registers again");
        assert_eq!(chain.settle(ORDER_ID), Err(code), "{label}");
    }
}

#[test]
fn a_retired_source_cannot_fill_an_order() {
    let v = vectors::named("BTC");
    let (mut chain, registered, _opened) = open(&v, 1);
    chain
        .authority(
            GENESIS,
            AuthorityCall::DeregisterPriceSource {
                feed_id: registered.feed_id,
            },
        )
        .expect("retires");
    assert_eq!(chain.settle(ORDER_ID), Err(2006));
}

#[test]
fn a_settlement_is_held_to_the_order_it_is_sent_to() {
    // A settlement carries no order and no source, only the id, and the order
    // checks the id derives to itself; the order then decides the feed, and so
    // the source. Nothing a caller says is believed.
    use reference_consumer_aggregator_read::Message;

    let v = vectors::named("BTC");
    let (mut chain, _, _) = open(&v, 1);
    let actors = chain.settle_actors(&ORDER_ID);
    let wrong_id = borsh::to_vec(&Message::Settle {
        order_id: [0x0F; 32],
    })
    .expect("encodes");
    assert_eq!(
        chain.deliver(actors[0], &wrong_id, &[], &actors),
        Err(1107),
        "another order's id"
    );
    assert_eq!(
        chain.settle([0x0F; 32]),
        Err(EXECUTOR),
        "an order nobody opened is not even delivered"
    );
    assert!(!chain.order(&ORDER_ID).filled);
}

#[test]
fn a_settlement_that_does_not_declare_what_it_touches_is_refused() {
    let v = vectors::named("BTC");
    let (mut chain, _, _) = open(&v, 1);
    let actors = chain.settle_actors(&ORDER_ID);
    let settle =
        borsh::to_vec(&reference_consumer_aggregator_read::Message::Settle { order_id: ORDER_ID })
            .expect("encodes");
    for dropped in 1..actors.len() {
        let mut trimmed = actors.clone();
        trimmed.remove(dropped);
        assert_eq!(
            chain.deliver(actors[0], &settle, &[], &trimmed),
            Err(EXECUTOR),
            "without {:?}",
            actors[dropped]
        );
    }
    chain.settle(ORDER_ID).expect("and with all three it fills");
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
            // Its source account does not exist, so LEZ does not admit it and
            // the offer is never delivered.
            "a feed with no source",
            OrderAccount {
                feed_id: padded("ETH"),
                ..order(&registered, 1)
            },
            EXECUTOR,
        ),
    ] {
        assert_eq!(chain.open(ORDER_ID, &wrong), Err(code), "{label}");
    }
    chain.open(ORDER_ID, &order(&registered, 1)).expect("opens");
    assert_eq!(chain.open(ORDER_ID, &order(&registered, 1)), Err(1302));
}
