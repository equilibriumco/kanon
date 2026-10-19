//! The administrative path as transactions on LEZ 0.4.
//!
//! Each runs through LEZ's own executor: the signer's actor, the admin config
//! it asks, and the feed the config changes. These check the authority each
//! call leaves is the one the next call meets, and that each internal message
//! is refused from anyone but its one sender.
//!
//! v0.2's ownership tests (812's unowned and pristine signers, rule 7) are
//! gone: since v0.3 accounts have no owner, and a signer is a signer.

mod support;

use aggregator_program::address::admin_config_id;
use aggregator_program::admin::AdminAccount;
use aggregator_program::{AdminCall, FeedAccount, FeedCall, Message};
use lee_core::account::AccountId;
use support::chain::{Chain, GENESIS, PROGRAM};

const NEXT: [u8; 32] = [0x5A; 32];
const STRANGER: [u8; 32] = [0x11; 32];

fn stored(chain: &Chain) -> AdminAccount {
    borsh::from_slice(&chain.state(&admin_config_id(&PROGRAM))).expect("an authority")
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
    assert_eq!(chain.admin(STRANGER, AdminCall::InitialiseAdmin), Err(806));
    chain
        .admin(GENESIS, AdminCall::InitialiseAdmin)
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
    assert_eq!(chain.admin(GENESIS, AdminCall::InitialiseAdmin), Err(807));
}

#[test]
fn a_build_without_a_genesis_key_cannot_initialise() {
    let mut chain = Chain::at(0);
    chain.genesis = [0; 32];
    assert_eq!(chain.admin(GENESIS, AdminCall::InitialiseAdmin), Err(811));
}

#[test]
fn a_handover_lands_in_two_transactions_and_moves_the_authority_once() {
    let mut chain = Chain::administered(0);
    assert_eq!(
        chain.admin(STRANGER, AdminCall::NominateAdmin { new_admin: NEXT }),
        Err(804)
    );
    chain
        .admin(GENESIS, AdminCall::NominateAdmin { new_admin: NEXT })
        .expect("the authority nominates");

    // Nothing has moved yet, which is the point of the two steps.
    assert_eq!(administers(&chain, GENESIS), Ok(()));
    assert_eq!(administers(&chain, NEXT), Err(804));
    assert_eq!(chain.admin(STRANGER, AdminCall::AcceptAdmin), Err(810));

    chain
        .admin(NEXT, AdminCall::AcceptAdmin)
        .expect("the nominee accepts");
    assert_eq!(administers(&chain, NEXT), Ok(()));
    assert_eq!(
        administers(&chain, GENESIS),
        Err(804),
        "the outgoing authority keeps nothing"
    );
    assert_eq!(
        chain.admin(NEXT, AdminCall::AcceptAdmin),
        Err(809),
        "the nomination is spent"
    );
}

#[test]
fn the_zero_key_cannot_be_nominated() {
    let mut chain = Chain::administered(0);
    assert_eq!(
        chain.admin(GENESIS, AdminCall::NominateAdmin { new_admin: [0; 32] }),
        Err(808)
    );
}

#[test]
fn a_revocation_leaves_nobody_able_to_administer_for_good() {
    let mut chain = Chain::administered(0);
    assert_eq!(chain.admin(STRANGER, AdminCall::RevokeAdmin), Err(804));
    chain
        .admin(GENESIS, AdminCall::RevokeAdmin)
        .expect("the authority revokes");
    assert_eq!(administers(&chain, GENESIS), Err(805));
    assert_eq!(
        chain.admin(GENESIS, AdminCall::InitialiseAdmin),
        Err(807),
        "the genesis key is spent"
    );
}

#[test]
fn an_admin_call_the_account_did_not_sign_is_refused() {
    let mut chain = Chain::administered(0);
    let genesis = AccountId::new(GENESIS);
    assert_eq!(
        chain.send(
            genesis,
            &Message::Admin(AdminCall::RevokeAdmin),
            &[],
            &[admin_config_id(&PROGRAM)],
        ),
        Err(803)
    );
    assert_eq!(administers(&chain, GENESIS), Ok(()));
}

#[test]
fn an_authority_call_sent_by_a_transaction_is_refused() {
    // The admin config's own message, sent straight to it: no actor of this
    // program asked, so nothing vouches for who `by` is.
    let mut chain = Chain::administered(0);
    let config = admin_config_id(&PROGRAM);
    assert_eq!(
        chain.send(
            config,
            &Message::Authority(AdminCall::RevokeAdmin),
            &[AccountId::new(GENESIS)],
            &[],
        ),
        Err(111)
    );
    assert_eq!(administers(&chain, GENESIS), Ok(()));
}

#[test]
fn a_feed_change_sent_by_a_transaction_is_refused() {
    let mut chain = Chain::administered(0);
    let mut feed_id = [0u8; 32];
    feed_id[..3].copy_from_slice(b"BTC");
    let feed = aggregator_program::feed_account_id(&PROGRAM, &feed_id);
    chain.set(feed, Vec::new());
    assert_eq!(
        chain.send(
            feed,
            &Message::Feed(FeedCall::Register(FeedAccount {
                feed_id,
                base_asset: [1; 32],
                quote_asset: [2; 32],
                decimals: 8,
                max_age_ms: 60_000,
                signers: vec![[3; 20]],
                threshold: 1,
                paused: false,
            })),
            &[AccountId::new(GENESIS)],
            &[],
        ),
        Err(109)
    );
}

#[test]
fn a_program_the_admin_signs_a_transaction_for_cannot_speak_for_the_admin() {
    // On LEZ 0.4 a signature authorises the signer's account for every
    // delivery in the transaction, whoever sends it. So when the admin signs a
    // transaction that runs some other program, that program can deliver an
    // admin call to the admin's own actor with `is_authorized` set. Run
    // through LEZ's executor: the admin signs a transaction to another
    // program, which forwards `RevokeAdmin` to the admin's actor here.
    use lee_core::account::Actor;
    use support::chain::FORWARDER;

    let mut chain = Chain::administered(0);
    let admin = AccountId::new(GENESIS);
    let admins_actor = Chain::actor(admin);
    let config = Chain::actor(admin_config_id(&PROGRAM));
    let forwarder = Actor::new(admin, FORWARDER);
    let revoke = borsh::to_vec(&Message::Admin(AdminCall::RevokeAdmin)).expect("encodes");
    assert_eq!(
        chain.deliver_bytes(
            forwarder,
            &borsh::to_vec(&(admins_actor, revoke)).expect("encodes"),
            &[admin],
            &[forwarder, admins_actor, config],
        ),
        Err(112),
        "a program the admin signed for is not the admin"
    );
    assert_eq!(
        administers(&chain, GENESIS),
        Ok(()),
        "and the authority is untouched"
    );
}
