//! A feed's price source as transactions on LEZ v0.3: what a registration
//! refuses, and who may change one. The authority itself is reference consumer
//! B's, and `derivation.rs` holds the two modules identical.

mod support;

use lee_core::account::AccountId;
use reference_consumer_aggregator_read::{source_address, Instruction, PriceSource, RETIRED};
use support::chain::{Chain, AGGREGATOR, GENESIS, PROGRAM};

const STRANGER: [u8; 32] = [0x11; 32];

fn btc() -> PriceSource {
    let mut feed_id = [0u8; 32];
    feed_id[..3].copy_from_slice(b"BTC");
    PriceSource {
        feed_id,
        aggregator: AGGREGATOR,
        base_asset: [1; 32],
        quote_asset: [2; 32],
        max_age_ms: 120_000,
    }
}

#[test]
fn a_registration_refuses_parameters_that_name_nothing_or_bound_nothing() {
    let mut chain = Chain::administered(0);
    for (label, source, code) in [
        (
            "the zero feed",
            PriceSource {
                feed_id: [0; 32],
                ..btc()
            },
            2007,
        ),
        (
            "the zero aggregator",
            PriceSource {
                aggregator: AccountId::new([0; 32]),
                ..btc()
            },
            2008,
        ),
        (
            "a zero window",
            PriceSource {
                max_age_ms: 0,
                ..btc()
            },
            2009,
        ),
        (
            "a window wider than a day",
            PriceSource {
                max_age_ms: 24 * 60 * 60 * 1000 + 1,
                ..btc()
            },
            2010,
        ),
    ] {
        assert_eq!(chain.register(&source), Err(code), "{label}");
    }
    chain.register(&btc()).expect("a usable source");
    assert_eq!(chain.register(&btc()), Err(2004), "once");
}

#[test]
fn only_the_authority_changes_a_source() {
    let mut chain = Chain::administered(0);
    let feed = btc().feed_id;
    assert_eq!(
        chain.manage(
            STRANGER,
            &feed,
            Instruction::RegisterPriceSource { source: btc() }
        ),
        Err(1204)
    );
    chain.register(&btc()).expect("registers");
    for instruction in [
        Instruction::UpdateAggregator {
            feed_id: feed,
            aggregator: AccountId::new([12; 32]),
        },
        Instruction::DeregisterPriceSource { feed_id: feed },
    ] {
        assert_eq!(chain.manage(STRANGER, &feed, instruction), Err(1204));
    }
    assert_eq!(chain.source(&feed), btc());
}

#[test]
fn a_retired_source_can_be_registered_again_and_not_retired_twice() {
    let mut chain = Chain::administered(0);
    let feed = btc().feed_id;
    chain.register(&btc()).expect("registers");
    chain
        .manage(
            GENESIS,
            &feed,
            Instruction::DeregisterPriceSource { feed_id: feed },
        )
        .expect("retires");
    assert_eq!(chain.shard(&source_address(&PROGRAM, &feed)), RETIRED);
    assert_eq!(
        chain.manage(
            GENESIS,
            &feed,
            Instruction::DeregisterPriceSource { feed_id: feed }
        ),
        Err(2006)
    );
    assert_eq!(
        chain.manage(
            GENESIS,
            &feed,
            Instruction::UpdateAggregator {
                feed_id: feed,
                aggregator: AccountId::new([12; 32]),
            }
        ),
        Err(2006)
    );
    chain.register(&btc()).expect("the id is not spent");
}

#[test]
fn following_an_aggregator_refuses_the_zero_one_and_a_feed_never_registered() {
    let mut chain = Chain::administered(0);
    let feed = btc().feed_id;
    assert_eq!(
        chain.manage(
            GENESIS,
            &feed,
            Instruction::UpdateAggregator {
                feed_id: feed,
                aggregator: AccountId::new([12; 32]),
            }
        ),
        Err(2001)
    );
    chain.register(&btc()).expect("registers");
    assert_eq!(
        chain.manage(
            GENESIS,
            &feed,
            Instruction::UpdateAggregator {
                feed_id: feed,
                aggregator: AccountId::new([0; 32]),
            }
        ),
        Err(2008)
    );
}

#[test]
fn a_corrupted_source_shard_is_reported_as_one_not_as_registered() {
    use reference_consumer_aggregator_read::{try_apply, Effect};
    assert_eq!(
        try_apply(Effect::Register(btc()), &[0xFF; 7]).map_err(|r| r.code()),
        Err(2002)
    );
}
