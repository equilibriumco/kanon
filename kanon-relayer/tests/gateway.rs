//! The fetch's one hard part, checked against the decoder the guest runs.
//!
//! The gateway renders each value as a JSON number, and that rendering is lossy
//! against the integer the signature covers. `gateway::reconstruct` recovers the
//! exact integer by asking which candidate the signature agrees with, and the
//! only convincing check of that is to assemble the recovered packages into a
//! payload and hand it to `verifier-core` -- the same decoder and the same
//! `verify_feed` the on-chain program runs. If the reconstruction were off by
//! one, the signature would not verify and this would fail.
//!
//! The fixture is a real gateway response, captured whole for two feeds.

use kanon_relayer::gateway::{self, PackageError};
use verifier_core::{
    backend::InProgramBackend, time::TimeSource, verify_feed, AssetPair, FeedConfig, Payload,
    SignerAddress,
};

const DECIMALS: u8 = 8;
const FIXTURE: &str = include_str!("fixtures/gateway-latest.json");

/// A clock the test sets, so freshness is a property of the fixture and not of
/// when the suite happens to run.
struct FixedClock(u64);
impl TimeSource for FixedClock {
    fn now_ms(&self) -> Result<u64, verifier_core::time::TimeError> {
        Ok(self.0)
    }
}

#[test]
fn only_the_configured_feeds_are_reconstructed() {
    // The gateway ignores `dataFeedIds` and serves every feed it has -- 953
    // against the live service -- and each package costs up to three signature
    // recoveries. Reconstructing all of them to keep the handful configured is
    // seconds of CPU spent on data the round discards, inside the future the
    // shutdown `select!` is meant to cancel. Copilot on #82.
    let everything =
        gateway::parse_latest(FIXTURE, |_| true, |_| DECIMALS).expect("the fixture parses");
    let one = gateway::parse_latest(FIXTURE, |feed_id| feed_id == "BTC", |_| DECIMALS)
        .expect("the fixture parses");

    assert!(
        everything.kept.len() > 1,
        "the fixture has to serve more than the one feed for this to mean anything"
    );
    assert_eq!(
        one.kept.keys().collect::<Vec<_>>(),
        vec!["BTC"],
        "a feed nobody configured was reconstructed anyway"
    );
    assert!(
        one.rejected.iter().all(|(feed_id, _)| feed_id == "BTC"),
        "a feed nobody configured was reconstructed far enough to be rejected: {:?}",
        one.rejected
    );
}

#[test]
fn every_package_in_a_real_gateway_response_reconstructs() {
    let out = gateway::parse_latest(FIXTURE, |_| true, |_| DECIMALS).expect("the fixture parses");
    let (kept, rejected) = (out.kept, out.rejected);

    assert!(
        rejected.is_empty(),
        "packages the gateway served could not be reconstructed: {rejected:?}"
    );
    assert_eq!(
        kept.keys().collect::<Vec<_>>(),
        vec!["BTC", "ETH"],
        "the fixture carries both feeds"
    );
    for (feed, packages) in &kept {
        assert_eq!(packages.len(), 5, "{feed} should have five signers");
        let signers: std::collections::BTreeSet<_> =
            packages.iter().map(|package| package.signer).collect();
        assert_eq!(signers.len(), 5, "{feed}'s five packages are five signers");
    }
}

#[test]
fn the_assembled_payload_decodes_and_verifies_through_the_guests_own_library() {
    let kept = gateway::parse_latest(FIXTURE, |_| true, |_| DECIMALS)
        .expect("the fixture parses")
        .kept;
    let packages = kept.get("BTC").expect("BTC is in the fixture");

    let bytes = gateway::payload(packages);
    let payload = Payload::decode(&bytes).expect(
        "the payload this crate assembled must decode in the library the guest runs -- a \
         mismatch here is a wire-format disagreement between our encoder and their decoder",
    );

    let signers: Vec<SignerAddress> = packages
        .iter()
        .map(|package| SignerAddress(package.signer))
        .collect();
    let assets = AssetPair::new([0xB7; 32], [0x05; 32]);
    let config = FeedConfig::try_new(b"BTC", assets, DECIMALS, 900_000, &signers, 3)
        .expect("five signers at a threshold of three is a valid configuration");

    // The chain's clock, set to the round the fixture was captured at.
    let clock = FixedClock(packages[0].timestamp_ms);
    let verified = verify_feed(&payload, &config, &assets, &InProgramBackend, &clock)
        .expect("the reconstructed packages verify against the signers that signed them");

    assert_eq!(
        verified.signers, 5,
        "all five signers reported, so all five should count"
    );

    // The median `verify_feed` derived must be the median of the integers we
    // recovered. Computed here from our own side, so the two halves are compared
    // rather than one being trusted.
    let mut values: Vec<u128> = packages
        .iter()
        .map(|package| {
            let bytes = package.points[0].1;
            let mut low = [0_u8; 16];
            low.copy_from_slice(&bytes[16..]);
            u128::from_be_bytes(low)
        })
        .collect();
    values.sort_unstable();
    let mut expected = [0_u8; 32];
    expected[16..].copy_from_slice(&values[values.len() / 2].to_be_bytes());
    assert_eq!(
        verified.value.0, expected,
        "the decoder's median disagrees with the integers this crate recovered"
    );
}

#[test]
fn a_value_the_signature_does_not_cover_is_rejected_rather_than_relayed() {
    // Moves BTC's first value far enough that no candidate offset can reach the
    // signed integer. The package must drop with a reason: relaying it would put
    // bytes on chain whose signature fails, which is an unexplained rejection.
    let tampered = FIXTURE.replacen("\"value\":", "\"value\": 1.0, \"ignored\":", 1);
    let out = gateway::parse_latest(&tampered, |_| true, |_| DECIMALS)
        .expect("the tampered fixture still parses");
    let (kept, rejected) = (out.kept, out.rejected);

    assert_eq!(
        rejected.len(),
        1,
        "exactly the tampered package should drop"
    );
    assert!(
        matches!(rejected[0].1, PackageError::NoCandidateVerifies(_)),
        "expected a no-candidate rejection, got {:?}",
        rejected[0].1
    );
    assert_eq!(
        kept.get("BTC").map_or(0, Vec::len),
        4,
        "the other four packages are untouched and still reconstruct"
    );
}

#[test]
fn the_url_is_the_one_the_gateway_serves() {
    assert_eq!(
        gateway::latest_url(
            "https://oracle-gateway-1.a.redstone.finance",
            "redstone-primary-prod"
        ),
        "https://oracle-gateway-1.a.redstone.finance/data-packages/latest/redstone-primary-prod"
    );
    // A trailing slash in an operator's config must not double up.
    assert_eq!(
        gateway::latest_url("https://gw.example/", "svc"),
        "https://gw.example/data-packages/latest/svc"
    );
}
