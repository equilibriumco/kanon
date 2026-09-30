//! Rotation, pausing and unpausing, as transactions on LEZ v0.3, from a feed
//! that was really registered.
//!
//! The unit tests in `program.rs` cover what each account's `apply` decides.

mod support;

use aggregator_program::{FeedAccount, Instruction};
use support::chain::{Chain, GENESIS};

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

fn rotated(n: u8) -> Vec<[u8; 20]> {
    (1..=n).map(|i| [0x80 + i; 20]).collect()
}

fn registered(names: &[&[u8]]) -> Chain {
    let mut chain = Chain::administered(0);
    for name in names {
        chain.register(GENESIS, &feed(name)).expect("a usable feed");
    }
    chain
}

fn rotate(id: [u8; 32], signers: Vec<[u8; 20]>, threshold: u8) -> Instruction {
    Instruction::UpdateSignerSet {
        feed_id: id,
        signers,
        threshold,
    }
}

#[test]
fn the_rotated_feed_verifies_against_the_new_set() {
    let id = feed_id(b"ETH");
    let mut chain = registered(&[b"ETH"]);
    chain
        .manage(GENESIS, &id, rotate(id, rotated(4), 3))
        .expect("a usable set");

    let stored = chain.feed(&id);
    let addresses = stored.signer_addresses();
    let config = stored.config(&addresses).expect("configures");
    assert_eq!(config.threshold(), 3);
    assert_eq!(config.signers().len(), 4);
    assert_eq!(
        config.feed_id(),
        &id,
        "the feed it rotated is the feed it was"
    );
    assert_eq!(
        FeedAccount {
            signers: stored.signers.clone(),
            threshold: stored.threshold,
            ..feed(b"ETH")
        },
        stored,
        "a rotation moves the set and the threshold and nothing else"
    );
}

#[test]
fn rotating_one_feed_leaves_another_alone() {
    let (btc, eth) = (feed_id(b"BTC"), feed_id(b"ETH"));
    let mut chain = registered(&[b"BTC", b"ETH"]);
    chain
        .manage(GENESIS, &btc, rotate(btc, rotated(5), 4))
        .expect("a usable set");
    assert_eq!(chain.feed(&eth), feed(b"ETH"));
}

#[test]
fn a_registered_feed_cannot_be_rotated_under_another_id() {
    // Plan derives the account from the id it is given, so naming BTC's account
    // with ETH's id is an account refusal before anything is read.
    let (btc, eth) = (feed_id(b"BTC"), feed_id(b"ETH"));
    let mut chain = registered(&[b"BTC"]);
    assert_eq!(
        chain.manage(GENESIS, &btc, rotate(eth, rotated(5), 3)),
        Err(109)
    );
}

#[test]
fn an_unusable_set_is_refused_and_writes_nothing() {
    let btc = feed_id(b"BTC");
    let mut chain = registered(&[b"BTC"]);
    let code = chain
        .manage(GENESIS, &btc, rotate(btc, rotated(2), 3))
        .expect_err("two signers cannot meet three");
    assert!(
        (300..400).contains(&code),
        "a configuration refusal, got {code}"
    );
    assert_eq!(chain.feed(&btc), feed(b"BTC"));
}

#[test]
fn only_the_authority_manages_a_feed() {
    let btc = feed_id(b"BTC");
    let mut chain = registered(&[b"BTC"]);
    for instruction in [
        rotate(btc, rotated(5), 4),
        Instruction::PauseFeed { feed_id: btc },
        Instruction::DeregisterFeed { feed_id: btc },
    ] {
        assert_eq!(chain.manage(STRANGER, &btc, instruction), Err(804));
    }
    assert_eq!(chain.feed(&btc), feed(b"BTC"));
}

#[test]
fn a_feed_that_was_never_registered_cannot_be_managed() {
    let btc = feed_id(b"BTC");
    let mut chain = Chain::administered(0);
    assert_eq!(
        chain.manage(GENESIS, &btc, rotate(btc, rotated(5), 4)),
        Err(101)
    );
    assert_eq!(
        chain.manage(GENESIS, &btc, Instruction::PauseFeed { feed_id: btc }),
        Err(101)
    );
}

#[test]
fn pausing_is_a_toggle_that_refuses_to_repeat() {
    let btc = feed_id(b"BTC");
    let mut chain = registered(&[b"BTC"]);
    let pause = || Instruction::PauseFeed { feed_id: btc };
    let unpause = || Instruction::UnpauseFeed { feed_id: btc };

    assert_eq!(
        chain.manage(GENESIS, &btc, unpause()),
        Err(1004),
        "not paused"
    );
    chain.manage(GENESIS, &btc, pause()).expect("pauses");
    assert!(chain.feed(&btc).paused);
    assert_eq!(
        chain.manage(GENESIS, &btc, pause()),
        Err(1003),
        "already paused"
    );
    chain.manage(GENESIS, &btc, unpause()).expect("resumes");
    assert_eq!(chain.feed(&btc), feed(b"BTC"), "and is the feed it was");
}

#[test]
fn a_paused_feed_can_still_be_rotated_and_stays_paused() {
    let btc = feed_id(b"BTC");
    let mut chain = registered(&[b"BTC"]);
    chain
        .manage(GENESIS, &btc, Instruction::PauseFeed { feed_id: btc })
        .expect("pauses");
    chain
        .manage(GENESIS, &btc, rotate(btc, rotated(4), 3))
        .expect("an incident's rotation");
    assert!(chain.feed(&btc).paused);
}
