//! `kanon-idl/aggregator-idl.json` against the aggregator it describes.
//!
//! The IDL is written by hand, so these tests are what keep it true. A call is
//! held to `kanon-sdk`'s builder for it, which `kanon-sdk/tests/call_accounts.rs`
//! runs through LEZ's own executor: the same message bytes, the same actor,
//! the same declared actors in the same order, derived from the IDL's
//! formulas alone. Every type is held to its Rust type, variant for variant
//! and field for field, and every event to its selector.

mod support;

use aggregator_program::address::{admin_config_id, feed_account_id, price_account_id_for_feed};
use aggregator_program::admin::AdminAccount;
use aggregator_program::event::{
    AdminAccepted, AdminInitialised, AdminNominated, AdminRevoked, Event, FeedDeregistered,
    FeedPaused, FeedRegistered, FeedUnpaused, PricePublished, SignerSetUpdated,
};
use aggregator_program::{AdminCall, FeedAccount, FeedCall, Message, RETIRED};
use kanon_idl::OraclePriceAccount;
use kanon_idl_cli::{ActorId, Built, Idl};
use kanon_sdk::call::{self, Call};
use kanon_sdk::Feed;
use lee_core::account::{AccountId, Actor};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use support::{idl_at, same_type};
use verifier_core::{AssetPair, SignerAddress};

const IDL: &str = "kanon-idl/aggregator-idl.json";

fn idl() -> Idl {
    idl_at(IDL)
}

const PROGRAM: [u8; 32] = [0x11; 32];
const ADMIN: [u8; 32] = [0x22; 32];
const FEED_ID: [u8; 32] = *b"BTC\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
const BASE: [u8; 32] = [0x33; 32];
const QUOTE: [u8; 32] = [0x44; 32];
const SIGNERS: [[u8; 20]; 2] = [[0x55; 20], [0x66; 20]];
const NOMINEE: [u8; 32] = [0x77; 32];

fn inputs(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

fn signer() -> (&'static str, Value) {
    ("signer", json!(hex::encode(ADMIN)))
}

fn feed_id() -> (&'static str, Value) {
    ("feed_id", json!("BTC"))
}

fn ours(id: &ActorId) -> Actor {
    Actor::new(AccountId::new(id.account), AccountId::new(id.program))
}

/// That the IDL built what the SDK builds, and names `signers` as the
/// accounts that sign.
fn same_call(built: &Built, sdk: &Call, signers: &[[u8; 32]]) {
    assert_eq!(ours(&built.to), sdk.to, "the actor the message is sent to");
    assert_eq!(
        built.actors.iter().map(ours).collect::<Vec<_>>(),
        sdk.actors,
        "the actors declared"
    );
    assert_eq!(
        built.message,
        borsh::to_vec(&sdk.message).expect("encodes"),
        "the message"
    );
    assert_eq!(built.signers, signers, "the signers");
}

fn build(name: &str, pairs: &[(&str, Value)]) -> Built {
    idl()
        .call(name, &PROGRAM, &inputs(pairs))
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn program() -> AccountId {
    AccountId::new(PROGRAM)
}

fn admin() -> AccountId {
    AccountId::new(ADMIN)
}

/// Every call the IDL declares, each built here and by the SDK.
const CALLS: [&str; 11] = [
    "submit_price",
    "register_feed",
    "update_signer_set",
    "deregister_feed",
    "pause_feed",
    "unpause_feed",
    "initialise_admin",
    "nominate_admin",
    "accept_admin",
    "revoke_admin",
    "assert_price",
];

#[test]
fn every_call_the_idl_declares_is_one_these_tests_build() {
    let declared: BTreeSet<String> = idl().calls.iter().map(|c| c.name.clone()).collect();
    let tested: BTreeSet<String> = CALLS.iter().map(|&c| c.to_owned()).collect();
    assert_eq!(declared, tested);
}

#[test]
fn a_submission_is_what_the_sdk_sends() {
    let payload = vec![1, 2, 3, 250];
    same_call(
        &build("submit_price", &[feed_id(), ("payload", json!("010203fa"))]),
        &call::submit_price(&program(), &FEED_ID, payload),
        &[],
    );
}

#[test]
fn the_feed_admin_calls_are_what_the_sdk_sends() {
    let signers: Vec<SignerAddress> = SIGNERS.iter().copied().map(SignerAddress).collect();
    let feed = Feed {
        feed_id: &FEED_ID,
        assets: AssetPair::new(BASE, QUOTE),
        decimals: 8,
        max_age_ms: 60_000,
        signers: &signers,
        threshold: 2,
    };
    let roster = json!(SIGNERS.iter().map(hex::encode).collect::<Vec<_>>());
    same_call(
        &build(
            "register_feed",
            &[
                signer(),
                feed_id(),
                ("base_asset", json!(hex::encode(BASE))),
                ("quote_asset", json!(hex::encode(QUOTE))),
                ("decimals", json!(8)),
                ("max_age_ms", json!("60000")),
                ("signers", roster.clone()),
                ("threshold", json!(2)),
            ],
        ),
        &call::register_feed(&program(), admin(), &feed),
        &[ADMIN],
    );
    same_call(
        &build(
            "update_signer_set",
            &[
                signer(),
                feed_id(),
                ("signers", roster),
                ("threshold", json!(2)),
            ],
        ),
        &call::update_signer_set(&program(), admin(), FEED_ID, SIGNERS.to_vec(), 2),
        &[ADMIN],
    );
    for (name, sdk) in [
        (
            "deregister_feed",
            call::deregister_feed as fn(&AccountId, AccountId, [u8; 32]) -> Call,
        ),
        ("pause_feed", call::pause_feed),
        ("unpause_feed", call::unpause_feed),
    ] {
        same_call(
            &build(name, &[signer(), feed_id()]),
            &sdk(&program(), admin(), FEED_ID),
            &[ADMIN],
        );
    }
}

#[test]
fn the_authority_calls_are_what_the_sdk_sends() {
    for (name, sdk) in [
        (
            "initialise_admin",
            call::initialise_admin as fn(&AccountId, AccountId) -> Call,
        ),
        ("accept_admin", call::accept_admin),
        ("revoke_admin", call::revoke_admin),
    ] {
        same_call(
            &build(name, &[signer()]),
            &sdk(&program(), admin()),
            &[ADMIN],
        );
    }
    same_call(
        &build(
            "nominate_admin",
            &[signer(), ("new_admin", json!(hex::encode(NOMINEE)))],
        ),
        &call::nominate_admin(&program(), admin(), NOMINEE),
        &[ADMIN],
    );
}

#[test]
fn a_price_assertion_goes_to_the_feeds_price_account() {
    // No SDK builder: another program sends it, through
    // `aggregator_program::read`. Held to the enum and the derivation directly.
    let built = build(
        "assert_price",
        &[
            feed_id(),
            ("base_asset", json!(hex::encode(BASE))),
            ("quote_asset", json!(hex::encode(QUOTE))),
            ("at_least_q64", json!("18446744073709551616")),
            ("max_age_ms", json!(30_000)),
        ],
    );
    let price = Actor::new(price_account_id_for_feed(&program(), &FEED_ID), program());
    assert_eq!(ours(&built.to), price);
    assert_eq!(built.actors.iter().map(ours).collect::<Vec<_>>(), [price]);
    assert_eq!(
        built.message,
        borsh::to_vec(&Message::AssertPrice {
            base_asset: BASE,
            quote_asset: QUOTE,
            at_least_q64: 1 << 64,
            max_age_ms: 30_000,
        })
        .expect("encodes")
    );
    assert_eq!(built.signers, Vec::<[u8; 32]>::new(), "nobody signs for it");
}

#[test]
fn the_idls_types_are_the_programs() {
    let idl = idl();
    same_type::<Message>(&idl, "Message");
    same_type::<AdminCall>(&idl, "AdminCall");
    same_type::<FeedCall>(&idl, "FeedCall");
    same_type::<AdminAccount>(&idl, "AdminAccount");
    same_type::<FeedAccount>(&idl, "FeedAccount");
    same_type::<OraclePriceAccount>(&idl, "OraclePriceAccount");
}

#[test]
fn every_message_is_a_call_or_internal_and_every_admin_call_is_a_call() {
    let idl = idl();
    let sent: BTreeSet<&str> = idl
        .calls
        .iter()
        .map(|c| c.message[0].as_str())
        .chain(idl.internal.iter().map(|i| i.message[0].as_str()))
        .collect();
    let variants: BTreeSet<&str> = idl
        .def("Message")
        .expect("defined")
        .variants
        .iter()
        .map(|v| v.name.as_str())
        .collect();
    assert_eq!(sent, variants);

    let admin: BTreeSet<&str> = idl
        .calls
        .iter()
        .filter(|c| c.message[0] == "Admin")
        .map(|c| c.message[1].as_str())
        .collect();
    let admin_calls: BTreeSet<&str> = idl
        .def("AdminCall")
        .expect("defined")
        .variants
        .iter()
        .map(|v| v.name.as_str())
        .collect();
    assert_eq!(admin, admin_calls);
}

#[test]
fn each_actors_state_is_the_type_the_program_keeps_there() {
    let idl = idl();
    let state = |name: &str| idl.actor(name).expect("declared").state.clone();
    assert_eq!(
        state("admin_config").map(|s| s.ty),
        Some("AdminAccount".into())
    );
    assert_eq!(
        state("price").map(|s| s.ty),
        Some("OraclePriceAccount".into())
    );
    let feed = state("feed").expect("a feed has state");
    assert_eq!(feed.ty, "FeedAccount");
    assert_eq!(
        feed.raw.keys().map(String::as_bytes).collect::<Vec<_>>(),
        [RETIRED],
        "the retired marker"
    );
    assert!(state("signer").is_none());
}

#[test]
fn every_pda_the_idl_derives_is_where_the_program_keeps_it() {
    // Through the calls above too; here each one by name.
    let built = build(
        "register_feed",
        &[
            signer(),
            feed_id(),
            ("base_asset", json!(hex::encode(BASE))),
            ("quote_asset", json!(hex::encode(QUOTE))),
            ("decimals", json!(8)),
            ("max_age_ms", json!(1)),
            ("signers", json!([])),
            ("threshold", json!(1)),
        ],
    );
    let accounts: Vec<AccountId> = built
        .actors
        .iter()
        .map(|a| AccountId::new(a.account))
        .collect();
    assert_eq!(
        accounts,
        [
            admin(),
            admin_config_id(&program()),
            feed_account_id(&program(), &FEED_ID),
            price_account_id_for_feed(&program(), &FEED_ID),
        ]
    );
}

fn event<E: Event + borsh::BorshDeserialize + std::fmt::Debug>(idl: &Idl) -> String {
    let name = E::NAME
        .strip_prefix("kanon::")
        .expect("the program's namespace");
    let declared = idl
        .events
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("the IDL declares no event {name}"));
    assert_eq!(declared.selector, hex::encode(E::SELECTOR), "{name}");
    same_type::<E>(idl, name);
    name.to_owned()
}

#[test]
fn every_event_is_declared_with_its_selector_and_its_data() {
    let idl = idl();
    let checked: BTreeSet<String> = [
        event::<PricePublished>(&idl),
        event::<FeedRegistered>(&idl),
        event::<SignerSetUpdated>(&idl),
        event::<FeedDeregistered>(&idl),
        event::<FeedPaused>(&idl),
        event::<FeedUnpaused>(&idl),
        event::<AdminInitialised>(&idl),
        event::<AdminNominated>(&idl),
        event::<AdminAccepted>(&idl),
        event::<AdminRevoked>(&idl),
    ]
    .into();
    let declared: BTreeSet<String> = idl.events.iter().map(|e| e.name.clone()).collect();
    assert_eq!(declared, checked);

    // And the program emits no event the list above misses: one `event!` per
    // event type in its source.
    let source = include_str!("../../aggregator-program/src/event.rs");
    let emitted = source.matches("\nevent!(").count();
    assert_eq!(emitted, checked.len(), "event! invocations in event.rs");
}

#[test]
fn an_emitted_event_decodes_by_its_selector() {
    let idl = idl();
    let event = FeedPaused { feed_id: FEED_ID };
    let emitted = event.emitted();
    let (name, data) = idl
        .decode_event(&emitted.selector, &emitted.data)
        .expect("a declared event");
    assert_eq!(name, "FeedPaused");
    assert_eq!(data, json!({ "feed_id": hex::encode(FEED_ID) }));
}
