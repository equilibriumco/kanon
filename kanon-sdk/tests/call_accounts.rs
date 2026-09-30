//! Every call this crate builds is one the aggregator's own `plan` accepts.
//!
//! v0.2 held the account order against the committed IDL. v0.3 has no IDL, and
//! a stronger check to hand: the program's `plan` is a host function, and it
//! refuses a call whose accounts are not the ones its instruction derives
//! (108-111) or whose signer did not sign (803). So each call is turned into the
//! `PlanInput` the chain would build from it and planned — with the signer
//! signing where the constructor says one must, and nobody signing otherwise.

use aggregator_program::{try_plan, FeedAccount, Instruction};
use kanon_sdk::call::{self, Call};
use kanon_sdk::feed::Feed;
use lee_core::account::AccountId;
use lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID;
use lee_core::program::{AccountMeta, PlanInput};
use verifier_core::{AssetPair, SignerAddress};

const PROGRAM: AccountId = AccountId::new([7; 32]);
const ADMIN: [u8; 32] = [0xAD; 32];

fn feed_id() -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..3].copy_from_slice(b"BTC");
    id
}

/// The metadata the chain builds from a call's selectors: an account signs if
/// it is `signer`'s native-balance shard.
fn input(call: &Call, signer: Option<AccountId>) -> PlanInput {
    PlanInput {
        self_account_id: PROGRAM,
        caller_account_id: None,
        accounts: call
            .accounts
            .iter()
            .map(|selector| AccountMeta {
                account_id: selector.account_id,
                is_authorized: Some(selector.account_id) == signer
                    && selector.program_account_id == NATIVE_TOKEN_PROGRAM_ID,
                program_account_id: selector.program_account_id,
            })
            .collect(),
        instruction_data: borsh::to_vec(&call.instruction).expect("encodes"),
    }
}

/// Plans `call` as the chain would; `Ok` when the program accepts it.
fn plan(call: &Call, signer: Option<AccountId>) -> Result<(), u32> {
    try_plan(&input(call, signer), call.instruction.clone(), &ADMIN)
        .map(drop)
        .map_err(|refusal| refusal.code())
}

fn every_call() -> Vec<(&'static str, Call, Option<AccountId>)> {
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
    let admin = AccountId::new(ADMIN);
    vec![
        (
            "register_feed",
            call::register_feed(&PROGRAM, admin, &feed),
            Some(admin),
        ),
        (
            "update_signer_set",
            call::update_signer_set(&PROGRAM, admin, feed_id, vec![[9; 20]], 1),
            Some(admin),
        ),
        (
            "deregister_feed",
            call::deregister_feed(&PROGRAM, admin, feed_id),
            Some(admin),
        ),
        (
            "pause_feed",
            call::pause_feed(&PROGRAM, admin, feed_id),
            Some(admin),
        ),
        (
            "unpause_feed",
            call::unpause_feed(&PROGRAM, admin, feed_id),
            Some(admin),
        ),
        (
            "initialise_admin",
            call::initialise_admin(&PROGRAM, admin),
            Some(admin),
        ),
        (
            "nominate_admin",
            call::nominate_admin(&PROGRAM, admin, [0x5A; 32]),
            Some(admin),
        ),
        (
            "accept_admin",
            call::accept_admin(&PROGRAM, admin),
            Some(admin),
        ),
        (
            "revoke_admin",
            call::revoke_admin(&PROGRAM, admin),
            Some(admin),
        ),
    ]
}

#[test]
fn every_administrative_call_is_one_the_program_plans() {
    for (name, call, signer) in every_call() {
        plan(&call, signer).unwrap_or_else(|code| panic!("{name}: the program refused {code}"));
    }
}

#[test]
fn every_administrative_call_needs_its_signer() {
    for (name, call, _) in every_call() {
        assert_eq!(plan(&call, None), Err(803), "{name}");
    }
}

#[test]
fn every_instruction_has_a_call() {
    // No wildcard arm: an instruction added to the program and not to
    // `call` stops this compiling.
    let covered: Vec<&str> = every_call().iter().map(|(name, _, _)| *name).collect();
    let name = |instruction: &Instruction| match instruction {
        Instruction::SubmitPrice { .. } => "submit_price",
        Instruction::RegisterFeed { .. } => "register_feed",
        Instruction::UpdateSignerSet { .. } => "update_signer_set",
        Instruction::DeregisterFeed { .. } => "deregister_feed",
        Instruction::PauseFeed { .. } => "pause_feed",
        Instruction::UnpauseFeed { .. } => "unpause_feed",
        Instruction::InitialiseAdmin => "initialise_admin",
        Instruction::NominateAdmin { .. } => "nominate_admin",
        Instruction::AcceptAdmin => "accept_admin",
        Instruction::RevokeAdmin => "revoke_admin",
    };
    for (expected, call, _) in every_call() {
        assert_eq!(name(&call.instruction), expected);
    }
    assert_eq!(
        covered.len(),
        9,
        "the nine administrative calls, and submit_price below"
    );
}

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

#[test]
fn a_submission_names_the_feed_and_its_price_account_and_nobody_signs() {
    let vector = vectors::named("BTC");
    let mut feed_id = [0u8; 32];
    feed_id[..vector.feed_id.len()].copy_from_slice(vector.feed_id.as_bytes());
    let registration = FeedAccount {
        feed_id,
        base_asset: [1; 32],
        quote_asset: [2; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: vector.signers.iter().map(|s| s.0).collect(),
        threshold: 3,
        paused: false,
    };
    let submission = call::submit_price(&PROGRAM, &registration, vector.payload.clone());
    assert_eq!(
        submission.accounts.len(),
        2,
        "the feed and its price account"
    );
    plan(&submission, None).expect("the program plans a captured submission nobody signs");
}
