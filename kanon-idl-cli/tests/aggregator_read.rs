//! `reference-consumers/aggregator-read/aggregator-read-consumer-idl.json`
//! against the consumer it describes.
//!
//! As `pull.rs` does for the pull consumer: every call, built from the IDL
//! alone, runs through the consumer's test harness -- LEZ's own executor, with
//! this consumer's handler and the aggregator's -- succeeds as built, and
//! fails with any one declared actor left out. A settlement here touches the
//! aggregator's price account, an actor of another program, which the IDL
//! derives from the aggregator's own seeds.

mod support;

#[path = "../../reference-consumers/aggregator-read/tests/support/chain.rs"]
mod chain;

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use aggregator_program::FeedAccount;
use chain::{Chain, AGGREGATOR, GENESIS, OTHER_AGGREGATOR, PROGRAM};
use kanon_idl_cli::{ActorId, Built, Idl};
use lee_core::account::{AccountId, Actor};
use reference_consumer_aggregator_read::{
    config_address, price_account_address, source_address, AuthorityCall, ConfigAccount, Message,
    OrderAccount, PriceSource, SourceCall, RETIRED,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use support::{idl_at, same_type};

fn idl() -> Idl {
    idl_at("reference-consumers/aggregator-read/aggregator-read-consumer-idl.json")
}

const OWNER: [u8; 32] = [0xA0; 32];
const NEXT: [u8; 32] = [0x5A; 32];
const ORDER_ID: [u8; 32] = [0x0D; 32];
const BASE: [u8; 32] = [1; 32];
const QUOTE: [u8; 32] = [2; 32];

fn build(name: &str, inputs: &Value) -> Built {
    let Value::Object(inputs) = inputs else {
        panic!("inputs are an object");
    };
    idl()
        .call(name, PROGRAM.value(), inputs)
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn actor(id: &ActorId) -> Actor {
    Actor::new(AccountId::new(id.account), AccountId::new(id.program))
}

fn deliver(chain: &mut Chain, built: &Built, actors: &[Actor]) -> Result<(), u32> {
    let message: Message =
        borsh::from_slice(&built.message).expect("the program reads the IDL's bytes");
    assert_eq!(borsh::to_vec(&message).expect("encodes"), built.message);
    let signers: Vec<AccountId> = built.signers.iter().copied().map(AccountId::new).collect();
    chain.deliver(actor(&built.to), &built.message, &signers, actors)
}

/// That `built` succeeds on `chain` as the IDL declares it, and fails on a
/// copy with any one declared actor besides its recipient left out.
fn send(chain: &mut Chain, name: &str, built: &Built) {
    let declared: Vec<Actor> = built.actors.iter().map(actor).collect();
    let to = actor(&built.to);
    for (left_out, dropped) in declared.iter().enumerate() {
        if *dropped == to {
            continue;
        }
        let mut fewer = declared.clone();
        fewer.remove(left_out);
        assert!(
            deliver(&mut chain.clone(), built, &fewer).is_err(),
            "{name} succeeds without declaring {dropped:?}"
        );
    }
    deliver(chain, built, &declared).unwrap_or_else(|code| panic!("{name}: refused {code}"));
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
    let mut feed_id = [0; 32];
    feed_id[..v.feed_id.len()].copy_from_slice(v.feed_id.as_bytes());

    let mut chain = Chain::at(v.timestamp_ms);
    chain
        .publish(
            AGGREGATOR,
            &FeedAccount {
                feed_id,
                base_asset: BASE,
                quote_asset: QUOTE,
                decimals: 8,
                max_age_ms: 60_000,
                signers: v.signers.iter().map(|s| s.0).collect(),
                threshold: 3,
                paused: false,
            },
            &v.payload,
        )
        .expect("the aggregator publishes");

    let genesis = json!(hex32(&GENESIS));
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
        "register_price_source",
        json!({
            "signer": genesis,
            "source": {
                "feed_id": hex32(&feed_id),
                "aggregator": hex32(AGGREGATOR.value()),
                "base_asset": hex32(&BASE),
                "quote_asset": hex32(&QUOTE),
                "max_age_ms": 120_000,
            },
        }),
    );
    run(
        &mut chain,
        "open_order",
        json!({
            "owner": hex32(&OWNER),
            "order_id": hex32(&ORDER_ID),
            "feed_id": hex32(&feed_id),
            "base_asset": hex32(&BASE),
            "quote_asset": hex32(&QUOTE),
            "max_age_ms": 120_000,
            "limit_price_q64": "1",
        }),
    );
    run(
        &mut chain,
        "settle",
        json!({
            "order_id": hex32(&ORDER_ID),
            "feed_id": hex32(&feed_id),
            // Base58 here, as LEZ's RPC writes account ids.
            "aggregator": bs58::encode(AGGREGATOR.value()).into_string(),
        }),
    );
    assert!(
        chain.order(&ORDER_ID).filled,
        "the published price fills it"
    );

    run(
        &mut chain,
        "update_aggregator",
        json!({
            "signer": genesis,
            "feed_id": hex32(&feed_id),
            "aggregator": hex32(OTHER_AGGREGATOR.value()),
        }),
    );
    assert_eq!(chain.source(&feed_id).aggregator, OTHER_AGGREGATOR);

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
        borsh::from_slice(&chain.state_of(&PROGRAM, &config_address(&PROGRAM))).expect("a config");
    assert_eq!(config.authority, NEXT);

    run(
        &mut chain,
        "deregister_price_source",
        json!({ "signer": hex32(&NEXT), "feed_id": hex32(&feed_id) }),
    );
    assert_eq!(
        chain.state_of(&PROGRAM, &source_address(&PROGRAM, &feed_id)),
        RETIRED
    );

    let declared: BTreeSet<String> = idl().calls.iter().map(|c| c.name.clone()).collect();
    assert_eq!(called, declared, "every call is run above");
}

#[test]
fn a_settlement_reads_the_price_account_the_consumer_derives() {
    let built = build(
        "settle",
        &json!({
            "order_id": hex32(&ORDER_ID),
            "feed_id": "BTC",
            "aggregator": hex32(AGGREGATOR.value()),
        }),
    );
    let mut btc = [0; 32];
    btc[..3].copy_from_slice(b"BTC");
    assert_eq!(
        actor(&built.actors[2]),
        Actor::new(price_account_address(&AGGREGATOR, &btc), AGGREGATOR)
    );
}

#[test]
fn the_idls_types_are_the_programs() {
    let idl = idl();
    same_type::<Message>(&idl, "Message");
    same_type::<AuthorityCall>(&idl, "AuthorityCall");
    same_type::<SourceCall>(&idl, "SourceCall");
    same_type::<ConfigAccount>(&idl, "ConfigAccount");
    same_type::<PriceSource>(&idl, "PriceSource");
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
    let source = state("source").expect("a source has state");
    assert_eq!(source.ty, "PriceSource");
    assert_eq!(
        source.raw.keys().map(String::as_bytes).collect::<Vec<_>>(),
        [RETIRED]
    );
}

#[test]
fn the_consumer_declares_no_events_because_it_emits_none() {
    // Read off the handler's source, as the aggregator's events are: a
    // consumer that starts emitting one fails here until its IDL says so.
    assert_eq!(idl().events.len(), 0);
    let source = include_str!("../../reference-consumers/aggregator-read/src/program.rs");
    assert!(!source.contains(".event("), "the handler emits an event");
}
