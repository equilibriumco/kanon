//! The same failure, asked of both modes, answered the same way.
//!
//! U6 asks for a clear, actionable error per failure mode, and the claim this
//! repository makes about it is stronger than two taxonomies kept in step: one
//! enum in `verifier-core` decides, and `pull-lib` returns it unchanged while
//! the aggregator's `plan` wraps it. So the parity is an *identity* on the shared causes,
//! and that is what these tests assert -- `push == SubmitError::Verify(pull)`,
//! value for value, rather than code against code.
//!
//! # Why this file is here and not in `pull-lib`
//!
//! It has to see both callers, and `pull-lib` must never see the aggregator --
//! that is M3-02. So `pull-lib` is a *dev*-dependency of this crate, which is the
//! direction that costs nothing. Two separate things make that true, and they are
//! worth keeping apart.
//!
//! Cargo is why the edge cannot reach: a dev-dependency sits outside
//! `--edges normal,build`, so it does not appear in `pull-lib`'s build closure at
//! all. The dependency also points away from the pull path rather than into it,
//! and it exists only in a test binary.
//!
//! CI is what refuses the reverse. `pull-independence` pins that closure to an
//! allow-list, and it runs against this edge: with this dependency in place both
//! closures still come back as exactly `kanon-clock, pull-lib, verifier-core` and
//! that plus `reference-consumer-pull`. Adding the aggregator to `pull-lib`'s
//! `[dependencies]` is what the job exists to fail.
//!
//! # What parity cannot mean
//!
//! Four asymmetries, each real and none of them a defect. They are named here
//! because the honest version of "the errors agree" has to say where they do not.
//!
//! - **Push has no clock to refuse with.** On LEZ v0.3 `plan` verifies at the
//!   payload's own moment and states the freshness window to the chain, which
//!   refuses the transaction outright. Pull reads a clock and answers 605 or
//!   606; push answers nothing the program chose.
//! - **A configuration failure arrives at a different moment.** Push checks a
//!   registered feed's configuration in `plan` and can fail at
//!   `SubmitError::Config`; a pull consumer built its `FeedConfig` before
//!   calling, so `VerifyError::InvalidConfig` is unreachable through
//!   `verify_price`.
//! - **An asset mismatch is a different number.** Pull compares the pair the
//!   caller expects (607). v0.3's `plan` cannot read the price account, so push
//!   compares the published pair in that account's `apply`, as a publish
//!   refusal (701). Same cause, different layer, different code.
//! - **The account layer has no pull analogue.** A feed account, a price account
//!   and a publish are push's alone. `every_submit_cause_is_classified` is what
//!   keeps that list honest as the push taxonomy grows.

mod support;

use aggregator_program::address::{feed_account_id, price_account_id};
use aggregator_program::publish::REDSTONE_SOURCE_ID;
use aggregator_program::submit::SubmitError;
use aggregator_program::{try_plan, FeedAccount, Instruction, Refusal};
use kanon_idl::OraclePriceAccount;
use lee_core::account::AccountId;
use lee_core::program::PlanInput;
use pull_lib::{
    verify_price, AssetPair, FeedConfig, InProgramBackend, PullConfig, SignerAddress, VerifyError,
    CLOCK_ACCOUNT_ID,
};
use support::chain::{Chain, OUTSIDE_WINDOW, PROGRAM};

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

use vectors::Vector;

const DECIMALS: u8 = 8;
const MAX_AGE_MS: u64 = 60_000;
const THRESHOLD: u8 = 3;
const BASE: [u8; 32] = [0xB7; 32];
const QUOTE: [u8; 32] = [0x05; 32];
const DATA_SERVICE: &str = "redstone-primary-prod";

fn padded(name: &str) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..name.len()].copy_from_slice(name.as_bytes());
    id
}

fn pair() -> AssetPair {
    AssetPair::new(BASE, QUOTE)
}

/// The registered feed, as push reads it.
fn registration(v: &Vector, signers: &[SignerAddress], threshold: u8) -> FeedAccount {
    FeedAccount {
        feed_id: padded(&v.feed_id),
        base_asset: BASE,
        quote_asset: QUOTE,
        decimals: DECIMALS,
        max_age_ms: MAX_AGE_MS,
        signers: signers.iter().map(|s| s.0).collect(),
        threshold,
        paused: false,
    }
}

/// The same configuration, as a pull consumer holds it. Built from the same
/// values as `registration`, which is what makes the comparison a statement
/// about the two paths rather than about two configurations.
fn pull_config<'a>(v: &Vector, signers: &'a [SignerAddress], threshold: u8) -> PullConfig<'a> {
    PullConfig {
        data_service_id: DATA_SERVICE,
        feed: FeedConfig::try_new(
            v.feed_id.as_bytes(),
            pair(),
            DECIMALS,
            MAX_AGE_MS,
            signers,
            threshold,
        )
        .expect("the same feed the account stores"),
    }
}

fn clock_bytes(now_ms: u64) -> [u8; 16] {
    let mut data = [0u8; 16];
    data[8..].copy_from_slice(&now_ms.to_le_bytes());
    data
}

fn pull(
    v: &Vector,
    payload: &[u8],
    signers: &[SignerAddress],
    threshold: u8,
    expected: &AssetPair,
    now_ms: u64,
) -> VerifyError {
    verify_price(
        payload,
        &pull_config(v, signers, threshold),
        expected,
        &CLOCK_ACCOUNT_ID,
        &clock_bytes(now_ms),
        &InProgramBackend::new(),
    )
    .expect_err("this case is a failure in pull")
}

fn accounts(feed: &FeedAccount) -> Vec<lee_core::program::AccountMeta> {
    let at = feed_account_id(&PROGRAM, &feed.feed_id);
    vec![
        Chain::meta(at),
        Chain::meta(price_account_id(&PROGRAM, &at)),
    ]
}

/// Push's plan for the same submission. Every shared cause is refused here,
/// before any account's data is read.
fn push(v: &Vector, payload: &[u8], signers: &[SignerAddress], threshold: u8) -> Refusal {
    let feed = registration(v, signers, threshold);
    let instruction = Instruction::SubmitPrice {
        registration: feed.clone(),
        payload: payload.to_vec(),
    };
    let input = PlanInput {
        self_account_id: PROGRAM,
        caller_account_id: None,
        accounts: accounts(&feed),
        instruction_data: borsh::to_vec(&instruction).expect("encodes"),
    };
    try_plan(&input, instruction, &[0; 32])
        .err()
        .expect("this case is a failure in push")
}

#[test]
fn every_shared_cause_is_the_same_value_in_both_modes() {
    // The identity, over the causes the same input reaches in both paths. Not a
    // code comparison: `pull-lib` assigns no numbers on purpose -- a library
    // consumer decides what a failure means to it -- so the thing both modes
    // share is the value, and the number push puts on it is derived from that.
    let v = vectors::named("BTC");
    let signers = v.signers.clone();

    let mut stranger = signers.clone();
    stranger[0] = SignerAddress([0xAA; 20]);

    let mut padded_roster = signers.clone();
    padded_roster.push(SignerAddress([0xA1; 20]));
    padded_roster.push(SignerAddress([0xA2; 20]));

    let truncated = &v.payload[..v.payload.len() / 2];

    let cases: Vec<(&str, &[u8], &[SignerAddress], u8)> = vec![
        (
            "a payload that is not a payload",
            truncated,
            &signers,
            THRESHOLD,
        ),
        (
            "a signer the roster does not name",
            &v.payload,
            &stranger,
            THRESHOLD,
        ),
        (
            "a threshold the payload cannot reach",
            &v.payload,
            &padded_roster,
            6,
        ),
    ];
    for (name, payload, roster, threshold) in cases {
        let pull = pull(&v, payload, roster, threshold, &pair(), v.timestamp_ms);
        assert_eq!(
            push(&v, payload, roster, threshold),
            Refusal::Submit(SubmitError::Verify(pull)),
            "{name}: push wrapped a different cause than pull returned"
        );
    }
}

#[test]
fn freshness_is_the_programs_refusal_in_pull_and_the_chains_in_push() {
    // The first asymmetry, asserted rather than only described.
    let v = vectors::named("BTC");
    let signers = v.signers.clone();
    let feed = registration(&v, &signers, THRESHOLD);
    for (name, now, code) in [
        ("past the window", v.timestamp_ms + MAX_AGE_MS + 1, 605),
        (
            "behind the payload by more than the allowed skew",
            v.timestamp_ms - verifier_core::feed::MAX_AHEAD_MS - 1,
            606,
        ),
    ] {
        let pull = pull(&v, &v.payload, &signers, THRESHOLD, &pair(), now);
        assert_eq!(SubmitError::Verify(pull).code(), code, "{name}: pull");

        let mut chain = Chain::at(now);
        chain.set(
            feed_account_id(&PROGRAM, &feed.feed_id),
            borsh::to_vec(&feed).expect("encodes"),
        );
        let outcome = chain.run(
            accounts(&feed),
            Instruction::SubmitPrice {
                registration: feed.clone(),
                payload: v.payload.clone(),
            },
            &[0; 32],
        );
        assert_eq!(outcome, Err(OUTSIDE_WINDOW), "{name}: push");
    }
}

/// How far a `SubmitError` variant reaches across the two modes.
#[derive(Debug, PartialEq, Eq)]
enum Reach {
    /// The same value pull returns, wrapped.
    Shared,
    /// Pull reaches this cause, but earlier -- when the consumer built its
    /// configuration rather than when it verified.
    SharedEarlier,
    /// Push's alone: there is no feed account, price account or publish in pull.
    PushOnly,
}

#[test]
fn every_submit_cause_is_classified() {
    // This match has no wildcard arm, so the next variant added to
    // `SubmitError` fails to compile here until someone decides whether pull
    // can reach it. It does not prove the classification right; it forces the
    // decision.
    fn reach(err: &SubmitError) -> Reach {
        match err {
            SubmitError::Verify(_) => Reach::Shared,
            SubmitError::Config(_) => Reach::SharedEarlier,
            SubmitError::FeedNotOurs
            | SubmitError::FeedDeregistered
            | SubmitError::FeedUndecodable
            | SubmitError::FeedPaused
            | SubmitError::PriceAccountUndecodable
            | SubmitError::RegistrationChanged
            | SubmitError::Publish(_) => Reach::PushOnly,
        }
    }

    assert_eq!(
        reach(&SubmitError::Verify(VerifyError::UnauthorisedSigner)),
        Reach::Shared
    );
    assert_eq!(reach(&SubmitError::FeedPaused), Reach::PushOnly);
}

#[test]
fn an_asset_mismatch_is_one_cause_under_two_codes() {
    // U6 names asset mismatch. The caller's claim about the pair is a parameter
    // in pull and account state in push, and on v0.3 push meets it in the
    // price account's `apply`, not in verification.
    let v = vectors::named("BTC");
    let signers = v.signers.clone();
    let elsewhere = AssetPair::new([0xEE; 32], QUOTE);

    let pull = pull(
        &v,
        &v.payload,
        &signers,
        THRESHOLD,
        &elsewhere,
        v.timestamp_ms,
    );
    assert_eq!(pull, VerifyError::AssetMismatch);
    assert_eq!(SubmitError::Verify(pull).code(), 607);

    let feed = registration(&v, &signers, THRESHOLD);
    let at = feed_account_id(&PROGRAM, &feed.feed_id);
    let mut chain = Chain::at(v.timestamp_ms);
    chain.set(at, borsh::to_vec(&feed).expect("encodes"));
    let published = OraclePriceAccount {
        base_asset: AccountId::new(elsewhere.base),
        quote_asset: AccountId::new(elsewhere.quote),
        price: 1,
        timestamp: v.timestamp_ms - 1,
        source_id: REDSTONE_SOURCE_ID,
        confidence_interval: 0,
    };
    chain.set(
        price_account_id(&PROGRAM, &at),
        borsh::to_vec(&published).expect("encodes"),
    );
    let outcome = chain.run(
        accounts(&feed),
        Instruction::SubmitPrice {
            registration: feed.clone(),
            payload: v.payload.clone(),
        },
        &[0; 32],
    );
    assert_eq!(
        outcome,
        Err(701),
        "the account says one pair and the feed another"
    );
}
