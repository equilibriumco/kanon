//! `reference-consumers/pull/pull-consumer-idl.json` against the consumer it
//! describes.
//!
//! The consumer has no SDK builder to compare with, so its calls are held to
//! the chain itself: each one, built from the IDL alone, runs through the
//! consumer's test harness, which is LEZ's own executor with the consumer's
//! handler, from establishing the authority to settling an order on a captured
//! RedStone payload. Each must succeed as built, and fail with any one of the
//! actors it declares left out, so the IDL's lists are exactly what the chain
//! needs. The types are held to the Rust ones as the aggregator's are.

mod support;

#[path = "../../reference-consumers/pull/tests/support/chain.rs"]
mod chain;

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use chain::{Chain, GENESIS, PROGRAM};
use kanon_idl_cli::{Built, Idl};
use lee_core::account::AccountId;
use reference_consumer_pull::{
    padded, AuthorityCall, ConfigAccount, FeedTrust, Message, OrderAccount, TrustCall, RETIRED,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use support::{idl_at, same_type};

fn idl() -> Idl {
    idl_at("reference-consumers/pull/pull-consumer-idl.json")
}

const OWNER: [u8; 32] = [0xA0; 32];
const NEXT: [u8; 32] = [0x5A; 32];
const ORDER_ID: [u8; 32] = [0x0D; 32];

fn build(name: &str, inputs: &Value) -> Built {
    let Value::Object(inputs) = inputs else {
        panic!("inputs are an object");
    };
    idl()
        .call(name, PROGRAM.value(), inputs)
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// Sends what the IDL built through the harness, declaring `actors`.
fn send_declaring(chain: &mut Chain, built: &Built, actors: &[AccountId]) -> Result<(), u32> {
    let message: Message =
        borsh::from_slice(&built.message).expect("the program reads the IDL's bytes");
    assert_eq!(borsh::to_vec(&message).expect("encodes"), built.message);
    for actor in &built.actors {
        assert_eq!(
            AccountId::new(actor.program),
            PROGRAM,
            "this program's actors only"
        );
    }
    let signers: Vec<AccountId> = built.signers.iter().copied().map(AccountId::new).collect();
    chain.send(AccountId::new(built.to.account), &message, &signers, actors)
}

/// That `built` succeeds on `chain` as the IDL declares it, and fails on a
/// copy with any one declared actor besides its recipient left out.
fn send(chain: &mut Chain, name: &str, built: &Built) {
    let declared: Vec<AccountId> = built
        .actors
        .iter()
        .filter(|actor| **actor != built.to)
        .map(|actor| AccountId::new(actor.account))
        .collect();
    for left_out in 0..declared.len() {
        let mut fewer = declared.clone();
        fewer.remove(left_out);
        assert!(
            send_declaring(&mut chain.clone(), built, &fewer).is_err(),
            "{name} succeeds without declaring its actor {left_out}"
        );
    }
    send_declaring(chain, built, &declared).unwrap_or_else(|code| panic!("{name}: refused {code}"));
}

fn hex32(bytes: &[u8; 32]) -> String {
    hex::encode(bytes)
}

// One lifecycle, in the order a deployment lives it, each step building on the
// state the last left.
#[allow(clippy::too_many_lines)]
#[test]
fn every_call_the_idl_declares_runs_on_the_chain_as_built() {
    let v = vectors::named("BTC");
    let feed_id = padded(v.feed_id.as_bytes());
    let signers: Vec<String> = v.signers.iter().map(|s| hex::encode(s.0)).collect();
    // The base asset is a label of the consumer's choosing, and not the feed
    // id here, so a call reading the feed id from the wrong field is caught.
    let trust = json!({
        "data_service_id": "redstone-primary-prod",
        "feed_id": hex32(&feed_id),
        "base_asset": "XBT",
        "quote_asset": "USD",
        "decimals": 8,
        "max_age_ms": "60000",
        "signers": signers,
        "threshold": 3,
    });
    let genesis = json!(hex32(&GENESIS));
    let mut chain = Chain::at(v.timestamp_ms);
    let mut called = BTreeSet::new();
    let mut run = |chain: &mut Chain, name: &str, inputs: Value| {
        send(chain, name, &build(name, &inputs));
        called.insert(name.to_owned());
    };

    run(
        &mut chain,
        "establish_authority",
        json!({ "signer": genesis }),
    );
    run(
        &mut chain,
        "register_feed_trust",
        json!({ "signer": genesis, "trust": trust }),
    );
    let registered: FeedTrust = borsh::from_slice(
        &chain.state(&reference_consumer_pull::trust_address(&PROGRAM, &feed_id)),
    )
    .expect("a trust");
    assert_eq!(
        registered.signers,
        v.signers.iter().map(|s| s.0).collect::<Vec<_>>()
    );

    run(
        &mut chain,
        "open_order",
        json!({
            "owner": hex32(&OWNER),
            "order_id": hex32(&ORDER_ID),
            "feed_id": hex32(&feed_id),
            "base_asset": "XBT",
            "quote_asset": "USD",
            "decimals": 8,
            "max_age_ms": 60_000,
            "limit_price_q64": "1",
        }),
    );
    run(
        &mut chain,
        "settle",
        json!({
            "order_id": hex32(&ORDER_ID),
            "feed_id": hex32(&feed_id),
            "payload": hex::encode(&v.payload),
        }),
    );
    assert!(
        chain.order(&ORDER_ID).filled,
        "the captured payload fills it"
    );

    run(
        &mut chain,
        "rotate_signers",
        json!({
            "signer": genesis,
            "feed_id": hex32(&feed_id),
            "signers": [hex::encode([1; 20]), hex::encode([2; 20])],
            "threshold": 2,
        }),
    );
    assert_eq!(chain.trust(&feed_id).threshold, 2);

    run(
        &mut chain,
        "nominate_authority",
        json!({ "signer": genesis, "nominee": hex32(&NEXT) }),
    );
    run(
        &mut chain,
        "accept_authority",
        json!({ "signer": hex32(&NEXT) }),
    );
    let config: ConfigAccount =
        borsh::from_slice(&chain.state(&reference_consumer_pull::config_address(&PROGRAM)))
            .expect("a config");
    assert_eq!(config.authority, NEXT);

    run(
        &mut chain,
        "deregister_feed_trust",
        json!({ "signer": hex32(&NEXT), "feed_id": hex32(&feed_id) }),
    );
    assert_eq!(
        chain.state(&reference_consumer_pull::trust_address(&PROGRAM, &feed_id)),
        RETIRED
    );

    let declared: BTreeSet<String> = idl().calls.iter().map(|c| c.name.clone()).collect();
    assert_eq!(called, declared, "every call is run above");
}

#[test]
fn a_call_with_an_input_the_idl_reads_cannot_be_given_it_too() {
    let mut inputs = Map::new();
    inputs.insert("signer".into(), json!(hex32(&GENESIS)));
    inputs.insert("feed_id".into(), json!("BTC"));
    assert!(idl()
        .call("register_feed_trust", PROGRAM.value(), &inputs)
        .is_err());
}

#[test]
fn the_idls_types_are_the_programs() {
    let idl = idl();
    same_type::<Message>(&idl, "Message");
    same_type::<AuthorityCall>(&idl, "AuthorityCall");
    same_type::<TrustCall>(&idl, "TrustCall");
    same_type::<ConfigAccount>(&idl, "ConfigAccount");
    same_type::<FeedTrust>(&idl, "FeedTrust");
    same_type::<OrderAccount>(&idl, "OrderAccount");
}

#[test]
fn every_message_is_a_call_or_internal_and_every_authority_call_is_a_call() {
    let idl = idl();
    let sent: BTreeSet<&str> = idl
        .calls
        .iter()
        .map(|c| c.message[0].as_str())
        .chain(idl.internal.iter().map(|i| i.message[0].as_str()))
        .collect();
    let variants = |ty: &str| -> BTreeSet<&str> {
        idl.def(ty)
            .expect("defined")
            .variants
            .iter()
            .map(|v| v.name.as_str())
            .collect()
    };
    assert_eq!(sent, variants("Message"));
    let authority: BTreeSet<&str> = idl
        .calls
        .iter()
        .filter(|c| c.message[0] == "Authority")
        .map(|c| c.message[1].as_str())
        .collect();
    assert_eq!(authority, variants("AuthorityCall"));
}

#[test]
fn each_actors_state_is_the_type_the_program_keeps_there() {
    let idl = idl();
    let state = |name: &str| idl.actor(name).expect("declared").state.clone();
    assert_eq!(state("config").map(|s| s.ty), Some("ConfigAccount".into()));
    assert_eq!(state("order").map(|s| s.ty), Some("OrderAccount".into()));
    let trust = state("trust").expect("a trust has state");
    assert_eq!(trust.ty, "FeedTrust");
    assert_eq!(
        trust.raw.keys().map(String::as_bytes).collect::<Vec<_>>(),
        [RETIRED]
    );
}

#[test]
fn the_consumer_declares_no_events_because_it_emits_none() {
    // Read off the handler's source, as the aggregator's events are: a
    // consumer that starts emitting one fails here until its IDL says so.
    assert_eq!(idl().events.len(), 0);
    let source = include_str!("../../reference-consumers/pull/src/program.rs");
    assert!(!source.contains(".event("), "the handler emits an event");
}
