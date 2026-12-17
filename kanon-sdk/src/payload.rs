//! Assembling a `RedStone` payload the aggregator will verify.
//!
//! [`crate::call::submit_price`] takes `payload: Vec<u8>` and says nothing about
//! where those bytes come from. This is where: a `RedStone` DDL gateway's
//! `latest` response in, the exact signed bytes out.
//!
//! Here rather than in the relayer, which is where it was written (M4-02), and
//! for the reason this crate's header gives: switching modes must not change how
//! a caller holds a payload. A CLI submitting a price and a daemon submitting a
//! price need the same bytes, and the second consumer arrived with `kanon submit`
//! -- which cannot depend on the daemon, so the alternative was a second copy of
//! the one piece of code in this repository where being subtly wrong is silent.
//!
//! The transport did **not** move. Racing several gateways, disqualifying one
//! that serves an unreadable body, the back-off and the reject taxonomy are all
//! about running a loop for fifteen minutes at a time; `kanon-relayer`'s
//! `gateway` module keeps them and re-exports what is here.
//!
//! # The one thing that makes this harder than an HTTP GET
//!
//! `GET /data-packages/latest/{data_service}` answers with every package the
//! service serves, and renders each data point's value as a **JSON number**. That
//! rendering is lossy against the integer the signature actually covers: the
//! signed value is a 32-byte big-endian integer at the feed's decimals, and what
//! arrives is a decimal that may have been rounded either way.
//!
//! So the exact integer has to be *recovered* rather than computed, by asking
//! which candidate the signature agrees with -- scale the digits the gateway
//! sent, then try that, one above and one below, recovering the signer for each
//! and comparing against the `signerAddress` the gateway also sent. This is the
//! same method `scripts/capture-redstone-vectors.py` uses to build the committed
//! conformance vectors, and for the same reason: a package assembled from the
//! rendered value produces bytes whose signature does not verify, which on chain
//! is an unexplained rejection rather than an error anyone can read.
//!
//! Two consequences worth knowing before reading the code. The digits are scaled
//! as decimal text, never through an `f64`, because a float introduces an error
//! of its own on top of the rendering's and can put the product on the wrong side
//! of the true integer -- then every candidate offset from it is wrong too, and
//! the package silently drops. And a package whose signature agrees with no
//! candidate is dropped with a reason rather than passed on: it cannot be turned
//! into bytes a verifier would accept.

use std::collections::BTreeMap;

use serde::Deserialize;
use verifier_core::{backend::InProgramBackend, Signature, SignerAddress, VerifierBackend};

/// Width of a feed id on the wire, right-padded with zeros.
const FEED_ID_BYTES: usize = 32;
/// Width of a value on the wire, big-endian.
const VALUE_BYTES: usize = 32;
/// [`VALUE_BYTES`] as the wire carries it, in the field of that width.
const VALUE_BYTES_U32: u32 = 32;
/// Width of the package timestamp, big-endian milliseconds.
const TIMESTAMP_BYTES: usize = 6;
/// Width of the field carrying [`VALUE_BYTES`].
const VALUE_SIZE_BYTES: usize = 4;
/// Width of the field carrying the number of data points in a package.
const POINT_COUNT_BYTES: usize = 3;
/// Width of the field carrying the number of packages in a payload.
const PACKAGE_COUNT_BYTES: usize = 2;
/// Width of the field carrying the unsigned metadata length.
const METADATA_SIZE_BYTES: usize = 3;
/// The bytes that end every `RedStone` payload.
const MARKER: [u8; 9] = [0, 0, 2, 237, 87, 1, 30, 0, 0];
/// A signature is r, s and the recovery byte.
const SIGNATURE_BYTES: usize = 65;
/// An Ethereum address.
const ADDRESS_BYTES: usize = 20;

/// Why a package could not be turned into signable bytes.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PackageError {
    #[error("the signature is not base64: {0}")]
    SignatureNotBase64(String),

    #[error("the signature is {0} bytes, not {SIGNATURE_BYTES}")]
    SignatureWrongLength(usize),

    #[error("the signer address {0:?} is not 20 hex bytes")]
    SignerAddressMalformed(String),

    #[error("the value {0:?} is not a decimal number")]
    ValueMalformed(String),

    #[error("the value {0:?} does not fit a 32-byte integer at {1} decimals")]
    ValueTooLarge(String, u8),

    #[error(
        "no candidate value the gateway's rendering could stand for produces a signature by \
         {0}; the package cannot be assembled into bytes a verifier would accept"
    )]
    NoCandidateVerifies(String),
}

/// One package, with the exact integers its signature covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedPackage {
    /// The feed the gateway filed this package under.
    pub feed_id: String,
    /// The signer's own timestamp, in milliseconds.
    pub timestamp_ms: u64,
    /// Each point's feed id and its exact 32-byte big-endian value.
    pub points: Vec<(String, [u8; VALUE_BYTES])>,
    /// The 65-byte signature over [`Self::signable`].
    pub signature: [u8; SIGNATURE_BYTES],
    /// The address recovered from that signature, which equalled the one the
    /// gateway reported -- that equality is what selected the values above.
    pub signer: [u8; ADDRESS_BYTES],
}

impl SignedPackage {
    /// The bytes the signature covers: the points, then the three trailing fields.
    #[must_use]
    pub fn signable(&self) -> Vec<u8> {
        signable_span(&self.points, self.timestamp_ms)
    }
}

/// What the gateway sends, before anything is recovered.
#[derive(Debug, Deserialize)]
struct RawPackage {
    #[serde(rename = "timestampMilliseconds")]
    timestamp_ms: u64,
    signature: String,
    #[serde(rename = "signerAddress")]
    signer_address: String,
    #[serde(rename = "dataPoints")]
    data_points: Vec<RawPoint>,
}

#[derive(Debug, Deserialize)]
struct RawPoint {
    #[serde(rename = "dataFeedId")]
    feed_id: String,
    /// Held as `serde_json::Number` and read as text, never as `f64`. See the
    /// module header: the digits are the input to scaling, and a float would
    /// corrupt them before the scaling ran.
    value: serde_json::Number,
}

/// What a gateway response yielded.
///
/// Rejections are carried rather than dropped: a relayer that silently returned
/// four signers where five were served would cross a threshold it should not
/// have, and why a package failed is what an operator needs to see.
#[derive(Debug)]
pub struct Reconstructed {
    /// Packages that reconstructed, keyed by the feed the gateway filed them under.
    pub kept: BTreeMap<String, Vec<SignedPackage>>,
    /// Packages that did not, with the feed and the reason.
    pub rejected: Vec<(String, PackageError)>,
}

/// The most packages [`parse_latest`] reconstructs for one feed: four times
/// the largest roster a feed may register. A gateway serves one package per
/// signer per round, and a roster holds at most
/// [`MAX_SIGNERS`](verifier_core::MAX_SIGNERS), so this is room for every
/// signer `RedStone` has and several rounds besides.
pub const MAX_PACKAGES_PER_FEED: usize = 4 * verifier_core::MAX_SIGNERS;

/// Parses a gateway's `latest` response into packages with exact values.
///
/// `decimals_for` resolves the scale **per feed** rather than per service. ADR 17
/// records that `RedStone`'s feeds need not share an exponent and the verifier's
/// own `FeedConfig` carries one each, so a single service-wide scale would
/// reconstruct every feed at the first one's exponent -- rejecting the others'
/// signatures, or finding a candidate that verifies at a value nobody meant.
/// Copilot on #82.
///
/// The map is keyed by the feed id the gateway filed each package under. Packages
/// that cannot be reconstructed are left out of the result and reported in the
/// second half of the pair, because a relayer that silently returned four signers
/// where five were served would cross a threshold it should not have.
///
/// # Errors
///
/// [`serde_json::Error`] when the body is not the shape the gateway documents.
/// Individual package failures are not errors: they are returned as rejections.
pub fn parse_latest(
    body: &str,
    wanted: impl Fn(&str) -> bool,
    decimals_for: impl Fn(&str) -> u8,
) -> Result<Reconstructed, serde_json::Error> {
    let served: BTreeMap<String, Vec<RawPackage>> = serde_json::from_str(body)?;
    let backend = InProgramBackend;

    let mut kept: BTreeMap<String, Vec<SignedPackage>> = BTreeMap::new();
    let mut rejected: Vec<(String, PackageError)> = Vec::new();

    for (feed_id, packages) in served {
        // Filtered before reconstruction, not after, and this is the whole of
        // why the predicate exists. The gateway ignores `dataFeedIds` and serves
        // every feed it has -- 953 of them against the live service -- and each
        // package costs up to three signature recoveries. Reconstructing all of
        // them to keep five is a round that spends seconds of CPU on data it
        // throws away, and that work sits inside the future the shutdown
        // `select!` is supposed to cancel, so a stop waits it out. Copilot on
        // #82.
        //
        // The filter is on the key the gateway filed the package under, which is
        // also the only thing known before the package is opened. A kept
        // package's points may still name other feeds, and each is scaled at its
        // own exponent by `scale_points`.
        if !wanted(&feed_id) {
            continue;
        }
        // At most `MAX_PACKAGES_PER_FEED`, the rest ignored: each package
        // costs up to three signature recoveries, synchronously and outside
        // the fetch's timeout, so a gateway serving a million under one feed
        // held a round's thread for as long as that took.
        // logos-co/audit-reports#432, K-05.
        for raw in packages.into_iter().take(MAX_PACKAGES_PER_FEED) {
            match reconstruct(&feed_id, &raw, &decimals_for, &backend) {
                Ok(package) => kept.entry(feed_id.clone()).or_default().push(package),
                Err(error) => rejected.push((feed_id.clone(), error)),
            }
        }
    }
    Ok(Reconstructed { kept, rejected })
}

/// Finds the exact integers by asking which candidate the signature agrees with.
/// Scales every point in a package, each at **its own** feed's exponent.
///
/// Its own function, and the resolver rather than one number, because a package
/// is not one feed. `dataPoints` is a list, the verifier supports multi-feed
/// payloads, and `FeedConfig` carries an exponent each -- so scaling every point
/// at the exponent of the feed the gateway happened to *file the package under*
/// is only right when they all agree. Once a feed carries an override they need
/// not, and the mis-scaled points produce a span the signature does not cover:
/// the package is dropped as unverifiable rather than relayed wrongly, which is
/// the safe failure but is still a feed that silently stops publishing.
/// Copilot on #82.
fn scale_points(
    points: &[RawPoint],
    decimals_for: &impl Fn(&str) -> u8,
) -> Result<Vec<(String, u128)>, PackageError> {
    let mut scaled: Vec<(String, u128)> = Vec::with_capacity(points.len());
    for point in points {
        let text = point.value.to_string();
        let decimals = decimals_for(&point.feed_id);
        let value = scale_decimal(&text, decimals)
            .ok_or_else(|| PackageError::ValueMalformed(text.clone()))?;
        scaled.push((point.feed_id.clone(), value));
    }
    Ok(scaled)
}

fn reconstruct<B: VerifierBackend>(
    feed_id: &str,
    raw: &RawPackage,
    decimals_for: &impl Fn(&str) -> u8,
    backend: &B,
) -> Result<SignedPackage, PackageError> {
    use base64::Engine as _;

    let signature_bytes = base64::engine::general_purpose::STANDARD
        .decode(&raw.signature)
        .map_err(|error| PackageError::SignatureNotBase64(error.to_string()))?;
    let signature: [u8; SIGNATURE_BYTES] = signature_bytes
        .as_slice()
        .try_into()
        .map_err(|_| PackageError::SignatureWrongLength(signature_bytes.len()))?;

    let expected = parse_address(&raw.signer_address)?;

    // Scale once; the candidates are offsets from it.
    let scaled = scale_points(&raw.data_points, decimals_for)?;

    // The gateway's rendering may have rounded either way, so the signed integer
    // is within one of the scaled digits in either direction.
    for offset in [0_i8, 1, -1] {
        let Some(points) = offset_points(&scaled, offset) else {
            continue;
        };
        let span = signable_span(&points, raw.timestamp_ms);
        let digest = backend.keccak256(&span);
        let Ok(recovered) = backend.recover_signer(&digest, &Signature(signature)) else {
            continue;
        };
        if recovered == SignerAddress(expected) {
            return Ok(SignedPackage {
                feed_id: feed_id.to_owned(),
                timestamp_ms: raw.timestamp_ms,
                points,
                signature,
                signer: expected,
            });
        }
    }

    Err(PackageError::NoCandidateVerifies(
        raw.signer_address.clone(),
    ))
}

/// Applies `offset` to every value, or `None` if any would leave the valid range.
fn offset_points(
    scaled: &[(String, u128)],
    offset: i8,
) -> Option<Vec<(String, [u8; VALUE_BYTES])>> {
    let mut points = Vec::with_capacity(scaled.len());
    for (feed_id, value) in scaled {
        let moved = match offset {
            0 => *value,
            1 => value.checked_add(1)?,
            _ => value.checked_sub(1)?,
        };
        // Zero is not a price, and the on-chain verifier rejects it, so a
        // candidate that reaches zero is not worth a signature recovery.
        if moved == 0 {
            return None;
        }
        points.push((feed_id.clone(), value_bytes(moved)));
    }
    Some(points)
}

/// A `u128` as the 32-byte big-endian integer the wire carries.
fn value_bytes(value: u128) -> [u8; VALUE_BYTES] {
    let mut bytes = [0_u8; VALUE_BYTES];
    bytes[VALUE_BYTES - 16..].copy_from_slice(&value.to_be_bytes());
    bytes
}

/// The bytes a package signature covers.
fn signable_span(points: &[(String, [u8; VALUE_BYTES])], timestamp_ms: u64) -> Vec<u8> {
    let mut span = Vec::new();
    for (feed_id, value) in points {
        let mut padded = [0_u8; FEED_ID_BYTES];
        let id = feed_id.as_bytes();
        let width = id.len().min(FEED_ID_BYTES);
        padded[..width].copy_from_slice(&id[..width]);
        span.extend_from_slice(&padded);
        span.extend_from_slice(value);
    }
    span.extend_from_slice(&timestamp_ms.to_be_bytes()[8 - TIMESTAMP_BYTES..]);
    span.extend_from_slice(&VALUE_BYTES_U32.to_be_bytes()[4 - VALUE_SIZE_BYTES..]);
    let count = u32::try_from(points.len()).unwrap_or(u32::MAX);
    span.extend_from_slice(&count.to_be_bytes()[4 - POINT_COUNT_BYTES..]);
    span
}

/// The packages a feed's roster signed, and the signers it did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnRoster {
    /// Every package whose signer is on the roster, in the order served.
    pub kept: Vec<SignedPackage>,
    /// Each signer that was dropped, once, in the order first seen.
    pub strangers: Vec<[u8; ADDRESS_BYTES]>,
}

impl OnRoster {
    /// How many distinct roster signers the kept packages come from: what the
    /// feed's threshold counts.
    #[must_use]
    pub fn signers(&self) -> usize {
        let mut seen: Vec<[u8; ADDRESS_BYTES]> = Vec::with_capacity(self.kept.len());
        for package in &self.kept {
            if !seen.contains(&package.signer) {
                seen.push(package.signer);
            }
        }
        seen.len()
    }
}

/// Keeps the packages `roster` signed, for a payload the feed will verify.
///
/// The program refuses a whole payload over one package from a signer outside
/// the roster, even when the rest reach the threshold (SEC1), and on LEZ a
/// refusal is charged. A gateway serves every signer the data service has, so
/// the day RedStone adds one, a submitter that forwards everything pays for a
/// refusal every round -- and a service with more signers than a roster may hold
/// could never be served at all (ADR M5-00:01, decision 10). So a submitter
/// sends only the roster's packages.
///
/// The strangers come back rather than vanishing. A signer the gateway serves
/// and the roster lacks is the divergence `MANIPULATION-ANALYSIS.md` says to
/// alert on, and dropping it silently would hide exactly that.
#[must_use]
pub fn on_roster(packages: &[SignedPackage], roster: &[[u8; ADDRESS_BYTES]]) -> OnRoster {
    let mut kept = Vec::with_capacity(packages.len());
    let mut strangers = Vec::new();
    for package in packages {
        if roster.contains(&package.signer) {
            kept.push(package.clone());
        } else if !strangers.contains(&package.signer) {
            strangers.push(package.signer);
        }
    }
    OnRoster { kept, strangers }
}

/// The newest round in `packages` that `threshold` distinct signers signed,
/// one package per signer, in the order served; `None` if no round reaches it.
///
/// The program refuses a payload whose packages carry more than one timestamp
/// (603, `TimestampMismatch`), and a gateway's "latest" can span two rounds
/// when a signer lags. Sending everything kept was refused, and charged, every
/// round the lag lasted (logos-co/audit-reports#346, and #432's K-02). A second
/// package from a signer the round already has is left out: the program
/// ignores it, and it would only cost cycles.
#[must_use]
pub fn newest_round(packages: &[SignedPackage], threshold: usize) -> Option<Vec<SignedPackage>> {
    let mut stamps: Vec<u64> = packages
        .iter()
        .map(|package| package.timestamp_ms)
        .collect();
    stamps.sort_unstable_by(|a, b| b.cmp(a));
    stamps.dedup();
    stamps.into_iter().find_map(|stamp| {
        let mut round: Vec<SignedPackage> = Vec::new();
        for package in packages
            .iter()
            .filter(|package| package.timestamp_ms == stamp)
        {
            if !round.iter().any(|kept| kept.signer == package.signer) {
                round.push(package.clone());
            }
        }
        (threshold > 0 && round.len() >= threshold).then_some(round)
    })
}

/// Assembles packages into a complete payload: packages, count, empty unsigned
/// metadata, its size, and the marker.
///
/// The counterpart of `verifier-core`'s decoder, which this repository has and
/// which is what the guest runs. There is no encoder there to reuse:
/// `test_support`'s builder is behind a feature the crate documents as never
/// enabled by anything shipped, so a daemon cannot use it. The tests assemble a
/// payload here and decode it there, which is the only check that the two agree.
#[must_use]
pub fn payload(packages: &[SignedPackage]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for package in packages {
        bytes.extend_from_slice(&package.signable());
        bytes.extend_from_slice(&package.signature);
    }
    let count = u32::try_from(packages.len()).unwrap_or(u32::MAX);
    bytes.extend_from_slice(&count.to_be_bytes()[4 - PACKAGE_COUNT_BYTES..]);
    bytes.extend_from_slice(&0_u32.to_be_bytes()[4 - METADATA_SIZE_BYTES..]);
    bytes.extend_from_slice(&MARKER);
    bytes
}

/// `"77756.79250808"` at 8 decimals is `7775679250808`, by digits and not by float.
///
/// Truncates rather than rounds, which is what the capture script does and what
/// the offsets exist to cover.
fn scale_decimal(text: &str, decimals: u8) -> Option<u128> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('-') {
        return None;
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let width = usize::from(decimals);
    let mut digits = String::with_capacity(whole.len() + width);
    digits.push_str(whole);
    for index in 0..width {
        digits.push(fraction.as_bytes().get(index).map_or('0', |b| *b as char));
    }
    digits.parse::<u128>().ok()
}

/// `0xdEB2...` as 20 bytes, case-insensitively.
fn parse_address(text: &str) -> Result<[u8; ADDRESS_BYTES], PackageError> {
    let body = text.strip_prefix("0x").unwrap_or(text);
    if body.len() != ADDRESS_BYTES * 2 {
        return Err(PackageError::SignerAddressMalformed(text.to_owned()));
    }
    let mut address = [0_u8; ADDRESS_BYTES];
    for (index, byte) in address.iter_mut().enumerate() {
        let pair = body
            .get(index * 2..index * 2 + 2)
            .ok_or_else(|| PackageError::SignerAddressMalformed(text.to_owned()))?;
        *byte = u8::from_str_radix(pair, 16)
            .map_err(|_| PackageError::SignerAddressMalformed(text.to_owned()))?;
    }
    Ok(address)
}

/// Whether `data_service` is a data service id and nothing more: ASCII letters,
/// digits and dashes, as RedStone's are (`redstone-primary-prod`).
///
/// [`latest_url`] splices it into a path, so anything else could add a path
/// segment, a query or a fragment to the request. Check it where the id comes
/// from somebody else.
#[must_use]
pub fn is_data_service_id(data_service: &str) -> bool {
    !data_service.is_empty()
        && data_service
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Where a gateway serves the latest packages for a data service.
#[must_use]
pub fn latest_url(gateway: &str, data_service: &str) -> String {
    format!(
        "{}/data-packages/latest/{data_service}",
        gateway.trim_end_matches('/')
    )
}
#[cfg(test)]
mod tests {
    use super::{
        is_data_service_id, parse_address, scale_decimal, scale_points, value_bytes, RawPoint,
    };

    fn signed_by(signer: u8, timestamp_ms: u64) -> super::SignedPackage {
        super::SignedPackage {
            feed_id: "BTC".to_owned(),
            timestamp_ms,
            points: vec![("BTC".to_owned(), [0; super::VALUE_BYTES])],
            signature: [signer; super::SIGNATURE_BYTES],
            signer: [signer; super::ADDRESS_BYTES],
        }
    }

    #[test]
    fn only_the_rosters_packages_are_kept_and_each_stranger_is_named_once() {
        let served = [
            signed_by(1, 10),
            signed_by(9, 10),
            signed_by(2, 10),
            signed_by(9, 20),
            signed_by(8, 10),
        ];
        let roster = [[1; 20], [2; 20], [3; 20]];

        let on = super::on_roster(&served, &roster);

        assert_eq!(on.kept, vec![signed_by(1, 10), signed_by(2, 10)]);
        assert_eq!(on.strangers, vec![[9; 20], [8; 20]]);
    }

    #[test]
    fn a_signer_counts_once_however_many_of_its_packages_are_kept() {
        let served = [signed_by(1, 10), signed_by(1, 20), signed_by(2, 10)];
        let on = super::on_roster(&served, &[[1; 20], [2; 20]]);
        assert_eq!(on.kept.len(), 3);
        assert_eq!(on.signers(), 2);
    }

    #[test]
    fn no_more_than_the_cap_of_one_feeds_packages_is_opened() {
        // Each package costs signature recoveries outside the fetch's timeout,
        // so a gateway serving thousands under one feed held the round.
        // logos-co/audit-reports#432, K-05. These are malformed, so each one opened
        // is a rejection: the count is how many were looked at.
        let package = r#"{"timestampMilliseconds":1,"signature":"not base64","signerAddress":"0x00","dataPoints":[{"dataFeedId":"BTC","value":1}]}"#;
        let body = format!(r#"{{"BTC":[{}]}}"#, vec![package; 1_000].join(","));
        let parsed = super::parse_latest(&body, |_| true, |_| 8).expect("the shape parses");
        assert_eq!(parsed.rejected.len(), super::MAX_PACKAGES_PER_FEED);
        assert_eq!(super::MAX_PACKAGES_PER_FEED, 48);
    }

    #[test]
    fn the_newest_round_with_enough_signers_is_taken_whole_and_alone() {
        // Signer 3 lags a round: 20 has three signers, 30 only one.
        let served = [
            signed_by(1, 20),
            signed_by(2, 20),
            signed_by(3, 10),
            signed_by(4, 30),
            signed_by(3, 20),
        ];
        assert_eq!(
            super::newest_round(&served, 3),
            Some(vec![signed_by(1, 20), signed_by(2, 20), signed_by(3, 20)])
        );
        // With a threshold of one the newest round wins however thin.
        assert_eq!(
            super::newest_round(&served, 1),
            Some(vec![signed_by(4, 30)])
        );
        assert_eq!(super::newest_round(&served, 4), None);
        assert_eq!(super::newest_round(&served, 0), None);
    }

    #[test]
    fn a_signer_counts_once_in_a_round() {
        let served = [signed_by(1, 20), signed_by(1, 20), signed_by(2, 20)];
        assert_eq!(super::newest_round(&served, 3), None);
        assert_eq!(
            super::newest_round(&served, 2),
            Some(vec![signed_by(1, 20), signed_by(2, 20)])
        );
    }

    #[test]
    fn a_roster_that_signed_everything_keeps_everything() {
        let served = [signed_by(1, 10), signed_by(2, 10)];
        let on = super::on_roster(&served, &[[2; 20], [1; 20]]);
        assert_eq!(on.kept, served.to_vec());
        assert!(on.strangers.is_empty());
    }

    #[test]
    fn a_data_service_id_is_letters_digits_and_dashes() {
        assert!(is_data_service_id("redstone-primary-prod"));
        assert!(is_data_service_id("redstone-main-demo"));
        for smuggled in [
            "", "a/../b", "prod?x=1", "prod#f", "prod/x", "a b", "prod%2f", "é",
        ] {
            assert!(!is_data_service_id(smuggled), "{smuggled:?}");
        }
    }

    fn point(feed_id: &str, value: &str) -> RawPoint {
        RawPoint {
            feed_id: feed_id.to_owned(),
            value: value.parse().expect("a JSON number"),
        }
    }

    #[test]
    fn every_point_is_scaled_at_its_own_feeds_exponent() {
        // A package is not one feed. Scaling every point at the exponent of the
        // feed the gateway filed the package under is right only while they all
        // agree, and a per-feed override is exactly the configuration that makes
        // them disagree. Copilot on #82.
        let decimals_for = |feed_id: &str| match feed_id {
            "BTC" => 8,
            "EUR" => 2,
            _ => 0,
        };
        let points = [
            point("BTC", "77756.79250808"),
            point("EUR", "1.25"),
            point("ODD", "42"),
        ];

        let scaled = scale_points(&points, &decimals_for).expect("every value scales");

        assert_eq!(
            scaled,
            vec![
                ("BTC".to_owned(), 7_775_679_250_808),
                ("EUR".to_owned(), 125),
                ("ODD".to_owned(), 42),
            ],
            "a shared exponent would have put EUR at {} and ODD at {}",
            125_000_000_u64,
            4_200_000_000_u64
        );
    }

    #[test]
    fn a_point_that_does_not_scale_names_its_own_value() {
        let decimals_for = |_: &str| 8;
        // Exponent notation, which the gateway really does serve -- `MOG` and
        // `SWELL/ETH` arrive as `1e-7` and `3e-7` against the live service. The
        // error carries the offending point's own value rather than the first
        // one, which is what an operator needs to find it.
        let points = [point("BTC", "1.5"), point("ETH", "1e-7")];
        assert_eq!(
            scale_points(&points, &decimals_for),
            Err(super::PackageError::ValueMalformed("1e-7".to_owned()))
        );
    }

    #[test]
    fn scaling_is_by_digits_and_truncates() {
        // The value from the fixture, at the feed's decimals.
        assert_eq!(scale_decimal("77756.79250808", 8), Some(7_775_679_250_808));
        // Fewer decimals than the scale: padded, not rounded.
        assert_eq!(scale_decimal("1.5", 8), Some(150_000_000));
        // More decimals than the scale: truncated toward zero, which is what the
        // candidate offsets exist to cover.
        assert_eq!(scale_decimal("1.999999999", 8), Some(199_999_999));
        assert_eq!(scale_decimal("2", 8), Some(200_000_000));
        assert_eq!(scale_decimal("0.00000001", 8), Some(1));
    }

    #[test]
    fn scaling_refuses_what_is_not_a_positive_decimal() {
        for text in ["", " ", "-1.0", "1.2.3", "abc", "1e9", "0x10"] {
            assert_eq!(scale_decimal(text, 8), None, "{text:?} should not scale");
        }
    }

    #[test]
    fn a_value_lands_in_the_low_bytes_of_a_32_byte_big_endian_integer() {
        let bytes = value_bytes(1);
        assert_eq!(bytes[31], 1);
        assert!(bytes[..31].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn addresses_parse_with_or_without_the_prefix_and_in_any_case() {
        let expected = [
            0xde, 0xb2, 0x2f, 0x54, 0x73, 0x8d, 0x54, 0x97, 0x6c, 0x4c, 0x0f, 0xe5, 0xce, 0x6d,
            0x40, 0x8e, 0x40, 0xd8, 0x84, 0x99,
        ];
        assert_eq!(
            parse_address("0xdEB22f54738d54976C4c0fe5ce6d408E40d88499"),
            Ok(expected)
        );
        assert_eq!(
            parse_address("deb22f54738d54976c4c0fe5ce6d408e40d88499"),
            Ok(expected)
        );
        assert!(parse_address("0xdEB2").is_err());
        assert!(parse_address("0xZZB22f54738d54976C4c0fe5ce6d408E40d88499").is_err());
    }
}
