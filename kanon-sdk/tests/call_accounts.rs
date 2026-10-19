//! Every call this crate builds is one LEZ 0.4 runs, and the program accepts.
//!
//! Each call is run through LEZ's own executor with the aggregator's handler
//! (the aggregator's test chain, included by path), declaring exactly the
//! actors the call names and signed by exactly the account its constructor
//! says must sign. So a call that leaves out an actor the program reaches, or
//! is addressed so the signer's authorisation does not arrive, fails here
//! rather than on a chain.

use aggregator_program::Message;
use kanon_sdk::call::{self, Call};
use kanon_sdk::feed::Feed;
use lee_core::account::AccountId;
use verifier_core::{AssetPair, SignerAddress};

#[path = "../../aggregator-program/tests/support/chain.rs"]
mod chain;
#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use chain::{Chain, EXECUTOR, GENESIS, PROGRAM};

const NEXT: [u8; 32] = [0x5A; 32];

fn feed_id() -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..3].copy_from_slice(b"BTC");
    id
}

/// Runs `call` as its constructor documents it: signed by `signer`, or by
/// nobody.
fn run(chain: &mut Chain, call: &Call, signer: Option<AccountId>) -> Result<(), u32> {
    let signers: Vec<AccountId> = signer.into_iter().collect();
    chain.deliver(call.to, &call.message, &signers, &call.actors)
}

/// Every administrative call, in an order in which each is accepted, with the
/// account that must sign it.
fn every_call() -> Vec<(&'static str, Call, AccountId)> {
    let signers: Vec<SignerAddress> = (1..=3).map(|i| SignerAddress([i; 20])).collect();
    let feed_id = feed_id();
    let feed = Feed {
        feed_id: &feed_id,
        assets: AssetPair::new([1; 32], [2; 32]),
        decimals: 8,
        max_age_ms: 60_000,
        signers: &signers,
        threshold: 2,
    };
    let admin = AccountId::new(GENESIS);
    let next = AccountId::new(NEXT);
    vec![
        (
            "initialise_admin",
            call::initialise_admin(&PROGRAM, admin),
            admin,
        ),
        (
            "register_feed",
            call::register_feed(&PROGRAM, admin, &feed),
            admin,
        ),
        (
            "update_signer_set",
            call::update_signer_set(&PROGRAM, admin, feed_id, vec![[9; 20]], 1),
            admin,
        ),
        (
            "pause_feed",
            call::pause_feed(&PROGRAM, admin, feed_id),
            admin,
        ),
        (
            "unpause_feed",
            call::unpause_feed(&PROGRAM, admin, feed_id),
            admin,
        ),
        (
            "deregister_feed",
            call::deregister_feed(&PROGRAM, admin, feed_id),
            admin,
        ),
        (
            "nominate_admin",
            call::nominate_admin(&PROGRAM, admin, NEXT),
            admin,
        ),
        ("accept_admin", call::accept_admin(&PROGRAM, next), next),
        ("revoke_admin", call::revoke_admin(&PROGRAM, next), next),
    ]
}

#[test]
fn every_administrative_call_is_one_the_chain_runs() {
    let mut chain = Chain::at(0);
    for (name, call, signer) in every_call() {
        run(&mut chain, &call, Some(signer))
            .unwrap_or_else(|code| panic!("{name}: refused with {code}"));
    }
}

#[test]
fn every_administrative_call_needs_its_signer() {
    // A chain on which every signer already exists, so an unsigned call is
    // delivered and the program, not admission, is what refuses it.
    let mut chain = Chain::at(0);
    for (_, call, signer) in every_call() {
        let _ = run(&mut chain, &call, Some(signer));
    }
    for (name, call, _) in every_call() {
        assert_eq!(run(&mut chain, &call, None), Err(803), "{name}");
    }
}

#[test]
fn every_actor_a_call_declares_is_one_it_needs() {
    // Leaving any one of them out stops the transaction, so the lists are not
    // padded, and a caller that trims one learns it here.
    let fresh = every_call();
    for i in 0..fresh.len() {
        let (name, call, signer) = &fresh[i];
        for dropped in call.actors.iter().filter(|actor| **actor != call.to) {
            let mut chain = Chain::at(0);
            for (_, earlier, by) in &fresh[..i] {
                run(&mut chain, earlier, Some(*by)).expect("the earlier calls are accepted");
            }
            let trimmed = Call {
                actors: call
                    .actors
                    .iter()
                    .copied()
                    .filter(|a| a != dropped)
                    .collect(),
                ..call.clone()
            };
            assert_eq!(
                run(&mut chain, &trimmed, Some(*signer)),
                Err(EXECUTOR),
                "{name} without {dropped:?}"
            );
        }
    }
}

#[test]
fn every_message_a_transaction_may_send_has_a_call() {
    // No wildcard arm: a message added to the program and not to `call` stops
    // this compiling. The internal messages are the program's own and are
    // refused from a transaction, and an assertion is another program's to
    // send, so they have none.
    let name = |message: &Message| match message {
        Message::SubmitPrice { .. } => "submit_price",
        Message::Admin(_) => "admin",
        Message::Authority(_) | Message::Feed(_) | Message::Publish(_) | Message::PairIs { .. } => {
            unreachable!("no call sends an internal message")
        }
        // Another program's to send, from inside its own handler, so it is
        // not a transaction this crate builds.
        Message::AssertPrice { .. } => unreachable!("no call asserts a price"),
    };
    for (_, call, _) in every_call() {
        assert_eq!(name(&call.message), "admin");
    }
}

#[test]
fn a_submission_declares_the_feed_and_its_price_account_and_nobody_signs() {
    let vector = vectors::named("BTC");
    let mut feed_id = [0u8; 32];
    feed_id[..vector.feed_id.len()].copy_from_slice(vector.feed_id.as_bytes());
    let signers = vector.signers.clone();
    let feed = Feed {
        feed_id: &feed_id,
        assets: AssetPair::new([1; 32], [2; 32]),
        decimals: 8,
        max_age_ms: 60_000,
        signers: &signers,
        threshold: 3,
    };
    let mut chain = Chain::administered(vector.timestamp_ms);
    run(
        &mut chain,
        &call::register_feed(&PROGRAM, AccountId::new(GENESIS), &feed),
        Some(AccountId::new(GENESIS)),
    )
    .expect("registers");

    let submission = call::submit_price(&PROGRAM, &feed_id, vector.payload.clone());
    assert_eq!(submission.actors.len(), 2, "the feed and its price account");
    run(&mut chain, &submission, None).expect("a captured submission nobody signs is accepted");
}
