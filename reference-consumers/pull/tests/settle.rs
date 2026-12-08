//! Settlement end to end on LEZ 0.4, over payloads from the committed RedStone
//! capture.
//!
//! What this file owns is the seam, not the verification. Whether a median is
//! right or a threshold is counted correctly belongs to `verifier-core`. Here the
//! questions are the ones only a program can answer: does a real payload move
//! real account state, does a rotation change what verifies, is the roster
//! always the consumer's own, and does every refusal leave the order where it
//! was.
//!
//! Every case runs through `support::Chain`: LEZ's own executor delivering the
//! settlement to the order, the verification to the trust and the fill back,
//! then the chain's timestamp window.

mod support;

use pull_lib::verifier_core::value::median;
use pull_lib::MAX_AHEAD_MS;
use reference_consumer_pull::{padded, AuthorityCall, FeedTrust, OrderAccount};
use support::chain::{Chain, EXECUTOR, GENESIS, OUTSIDE_WINDOW};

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
        .authority(
            GENESIS,
            AuthorityCall::DeregisterFeedTrust { feed_id: feed },
        )
        .expect("the authority retires it");
}

#[test]
fn a_captured_payload_fills_an_order_the_market_has_reached() {
    for v in vectors::all() {
        let (mut chain, registered, opened) = open(&v, expected_price(&v));
        chain
            .settle(ORDER_ID, &v.payload)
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
    let (mut chain, _registered, _opened) = open(&v, 1);
    chain.settle(ORDER_ID, &v.payload).expect("the first fill");
    assert!(chain.order(&ORDER_ID).filled);
    assert_eq!(chain.settle(ORDER_ID, &v.payload), Err(1403));
}

#[test]
fn the_limit_is_reached_at_the_price_and_not_past_it() {
    let v = vectors::named("BTC");
    let price = expected_price(&v);
    let (mut chain, _registered, _above) = open(&v, price + 1);
    assert_eq!(chain.settle(ORDER_ID, &v.payload), Err(1406));
    assert!(
        !chain.order(&ORDER_ID).filled,
        "a refusal leaves the order open"
    );

    let (mut chain, _registered, _at) = open(&v, price);
    chain
        .settle(ORDER_ID, &v.payload)
        .expect("a limit equal to the price fills");
}

#[test]
fn only_the_consumers_own_roster_is_ever_verified_against() {
    // SEC2 on 0.4. The trust's own actor verifies, against the roster it
    // holds; a settlement names no roster, so there is nothing to claim.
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
        chain.settle(ORDER_ID, &v.payload),
        Err(1601),
        "two of the payload's signers are not in the stored roster"
    );
    assert!(!chain.order(&ORDER_ID).filled);
}

#[test]
fn a_rotation_changes_which_payloads_verify_without_a_redeployment() {
    let v = vectors::named("BTC");
    let (mut chain, registered, _opened) = open(&v, 1);
    let strangers: Vec<[u8; 20]> = (1..=5).map(|i| [0xC0 + i; 20]).collect();
    chain
        .authority(
            GENESIS,
            AuthorityCall::RotateSigners {
                feed_id: registered.feed_id,
                signers: strangers.clone(),
                threshold: THRESHOLD,
            },
        )
        .expect("the authority rotates");
    let rotated = chain.trust(&registered.feed_id);
    assert_eq!(rotated.signers, strangers);

    assert_eq!(
        chain.settle(ORDER_ID, &v.payload),
        Err(1601),
        "the roster in force refuses the old signers"
    );

    // Back to the capture's own roster: the order, opened before either
    // rotation, fills under whichever roster is in force.
    chain
        .authority(
            GENESIS,
            AuthorityCall::RotateSigners {
                feed_id: registered.feed_id,
                signers: registered.signers.clone(),
                threshold: THRESHOLD,
            },
        )
        .expect("rotates back");
    chain
        .settle(ORDER_ID, &v.payload)
        .expect("fills under the roster in force");
}

#[test]
fn a_retired_feed_refuses_a_settlement_as_retired() {
    let v = vectors::named("BTC");
    let (mut chain, registered, _opened) = open(&v, 1);
    retire(&mut chain, registered.feed_id);
    assert_eq!(chain.settle(ORDER_ID, &v.payload), Err(2007));
}

#[test]
fn a_re_registration_on_the_same_terms_leaves_an_order_settleable() {
    let v = vectors::named("BTC");
    let (mut chain, registered, _opened) = open(&v, 1);
    retire(&mut chain, registered.feed_id);
    chain.register(&registered).expect("the same terms");
    chain
        .settle(ORDER_ID, &v.payload)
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
        let (mut chain, registered, _opened) = open(&v, 1);
        retire(&mut chain, registered.feed_id);
        chain.register(&changed).expect("a usable registration");
        assert_eq!(chain.settle(ORDER_ID, &v.payload), Err(code), "{label}");
        assert!(!chain.order(&ORDER_ID).filled, "{label}");
    }
}

#[test]
fn a_trust_for_another_feed_cannot_be_substituted() {
    // The order sends its settlement to its own feed's trust, so a caller
    // that offers ETH's -- declaring it in BTC's place -- has the transaction
    // refused, and the order fills only through BTC's.
    use reference_consumer_pull::{order_address, trust_address, Message};
    use support::chain::PROGRAM;

    let v = vectors::named("BTC");
    let (mut chain, _, _opened) = open(&v, 1);
    let eth = trust(&vectors::named("ETH"));
    chain.register(&eth).expect("ETH is trusted too");
    assert_eq!(
        chain.send(
            order_address(&PROGRAM, &ORDER_ID),
            &Message::Settle {
                order_id: ORDER_ID,
                payload: v.payload.clone(),
            },
            &[],
            &[trust_address(&PROGRAM, &eth.feed_id)],
        ),
        Err(EXECUTOR),
        "the order decides which feed it is settled against"
    );
    assert!(!chain.order(&ORDER_ID).filled);
    chain
        .settle(ORDER_ID, &v.payload)
        .expect("fills through its own feed's trust");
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
        let (mut chain, _registered, _opened) = open(&v, 1);
        chain.now_ms = now;
        let outcome = chain.settle(ORDER_ID, &v.payload);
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
    let (mut chain, _, _) = open(&v, 1);
    let code = chain
        .settle(ORDER_ID, &v.payload[..v.payload.len() / 2])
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
    // The order account does not exist, so LEZ does not admit it and the
    // settlement is never delivered. 1401 remains for an order account that
    // exists with nothing of this program's on it.
    assert_eq!(chain.settle(ORDER_ID, &v.payload), Err(EXECUTOR));
    chain.set(
        reference_consumer_pull::order_address(&support::chain::PROGRAM, &ORDER_ID),
        Vec::new(),
    );
    assert_eq!(chain.settle(ORDER_ID, &v.payload), Err(1401));
}

#[test]
fn a_settlement_must_name_the_order_it_is_sent_to_and_declare_its_trust() {
    use reference_consumer_pull::{order_address, trust_address, Message};
    use support::chain::PROGRAM;

    let v = vectors::named("BTC");
    let (mut chain, registered, _) = open(&v, 1);
    let order_at = order_address(&PROGRAM, &ORDER_ID);
    let trust_at = trust_address(&PROGRAM, &registered.feed_id);
    let settle = |order_id| Message::Settle {
        order_id,
        payload: v.payload.clone(),
    };
    assert_eq!(
        chain.send(order_at, &settle([0xEE; 32]), &[], &[trust_at]),
        Err(1107),
        "another order's id"
    );
    assert_eq!(
        chain.send(order_at, &settle(ORDER_ID), &[], &[]),
        Err(EXECUTOR),
        "the trust left undeclared"
    );
    assert!(!chain.order(&ORDER_ID).filled);
}

// ---------------------------------------------------------------------------
// The refusals S3 names, inside the consumer (iftech/qa-audits#77, #78).
//
// `verifier-core` and the push path test each of these; S3 asks for them
// through the pull reference consumer too, "not just as a unit test of the
// verification function". No capture is short of a threshold or carries a zero
// or negative price, so these payloads are signed with test keys, and the
// consumer's trust holds those keys' addresses.
// ---------------------------------------------------------------------------

mod signed {
    use pull_lib::verifier_core::test_support::{address_of, signing_key, PayloadBuilder};
    use reference_consumer_pull::{padded, FeedTrust};

    pub const AT_MS: u64 = 1_789_384_820_000;
    /// Five signers, as `redstone-primary-prod` has.
    pub const SEEDS: [u8; 5] = [11, 12, 13, 14, 15];

    /// 100,000.00000000 at eight decimals, as a 32-byte value.
    pub fn price() -> [u8; 32] {
        value(100_000 * 100_000_000)
    }

    pub fn value(v: u128) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[16..].copy_from_slice(&v.to_be_bytes());
        out
    }

    pub fn trust(threshold: u8) -> FeedTrust {
        FeedTrust {
            data_service_id: super::SERVICE.to_owned(),
            feed_id: padded(b"BTC"),
            base_asset: padded(b"BTC"),
            quote_asset: padded(b"USD"),
            decimals: super::DECIMALS,
            max_age_ms: super::MAX_AGE_MS,
            signers: SEEDS
                .iter()
                .map(|&s| address_of(&signing_key(s)).0)
                .collect(),
            threshold,
        }
    }

    /// A payload signed by the first `count` signers, each reporting `value`.
    pub fn payload(count: usize, value: [u8; 32]) -> Vec<u8> {
        SEEDS[..count]
            .iter()
            .fold(PayloadBuilder::default(), |builder, &seed| {
                builder.signed_package(&signing_key(seed), &[(b"BTC", &value)], AT_MS)
            })
            .build()
    }

    /// As [`payload`], with one more package whose signature is not one.
    pub fn with_a_corrupt_signature(count: usize) -> Vec<u8> {
        SEEDS[..count]
            .iter()
            .fold(PayloadBuilder::default(), |builder, &seed| {
                builder.signed_package(&signing_key(seed), &[(b"BTC", &price())], AT_MS)
            })
            .opaque_package(&[(b"BTC", &price())], AT_MS, 0x07)
            .build()
    }
}

/// A chain at `signed::AT_MS` with the test roster trusted at `threshold`, and
/// an order that fills at any price.
fn open_signed(threshold: u8) -> (Chain, OrderAccount) {
    let mut chain = Chain::administered(signed::AT_MS);
    let registered = signed::trust(threshold);
    chain.register(&registered).expect("a usable registration");
    let opened = order(&registered, 1);
    chain.open(ORDER_ID, &opened).expect("the order opens");
    (chain, opened)
}

#[test]
fn a_payload_one_signer_short_of_the_threshold_is_refused_as_1602() {
    // M-1 of a 3-of-5 roster: every signature real and authorised, one too few.
    let (mut chain, opened) = open_signed(3);
    assert_eq!(
        chain.settle(ORDER_ID, &signed::payload(2, signed::price())),
        Err(1602),
        "ThresholdNotMet is 1602"
    );
    assert_eq!(
        chain.order(&ORDER_ID),
        opened,
        "a refusal leaves the order open"
    );
}

#[test]
fn a_payload_exactly_at_the_threshold_fills() {
    // The boundary's other side, so the case above is the threshold and not
    // something else about a short payload.
    let (mut chain, opened) = open_signed(3);
    chain
        .settle(ORDER_ID, &signed::payload(3, signed::price()))
        .expect("three of a 3-of-5 roster fill");
    assert_eq!(
        chain.order(&ORDER_ID),
        OrderAccount {
            filled: true,
            ..opened
        }
    );
}

#[test]
fn a_payload_with_a_signature_that_does_not_recover_is_refused_as_18xx() {
    // Three good signatures meet the threshold on their own; the fourth package's
    // signature is not one. ADR 15: a bad signature refuses the payload rather
    // than being skipped, so it is 18xx and not a fill.
    let (mut chain, opened) = open_signed(3);
    let refused = chain.settle(ORDER_ID, &signed::with_a_corrupt_signature(3));
    assert!(
        matches!(refused, Err(1801..=1803)),
        "an invalid signature is the 1800 block, got {refused:?}"
    );
    assert_eq!(
        chain.order(&ORDER_ID),
        opened,
        "a refusal leaves the order open"
    );
}

#[test]
fn a_zero_price_is_refused_as_1606() {
    let (mut chain, opened) = open_signed(3);
    assert_eq!(
        chain.settle(ORDER_ID, &signed::payload(5, signed::value(0))),
        Err(1606),
        "ValueOutOfRange is 1606"
    );
    assert_eq!(
        chain.order(&ORDER_ID),
        opened,
        "a refusal leaves the order open"
    );
}

#[test]
fn a_negative_price_is_refused_as_1606() {
    // An unsigned field read as int256: the top bit set is the only thing a
    // negative price can look like, and -1 is all ones.
    let (mut chain, opened) = open_signed(3);
    assert_eq!(
        chain.settle(ORDER_ID, &signed::payload(5, [0xFF; 32])),
        Err(1606),
        "ValueOutOfRange is 1606"
    );
    assert_eq!(
        chain.order(&ORDER_ID),
        opened,
        "a refusal leaves the order open"
    );
}
