//! What each change emits, as LEZ 0.4's executor returns it: the event, from
//! which actor, in what order, and nothing from a refused delivery.

mod support;
#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use aggregator_program::address::{admin_config_id, feed_account_id, price_account_id};
use aggregator_program::event::{
    AdminAccepted, AdminInitialised, AdminNominated, AdminRevoked, Event, FeedDeregistered,
    FeedPaused, FeedRegistered, FeedUnpaused, PricePublished, SignerSetUpdated,
};
use aggregator_program::{AdminCall, FeedAccount};
use borsh::BorshDeserialize;
use kanon_idl::OraclePriceAccount;
use lee_core::account::{AccountId, Actor};
use support::chain::{Chain, GENESIS, PROGRAM};

const NEXT: [u8; 32] = [0x5A; 32];
const STRANGER: [u8; 32] = [0x11; 32];

fn feed_id(name: &[u8]) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..name.len()].copy_from_slice(name);
    id
}

fn feed(name: &[u8]) -> FeedAccount {
    FeedAccount {
        feed_id: feed_id(name),
        base_asset: [0xB7; 32],
        quote_asset: [0x05; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: (1..=5).map(|i| [i; 20]).collect(),
        threshold: 3,
        paused: false,
    }
}

/// The last delivery's only event, decoded as `E`, and the actor that
/// emitted it. Fails on any other count or selector.
fn the_one<E: Event + BorshDeserialize>(chain: &Chain) -> (Actor, E) {
    let [(actor, event)] = chain.events.as_slice() else {
        panic!("expected one event, got {}", chain.events.len());
    };
    assert_eq!(event.selector, E::SELECTOR, "expected {}", E::NAME);
    (
        *actor,
        E::try_from_slice(&event.data).expect("the event decodes"),
    )
}

fn actor(account: AccountId) -> Actor {
    Actor::new(account, PROGRAM)
}

#[test]
fn a_submission_emits_the_price_it_published_from_the_price_account() {
    for v in vectors::all() {
        let mut stored = feed(v.feed_id.as_bytes());
        stored.signers = v.signers.iter().map(|s| s.0).collect();
        let feed = feed_account_id(&PROGRAM, &stored.feed_id);
        let price = price_account_id(&PROGRAM, &feed);
        let mut chain = Chain::at(v.timestamp_ms);
        chain.set(feed, borsh::to_vec(&stored).expect("encodes"));

        chain.submit(&stored.feed_id, &v.payload).expect("accepted");

        let (from, event) = the_one::<PricePublished>(&chain);
        assert_eq!(from, actor(price), "{}", v.feed_id);
        assert_eq!(event.feed, *feed.value());
        let written =
            OraclePriceAccount::try_from_slice(&chain.state(&price)).expect("a price account");
        assert_eq!(event.price, written, "the event is what was written");
    }
}

#[test]
fn a_registration_emits_the_registration_from_the_feed() {
    let mut chain = Chain::administered(0);
    let btc = feed(b"BTC");
    chain.register(GENESIS, &btc).expect("registers");

    let (from, event) = the_one::<FeedRegistered>(&chain);
    assert_eq!(from, actor(feed_account_id(&PROGRAM, &btc.feed_id)));
    assert_eq!(event.registration, btc);
}

#[test]
fn each_feed_change_emits_its_event_from_the_feed() {
    let mut chain = Chain::administered(0);
    let btc = feed(b"BTC");
    let id = btc.feed_id;
    chain.register(GENESIS, &btc).expect("registers");
    let at_feed = actor(feed_account_id(&PROGRAM, &id));
    let signers: Vec<[u8; 20]> = (1..=4).map(|i| [0x80 + i; 20]).collect();

    chain
        .admin(
            GENESIS,
            AdminCall::UpdateSignerSet {
                feed_id: id,
                signers: signers.clone(),
                threshold: 2,
            },
        )
        .expect("rotates");
    assert_eq!(
        the_one::<SignerSetUpdated>(&chain),
        (
            at_feed,
            SignerSetUpdated {
                feed_id: id,
                signers,
                threshold: 2
            }
        )
    );

    chain
        .admin(GENESIS, AdminCall::PauseFeed { feed_id: id })
        .expect("pauses");
    assert_eq!(
        the_one::<FeedPaused>(&chain),
        (at_feed, FeedPaused { feed_id: id })
    );

    chain
        .admin(GENESIS, AdminCall::UnpauseFeed { feed_id: id })
        .expect("unpauses");
    assert_eq!(
        the_one::<FeedUnpaused>(&chain),
        (at_feed, FeedUnpaused { feed_id: id })
    );

    chain
        .admin(GENESIS, AdminCall::DeregisterFeed { feed_id: id })
        .expect("retires");
    assert_eq!(
        the_one::<FeedDeregistered>(&chain),
        (at_feed, FeedDeregistered { feed_id: id })
    );
}

#[test]
fn each_move_of_the_authority_emits_its_event_from_the_admin_config() {
    let config = actor(admin_config_id(&PROGRAM));

    let mut chain = Chain::at(0);
    chain
        .admin(GENESIS, AdminCall::InitialiseAdmin)
        .expect("initialises");
    assert_eq!(
        the_one::<AdminInitialised>(&chain),
        (config, AdminInitialised { admin: GENESIS })
    );

    chain
        .admin(GENESIS, AdminCall::NominateAdmin { new_admin: NEXT })
        .expect("nominates");
    assert_eq!(
        the_one::<AdminNominated>(&chain),
        (
            config,
            AdminNominated {
                admin: GENESIS,
                nominee: NEXT
            }
        )
    );

    chain.admin(NEXT, AdminCall::AcceptAdmin).expect("accepts");
    assert_eq!(
        the_one::<AdminAccepted>(&chain),
        (config, AdminAccepted { admin: NEXT })
    );

    chain.admin(NEXT, AdminCall::RevokeAdmin).expect("revokes");
    assert_eq!(
        the_one::<AdminRevoked>(&chain),
        (config, AdminRevoked { admin: NEXT })
    );
}

#[test]
fn a_refused_change_emits_nothing() {
    // What LEZ does with a failed transaction's events, held so a reader of
    // these tests does not expect a refusal to be indexed: the stranger's
    // registration gets as far as the admin config before it is refused.
    let mut chain = Chain::administered(0);
    chain.register(GENESIS, &feed(b"BTC")).expect("registers");
    assert!(!chain.events.is_empty());

    assert!(chain.register(STRANGER, &feed(b"ETH")).is_err());
    assert_eq!(chain.events.len(), 0);
}

#[test]
fn a_registration_that_also_checks_its_price_account_emits_once() {
    // A re-registration sends `PairIs` to the feed's existing price account,
    // which writes nothing and so says nothing.
    let mut chain = Chain::administered(0);
    let btc = feed(b"BTC");
    chain.register(GENESIS, &btc).expect("registers");
    chain
        .admin(
            GENESIS,
            AdminCall::DeregisterFeed {
                feed_id: btc.feed_id,
            },
        )
        .expect("retires");
    chain.register(GENESIS, &btc).expect("registers again");
    the_one::<FeedRegistered>(&chain);
}
