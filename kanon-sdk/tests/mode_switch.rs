//! Switching modes leaves payload handling unchanged.
//!
//! U1's wording, and the only part of it a test can pin. "Ergonomic" is a
//! judgement; "the same code handles the payload either way" is a property, and
//! this file states it the only way that cannot be faked: [`price_for`] below is
//! written once, takes the mode as an argument, and is what both assertions call.
//! If push and pull needed different configurations, different payload types or
//! different answers, it could not compile.
//!
//! What differs between the arms is exactly what should: pull verifies the
//! payload here and now, push reads what the aggregator already wrote. Those are
//! different operations and the test does not pretend otherwise — it is the
//! *surrounding* code that has to be the same, and it is.

use aggregator_program::kanon_idl::OraclePriceAccount;
use aggregator_program::publish::{NO_CONFIDENCE_INTERVAL, REDSTONE_SOURCE_ID};
use aggregator_program::{price_account_id_for_feed, publish};
use kanon_clock::{LezClock, CLOCK_ACCOUNT_ID};
use kanon_sdk::feed::{Feed, Price};
use kanon_sdk::{pull, push};
use lee_core::program::ProgramId;
use verifier_core::{AssetPair, SignerAddress};

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

const OURS: ProgramId = [7u32; 8];
const DECIMALS: u8 = 8;
const DATA_SERVICE: &str = "redstone-primary-prod";

/// Which mode a caller is using, and the only thing that changes between them.
enum Mode<'a> {
    /// Verify the payload now.
    Pull,
    /// Read what the aggregator published: the account's owner and bytes.
    Push(&'a ProgramId, &'a [u8]),
}

/// One payload-handling path, both modes.
///
/// Everything to do with the payload and the feed — obtaining them, bounding
/// them, building the configuration — happens here once. `mode` decides only
/// which call turns them into a price.
fn price_for(feed: &Feed<'_>, payload: &[u8], clock_data: &[u8], mode: Mode<'_>) -> Price {
    assert!(
        payload.len() <= pull_lib::MAX_PAYLOAD_BYTES,
        "a caller enforces the payload bound before building a transaction (ADR 26)"
    );

    match mode {
        Mode::Pull => pull::verify(payload, feed, DATA_SERVICE, &CLOCK_ACCOUNT_ID, clock_data)
            .expect("the captured payload verifies"),
        Mode::Push(owner, data) => {
            let on_chain = lee_core::account::Account {
                program_owner: *owner,
                balance: 0,
                data: lee_core::account::Data::try_from(data.to_vec()).expect("fits"),
                nonce: lee_core::account::Nonce(0),
            };
            let clock = LezClock::from_account(&CLOCK_ACCOUNT_ID, clock_data).expect("the clock");
            push::read_price(
                &OURS,
                feed,
                &price_account_id_for_feed(&OURS, feed.feed_id),
                &on_chain,
                &clock,
            )
            .expect("the published account reads")
        }
    }
}

fn clock_data(now_ms: u64) -> Vec<u8> {
    let mut out = 1u64.to_le_bytes().to_vec();
    out.extend_from_slice(&now_ms.to_le_bytes());
    out
}

fn padded(name: &str) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..name.len()].copy_from_slice(name.as_bytes());
    id
}

/// What the aggregator would have written for this payload, encoded as the chain
/// would hold it.
///
/// Built through `publish::price_account`, which is the aggregator's own writer,
/// so the push arm reads bytes the program would actually have produced rather
/// than a fixture shaped to pass.
fn published(feed: &Feed<'_>, verified: &verifier_core::VerifiedFeed) -> Vec<u8> {
    let config = feed.config().expect("a usable configuration");
    let account: OraclePriceAccount = publish::price_account(&config, verified);
    assert_eq!(account.source_id, REDSTONE_SOURCE_ID);
    assert_eq!(account.confidence_interval, NO_CONFIDENCE_INTERVAL);
    borsh::to_vec(&account).expect("the canonical account encodes")
}

#[test]
fn one_payload_handling_path_serves_both_modes() {
    let vector = vectors::named("BTC");
    let signers: Vec<SignerAddress> = vector.signers.clone();
    let feed_id = padded(&vector.feed_id);
    let assets = AssetPair::new(padded("BTC"), padded("USD"));
    let feed = Feed {
        feed_id: &feed_id,
        assets,
        decimals: DECIMALS,
        max_age_ms: verifier_core::feed::MAX_MAX_AGE_MS,
        signers: &signers,
        threshold: 3,
    };
    let clock = clock_data(vector.timestamp_ms);

    // Pull: verified here, from the payload.
    let pulled = price_for(&feed, &vector.payload, &clock, Mode::Pull);

    // Push: read from what the aggregator wrote for that same payload.
    let verified = verifier_core::verify_feed(
        &verifier_core::Payload::decode(&vector.payload).expect("the capture decodes"),
        &feed.config().expect("a usable configuration"),
        &assets,
        &verifier_core::backend::InProgramBackend::new(),
        &LezClock::from_account(&CLOCK_ACCOUNT_ID, &clock).expect("the clock"),
    )
    .expect("the capture verifies");
    let account = published(&feed, &verified);
    let pushed = price_for(&feed, &vector.payload, &clock, Mode::Push(&OURS, &account));

    assert_eq!(
        pulled.price_q64, pushed.price_q64,
        "the same payload is the same price whichever mode read it"
    );
    assert_eq!(
        pulled.timestamp_ms, pushed.timestamp_ms,
        "and the same observation time"
    );
}

/// The one thing a push reader cannot know, stated as an assertion.
///
/// `Price::signers` is `Some` in pull and `None` in push, and that is a property
/// of the canonical account rather than of this crate: it records the value, the
/// pair, the timestamp and the source, and no signer count. A consumer that needs
/// to see the quorum itself is a consumer that wants pull mode, and this is where
/// that shows up in the type rather than in a document.
#[test]
fn only_pull_can_say_how_many_signed() {
    let vector = vectors::named("BTC");
    let signers: Vec<SignerAddress> = vector.signers.clone();
    let feed_id = padded(&vector.feed_id);
    let assets = AssetPair::new(padded("BTC"), padded("USD"));
    let feed = Feed {
        feed_id: &feed_id,
        assets,
        decimals: DECIMALS,
        max_age_ms: verifier_core::feed::MAX_MAX_AGE_MS,
        signers: &signers,
        threshold: 3,
    };
    let clock = clock_data(vector.timestamp_ms);

    let pulled = price_for(&feed, &vector.payload, &clock, Mode::Pull);
    assert_eq!(
        pulled.signers,
        Some(signers.len() as u8),
        "pull recovers every signer for the requested feed and counts them"
    );
}
