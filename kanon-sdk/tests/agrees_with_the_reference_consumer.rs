//! This crate's read and reference consumer A's answer the same way.
//!
//! Two implementations of one sequence exist on purpose. Consumer A is a *guest
//! program* and a demonstration: it shows what a consumer must do on chain,
//! holding LEZ's own account types, without this crate — which it could not take.
//! `kanon-sdk` is the same sequence for a caller off-chain, holding what an RPC
//! returned.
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
use aggregator_program::{price_account_id_for_feed, publish};
use kanon_clock::{LezClock, CLOCK_ACCOUNT_ID};
use kanon_sdk::feed::Feed;
use kanon_sdk::push::{self, ReadError as SdkError};
use lee_core::account::{Account, AccountId, AccountWithMetadata, Data, Nonce};
use lee_core::program::ProgramId;
use reference_consumer_aggregator_read::read::{self, ReadError as ConsumerError};
use reference_consumer_aggregator_read::source::PriceSource;
use verifier_core::{AssetPair, SignerAddress};

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

const OURS: ProgramId = [7u32; 8];
const DECIMALS: u8 = 8;

/// The verdict, with neither crate's spelling.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Price {
        price_q64: u128,
        timestamp_ms: u64,
    },
    WrongAccount,
    Unavailable,
    NotTheAggregators,
    Undecodable,
    NotRedStone,
    AssetMismatch,
    Stale,
    AheadOfClock,
    /// Consumer A alone: it takes the clock as an account and can refuse it.
    /// This crate takes an already-decoded `LezClock`, so the caller met that
    /// refusal earlier.
    Clock,
}

fn sdk_verdict(r: Result<kanon_sdk::Price, SdkError>) -> Verdict {
    match r {
        Ok(p) => Verdict::Price {
            price_q64: p.price_q64,
            timestamp_ms: p.timestamp_ms,
        },
        Err(SdkError::WrongAccount) => Verdict::WrongAccount,
        Err(SdkError::Unavailable) => Verdict::Unavailable,
        Err(SdkError::NotTheAggregators) => Verdict::NotTheAggregators,
        Err(SdkError::Undecodable) => Verdict::Undecodable,
        Err(SdkError::NotRedStone) => Verdict::NotRedStone,
        Err(SdkError::AssetMismatch) => Verdict::AssetMismatch,
        Err(SdkError::Stale { .. }) => Verdict::Stale,
        Err(SdkError::AheadOfClock { .. }) => Verdict::AheadOfClock,
    }
}

fn consumer_verdict(r: Result<read::Price, ConsumerError>) -> Verdict {
    match r {
        Ok(p) => Verdict::Price {
            price_q64: p.price_q64,
            timestamp_ms: p.timestamp_ms,
        },
        Err(ConsumerError::WrongAccount) => Verdict::WrongAccount,
        Err(ConsumerError::Unavailable) => Verdict::Unavailable,
        Err(ConsumerError::NotTheAggregators) => Verdict::NotTheAggregators,
        Err(ConsumerError::Undecodable) => Verdict::Undecodable,
        Err(ConsumerError::NotRedStone) => Verdict::NotRedStone,
        Err(ConsumerError::AssetMismatch) => Verdict::AssetMismatch,
        Err(ConsumerError::Stale { .. }) => Verdict::Stale,
        Err(ConsumerError::AheadOfClock { .. }) => Verdict::AheadOfClock,
        Err(ConsumerError::Clock(_)) => Verdict::Clock,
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

/// Drives both over one account and returns the two verdicts.
fn both(
    feed_id: &[u8; 32],
    assets: AssetPair,
    max_age_ms: u64,
    account_id: AccountId,
    owner: ProgramId,
    data: Vec<u8>,
    now_ms: u64,
) -> (Verdict, Verdict) {
    let signers: Vec<SignerAddress> = Vec::new();
    let feed = Feed {
        feed_id,
        assets,
        decimals: DECIMALS,
        max_age_ms,
        signers: &signers,
        threshold: 1,
    };
    let clock = LezClock::from_account(&CLOCK_ACCOUNT_ID, &clock_bytes(now_ms)).expect("the clock");

    let on_chain = Account {
        program_owner: owner,
        balance: 0,
        data: Data::try_from(data).expect("the fixture fits an account"),
        nonce: Nonce(0),
    };
    let mine = push::read_price(&OURS, &feed, &account_id, &on_chain, &clock);

    let source = PriceSource {
        feed_id: *feed_id,
        aggregator: OURS,
        base_asset: assets.base,
        quote_asset: assets.quote,
        max_age_ms,
    };
    let account = AccountWithMetadata {
        account: on_chain,
        is_authorized: false,
        account_id,
    };
    let theirs = read::read_price(&source, &account, &clock);

    (sdk_verdict(mine), consumer_verdict(theirs))
}

/// A published price, and every way of failing to read one that both can reach.
#[test]
fn the_two_reads_agree_on_every_verdict_they_share() {
    let vector = vectors::named("BTC");
    let feed_id = padded(&vector.feed_id);
    let assets = AssetPair::new(padded("BTC"), padded("USD"));
    let max_age = verifier_core::feed::MAX_MAX_AGE_MS;
    let at = price_account_id_for_feed(&OURS, &feed_id);
    let elsewhere = AccountId::new([0x99; 32]);

    // What the aggregator would have written, through its own writer. One signer,
    // because `FeedConfig` refuses an empty roster -- the read path never looks at
    // it, but the writer is reached through a validated configuration.
    let signers: Vec<SignerAddress> = vec![SignerAddress([0x11; 20])];
    let config = Feed {
        feed_id: &feed_id,
        assets,
        decimals: DECIMALS,
        max_age_ms: max_age,
        signers: &signers,
        threshold: 1,
    }
    .config()
    .expect("a usable configuration");
    let verified = verifier_core::VerifiedFeed {
        value: verifier_core::Value::from_be_slice(&300_000_000_000u128.to_be_bytes())
            .unwrap_or_default(),
        price: 300_000_000_000,
        signers: 3,
        timestamp_ms: vector.timestamp_ms,
    };
    let good: Vec<u8> = borsh::to_vec(&publish::price_account(&config, &verified))
        .expect("the canonical account encodes");

    let cases: Vec<(&str, AccountId, ProgramId, Vec<u8>, u64)> = vec![
        (
            "a published price",
            at,
            OURS,
            good.clone(),
            vector.timestamp_ms,
        ),
        (
            "the wrong address",
            elsewhere,
            OURS,
            good.clone(),
            vector.timestamp_ms,
        ),
        ("never published", at, OURS, Vec::new(), vector.timestamp_ms),
        (
            "somebody else's account",
            at,
            [42u32; 8],
            good.clone(),
            vector.timestamp_ms,
        ),
        (
            "not a price account",
            at,
            OURS,
            vec![1, 2, 3],
            vector.timestamp_ms,
        ),
        (
            "long stale",
            at,
            OURS,
            good.clone(),
            vector.timestamp_ms + max_age + 1,
        ),
        (
            "ahead of the clock",
            at,
            OURS,
            good.clone(),
            vector
                .timestamp_ms
                .saturating_sub(verifier_core::feed::MAX_AHEAD_MS + 1),
        ),
    ];

    for (name, id, owner, data, now) in cases {
        let (mine, theirs) = both(&feed_id, assets, max_age, id, owner, data, now);
        assert_eq!(
            mine, theirs,
            "`{name}`: the SDK and reference consumer A reached different verdicts"
        );
    }
}

/// A pair the feed is not configured for, which needs its own account.
#[test]
fn the_two_reads_agree_that_a_foreign_pair_is_a_mismatch() {
    let vector = vectors::named("BTC");
    let feed_id = padded(&vector.feed_id);
    let ours = AssetPair::new(padded("BTC"), padded("USD"));
    let theirs_pair = AssetPair::new(padded("ETH"), padded("USD"));
    let max_age = verifier_core::feed::MAX_MAX_AGE_MS;

    let signers: Vec<SignerAddress> = vec![SignerAddress([0x11; 20])];
    let config = Feed {
        feed_id: &feed_id,
        assets: theirs_pair,
        decimals: DECIMALS,
        max_age_ms: max_age,
        signers: &signers,
        threshold: 1,
    }
    .config()
    .expect("a usable configuration");
    let verified = verifier_core::VerifiedFeed {
        value: verifier_core::Value::from_be_slice(&1u128.to_be_bytes()).unwrap_or_default(),
        price: 1,
        signers: 3,
        timestamp_ms: vector.timestamp_ms,
    };
    let account: OraclePriceAccount = publish::price_account(&config, &verified);
    let data = borsh::to_vec(&account).expect("encodes");

    let (mine, theirs) = both(
        &feed_id,
        ours,
        max_age,
        price_account_id_for_feed(&OURS, &feed_id),
        OURS,
        data,
        vector.timestamp_ms,
    );

    assert_eq!(mine, Verdict::AssetMismatch);
    assert_eq!(mine, theirs);
}
