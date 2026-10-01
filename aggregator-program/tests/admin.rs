//! The administrative path as transactions on LEZ v0.3.
//!
//! The unit tests in `program.rs` cover the transitions account by account.
//! These run them through `plan`, `validate_plan` and the admin config's
//! `apply`, and check the authority each one leaves is the one the next
//! instruction meets.
//!
//! v0.2's ownership tests (812's unowned and pristine signers, rule 7) are
//! gone: v0.3 accounts have no owner, and a signer is a signer.

mod support;

use aggregator_program::address::admin_config_id;
use aggregator_program::admin::AdminAccount;
use aggregator_program::{FeedAccount, Instruction};
use support::chain::{Chain, GENESIS, PROGRAM};

const NEXT: [u8; 32] = [0x5A; 32];
const STRANGER: [u8; 32] = [0x11; 32];

fn stored(chain: &Chain) -> AdminAccount {
    borsh::from_slice(&chain.shard(&admin_config_id(&PROGRAM))).expect("an authority")
}

/// Whether `key` may exercise the authority, asked the way every gated
/// instruction asks: by trying one.
fn administers(chain: &Chain, key: [u8; 32]) -> Result<(), u32> {
    let mut probe = chain.clone();
    let mut feed_id = [0u8; 32];
    feed_id[..5].copy_from_slice(b"PROBE");
    probe.register(
        key,
        &FeedAccount {
            feed_id,
            base_asset: [1; 32],
            quote_asset: [2; 32],
            decimals: 8,
            max_age_ms: 60_000,
            signers: vec![[3; 20]],
            threshold: 1,
            paused: false,
        },
    )
}

#[test]
fn the_genesis_key_establishes_the_authority_once() {
    let mut chain = Chain::at(0);
    assert_eq!(
        chain.admin(STRANGER, Instruction::InitialiseAdmin),
        Err(806)
    );
    chain
        .admin(GENESIS, Instruction::InitialiseAdmin)
        .expect("the genesis key initialises");
    assert_eq!(
        stored(&chain),
        AdminAccount {
            admin: Some(GENESIS),
            pending: None,
        }
    );
    assert_eq!(administers(&chain, GENESIS), Ok(()));
    assert_eq!(administers(&chain, STRANGER), Err(804));
    assert_eq!(chain.admin(GENESIS, Instruction::InitialiseAdmin), Err(807));
}

#[test]
fn a_build_without_a_genesis_key_cannot_initialise() {
    use lee_core::account::AccountId;

    let mut chain = Chain::at(0);
    assert_eq!(
        chain.run(
            vec![
                Chain::meta(admin_config_id(&PROGRAM)),
                Chain::signer(AccountId::new(GENESIS)),
            ],
            Instruction::InitialiseAdmin,
            &[0; 32],
        ),
        Err(811)
    );
}

#[test]
fn a_handover_lands_in_two_transactions_and_moves_the_authority_once() {
    let mut chain = Chain::administered(0);
    assert_eq!(
        chain.admin(STRANGER, Instruction::NominateAdmin { new_admin: NEXT }),
        Err(804)
    );
    chain
        .admin(GENESIS, Instruction::NominateAdmin { new_admin: NEXT })
        .expect("the authority nominates");

    // Nothing has moved yet, which is the point of the two steps.
    assert_eq!(administers(&chain, GENESIS), Ok(()));
    assert_eq!(administers(&chain, NEXT), Err(804));
    assert_eq!(chain.admin(STRANGER, Instruction::AcceptAdmin), Err(810));

    chain
        .admin(NEXT, Instruction::AcceptAdmin)
        .expect("the nominee accepts");
    assert_eq!(administers(&chain, NEXT), Ok(()));
    assert_eq!(
        administers(&chain, GENESIS),
        Err(804),
        "the outgoing authority keeps nothing"
    );
    assert_eq!(
        chain.admin(NEXT, Instruction::AcceptAdmin),
        Err(809),
        "the nomination is spent"
    );
}

#[test]
fn the_zero_key_cannot_be_nominated() {
    let mut chain = Chain::administered(0);
    assert_eq!(
        chain.admin(GENESIS, Instruction::NominateAdmin { new_admin: [0; 32] }),
        Err(808)
    );
}

#[test]
fn a_revocation_leaves_nobody_able_to_administer_for_good() {
    let mut chain = Chain::administered(0);
    assert_eq!(chain.admin(STRANGER, Instruction::RevokeAdmin), Err(804));
    chain
        .admin(GENESIS, Instruction::RevokeAdmin)
        .expect("the authority revokes");
    assert_eq!(administers(&chain, GENESIS), Err(805));
    assert_eq!(
        chain.admin(GENESIS, Instruction::InitialiseAdmin),
        Err(807),
        "the genesis key is spent"
    );
}

#[test]
fn an_admin_instruction_to_another_config_account_is_refused() {
    use lee_core::account::AccountId;

    let mut chain = Chain::administered(0);
    assert_eq!(
        chain.run(
            vec![
                Chain::meta(AccountId::new([0xC0; 32])),
                Chain::signer(AccountId::new(GENESIS)),
            ],
            Instruction::RevokeAdmin,
            &GENESIS,
        ),
        Err(111)
    );
}
