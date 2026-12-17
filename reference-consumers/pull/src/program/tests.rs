//! The handler one delivery at a time. `tests/` runs whole transactions
//! through LEZ's executor; these are the cases a transaction cannot easily
//! reach.

use super::*;
use crate::trust::{FeedTrust, TrustState, MAX_DATA_SERVICE_ID_LEN};
use lee_core::account::AccountId;
use pull_lib::{BackendError, ConfigError, DecodeError, VerifyError};
#[test]
fn a_refusal_exits_with_its_hundred_and_never_with_zero() {
    assert_eq!(exit_code(107), 1);
    assert_eq!(exit_code(1409), 14);
    assert_eq!(exit_code(2109), 21);
    assert_eq!(exit_code(99), 1, "an exit of zero would read as success");
    assert_eq!(exit_code(u32::MAX), u8::MAX);
}

fn trust() -> FeedTrust {
    FeedTrust {
        data_service_id: "redstone-primary-prod".to_owned(),
        feed_id: crate::padded(b"BTC"),
        base_asset: [1; 32],
        quote_asset: [2; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: vec![[3; 20], [4; 20], [5; 20]],
        threshold: 2,
    }
}

const PROGRAM: AccountId = AccountId::new([7; 32]);
const GENESIS: [u8; 32] = [0x61; 32];

fn ours(account: AccountId) -> Actor {
    Actor::new(account, PROGRAM)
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

fn config() -> Actor {
    ours(config_address(&PROGRAM))
}

fn trust_actor() -> Actor {
    ours(trust_address(&PROGRAM, &trust().feed_id))
}

fn order_actor() -> Actor {
    ours(order_address(&PROGRAM, &[0x0D; 32]))
}

/// One representative of every cause, across every layer. A cause two
/// layers reach (the configuration, a trust state) appears once.
#[allow(clippy::too_many_lines)]
fn every_cause() -> Vec<Refusal> {
    let config = [
        ConfigError::NoSigners,
        ConfigError::ThresholdZero,
        ConfigError::ThresholdExceedsSigners {
            threshold: 2,
            signers: 1,
        },
        ConfigError::TooManySigners {
            signers: 33,
            max: 32,
        },
        ConfigError::DuplicateSigner,
        ConfigError::ZeroSignerAddress,
        ConfigError::FeedIdTooLong { len: 33 },
        ConfigError::ZeroFeedId,
        ConfigError::DecimalsOutOfRange {
            decimals: 40,
            max: 38,
        },
        ConfigError::MaxAgeZero,
        ConfigError::MaxAgeTooLarge {
            max_age_ms: u64::MAX,
            max: 900_000,
        },
    ];
    let decode = [
        DecodeError::MissingMarker,
        DecodeError::Truncated,
        DecodeError::LengthOutOfRange,
        DecodeError::NumberOverflow,
        DecodeError::TooLong { len: 1, max: 0 },
        DecodeError::NoDataPackages,
        DecodeError::NoDataPoints,
        DecodeError::ZeroWidthValue,
        DecodeError::TrailingBytes(3),
    ];
    let backend = [
        BackendError::InvalidRecoveryId,
        BackendError::InvalidSignature,
        BackendError::RecoveryFailed,
    ];
    let verify = [
        VerifyError::UnauthorisedSigner,
        VerifyError::ThresholdNotMet {
            met: 1,
            required: 2,
        },
        VerifyError::AssetMismatch,
        VerifyError::StalePackage,
        VerifyError::FuturePackage,
        VerifyError::ValueOutOfRange,
        VerifyError::ScalingOutOfRange,
        VerifyError::TimestampMismatch {
            expected: 1,
            found: 2,
        },
        VerifyError::TooManyPackages { max: 32 },
    ];
    let authority = [
        AuthorityError::NotEstablished,
        AuthorityError::ConfigUndecodable,
        AuthorityError::NotSigned,
        AuthorityError::Unauthorised,
        AuthorityError::NoGenesisAuthority,
        AuthorityError::AlreadyEstablished,
        AuthorityError::NotGenesisKey,
        AuthorityError::NomineeIsZero,
        AuthorityError::NoNomination,
        AuthorityError::NotTheNominee,
    ];
    let trust = [
        TrustError::AlreadyRegistered,
        TrustError::NotRegistered,
        TrustError::Deregistered,
        TrustError::TrustUndecodable,
        TrustError::FeedMismatch,
        TrustError::DataServiceIdTooLong { len: 65, max: 64 },
    ];
    let mut causes: Vec<Refusal> = vec![
        RouteError::Undecodable.into(),
        RouteError::NotFromItsOrder.into(),
        RouteError::NotFromItsTrust.into(),
        RouteError::NotFromConfig.into(),
        RouteError::NotAGovernedCall.into(),
        RouteError::NotFromItsOwner.into(),
        RouteError::NotThisOrdersId.into(),
        RouteError::NotFromTheTransaction.into(),
        OpenError::OwnerDidNotSign.into(),
        OpenError::AlreadyOpen.into(),
        OpenError::PairMismatch.into(),
        OpenError::TermsMismatch.into(),
        SettleError::NoOrder.into(),
        SettleError::OrderUndecodable.into(),
        SettleError::AlreadyFilled.into(),
        SettleError::OrderIsForAnotherFeed.into(),
        SettleError::LimitNotReached { price: 1, limit: 2 }.into(),
        SettleError::ScaleChanged {
            priced_at: 8,
            registered: 6,
        }
        .into(),
        SettleError::WindowChanged {
            priced_at: 1,
            registered: 2,
        }
        .into(),
    ];
    causes.extend(config.map(|e| Refusal::Trust(TrustError::Config(e))));
    causes.extend(decode.map(|e| Refusal::Settle(SettleError::Verify(VerifyError::Malformed(e)))));
    causes.extend(
        backend.map(|e| Refusal::Settle(SettleError::Verify(VerifyError::InvalidSignature(e)))),
    );
    causes.extend(verify.map(|e| Refusal::Settle(SettleError::Verify(e))));
    causes.extend(authority.map(Refusal::Authority));
    causes.extend(trust.map(Refusal::Trust));
    causes
}

#[test]
fn the_reserved_numbers_stay_unused() {
    // v0.2's ownership and clock refusals, which v0.3 made structural or
    // the chain's; v0.3's stale claims (1409, 2009); and the account-size
    // refusals 0.4 has no cap for (1305, 1405, 2006). A number a caller
    // learned for one cause must not come back meaning another.
    let reserved = [
        1207, 1212, 1303, 1305, 1306, 1405, 1409, 2002, 2006, 2009, 1901, 1902, 1903, 1904,
    ];
    for cause in every_cause() {
        assert!(
            !reserved.contains(&cause.code()),
            "{cause:?} reuses a reserved number"
        );
    }
}

#[test]
fn no_two_causes_answer_with_the_same_number() {
    let causes = every_cause();
    for (i, left) in causes.iter().enumerate() {
        for right in &causes[i + 1..] {
            assert_ne!(left.code(), right.code(), "{left:?} and {right:?}");
        }
    }
}

#[test]
fn a_cause_keeps_its_number_by_every_route() {
    let pairs: [(Refusal, Refusal); 3] = [
        (
            TrustError::Config(ConfigError::ThresholdZero).into(),
            SettleError::Verify(VerifyError::InvalidConfig(ConfigError::ThresholdZero)).into(),
        ),
        (
            TrustError::Deregistered.into(),
            OpenError::Trust(TrustError::Deregistered).into(),
        ),
        (
            TrustError::Deregistered.into(),
            SettleError::Trust(TrustError::Deregistered).into(),
        ),
    ];
    for (left, right) in pairs {
        assert_eq!(left.code(), right.code(), "{left:?} and {right:?}");
    }
}

#[test]
fn a_state_that_does_not_decode_is_reported_as_such() {
    let garbage = [0xFFu8; 7];
    assert_eq!(
        code(deliver(
            config(),
            Some(ours(AccountId::new(GENESIS))),
            &garbage,
            &Message::Governed(AuthorityCall::AcceptAuthority)
        )),
        1202
    );
    assert_eq!(
        code(deliver(
            trust_actor(),
            Some(order_actor()),
            &garbage,
            &Message::Verify {
                order_id: [0x0D; 32],
                order: order(),
                payload: vec![]
            }
        )),
        2004
    );
    assert_eq!(
        code(deliver(
            order_actor(),
            Some(trust_actor()),
            &garbage,
            &Message::Fill
        )),
        1402
    );
    assert_eq!(
        code(deliver(
            trust_actor(),
            Some(config()),
            &garbage,
            &Message::Trust(TrustCall::Register(trust()))
        )),
        2004,
        "a corrupted trust state is reported as one, not as a registered trust"
    );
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
    let held = borsh::to_vec(&trust()).expect("encodes");
    let verify = Message::Verify {
        order_id: [0x0D; 32],
        order: order(),
        payload: vec![],
    };
    let other_order = ours(order_address(&PROGRAM, &[0x0E; 32]));
    for from in [None, Some(stranger), Some(config()), Some(other_order)] {
        assert_eq!(
            code(deliver(trust_actor(), from, &held, &verify)),
            1102,
            "{from:?}"
        );
    }
    let placed = borsh::to_vec(&order()).expect("encodes");
    let other_trust = ours(trust_address(&PROGRAM, &crate::padded(b"ETH")));
    for from in [None, Some(stranger), Some(config()), Some(other_trust)] {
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
    let retire = Message::Trust(TrustCall::Retire {
        feed_id: trust().feed_id,
    });
    for from in [None, Some(stranger), Some(order_actor())] {
        assert_eq!(
            code(deliver(trust_actor(), from, &held, &retire)),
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
            trust_actor(),
            Some(ours(AccountId::new(GENESIS))),
            &held,
            &governed
        )),
        1105,
        "an authority call delivered anywhere but the config"
    );
    let offer = Message::Offer {
        order_id: [0x0D; 32],
        order: order(),
    };
    for from in [None, Some(stranger), Some(ours(AccountId::new([0x99; 32])))] {
        assert_eq!(
            code(deliver(trust_actor(), from, &held, &offer)),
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
                order_id: [0x0E; 32],
                payload: vec![]
            }
        )),
        1107
    );
}

fn order() -> OrderAccount {
    OrderAccount {
        owner: [9; 32],
        feed_id: trust().feed_id,
        base_asset: [1; 32],
        quote_asset: [2; 32],
        decimals: 8,
        max_age_ms: 60_000,
        limit_price_q64: 1,
        filled: false,
    }
}

#[test]
fn the_retired_marker_cannot_be_a_trust() {
    assert_eq!(TrustState::read(RETIRED), Ok(TrustState::Retired));
    let smallest = FeedTrust {
        data_service_id: String::new(),
        signers: Vec::new(),
        ..trust()
    };
    assert!(RETIRED.len() < borsh::to_vec(&smallest).expect("encodes").len());
    assert!(FeedTrust::try_from_slice(RETIRED).is_err());
}

#[test]
fn the_largest_trust_registers() {
    let max = u8::try_from(pull_lib::MAX_SIGNERS).expect("fits");
    let largest = FeedTrust {
        data_service_id: "x".repeat(MAX_DATA_SERVICE_ID_LEN),
        signers: (1..=max).map(|i| [i; 20]).collect(),
        threshold: max,
        ..trust()
    };
    let registered = deliver(
        trust_actor(),
        Some(config()),
        &[],
        &Message::Trust(TrustCall::Register(largest.clone())),
    )
    .expect("registers");
    assert_eq!(
        registered
            .post_state
            .map(lee_core::account::ActorState::into_inner),
        Some(borsh::to_vec(&largest).expect("encodes"))
    );
}

#[test]
fn a_call_another_program_sends_in_a_transaction_the_key_signed_is_refused() {
    // A signature authorises the account for every delivery in the
    // transaction, so the signer's actor takes an authority call or an order
    // only as the transaction's own message.
    let key = AccountId::new(GENESIS);
    let elsewhere = Actor::new(AccountId::new([0x44; 32]), AccountId::new([0x99; 32]));
    let open = Message::OpenOrder {
        order_id: [0x0D; 32],
        feed_id: trust().feed_id,
        base_asset: [1; 32],
        quote_asset: [2; 32],
        decimals: 8,
        max_age_ms: 60_000,
        limit_price_q64: 1,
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
