//! Retiring a feed, and registering the same id again afterwards.
//!
//! The round trip is the point. A feed's address is its id's (ADR 33), so if a
//! retired account could not hold a new registration, retiring `BTC` once would
//! spend the id for the life of the deployment. On v0.3 a retirement writes
//! [`RETIRED`] to the feed's shard: a shard cannot be handed back, and the
//! marker is what tells a retired feed from one never registered.

mod support;

use aggregator_program::address::{feed_account_id, price_account_id};
use aggregator_program::publish::{NO_CONFIDENCE_INTERVAL, REDSTONE_SOURCE_ID};
use aggregator_program::{FeedAccount, Instruction, RETIRED};
use kanon_idl::OraclePriceAccount;
use lee_core::account::AccountId;
use support::chain::{Chain, GENESIS, PROGRAM};

fn feed_id(name: &[u8]) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..name.len()].copy_from_slice(name);
    id
}

fn feed(name: &[u8], set: u8, threshold: u8) -> FeedAccount {
    FeedAccount {
        feed_id: feed_id(name),
        base_asset: [0xB7; 32],
        quote_asset: [0x05; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: (1..=set).map(|i| [i; 20]).collect(),
        threshold,
        paused: false,
    }
}

fn retire(chain: &mut Chain, id: [u8; 32]) -> Result<(), u32> {
    chain.manage(GENESIS, &id, Instruction::DeregisterFeed { feed_id: id })
}

/// A chain holding `name`, registered and then retired.
fn retired(name: &[u8]) -> Chain {
    let mut chain = Chain::administered(0);
    chain
        .register(GENESIS, &feed(name, 5, 3))
        .expect("registers");
    retire(&mut chain, feed_id(name)).expect("retires");
    chain
}

/// Puts a published price for `base`/`quote` in `name`'s price account, as a
/// submission would have left it.
fn publish(chain: &mut Chain, name: &[u8], base: [u8; 32], quote: [u8; 32]) {
    let at = feed_account_id(&PROGRAM, &feed_id(name));
    let published = OraclePriceAccount {
        base_asset: AccountId::new(base),
        quote_asset: AccountId::new(quote),
        price: 1,
        timestamp: 1_700_000_000_000,
        source_id: REDSTONE_SOURCE_ID,
        confidence_interval: NO_CONFIDENCE_INTERVAL,
    };
    chain.set(
        price_account_id(&PROGRAM, &at),
        borsh::to_vec(&published).expect("encodes"),
    );
}

#[test]
fn a_feed_id_survives_being_retired() {
    let id = feed_id(b"BTC");
    let mut chain = retired(b"BTC");
    assert_eq!(chain.shard(&feed_account_id(&PROGRAM, &id)), RETIRED);

    let again = feed(b"BTC", 3, 2);
    chain
        .register(GENESIS, &again)
        .expect("the id is not spent");
    assert_eq!(chain.feed(&id), again, "the second registration is its own");
}

#[test]
fn a_retired_feed_cannot_be_managed_or_retired_again() {
    let id = feed_id(b"ETH");
    let mut chain = retired(b"ETH");
    assert_eq!(retire(&mut chain, id), Err(106));
    assert_eq!(
        chain.manage(GENESIS, &id, Instruction::PauseFeed { feed_id: id }),
        Err(106)
    );
}

#[test]
fn a_retirement_leaves_the_price_account_alone() {
    let id = feed_id(b"BTC");
    let mut chain = Chain::administered(0);
    chain
        .register(GENESIS, &feed(b"BTC", 5, 3))
        .expect("registers");
    publish(&mut chain, b"BTC", [0xB7; 32], [0x05; 32]);
    let price = price_account_id(&PROGRAM, &feed_account_id(&PROGRAM, &id));
    let before = chain.shard(&price);
    retire(&mut chain, id).expect("retires");
    assert_eq!(chain.shard(&price), before, "the last price stays readable");
}

#[test]
fn a_feed_id_may_not_change_its_pair_once_it_has_published() {
    // A retirement leaves the price account alone, so a re-registration under
    // a new pair would produce a feed whose every submission answers 701.
    // Refused at the registration, where the operator can still act on it.
    let mut chain = retired(b"BTC");
    publish(&mut chain, b"BTC", [0xB7; 32], [0x05; 32]);
    let repointed = FeedAccount {
        base_asset: [0xEE; 32],
        ..feed(b"BTC", 3, 2)
    };
    assert_eq!(chain.register(GENESIS, &repointed), Err(903));
    assert_eq!(
        chain.shard(&feed_account_id(&PROGRAM, &feed_id(b"BTC"))),
        RETIRED,
        "a refused registration writes nothing"
    );
}

#[test]
fn the_same_pair_re_registers_after_a_retirement() {
    let mut chain = retired(b"ETH");
    publish(&mut chain, b"ETH", [0xB7; 32], [0x05; 32]);
    chain
        .register(GENESIS, &feed(b"ETH", 3, 2))
        .expect("the same pair is not a change");
}

#[test]
fn a_retired_feed_refuses_submissions_as_retired() {
    // Its own cause: "you deregistered this" rather than "never registered".
    use verifier_core::test_support;

    let mut chain = retired(b"BTC");
    let keys: Vec<_> = (1..=3u8).map(test_support::signing_key).collect();
    let claimed = FeedAccount {
        signers: keys.iter().map(|k| test_support::address_of(k).0).collect(),
        ..feed(b"BTC", 5, 3)
    };
    let now = 1_700_000_000_000u64;
    let mut builder = test_support::PayloadBuilder::default();
    for key in &keys {
        builder = builder.signed_package(key, &[(b"BTC", &100u32.to_be_bytes())], now);
    }
    chain.now_ms = now;
    let at = feed_account_id(&PROGRAM, &claimed.feed_id);
    assert_eq!(
        chain.run(
            vec![
                Chain::meta(at),
                Chain::meta(price_account_id(&PROGRAM, &at))
            ],
            Instruction::SubmitPrice {
                registration: claimed,
                payload: builder.build(),
            },
            &GENESIS,
        ),
        Err(106)
    );
}
