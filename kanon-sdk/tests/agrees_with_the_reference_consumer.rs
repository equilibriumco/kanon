//! This crate's read and reference consumer A's answer the same way.
//!
//! Two implementations of one sequence exist on purpose. Consumer A is a *guest
//! program* and a demonstration: it shows what a consumer must do on chain,
//! without this crate — which it could not take. `kanon-sdk` is the same
//! sequence for a caller off-chain, holding the shard an RPC returned.
//!
//! On LEZ v0.3 they share every cause but time. The consumer never sees a
//! clock — the chain enforces its window — and holds a caller to the
//! observation it claimed; this crate reads the chain's clock and reports
//! staleness itself. Those causes are each side's alone, and the map says so.
//!
//! Two implementations that are meant to agree and are never compared will
//! eventually stop agreeing, and the failure is the worst kind: our documentation
//! points a reader at the consumer, and our library does something else. So they
//! are driven over one account here and required to reach the same verdict.
//!
//! What is compared is the *verdict*, not the error type. The two taxonomies are
//! deliberately separate — `ReadError` belongs to each crate — so this maps both
//! onto a common shape. Mapping is where a divergence would hide, so the map is
//! exhaustive on both sides with no wildcard arm: a variant added to either
//! stops this compiling until somebody decides what it means for the other.

use aggregator_program::kanon_idl::OraclePriceAccount;
use aggregator_program::publish;
use kanon_clock::{LezClock, CLOCK_ACCOUNT_ID};
use kanon_sdk::feed::Feed;
use kanon_sdk::push::{self, ReadError as SdkError};
use lee_core::account::AccountId;
use reference_consumer_aggregator_read::read::{self, ReadError as ConsumerError};
use verifier_core::{AssetPair, SignerAddress};

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

const OURS: AccountId = AccountId::new([7; 32]);
const DECIMALS: u8 = 8;

/// A verdict both sides can reach, or a note that only one can.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Price(u128, u64),
    WrongAccount,
    Unavailable,
    Undecodable,
    NotRedStone,
    AssetMismatch,
    /// This crate alone: it reads the chain's clock.
    Time,
    /// Consumer A alone: it holds a caller to a claimed observation.
    OlderThanClaimed,
}

fn sdk_verdict(r: Result<kanon_sdk::Price, SdkError>) -> Verdict {
    match r {
        Ok(price) => Verdict::Price(price.price_q64, price.timestamp_ms),
        Err(SdkError::WrongAccount) => Verdict::WrongAccount,
        Err(SdkError::Unavailable) => Verdict::Unavailable,
        Err(SdkError::Undecodable) => Verdict::Undecodable,
        Err(SdkError::NotRedStone) => Verdict::NotRedStone,
        Err(SdkError::AssetMismatch) => Verdict::AssetMismatch,
        Err(SdkError::Stale { .. } | SdkError::AheadOfClock { .. }) => Verdict::Time,
    }
}

fn consumer_verdict(r: Result<read::Price, ConsumerError>) -> Verdict {
    match r {
        Ok(price) => Verdict::Price(price.price_q64, price.timestamp_ms),
        Err(ConsumerError::WrongAccount) => Verdict::WrongAccount,
        Err(ConsumerError::Unavailable) => Verdict::Unavailable,
        Err(ConsumerError::Undecodable) => Verdict::Undecodable,
        Err(ConsumerError::NotRedStone) => Verdict::NotRedStone,
        Err(ConsumerError::AssetMismatch) => Verdict::AssetMismatch,
        Err(ConsumerError::OlderThanClaimed { .. }) => Verdict::OlderThanClaimed,
    }
}

fn padded(name: &str) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..name.len()].copy_from_slice(name.as_bytes());
    id
}

fn clock_bytes(now_ms: u64) -> Vec<u8> {
    let mut out = 1u64.to_le_bytes().to_vec();
    out.extend_from_slice(&now_ms.to_le_bytes());
    out
}

/// Drives both over one shard, the consumer claiming the observation it holds.
fn both(assets: AssetPair, shard: &[u8], observed_ms: u64) -> (Verdict, Verdict) {
    let feed_id = padded("BTC");
    let signers: Vec<SignerAddress> = Vec::new();
    let feed = Feed {
        feed_id: &feed_id,
        assets,
        decimals: DECIMALS,
        max_age_ms: verifier_core::feed::MAX_MAX_AGE_MS,
        signers: &signers,
        threshold: 1,
    };
    let clock =
        LezClock::from_account(&CLOCK_ACCOUNT_ID, &clock_bytes(observed_ms)).expect("the clock");
    let mine = push::read_price(
        &OURS,
        &feed,
        &push::price_selector(&OURS, &feed_id),
        shard,
        &clock,
    );
    let theirs = read::read_published(shard, &assets.base, &assets.quote, observed_ms);
    (sdk_verdict(mine), consumer_verdict(theirs))
}

fn published(base: [u8; 32], source: AccountId, timestamp: u64) -> Vec<u8> {
    borsh::to_vec(&OraclePriceAccount {
        base_asset: AccountId::new(base),
        quote_asset: AccountId::new(padded("USD")),
        price: 42,
        timestamp,
        source_id: source,
        confidence_interval: 0,
    })
    .expect("encodes")
}

#[test]
fn the_two_reads_agree_on_every_verdict_they_share() {
    let vector = vectors::named("BTC");
    let at = vector.timestamp_ms;
    let assets = AssetPair::new(padded("BTC"), padded("USD"));
    for (label, shard, expected) in [
        (
            "a published price",
            published(padded("BTC"), publish::REDSTONE_SOURCE_ID, at),
            Verdict::Price(42, at),
        ),
        ("nothing published", Vec::new(), Verdict::Unavailable),
        (
            "bytes that are not a price",
            vec![1, 2, 3],
            Verdict::Undecodable,
        ),
        (
            "another source",
            published(padded("BTC"), AccountId::new([0x5A; 32]), at),
            Verdict::NotRedStone,
        ),
        (
            "another pair",
            published(padded("ETH"), publish::REDSTONE_SOURCE_ID, at),
            Verdict::AssetMismatch,
        ),
    ] {
        let (mine, theirs) = both(assets, &shard, at);
        assert_eq!(mine, expected, "{label}: the SDK");
        assert_eq!(theirs, expected, "{label}: the consumer");
    }
}

#[test]
fn the_sdk_refuses_a_shard_the_program_would_not_name() {
    let feed_id = padded("BTC");
    let signers: Vec<SignerAddress> = Vec::new();
    let feed = Feed {
        feed_id: &feed_id,
        assets: AssetPair::new(padded("BTC"), padded("USD")),
        decimals: DECIMALS,
        max_age_ms: 60_000,
        signers: &signers,
        threshold: 1,
    };
    let clock = LezClock::from_account(&CLOCK_ACCOUNT_ID, &clock_bytes(1)).expect("the clock");
    let right = push::price_selector(&OURS, &feed_id);
    for wrong in [
        lee_core::account::ProgramShardSelector::new(right.account_id, AccountId::new([9; 32])),
        push::price_selector(&OURS, &padded("ETH")),
    ] {
        assert_eq!(
            push::read_price(&OURS, &feed, &wrong, &[], &clock),
            Err(SdkError::WrongAccount)
        );
    }
    // And the address the SDK names is the one the consumer derives, which is
    // the one the aggregator writes.
    assert_eq!(
        right.account_id,
        reference_consumer_aggregator_read::price_account_address(&OURS, &feed_id)
    );
}
