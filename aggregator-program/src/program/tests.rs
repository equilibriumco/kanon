//! The handler one delivery at a time: what each actor decides from its own
//! state and its sender. `tests/` runs whole transactions through LEZ's
//! executor; these are the cases a transaction cannot easily reach.

use super::*;
use crate::address::price_account_id_for_feed;
use crate::publish::PublishError;
use crate::read::AssertError;
use borsh::BorshSerialize;
use lee_core::account::AccountId;
use verifier_core::backend::BackendError;
use verifier_core::decode::DecodeError;
use verifier_core::feed::MAX_SIGNERS;
use verifier_core::ConfigError;

const PROGRAM: AccountId = AccountId::new([7; 32]);
const ADMIN: [u8; 32] = [0xAD; 32];

fn feed() -> FeedAccount {
    let mut feed_id = [0u8; 32];
    feed_id[..3].copy_from_slice(b"BTC");
    FeedAccount {
        feed_id,
        base_asset: [1; 32],
        quote_asset: [2; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: vec![[3; 20], [4; 20], [5; 20]],
        threshold: 2,
        paused: false,
    }
}

fn stored(value: &impl BorshSerialize) -> Vec<u8> {
    borsh::to_vec(value).expect("encodes")
}

fn ours(account: AccountId) -> Actor {
    Actor::new(account, PROGRAM)
}

fn config() -> Actor {
    ours(admin_config_id(&PROGRAM))
}

fn feed_actor() -> Actor {
    ours(feed_account_id(&PROGRAM, &feed().feed_id))
}

fn price_actor() -> Actor {
    ours(price_account_id_for_feed(&PROGRAM, &feed().feed_id))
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
    handle(&input, &ADMIN)
}

/// The state `response` leaves, which must be a write.
fn written(response: Result<Response, Refusal>) -> Vec<u8> {
    response
        .expect("accepted")
        .post_state
        .expect("writes")
        .into_inner()
}

fn code(response: Result<Response, Refusal>) -> u32 {
    response.err().expect("refused").code()
}

/// A feed change, as the admin config sends it.
fn change(state: &[u8], call: FeedCall) -> Result<Response, Refusal> {
    deliver(feed_actor(), Some(config()), state, &Message::Feed(call))
}

/// An authority call, as `by`'s own actor sends it.
fn as_admin(by: [u8; 32], state: &[u8], call: AdminCall) -> Result<Response, Refusal> {
    deliver(
        config(),
        Some(ours(AccountId::new(by))),
        state,
        &Message::Authority(call),
    )
}

#[test]
fn a_refusal_exits_with_its_hundred_and_never_with_zero() {
    assert_eq!(exit_code(108), 1);
    assert_eq!(exit_code(1409), 14);
    assert_eq!(exit_code(2109), 21);
    assert_eq!(exit_code(99), 1, "an exit of zero would read as success");
    assert_eq!(exit_code(u32::MAX), u8::MAX);
}

/// One representative of every cause a message can be refused for. A cause
/// two families share (101, 102, 106, the 300 block) appears once: see
/// `a_shared_cause_keeps_one_number`.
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
    // 605 and 606 are not reachable on chain (the window refuses first),
    // and `kanon dry-run` still answers them, so they keep their numbers.
    let verify = [
        VerifyError::UnauthorisedSigner,
        VerifyError::ThresholdNotMet {
            met: 1,
            required: 2,
        },
        VerifyError::TimestampMismatch {
            expected: 1,
            found: 2,
        },
        VerifyError::TooManyPackages { max: 32 },
        VerifyError::StalePackage,
        VerifyError::FuturePackage,
        VerifyError::AssetMismatch,
        VerifyError::ValueOutOfRange,
        VerifyError::ScalingOutOfRange,
    ];
    let publish = [
        PublishError::AssetMismatch,
        PublishError::SourceMismatch,
        PublishError::NotNewer {
            stored: 2,
            offered: 1,
        },
    ];
    let admin = [
        AdminError::ConfigUndecodable,
        AdminError::NotSigned,
        AdminError::Unauthorised,
        AdminError::NoAuthority,
        AdminError::NotGenesisAdmin,
        AdminError::AlreadyInitialised,
        AdminError::AuthorityIsZero,
        AdminError::NoNomination,
        AdminError::NotTheNominee,
        AdminError::NoGenesisAuthority,
    ];

    let mut causes: Vec<Refusal> = vec![
        RouteError::Undecodable.into(),
        RouteError::NotFromAdminConfig.into(),
        RouteError::NotFromItsFeed.into(),
        RouteError::NotAnAuthorityCall.into(),
        RouteError::NotFromTheTransaction.into(),
        SubmitError::FeedNotOurs.into(),
        SubmitError::FeedUndecodable.into(),
        SubmitError::FeedPaused.into(),
        SubmitError::PriceAccountUndecodable.into(),
        SubmitError::FeedDeregistered.into(),
        RegisterError::AlreadyRegistered.into(),
        RegisterError::PairChanged.into(),
        ManageError::FeedMismatch.into(),
        ManageError::AlreadyPaused.into(),
        ManageError::NotPaused.into(),
    ];
    causes.extend(config.map(|e| Refusal::Submit(SubmitError::Config(e))));
    causes.extend(decode.map(|e| Refusal::Submit(SubmitError::Verify(VerifyError::Malformed(e)))));
    causes.extend(
        backend.map(|e| Refusal::Submit(SubmitError::Verify(VerifyError::InvalidSignature(e)))),
    );
    causes.extend(verify.map(|e| Refusal::Submit(SubmitError::Verify(e))));
    causes.extend(publish.map(|e| Refusal::Submit(SubmitError::Publish(e))));
    causes.extend(admin.map(Refusal::from));
    causes.extend(
        [
            AssertError::Unpublished,
            AssertError::NotRedStone,
            AssertError::PairMismatch,
            AssertError::BelowLimit {
                price: 1,
                at_least: 2,
            },
            AssertError::MaxAgeZero,
        ]
        .map(Refusal::from),
    );
    causes
}

#[test]
fn the_reserved_numbers_stay_unused() {
    // Causes an earlier LEZ had and a later one made structural or the
    // chain's: v0.2's price-account owner, clock and ownership refusals;
    // v0.3's stale claimed registration; and a feed too large for an account,
    // which 0.4 has no cap for. A number a caller learned for one cause must
    // not come back meaning another.
    let reserved = [104, 107, 201, 202, 203, 204, 801, 812, 902, 1002];
    for cause in every_cause() {
        assert!(
            !reserved.contains(&cause.code()),
            "{cause:?} reuses a reserved number"
        );
    }
}

#[test]
fn no_two_causes_share_a_code() {
    // ADR 23: a caller that cannot tell two failures apart cannot act on
    // either.
    let causes = every_cause();
    for (i, left) in causes.iter().enumerate() {
        for right in &causes[i + 1..] {
            assert_ne!(left.code(), right.code(), "{left:?} and {right:?}");
        }
    }
}

#[test]
fn a_shared_cause_keeps_one_number() {
    let pairs: [(Refusal, Refusal); 7] = [
        (
            SubmitError::FeedUndecodable.into(),
            RegisterError::FeedUndecodable.into(),
        ),
        (
            SubmitError::PriceAccountUndecodable.into(),
            RegisterError::PriceAccountUndecodable.into(),
        ),
        (
            SubmitError::FeedNotOurs.into(),
            ManageError::FeedNotOurs.into(),
        ),
        (
            SubmitError::FeedUndecodable.into(),
            ManageError::FeedUndecodable.into(),
        ),
        (
            SubmitError::FeedDeregistered.into(),
            ManageError::FeedDeregistered.into(),
        ),
        (
            SubmitError::Config(ConfigError::ThresholdZero).into(),
            RegisterError::Config(ConfigError::ThresholdZero).into(),
        ),
        (
            SubmitError::Config(ConfigError::ThresholdZero).into(),
            ManageError::Config(ConfigError::ThresholdZero).into(),
        ),
    ];
    for (left, right) in pairs {
        assert_eq!(left.code(), right.code(), "{left:?} and {right:?}");
    }
}

#[test]
fn a_message_that_is_not_one_of_ours_is_refused_with_a_code() {
    // Decoded by the handler rather than by `run_actor`, which would panic and
    // be charged the transaction's whole gas limit.
    let input = ReceiveInput {
        receiver: feed_actor(),
        from: None,
        grants: std::collections::BTreeSet::new(),
        pre_state: stored(&feed()).into(),
        message: vec![0xFF, 0xFF],
    };
    assert_eq!(code(handle(&input, &ADMIN)), 108);
}

#[test]
fn a_state_that_does_not_decode_is_reported_as_such() {
    let garbage = [0xFFu8; 7];
    assert_eq!(
        code(deliver(
            feed_actor(),
            None,
            &garbage,
            &Message::SubmitPrice { payload: vec![] }
        )),
        102
    );
    assert_eq!(
        code(change(
            &garbage,
            FeedCall::Pause {
                feed_id: feed().feed_id
            }
        )),
        102
    );
    assert_eq!(
        code(deliver(
            price_actor(),
            Some(feed_actor()),
            &garbage,
            &Message::Publish(publish_value())
        )),
        105
    );
    assert_eq!(
        code(as_admin(
            ADMIN,
            &garbage,
            AdminCall::PauseFeed {
                feed_id: feed().feed_id
            }
        )),
        802
    );
    assert_eq!(
        code(change(&garbage, FeedCall::Register(feed()))),
        102,
        "a corrupted feed state is reported as one, not as a registered feed"
    );
    assert_eq!(
        code(deliver(
            price_actor(),
            Some(feed_actor()),
            &garbage,
            &Message::PairIs {
                base: [1; 32],
                quote: [2; 32]
            }
        )),
        105,
        "the pair guard refuses a price state it cannot read rather than passing"
    );
}

fn publish_value() -> OraclePriceAccount {
    OraclePriceAccount {
        base_asset: AccountId::new([1; 32]),
        quote_asset: AccountId::new([2; 32]),
        price: 1,
        timestamp: 1,
        source_id: publish::REDSTONE_SOURCE_ID,
        confidence_interval: 0,
    }
}

#[test]
fn each_internal_message_is_accepted_from_its_one_sender_only() {
    let stranger = Actor::new(AccountId::new([0x11; 32]), AccountId::new([0x22; 32]));
    let another_feed = ours(feed_account_id(&PROGRAM, &[9; 32]));
    let register = Message::Feed(FeedCall::Register(feed()));
    for from in [None, Some(stranger), Some(feed_actor())] {
        assert_eq!(
            code(deliver(feed_actor(), from, &[], &register)),
            109,
            "{from:?}"
        );
    }
    let price = Message::Publish(publish_value());
    for from in [None, Some(stranger), Some(another_feed), Some(config())] {
        assert_eq!(
            code(deliver(price_actor(), from, &[], &price)),
            110,
            "{from:?}"
        );
    }
    let revoke = Message::Authority(AdminCall::RevokeAdmin);
    let held = stored(&admin::AdminAccount {
        admin: Some(ADMIN),
        pending: None,
    });
    assert_eq!(code(deliver(config(), None, &held, &revoke)), 111);
    assert_eq!(
        code(deliver(
            config(),
            Some(Actor::new(
                AccountId::new(ADMIN),
                AccountId::new([0x22; 32])
            )),
            &held,
            &revoke
        )),
        111,
        "another program's actor on the admin's account"
    );
    assert_eq!(
        code(deliver(
            feed_actor(),
            Some(ours(AccountId::new(ADMIN))),
            &held,
            &revoke
        )),
        111,
        "an authority call delivered anywhere but the admin config"
    );
}

#[test]
fn the_maximum_signer_set_fits_a_feed() {
    let max = u8::try_from(MAX_SIGNERS).expect("fits a u8");
    let set: Vec<[u8; 20]> = (1..=max).map(|i| [i; 20]).collect();
    let big = FeedAccount {
        signers: set.clone(),
        threshold: max,
        ..feed()
    };
    written(change(&[], FeedCall::Register(big)));
    let rotated = written(change(
        &stored(&feed()),
        FeedCall::Rotate {
            feed_id: feed().feed_id,
            signers: set,
            threshold: max,
        },
    ));
    let read = FeedAccount::try_from_slice(&rotated).expect("a feed");
    assert_eq!(read.signers.len(), MAX_SIGNERS);
}

#[test]
fn a_paused_feed_can_be_retired() {
    let paused = FeedAccount {
        paused: true,
        ..feed()
    };
    assert_eq!(
        written(change(
            &stored(&paused),
            FeedCall::Retire {
                feed_id: feed().feed_id
            }
        )),
        RETIRED
    );
}

#[test]
fn a_feed_named_by_another_id_is_refused() {
    let mut other = [0u8; 32];
    other[..3].copy_from_slice(b"ETH");
    assert_eq!(
        code(change(&stored(&feed()), FeedCall::Pause { feed_id: other })),
        1001
    );
}

#[test]
fn a_second_nomination_replaces_the_first_and_revoking_cancels_it() {
    let held = stored(&admin::AdminAccount {
        admin: Some(ADMIN),
        pending: Some([1; 32]),
    });
    let renominated = written(as_admin(
        ADMIN,
        &held,
        AdminCall::NominateAdmin { new_admin: [2; 32] },
    ));
    assert_eq!(
        code(as_admin([1; 32], &renominated, AdminCall::AcceptAdmin)),
        810
    );
    written(as_admin([2; 32], &renominated, AdminCall::AcceptAdmin));

    let revoked = written(as_admin(ADMIN, &held, AdminCall::RevokeAdmin));
    assert_eq!(
        code(as_admin([1; 32], &revoked, AdminCall::AcceptAdmin)),
        809,
        "a revocation takes the pending nomination with it"
    );
}

#[test]
fn a_pair_check_on_an_unpublished_price_account_passes_and_writes_nothing() {
    let response = deliver(
        price_actor(),
        Some(feed_actor()),
        &[],
        &Message::PairIs {
            base: [9; 32],
            quote: [9; 32],
        },
    )
    .expect("passes");
    assert_eq!(response.post_state, None);
}

fn assert_price(state: &[u8], at_least_q64: u128, max_age_ms: u64) -> Result<Response, Refusal> {
    deliver(
        price_actor(),
        None,
        state,
        &Message::AssertPrice {
            base_asset: [1; 32],
            quote_asset: [2; 32],
            at_least_q64,
            max_age_ms,
        },
    )
}

#[test]
fn a_price_that_satisfies_an_assertion_states_the_askers_window_and_writes_nothing() {
    let published = OraclePriceAccount {
        price: 500,
        timestamp: 1_000_000,
        ..publish_value()
    };
    let response = assert_price(&stored(&published), 500, 60_000).expect("at the limit passes");
    assert_eq!(response.post_state, None);
    let window = response.validity.timestamps;
    assert_eq!(
        window.start(),
        Some(1_000_000 - verifier_core::feed::MAX_AHEAD_MS)
    );
    assert_eq!(window.end(), Some(1_000_000 + 60_000 + 1));
}

#[test]
fn an_assertion_the_price_account_cannot_meet_is_refused_with_its_cause() {
    let published = OraclePriceAccount {
        price: 500,
        ..publish_value()
    };
    let held = stored(&published);
    assert_eq!(code(assert_price(&[], 1, 60_000)), 1101, "unpublished");
    let elsewhere = OraclePriceAccount {
        source_id: AccountId::new([0xEE; 32]),
        ..published.clone()
    };
    assert_eq!(code(assert_price(&stored(&elsewhere), 1, 60_000)), 1102);
    assert_eq!(
        code(deliver(
            price_actor(),
            None,
            &held,
            &Message::AssertPrice {
                base_asset: [9; 32],
                quote_asset: [2; 32],
                at_least_q64: 1,
                max_age_ms: 60_000,
            }
        )),
        1103
    );
    assert_eq!(code(assert_price(&held, 501, 60_000)), 1104, "one above");
    assert_eq!(code(assert_price(&held, 1, 0)), 1105);
    assert_eq!(code(assert_price(&[0xFF; 7], 1, 60_000)), 105);
}

#[test]
fn an_admin_call_another_program_sends_in_a_transaction_the_admin_signed_is_refused() {
    // The admin's signature authorises the admin's account for every delivery
    // in the transaction, including a message some other program running in
    // it sends to the admin's actor here. Only the transaction's own message
    // is the admin asking.
    let admin = AccountId::new(ADMIN);
    let elsewhere = Actor::new(AccountId::new([0x44; 32]), AccountId::new([0x99; 32]));
    let input = |from| ReceiveInput {
        receiver: ours(admin),
        from,
        grants: [ours(admin)].into(),
        pre_state: Vec::new().into(),
        message: borsh::to_vec(&Message::Admin(AdminCall::RevokeAdmin)).expect("encodes"),
    };
    assert_eq!(code(handle(&input(Some(elsewhere)), &ADMIN)), 112);
    assert_eq!(
        code(handle(
            &input(Some(ours(AccountId::new([0x44; 32])))),
            &ADMIN
        )),
        112,
        "not even from this program's own actor elsewhere"
    );
    let forwarded = handle(&input(None), &ADMIN)
        .expect("the transaction's own message is the admin asking")
        .sync_messages;
    assert_eq!(forwarded.len(), 1);
    assert_eq!(forwarded[0].to, config(), "forwarded to the admin config");
}

#[test]
fn no_other_state_this_program_keeps_decodes_as_a_price_account() {
    // `AssertPrice` is accepted at any of this program's actors and reads the
    // receiver's state as a price account. That is safe because no other state
    // the program writes has a price account's length, and borsh refuses
    // trailing or missing bytes; this holds the lengths apart, so the argument
    // is checked rather than incidental.
    let price = stored(&publish_value()).len();
    assert_eq!(price, 136, "RFP-019's six fixed-size fields");
    let max = u8::try_from(MAX_SIGNERS).expect("fits a u8");
    for n in 0..=max {
        let feed = FeedAccount {
            signers: (0..n).map(|i| [i; 20]).collect(),
            ..feed()
        };
        assert_ne!(stored(&feed).len(), price, "a feed with {n} signers");
    }
    for admin in [
        admin::AdminAccount {
            admin: None,
            pending: None,
        },
        admin::AdminAccount {
            admin: Some(ADMIN),
            pending: None,
        },
        admin::AdminAccount {
            admin: Some(ADMIN),
            pending: Some(ADMIN),
        },
    ] {
        assert_ne!(stored(&admin).len(), price, "{admin:?}");
    }
    assert_ne!(RETIRED.len(), price, "the retired marker");
}
