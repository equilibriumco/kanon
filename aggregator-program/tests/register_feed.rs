//! Registration as a transaction, on LEZ v0.3.
//!
//! The unit tests in `program.rs` cover what each account's `apply` decides.
//! These run it through `plan`, LEZ's `validate_plan` and each account's
//! `apply`, and check what it leaves is what the submission path reads.
//!
//! v0.2's squatting test is gone with the attack: a program's shard of an
//! account is written only by that program, so nobody can put state where a
//! feed will be registered.

mod support;

use aggregator_program::address::{feed_account_id, price_account_id};
use aggregator_program::FeedAccount;
use support::chain::{Chain, GENESIS, PROGRAM};

const STRANGER: [u8; 32] = [0x11; 32];

fn feed_id(name: &[u8]) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..name.len()].copy_from_slice(name);
    id
}

fn feed(name: &[u8]) -> FeedAccount {
    FeedAccount {
        feed_id: feed_id(name),
        base_asset: [0xB7; 32],
        quote_asset: [0x05; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: (1..=5).map(|i| [i; 20]).collect(),
        threshold: 3,
        paused: false,
    }
}

#[test]
fn a_registration_writes_the_feed_a_submission_reads() {
    let mut chain = Chain::administered(0);
    let btc = feed(b"BTC");
    chain.register(GENESIS, &btc).expect("a usable feed");

    let stored = chain.feed(&btc.feed_id);
    assert_eq!(stored, btc);
    let addresses = stored.signer_addresses();
    let config = stored.config(&addresses).expect("configures");
    assert_eq!(config.feed_id(), &btc.feed_id);
    assert_eq!(config.threshold(), 3);
    let at = feed_account_id(&PROGRAM, &btc.feed_id);
    assert!(
        chain.shard(&price_account_id(&PROGRAM, &at)).is_empty(),
        "registration reads the price account and writes nothing to it"
    );
}

#[test]
fn registering_the_same_feed_id_twice_is_refused() {
    // R2: one feed id has one address, so the second registration arrives at
    // an account already holding a feed.
    let mut chain = Chain::administered(0);
    let sol = feed(b"SOL");
    chain
        .register(GENESIS, &sol)
        .expect("the first registration");
    let other = FeedAccount {
        threshold: 2,
        ..sol.clone()
    };
    assert_eq!(chain.register(GENESIS, &other), Err(901));
    assert_eq!(chain.feed(&sol.feed_id), sol, "the first is untouched");
}

#[test]
fn two_feeds_are_two_accounts() {
    let mut chain = Chain::administered(0);
    let (btc, eth) = (feed(b"BTC"), feed(b"ETH"));
    assert_ne!(
        feed_account_id(&PROGRAM, &btc.feed_id),
        feed_account_id(&PROGRAM, &eth.feed_id)
    );
    chain.register(GENESIS, &btc).expect("BTC");
    chain.register(GENESIS, &eth).expect("ETH lands beside it");
    assert_eq!(chain.feed(&btc.feed_id), btc);
    assert_eq!(chain.feed(&eth.feed_id), eth);
}

#[test]
fn only_the_authority_registers() {
    let mut chain = Chain::administered(0);
    assert_eq!(chain.register(STRANGER, &feed(b"BTC")), Err(804));
    let mut unadministered = Chain::at(0);
    assert_eq!(
        unadministered.register(GENESIS, &feed(b"BTC")),
        Err(805),
        "no authority has been established"
    );
}

#[test]
fn an_unusable_feed_is_refused_in_plan() {
    let mut chain = Chain::administered(0);
    let unreachable = FeedAccount {
        threshold: 6,
        ..feed(b"BTC")
    };
    let code = chain.register(GENESIS, &unreachable).expect_err("refused");
    assert!(
        (300..400).contains(&code),
        "a configuration refusal, got {code}"
    );
}

#[test]
fn a_registration_to_the_wrong_accounts_is_refused() {
    use aggregator_program::address::admin_config_id;
    use aggregator_program::Instruction;
    use lee_core::account::AccountId;

    let mut chain = Chain::administered(0);
    let btc = feed(b"BTC");
    let at = feed_account_id(&PROGRAM, &btc.feed_id);
    let instruction = || Instruction::RegisterFeed {
        feed_id: btc.feed_id,
        base_asset: btc.base_asset,
        quote_asset: btc.quote_asset,
        decimals: btc.decimals,
        max_age_ms: btc.max_age_ms,
        signers: btc.signers.clone(),
        threshold: btc.threshold,
    };
    let price = Chain::meta(price_account_id(&PROGRAM, &at));
    let config = Chain::meta(admin_config_id(&PROGRAM));
    let admin = Chain::signer(AccountId::new(GENESIS));
    let elsewhere = Chain::meta(AccountId::new([0xEE; 32]));
    for (label, accounts, code) in [
        (
            "another feed account",
            vec![
                elsewhere.clone(),
                price.clone(),
                config.clone(),
                admin.clone(),
            ],
            109,
        ),
        (
            "another price account",
            vec![
                Chain::meta(at),
                elsewhere.clone(),
                config.clone(),
                admin.clone(),
            ],
            110,
        ),
        (
            "another admin config",
            vec![Chain::meta(at), price.clone(), elsewhere, admin.clone()],
            111,
        ),
        ("three accounts", vec![Chain::meta(at), price, config], 108),
    ] {
        assert_eq!(
            chain.run(accounts, instruction(), &GENESIS),
            Err(code),
            "{label}"
        );
    }
}

#[test]
fn an_admin_that_did_not_sign_is_refused() {
    use aggregator_program::address::admin_config_id;
    use aggregator_program::Instruction;
    use lee_core::account::AccountId;

    let mut chain = Chain::administered(0);
    let btc = feed(b"BTC");
    let at = feed_account_id(&PROGRAM, &btc.feed_id);
    let mut unsigned = Chain::signer(AccountId::new(GENESIS));
    unsigned.is_authorized = false;
    assert_eq!(
        chain.run(
            vec![
                Chain::meta(at),
                Chain::meta(price_account_id(&PROGRAM, &at)),
                Chain::meta(admin_config_id(&PROGRAM)),
                unsigned,
            ],
            Instruction::RegisterFeed {
                feed_id: btc.feed_id,
                base_asset: btc.base_asset,
                quote_asset: btc.quote_asset,
                decimals: btc.decimals,
                max_age_ms: btc.max_age_ms,
                signers: btc.signers.clone(),
                threshold: btc.threshold,
            },
            &GENESIS,
        ),
        Err(803)
    );
}
