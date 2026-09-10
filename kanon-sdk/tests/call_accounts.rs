//! Every call hands over the accounts the program declares, in that order.
//!
//! The account list is positional and the program's, so an SDK that got it wrong
//! would be wrong in a way a caller cannot see: LEZ passes what it is given, and
//! two accounts of the same shape swapped between positions can satisfy both
//! constraints and mean something else.
//!
//! So the order is not restated here. `kanon-idl/aggregator-idl.json` is
//! generated from the guest's own parameter list — `aggregator-program/tests/idl.rs`
//! is what keeps it that way — and this file reads the order out of it. A handler
//! that gains, loses or reorders an account moves the IDL, and moves this test
//! with it.
//!
//! The signer is not asserted. The IDL records which account signs, but a [`Call`]
//! deliberately does not carry that: who signs is declared on the transaction,
//! which is the caller's. Each constructor's documentation names it instead.

use std::collections::BTreeMap;

use kanon_sdk::call;
use kanon_sdk::Feed;
use lee_core::account::AccountId;
use lee_core::program::ProgramId;
use verifier_core::{AssetPair, SignerAddress};

const OURS: ProgramId = [7u32; 8];
const ADMIN: [u8; 32] = [0xAD; 32];
const FEED: [u8; 32] = [0xF3; 32];
const SIGNERS: [SignerAddress; 1] = [SignerAddress([0x11; 20])];

/// A registrable feed. Its contents do not matter to an account order; that it is
/// one value rather than seven adjacent ones is the point.
fn a_feed() -> Feed<'static> {
    Feed {
        feed_id: &FEED,
        assets: AssetPair::new([0xB7; 32], [0x05; 32]),
        decimals: 8,
        max_age_ms: 60_000,
        signers: &SIGNERS,
        threshold: 1,
    }
}

/// The account names each instruction declares, in order, straight from the IDL.
fn declared() -> BTreeMap<String, Vec<String>> {
    let idl: serde_json::Value =
        serde_json::from_str(include_str!("../../kanon-idl/aggregator-idl.json"))
            .expect("the committed IDL parses");

    idl["instructions"]
        .as_array()
        .expect("the IDL lists instructions")
        .iter()
        .map(|instruction| {
            let name = instruction["name"].as_str().expect("a named instruction");
            let accounts = instruction["accounts"]
                .as_array()
                .expect("an instruction lists its accounts")
                .iter()
                .map(|account| {
                    account["name"]
                        .as_str()
                        .expect("a named account")
                        .to_owned()
                })
                .collect();
            (name.to_owned(), accounts)
        })
        .collect()
}

/// What each name resolves to for the fixture above, so a list of names can be
/// compared against a list of addresses.
fn address_of(name: &str) -> AccountId {
    match name {
        "feed" => aggregator_program::feed_account_id(&OURS, &FEED),
        "price_account" => aggregator_program::price_account_id(
            &OURS,
            &aggregator_program::feed_account_id(&OURS, &FEED),
        ),
        "clock" => call::clock_account_id(),
        "config" => aggregator_program::admin_config_id(&OURS),
        "admin" => AccountId::new(ADMIN),
        other => panic!("the IDL names an account this test does not know: {other}"),
    }
}

fn assert_matches_idl(instruction: &str, accounts: &[AccountId]) {
    let declared = declared();
    let names = declared
        .get(instruction)
        .unwrap_or_else(|| panic!("the IDL declares `{instruction}`"));
    let expected: Vec<AccountId> = names.iter().map(|n| address_of(n)).collect();

    assert_eq!(
        accounts,
        expected.as_slice(),
        "`{instruction}` takes {names:?}, and the call did not hand them over in that order"
    );
}

/// Every call this module builds, by the name the IDL gives its instruction.
fn all_calls() -> BTreeMap<String, Vec<AccountId>> {
    let admin = AccountId::new(ADMIN);
    [
        (
            "submit_price",
            call::submit_price(&OURS, &FEED, vec![1, 2, 3]),
        ),
        (
            "register_feed",
            call::register_feed(&OURS, admin, &a_feed()),
        ),
        (
            "update_signer_set",
            call::update_signer_set(&OURS, admin, FEED, vec![[0x11; 20]], 1),
        ),
        ("deregister_feed", call::deregister_feed(&OURS, admin, FEED)),
        ("pause_feed", call::pause_feed(&OURS, admin, FEED)),
        ("unpause_feed", call::unpause_feed(&OURS, admin, FEED)),
        ("initialise_admin", call::initialise_admin(&OURS, admin)),
        (
            "nominate_admin",
            call::nominate_admin(&OURS, admin, [0x5E; 32]),
        ),
        ("accept_admin", call::accept_admin(&OURS, admin)),
        ("revoke_admin", call::revoke_admin(&OURS, admin)),
    ]
    .into_iter()
    .map(|(name, call)| (name.to_owned(), call.accounts))
    .collect()
}

/// The module builds every instruction the program declares, and no others.
///
/// This is what makes `call.rs`'s claim that a missing instruction fails a test
/// true rather than aspirational: the IDL is generated from the guest, so an
/// instruction added there and not here fails on the name alone, before any
/// question of account order arises.
#[test]
fn every_instruction_the_idl_declares_has_a_call() {
    let declared: Vec<String> = declared().keys().cloned().collect();
    let built: Vec<String> = all_calls().keys().cloned().collect();

    assert_eq!(
        built, declared,
        "the calls this module builds and the instructions the program declares have diverged"
    );
}

/// And every one of them hands over the accounts in the declared order.
#[test]
fn every_call_hands_over_its_accounts_in_the_declared_order() {
    for (name, accounts) in all_calls() {
        assert_matches_idl(&name, &accounts);
    }
}

#[test]
fn submit_price_hands_over_the_feed_its_price_account_and_the_clock() {
    let call = call::submit_price(&OURS, &FEED, vec![1, 2, 3]);
    assert_matches_idl("submit_price", &call.accounts);
}

#[test]
fn register_feed_hands_over_the_feed_the_admin_the_config_and_the_price_account() {
    let call = call::register_feed(&OURS, AccountId::new(ADMIN), &a_feed());
    assert_matches_idl("register_feed", &call.accounts);
}

#[test]
fn every_feed_scoped_admin_instruction_takes_the_same_three() {
    let admin = AccountId::new(ADMIN);
    let calls = [
        (
            "update_signer_set",
            call::update_signer_set(&OURS, admin, FEED, vec![[0x11; 20]], 1),
        ),
        ("deregister_feed", call::deregister_feed(&OURS, admin, FEED)),
        ("pause_feed", call::pause_feed(&OURS, admin, FEED)),
        ("unpause_feed", call::unpause_feed(&OURS, admin, FEED)),
    ];

    for (name, call) in &calls {
        assert_matches_idl(name, &call.accounts);
    }
}

/// The derivations are the aggregator's, not a second set living here.
///
/// A call's addresses have to be the ones the program's own constraints check,
/// and the way to be sure is to not compute them twice. This asserts the SDK
/// hands over exactly what `aggregator-program` derives — if it ever grew its own
/// copy, this is what would fail.
#[test]
fn the_addresses_are_the_programs_own_derivations() {
    let call = call::submit_price(&OURS, &FEED, Vec::new());
    let feed = aggregator_program::feed_account_id(&OURS, &FEED);

    assert_eq!(call.accounts[0], feed);
    assert_eq!(
        call.accounts[1],
        aggregator_program::price_account_id(&OURS, &feed)
    );
    assert_eq!(
        call.accounts[2],
        AccountId::new(kanon_clock::CLOCK_ACCOUNT_ID)
    );
}
