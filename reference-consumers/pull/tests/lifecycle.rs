//! The authority, a feed's trust, and opening an order, as transactions on
//! LEZ 0.4, through LEZ's own executor. Settlement is `settle.rs`.

mod support;

use lee_core::account::AccountId;
use reference_consumer_pull::{
    config_address, padded, trust_address, AuthorityCall, ConfigAccount, FeedTrust, Message,
    OrderAccount, RETIRED,
};
use support::chain::{Chain, EXECUTOR, GENESIS, PROGRAM};

const NEXT: [u8; 32] = [0x5A; 32];
const STRANGER: [u8; 32] = [0x11; 32];
const OWNER: [u8; 32] = [0xA0; 32];
const ORDER_ID: [u8; 32] = [0x0D; 32];

fn btc() -> FeedTrust {
    FeedTrust {
        data_service_id: "redstone-primary-prod".to_owned(),
        feed_id: padded(b"BTC"),
        base_asset: padded(b"BTC"),
        quote_asset: padded(b"USD"),
        decimals: 8,
        max_age_ms: 60_000,
        signers: (1..=5).map(|i| [i; 20]).collect(),
        threshold: 3,
    }
}

fn order_on(trust: &FeedTrust) -> OrderAccount {
    OrderAccount {
        owner: OWNER,
        feed_id: trust.feed_id,
        base_asset: trust.base_asset,
        quote_asset: trust.quote_asset,
        decimals: trust.decimals,
        max_age_ms: trust.max_age_ms,
        limit_price_q64: 1,
        filled: false,
    }
}

fn config(chain: &Chain) -> ConfigAccount {
    borsh::from_slice(&chain.state(&config_address(&PROGRAM))).expect("a config")
}

/// Whether `key` may exercise the authority, asked the way every gated
/// instruction asks: by trying one.
fn administers(chain: &Chain, key: [u8; 32]) -> Result<(), u32> {
    let mut probe = chain.clone();
    let trust = FeedTrust {
        feed_id: padded(b"PROBE"),
        ..btc()
    };
    probe.authority(key, AuthorityCall::RegisterFeedTrust { trust })
}

#[test]
fn the_genesis_key_establishes_the_authority_once() {
    let mut chain = Chain::at(0);
    assert_eq!(
        chain.authority(STRANGER, AuthorityCall::EstablishAuthority),
        Err(1208)
    );
    chain
        .authority(GENESIS, AuthorityCall::EstablishAuthority)
        .expect("the genesis key establishes");
    assert_eq!(
        config(&chain),
        ConfigAccount {
            authority: GENESIS,
            pending: None,
        }
    );
    assert_eq!(administers(&chain, GENESIS), Ok(()));
    assert_eq!(administers(&chain, STRANGER), Err(1204));
    assert_eq!(
        chain.authority(GENESIS, AuthorityCall::EstablishAuthority),
        Err(1206)
    );
}

#[test]
fn a_build_with_no_genesis_key_cannot_be_established_by_anyone() {
    let mut chain = Chain::at(0);
    chain.genesis = [0; 32];
    assert_eq!(
        chain.authority(GENESIS, AuthorityCall::EstablishAuthority),
        Err(1205)
    );
}

#[test]
fn an_unsigned_authority_is_refused() {
    let mut chain = Chain::administered(0);
    assert_eq!(
        chain.send(
            AccountId::new(GENESIS),
            &Message::Authority(AuthorityCall::NominateAuthority { nominee: NEXT }),
            &[],
            &[config_address(&PROGRAM)],
        ),
        Err(1203)
    );
}

#[test]
fn nothing_is_administered_before_the_authority_is_established() {
    assert_eq!(administers(&Chain::at(0), GENESIS), Err(1201));
}

#[test]
fn a_handover_takes_two_transactions_and_two_signers() {
    let mut chain = Chain::administered(0);
    assert_eq!(
        chain.authority(STRANGER, AuthorityCall::NominateAuthority { nominee: NEXT }),
        Err(1204)
    );
    assert_eq!(
        chain.authority(
            GENESIS,
            AuthorityCall::NominateAuthority { nominee: [0; 32] }
        ),
        Err(1209)
    );
    assert_eq!(
        chain.authority(NEXT, AuthorityCall::AcceptAuthority),
        Err(1210)
    );
    chain
        .authority(GENESIS, AuthorityCall::NominateAuthority { nominee: NEXT })
        .expect("nominates");
    assert_eq!(administers(&chain, NEXT), Err(1204), "not yet");
    assert_eq!(
        chain.authority(STRANGER, AuthorityCall::AcceptAuthority),
        Err(1211)
    );
    chain
        .authority(NEXT, AuthorityCall::AcceptAuthority)
        .expect("the nominee accepts");
    assert_eq!(administers(&chain, NEXT), Ok(()));
    assert_eq!(
        administers(&chain, GENESIS),
        Err(1204),
        "the outgoing keeps nothing"
    );
}

#[test]
fn a_registration_stores_the_whole_configuration() {
    let mut chain = Chain::administered(0);
    chain.register(&btc()).expect("a usable registration");
    assert_eq!(chain.trust(&btc().feed_id), btc());
    assert_eq!(chain.register(&btc()), Err(2001), "once");
}

#[test]
fn a_registration_refuses_what_would_never_verify() {
    let mut chain = Chain::administered(0);
    let unreachable = FeedTrust {
        threshold: 6,
        ..btc()
    };
    let code = chain.register(&unreachable).expect_err("refused");
    assert!(
        (1501..=1511).contains(&code),
        "a configuration refusal, got {code}"
    );
    let labelled = FeedTrust {
        data_service_id: "x".repeat(65),
        ..btc()
    };
    assert_eq!(chain.register(&labelled), Err(2008));
    assert!(
        chain
            .state(&trust_address(&PROGRAM, &btc().feed_id))
            .is_empty(),
        "nothing registered"
    );
}

#[test]
fn only_the_authority_changes_a_feeds_trust() {
    let mut chain = Chain::administered(0);
    let feed = btc().feed_id;
    assert_eq!(
        chain.authority(STRANGER, AuthorityCall::RegisterFeedTrust { trust: btc() }),
        Err(1204)
    );
    chain.register(&btc()).expect("registers");
    for instruction in [
        AuthorityCall::RotateSigners {
            feed_id: feed,
            signers: vec![[9; 20]],
            threshold: 1,
        },
        AuthorityCall::DeregisterFeedTrust { feed_id: feed },
    ] {
        assert_eq!(chain.authority(STRANGER, instruction), Err(1204));
    }
    assert_eq!(chain.trust(&feed), btc());
}

#[test]
fn a_rotation_replaces_the_set_and_the_threshold_and_nothing_else() {
    let mut chain = Chain::administered(0);
    let feed = btc().feed_id;
    chain.register(&btc()).expect("registers");
    let set: Vec<[u8; 20]> = (1..=4).map(|i| [0x80 + i; 20]).collect();
    chain
        .authority(
            GENESIS,
            AuthorityCall::RotateSigners {
                feed_id: feed,
                signers: set.clone(),
                threshold: 4,
            },
        )
        .expect("a usable rotation");
    assert_eq!(
        chain.trust(&feed),
        FeedTrust {
            signers: set,
            threshold: 4,
            ..btc()
        }
    );
    let code = chain
        .authority(
            GENESIS,
            AuthorityCall::RotateSigners {
                feed_id: feed,
                signers: vec![[1; 20]],
                threshold: 2,
            },
        )
        .expect_err("a set its threshold cannot meet");
    assert!((1501..=1511).contains(&code), "got {code}");
}

#[test]
fn a_feed_id_survives_being_retired() {
    let mut chain = Chain::administered(0);
    let feed = btc().feed_id;
    chain.register(&btc()).expect("registers");
    chain
        .authority(
            GENESIS,
            AuthorityCall::DeregisterFeedTrust { feed_id: feed },
        )
        .expect("retires");
    assert_eq!(chain.state(&trust_address(&PROGRAM, &feed)), RETIRED);
    assert_eq!(
        chain.authority(
            GENESIS,
            AuthorityCall::DeregisterFeedTrust { feed_id: feed }
        ),
        Err(2007),
        "not twice"
    );
    let again = FeedTrust {
        threshold: 2,
        ..btc()
    };
    chain.register(&again).expect("the id is not spent");
    assert_eq!(chain.trust(&feed), again);
}

#[test]
fn a_trust_instruction_names_its_account_by_the_feed() {
    // The config derives the trust's address from the id the call names, so
    // a call naming ETH reaches ETH's trust, where nothing is registered, and
    // BTC's is untouched.
    let mut chain = Chain::administered(0);
    chain.register(&btc()).expect("registers");
    let eth = padded(b"ETH");
    assert_eq!(
        chain.authority(GENESIS, AuthorityCall::DeregisterFeedTrust { feed_id: eth }),
        Err(2003),
        "ETH was never registered"
    );
    assert_eq!(chain.trust(&btc().feed_id), btc());
}

#[test]
fn an_order_records_its_owner_and_its_terms() {
    let mut chain = Chain::administered(0);
    chain.register(&btc()).expect("registers");
    chain.open(ORDER_ID, &order_on(&btc())).expect("opens");
    assert_eq!(chain.order(&ORDER_ID), order_on(&btc()));
    assert_eq!(
        chain.open(ORDER_ID, &order_on(&btc())),
        Err(1302),
        "an id is spent once"
    );
}

#[test]
fn an_order_is_refused_unless_its_owner_signs() {
    use reference_consumer_pull::order_address;

    let mut chain = Chain::administered(0);
    chain.register(&btc()).expect("registers");
    let order = order_on(&btc());
    // The owner's account exists, and the transaction is sent to its actor,
    // but the owner did not sign it.
    chain
        .open([0x0C; 32], &order)
        .expect("the owner opens one order");
    assert_eq!(
        chain.send(
            AccountId::new(OWNER),
            &Message::OpenOrder {
                order_id: ORDER_ID,
                feed_id: order.feed_id,
                base_asset: order.base_asset,
                quote_asset: order.quote_asset,
                decimals: order.decimals,
                max_age_ms: order.max_age_ms,
                limit_price_q64: order.limit_price_q64,
            },
            &[],
            &[
                trust_address(&PROGRAM, &order.feed_id),
                order_address(&PROGRAM, &ORDER_ID),
            ],
        ),
        Err(1301)
    );
}

#[test]
fn an_order_is_refused_against_a_registration_it_would_not_mean() {
    let mut chain = Chain::administered(0);
    chain.register(&btc()).expect("registers");
    for (label, order, code) in [
        (
            "a pair the owner did not expect",
            OrderAccount {
                base_asset: padded(b"ETH"),
                ..order_on(&btc())
            },
            1304,
        ),
        (
            "a scale the registration does not use",
            OrderAccount {
                decimals: 6,
                ..order_on(&btc())
            },
            1307,
        ),
        (
            "a window the registration does not allow",
            OrderAccount {
                max_age_ms: 1,
                ..order_on(&btc())
            },
            1307,
        ),
        (
            // Its trust account does not exist, so LEZ does not admit it and
            // the offer is never delivered.
            "a feed nobody registered",
            OrderAccount {
                feed_id: padded(b"ETH"),
                ..order_on(&btc())
            },
            EXECUTOR,
        ),
    ] {
        assert_eq!(chain.open(ORDER_ID, &order), Err(code), "{label}");
    }
    assert!(
        chain
            .state(&reference_consumer_pull::order_address(&PROGRAM, &ORDER_ID))
            .is_empty(),
        "nothing opened"
    );
}
