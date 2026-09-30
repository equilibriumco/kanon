//! Settlement end to end on LEZ v0.3, over payloads from the committed RedStone
//! capture.
//!
//! What this file owns is the seam, not the verification. Whether a median is
//! right or a threshold is counted correctly belongs to `verifier-core`. Here the
//! questions are the ones only a program can answer: does a real payload move
//! real account state, does a rotation change what verifies, does every claim a
//! caller makes get held to what is stored, and does every refusal leave the
//! order where it was.
//!
//! Every case runs through `support::Chain`: `plan`, LEZ's `validate_plan`, the
//! chain's timestamp window, then each account's `apply`.

mod support;

use pull_lib::verifier_core::value::median;
use pull_lib::MAX_AHEAD_MS;
use reference_consumer_pull::{padded, FeedTrust, Instruction, OrderAccount};
use support::chain::{Chain, GENESIS, OUTSIDE_WINDOW};

#[path = "../../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use vectors::Vector;

const OWNER: [u8; 32] = [0xA0; 32];
const ORDER_ID: [u8; 32] = [0x0D; 32];
const DECIMALS: u8 = 8;
const MAX_AGE_MS: u64 = 60_000;
const THRESHOLD: u8 = 3;
const SERVICE: &str = "redstone-primary-prod";

fn feed_id(v: &Vector) -> [u8; 32] {
    padded(v.feed_id.as_bytes())
}

/// The trust for this capture's feed, holding the roster that actually signed
/// it, labelled as the feed against USD.
fn trust(v: &Vector) -> FeedTrust {
    FeedTrust {
        data_service_id: SERVICE.to_owned(),
        feed_id: feed_id(v),
        base_asset: feed_id(v),
        quote_asset: padded(b"USD"),
        decimals: DECIMALS,
        max_age_ms: MAX_AGE_MS,
        signers: v.signers.iter().map(|s| s.0).collect(),
        threshold: THRESHOLD,
    }
}

/// An order against `registered`, on its terms, filling at `limit`.
fn order(registered: &FeedTrust, limit: u128) -> OrderAccount {
    OrderAccount {
        owner: OWNER,
        feed_id: registered.feed_id,
        base_asset: registered.base_asset,
        quote_asset: registered.quote_asset,
        decimals: registered.decimals,
        max_age_ms: registered.max_age_ms,
        limit_price_q64: limit,
        filled: false,
    }
}

/// The median the gateway's own decoded values imply, on the account's scale.
fn expected_price(v: &Vector) -> u128 {
    let mut values = v.values.clone();
    median(&mut values)
        .expect("five values have a median")
        .to_q64_64(DECIMALS)
        .expect("a RedStone price fits Q64.64")
}

/// A chain at the capture's moment with `v`'s feed trusted and an order open
/// against it at `limit`.
fn open(v: &Vector, limit: u128) -> (Chain, FeedTrust, OrderAccount) {
    let mut chain = Chain::administered(v.timestamp_ms);
    let registered = trust(v);
    chain.register(&registered).expect("a usable registration");
    let opened = order(&registered, limit);
    chain.open(ORDER_ID, &opened).expect("the order opens");
    (chain, registered, opened)
}

fn retire(chain: &mut Chain, feed: [u8; 32]) {
    chain
        .manage(
            GENESIS,
            &feed,
            Instruction::DeregisterFeedTrust { feed_id: feed },
        )
        .expect("the authority retires it");
}

#[test]
fn a_captured_payload_fills_an_order_the_market_has_reached() {
    for v in vectors::all() {
        let (mut chain, registered, opened) = open(&v, expected_price(&v));
        chain
            .settle(ORDER_ID, &opened, &registered, &v.payload)
            .unwrap_or_else(|code| panic!("{} should fill, got {code}", v.feed_id));
        assert_eq!(
            chain.order(&ORDER_ID),
            OrderAccount {
                filled: true,
                ..opened
            },
            "{}: a fill moves the flag and nothing else",
            v.feed_id
        );
        assert_eq!(
            chain.trust(&registered.feed_id),
            registered,
            "{}",
            v.feed_id
        );
    }
}

#[test]
fn an_order_fills_once() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    chain
        .settle(ORDER_ID, &opened, &registered, &v.payload)
        .expect("the first fill");
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &registered, &v.payload),
        Err(1403),
        "claimed as it was opened"
    );
    let filled = chain.order(&ORDER_ID);
    assert_eq!(
        chain.settle(ORDER_ID, &filled, &registered, &v.payload),
        Err(1403),
        "claimed as it is now"
    );
}

#[test]
fn the_limit_is_reached_at_the_price_and_not_past_it() {
    let v = vectors::named("BTC");
    let price = expected_price(&v);
    let (mut chain, registered, above) = open(&v, price + 1);
    assert_eq!(
        chain.settle(ORDER_ID, &above, &registered, &v.payload),
        Err(1406)
    );
    assert!(
        !chain.order(&ORDER_ID).filled,
        "a refusal leaves the order open"
    );

    let (mut chain, registered, at) = open(&v, price);
    chain
        .settle(ORDER_ID, &at, &registered, &v.payload)
        .expect("a limit equal to the price fills");
}

#[test]
fn only_the_consumers_own_roster_is_ever_verified_against() {
    // SEC2 on v0.3. `plan` verifies against the trust the instruction carries,
    // so a caller can carry a roster the payload satisfies when the stored one
    // does not. The trust account's `apply` is what refuses it.
    let v = vectors::named("BTC");
    let mut chain = Chain::administered(v.timestamp_ms);
    let mut strict = trust(&v);
    strict.signers[3] = [0xA1; 20];
    strict.signers[4] = [0xA2; 20];
    strict.threshold = 5;
    chain.register(&strict).expect("a usable registration");
    let opened = order(&strict, 1);
    chain.open(ORDER_ID, &opened).expect("opens");

    assert_eq!(
        chain.settle(ORDER_ID, &opened, &strict, &v.payload),
        Err(1601),
        "carried honestly, two of the payload's signers are not in the stored roster"
    );
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &trust(&v), &v.payload),
        Err(2009),
        "carried as a roster the payload does meet, the claim is refused"
    );
    assert!(!chain.order(&ORDER_ID).filled);
}

#[test]
fn the_order_a_settlement_carries_has_to_be_the_one_open() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, expected_price(&v) + 1);
    let cheaper = OrderAccount {
        limit_price_q64: 1,
        ..opened
    };
    assert_eq!(
        chain.settle(ORDER_ID, &cheaper, &registered, &v.payload),
        Err(1409)
    );
    assert!(!chain.order(&ORDER_ID).filled);
}

#[test]
fn a_rotation_changes_which_payloads_verify_without_a_redeployment() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    let strangers: Vec<[u8; 20]> = (1..=5).map(|i| [0xC0 + i; 20]).collect();
    chain
        .manage(
            GENESIS,
            &registered.feed_id,
            Instruction::RotateSigners {
                feed_id: registered.feed_id,
                signers: strangers.clone(),
                threshold: THRESHOLD,
            },
        )
        .expect("the authority rotates");
    let rotated = chain.trust(&registered.feed_id);
    assert_eq!(rotated.signers, strangers);

    assert_eq!(
        chain.settle(ORDER_ID, &opened, &rotated, &v.payload),
        Err(1601),
        "the roster in force refuses the old signers"
    );
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &registered, &v.payload),
        Err(2009),
        "and the roster that was, carried, is not the one in force"
    );

    // Back to the capture's own roster: the order, opened before either
    // rotation, fills under whichever roster is in force.
    chain
        .manage(
            GENESIS,
            &registered.feed_id,
            Instruction::RotateSigners {
                feed_id: registered.feed_id,
                signers: registered.signers.clone(),
                threshold: THRESHOLD,
            },
        )
        .expect("rotates back");
    chain
        .settle(ORDER_ID, &opened, &registered, &v.payload)
        .expect("fills under the roster in force");
}

#[test]
fn a_retired_feed_refuses_a_settlement_as_retired() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    retire(&mut chain, registered.feed_id);
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &registered, &v.payload),
        Err(2007)
    );
}

#[test]
fn a_re_registration_on_the_same_terms_leaves_an_order_settleable() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    retire(&mut chain, registered.feed_id);
    chain.register(&registered).expect("the same terms");
    chain
        .settle(ORDER_ID, &opened, &registered, &v.payload)
        .expect("the order still fills");
}

#[test]
fn a_re_registration_on_other_terms_cannot_fill_an_order_priced_on_the_old_ones() {
    let v = vectors::named("BTC");
    for (label, changed, code) in [
        (
            "another pair",
            FeedTrust {
                base_asset: padded(b"ETH"),
                ..trust(&v)
            },
            1603,
        ),
        (
            "another scale",
            FeedTrust {
                decimals: 6,
                ..trust(&v)
            },
            1407,
        ),
        (
            "a wider window",
            FeedTrust {
                max_age_ms: 5 * MAX_AGE_MS,
                ..trust(&v)
            },
            1408,
        ),
    ] {
        let (mut chain, registered, opened) = open(&v, 1);
        retire(&mut chain, registered.feed_id);
        chain.register(&changed).expect("a usable registration");
        assert_eq!(
            chain.settle(ORDER_ID, &opened, &changed, &v.payload),
            Err(code),
            "{label}"
        );
        assert!(!chain.order(&ORDER_ID).filled, "{label}");
    }
}

#[test]
fn a_trust_for_another_feed_cannot_be_substituted() {
    let v = vectors::named("BTC");
    let (mut chain, _, opened) = open(&v, 1);
    let eth = trust(&vectors::named("ETH"));
    chain.register(&eth).expect("ETH is trusted too");
    assert_eq!(
        chain.settle(ORDER_ID, &opened, &eth, &v.payload),
        Err(1404),
        "the order decides which feed it is settled against"
    );
}

#[test]
fn freshness_is_the_registered_window_and_the_chain_enforces_it() {
    let v = vectors::named("BTC");
    for (label, now, fills) in [
        (
            "the oldest instant still fresh",
            v.timestamp_ms + MAX_AGE_MS,
            true,
        ),
        (
            "the furthest ahead still allowed",
            v.timestamp_ms - MAX_AHEAD_MS,
            true,
        ),
        (
            "one millisecond past the window",
            v.timestamp_ms + MAX_AGE_MS + 1,
            false,
        ),
        (
            "one millisecond further ahead than the tolerance",
            v.timestamp_ms - MAX_AHEAD_MS - 1,
            false,
        ),
    ] {
        let (mut chain, registered, opened) = open(&v, 1);
        chain.now_ms = now;
        let outcome = chain.settle(ORDER_ID, &opened, &registered, &v.payload);
        if fills {
            outcome.unwrap_or_else(|code| panic!("{label} has to fill, got {code}"));
        } else {
            assert_eq!(outcome, Err(OUTSIDE_WINDOW), "{label}");
            assert!(!chain.order(&ORDER_ID).filled, "{label}");
        }
    }
}

#[test]
fn bytes_that_are_not_a_payload_cannot_fill_an_order() {
    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    let code = chain
        .settle(
            ORDER_ID,
            &opened,
            &registered,
            &v.payload[..v.payload.len() / 2],
        )
        .expect_err("refused");
    assert!(
        (1701..=1709).contains(&code),
        "a decoder refusal, got {code}"
    );
}

#[test]
fn a_settlement_needs_an_order_that_was_opened() {
    let v = vectors::named("BTC");
    let mut chain = Chain::administered(v.timestamp_ms);
    let registered = trust(&v);
    chain.register(&registered).expect("registers");
    assert_eq!(
        chain.settle(ORDER_ID, &order(&registered, 1), &registered, &v.payload),
        Err(1401)
    );
}

#[test]
fn a_settlement_to_the_wrong_accounts_is_refused_before_verification() {
    use reference_consumer_pull::{order_address, trust_address};
    use support::chain::PROGRAM;

    let v = vectors::named("BTC");
    let (mut chain, registered, opened) = open(&v, 1);
    let instruction = || Instruction::Settle {
        order_id: ORDER_ID,
        order: opened.clone(),
        trust: registered.clone(),
        payload: v.payload.clone(),
    };
    let order_at = Chain::meta(order_address(&PROGRAM, &ORDER_ID));
    let trust_at = Chain::meta(trust_address(&PROGRAM, &registered.feed_id));
    let elsewhere = Chain::meta(order_address(&PROGRAM, &[0xEE; 32]));
    for (label, accounts, code) in [
        (
            "another order",
            vec![elsewhere.clone(), trust_at.clone()],
            1102,
        ),
        ("another trust", vec![order_at.clone(), elsewhere], 1103),
        ("one account", vec![order_at], 1101),
    ] {
        assert_eq!(chain.run(accounts, instruction()), Err(code), "{label}");
    }
}
