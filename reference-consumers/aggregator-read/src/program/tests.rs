//! The handler one delivery at a time. `tests/` runs whole transactions
//! through LEZ's executor, with the aggregator beside this program; these are
//! the cases a transaction cannot easily reach.

use super::*;
use crate::source::PriceSource;

const PROGRAM: AccountId = AccountId::new([7; 32]);
const AGGREGATOR: AccountId = AccountId::new([11; 32]);
const GENESIS: [u8; 32] = [0x61; 32];
const ORDER_ID: [u8; 32] = [0x0D; 32];

fn ours(account: AccountId) -> Actor {
    Actor::new(account, PROGRAM)
}

fn btc() -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..3].copy_from_slice(b"BTC");
    id
}

fn source() -> PriceSource {
    PriceSource {
        feed_id: btc(),
        aggregator: AGGREGATOR,
        base_asset: [1; 32],
        quote_asset: [2; 32],
        max_age_ms: 60_000,
    }
}

fn order() -> OrderAccount {
    OrderAccount {
        owner: [9; 32],
        feed_id: btc(),
        base_asset: [1; 32],
        quote_asset: [2; 32],
        max_age_ms: 60_000,
        limit_price_q64: 5,
        filled: false,
    }
}

fn config() -> Actor {
    ours(config_address(&PROGRAM))
}

fn source_actor() -> Actor {
    ours(source_address(&PROGRAM, &btc()))
}

fn order_actor() -> Actor {
    ours(order_address(&PROGRAM, &ORDER_ID))
}

/// `message`, delivered to `to` from `from`, with `state` as `to`'s own.
fn deliver(
    to: Actor,
    from: Option<Actor>,
    state: &[u8],
    message: &Message,
) -> Result<Response, Refusal> {
    let input = ReceiveInput {
        receiver: to,
        from,
        grants: std::collections::BTreeSet::new(),
        pre_state: state.to_vec().into(),
        message: borsh::to_vec(message).expect("encodes"),
    };
    handle(&input, &GENESIS)
}

fn code(response: Result<Response, Refusal>) -> u32 {
    response.err().expect("refused").code()
}

#[test]
fn a_refusal_exits_with_its_hundred_and_never_with_zero() {
    assert_eq!(exit_code(1107), 11);
    assert_eq!(exit_code(2109), 21);
    assert_eq!(exit_code(99), 1, "an exit of zero would read as success");
    assert_eq!(exit_code(u32::MAX), u8::MAX);
}

#[test]
fn a_message_that_is_not_one_of_ours_is_refused_with_a_code() {
    let input = ReceiveInput {
        receiver: order_actor(),
        from: None,
        grants: std::collections::BTreeSet::new(),
        pre_state: Vec::new().into(),
        message: vec![0xFF, 0xFF],
    };
    assert_eq!(code(handle(&input, &GENESIS)), 1101);
}

#[test]
fn each_internal_message_is_accepted_from_its_one_sender_only() {
    let stranger = Actor::new(AccountId::new([0x11; 32]), AccountId::new([0x22; 32]));
    let held = borsh::to_vec(&source()).expect("encodes");
    let quote = Message::Quote {
        order_id: ORDER_ID,
        order: order(),
    };
    let other_order = ours(order_address(&PROGRAM, &[0x0E; 32]));
    for from in [None, Some(stranger), Some(config()), Some(other_order)] {
        assert_eq!(
            code(deliver(source_actor(), from, &held, &quote)),
            1102,
            "{from:?}"
        );
    }
    let placed = borsh::to_vec(&order()).expect("encodes");
    let mut eth = [0u8; 32];
    eth[..3].copy_from_slice(b"ETH");
    let other_source = ours(source_address(&PROGRAM, &eth));
    for from in [None, Some(stranger), Some(config()), Some(other_source)] {
        assert_eq!(
            code(deliver(order_actor(), from, &placed, &Message::Fill)),
            1103,
            "{from:?}"
        );
        assert_eq!(
            code(deliver(order_actor(), from, &[], &Message::Open(order()))),
            1103,
            "{from:?}"
        );
    }
    let retire = Message::Source(SourceCall::Retire { feed_id: btc() });
    for from in [None, Some(stranger), Some(order_actor())] {
        assert_eq!(
            code(deliver(source_actor(), from, &held, &retire)),
            1104,
            "{from:?}"
        );
    }
    let governed = Message::Governed(AuthorityCall::AcceptAuthority);
    assert_eq!(code(deliver(config(), None, &[], &governed)), 1105);
    assert_eq!(
        code(deliver(config(), Some(stranger), &[], &governed)),
        1105
    );
    assert_eq!(
        code(deliver(
            source_actor(),
            Some(ours(AccountId::new(GENESIS))),
            &held,
            &governed
        )),
        1105,
        "an authority call delivered anywhere but the config"
    );
    let offer = Message::Offer {
        order_id: ORDER_ID,
        order: order(),
    };
    for from in [None, Some(stranger), Some(ours(AccountId::new([0x99; 32])))] {
        assert_eq!(
            code(deliver(source_actor(), from, &held, &offer)),
            1106,
            "{from:?}"
        );
    }
}

#[test]
fn a_settlement_naming_another_orders_id_is_refused() {
    let placed = borsh::to_vec(&order()).expect("encodes");
    assert_eq!(
        code(deliver(
            order_actor(),
            None,
            &placed,
            &Message::Settle {
                order_id: [0x0E; 32]
            }
        )),
        1107
    );
}

#[test]
fn a_quote_asks_the_sources_aggregator_with_the_sources_pair_and_window() {
    // What makes the read a check: the pair and the window sent to the
    // aggregator are the ones this consumer's authority wrote down, the
    // limit is the order's, and the price account is the one the source's
    // aggregator derives for the order's feed.
    let held = borsh::to_vec(&source()).expect("encodes");
    let response = deliver(
        source_actor(),
        Some(order_actor()),
        &held,
        &Message::Quote {
            order_id: ORDER_ID,
            order: order(),
        },
    )
    .expect("quotes");
    let [assertion, fill] =
        <[SyncMessage; 2]>::try_from(response.sync_messages).expect("an assertion, then the fill");
    assert_eq!(
        assertion.to,
        Actor::new(price_account_address(&AGGREGATOR, &btc()), AGGREGATOR)
    );
    assert_eq!(
        assertion.message,
        borsh::to_vec(&AssertPrice {
            variant: ASSERT_PRICE,
            base_asset: [1; 32],
            quote_asset: [2; 32],
            at_least_q64: 5,
            max_age_ms: 60_000,
        })
        .expect("encodes")
    );
    assert_eq!(fill.to, order_actor());
}

#[test]
fn a_call_another_program_sends_in_a_transaction_the_key_signed_is_refused() {
    // A signature authorises the account for every delivery in the
    // transaction, so the signer's actor takes an authority call or an order
    // only as the transaction's own message.
    let key = AccountId::new(GENESIS);
    let elsewhere = Actor::new(AccountId::new([0x44; 32]), AccountId::new([0x99; 32]));
    let open = Message::OpenOrder {
        order_id: ORDER_ID,
        feed_id: btc(),
        base_asset: [1; 32],
        quote_asset: [2; 32],
        max_age_ms: 60_000,
        limit_price_q64: 5,
    };
    for message in [Message::Authority(AuthorityCall::AcceptAuthority), open] {
        let input = |from| ReceiveInput {
            receiver: ours(key),
            from,
            grants: [ours(key)].into(),
            pre_state: Vec::new().into(),
            message: borsh::to_vec(&message).expect("encodes"),
        };
        assert_eq!(
            code(handle(&input(Some(elsewhere)), &GENESIS)),
            1108,
            "{message:?}"
        );
        let forwarded = handle(&input(None), &GENESIS)
            .expect("the transaction's own message")
            .sync_messages;
        assert_eq!(forwarded.len(), 1, "{message:?} is passed on");
    }
}
