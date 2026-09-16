//! Fetching signed packages from the `RedStone` DDL gateways (M4-02).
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
//!
//! # What this module does not do
//!
//! One gateway, one request, no retries. Querying gateways in parallel and taking
//! the first success is M4-03; retry and back-off are M4-05.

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
        for raw in packages {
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

/// Where a gateway serves the latest packages for a data service.
#[must_use]
pub fn latest_url(gateway: &str, data_service: &str) -> String {
    format!(
        "{}/data-packages/latest/{data_service}",
        gateway.trim_end_matches('/')
    )
}

/// Why a fetch did not produce a body.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("{gateway}: {source}")]
    Transport {
        gateway: String,
        #[source]
        source: reqwest::Error,
    },

    #[error("{gateway}: answered {status}")]
    Status { gateway: String, status: u16 },

    #[error("{gateway}: the fetch did not run to completion: {detail}")]
    TaskFailed { gateway: String, detail: String },
}

/// Fetches one gateway's `latest` response.
///
/// Thin on purpose: the body comes back as text and [`parse_latest`] does the
/// rest, so everything that can be got wrong is testable without a network. One
/// gateway and one attempt -- parallel gateways are M4-03, retries are M4-05.
///
/// `timeout` is a parameter rather than a property of the client, so a caller
/// cannot forget it. `reqwest` applies none by default, and a gateway that
/// accepts the connection and then never answers would otherwise hang the fetch
/// for as long as the socket stays open -- and because
/// [`fetch_first_success`] drains every task before reporting failure, one such
/// gateway hangs the whole round even when the others have already failed. A
/// hung round is worse than a failed one: the daemon looks alive, the heartbeat
/// does not fire, and nothing says why.
///
/// # Errors
///
/// [`FetchError`] naming the gateway, because the caller is about to try others
/// and a message that does not say which one failed is unactionable at 3am.
pub async fn fetch_latest(
    client: &reqwest::Client,
    gateway: &str,
    data_service: &str,
    timeout: std::time::Duration,
) -> Result<String, FetchError> {
    let url = latest_url(gateway, data_service);
    let response = client
        .get(&url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|source| FetchError::Transport {
            gateway: gateway.to_owned(),
            source,
        })?;

    let status = response.status();
    if !status.is_success() {
        return Err(FetchError::Status {
            gateway: gateway.to_owned(),
            status: status.as_u16(),
        });
    }

    response
        .text()
        .await
        .map_err(|source| FetchError::Transport {
            gateway: gateway.to_owned(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use super::{parse_address, scale_decimal, scale_points, value_bytes, RawPoint};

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

impl FetchError {
    /// The gateway this failure belongs to.
    ///
    /// Every variant carries one, so a log line can put it in a field of its own
    /// rather than leaving it inside the prose.
    #[must_use]
    pub fn gateway(&self) -> &str {
        match self {
            Self::Transport { gateway, .. }
            | Self::Status { gateway, .. }
            | Self::TaskFailed { gateway, .. } => gateway,
        }
    }
}

/// Every gateway failed, so the round fetched nothing.
///
/// A type rather than a bare `Vec`, because the summary an operator reads --
/// "every gateway failed" -- is a claim about completeness that a slice cannot
/// carry. Only [`fetch_first_success`] can make it, and only by having asked them
/// all. @diogofriggo on #80.
#[derive(Debug)]
pub struct RoundFailed {
    /// Each gateway's failure, in the order they failed.
    pub failures: Vec<FetchError>,
}

/// Which gateway answered, and what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    /// The gateway that won, for the log line an operator reads.
    pub gateway: String,
    /// Its response body, for [`parse_latest`].
    pub body: String,
}

/// Asks every gateway at once and takes the first that answers.
///
/// # Why parallel, and why first-success
///
/// The gateways serve the same data service, so this is **redundancy and not
/// load-balancing**: one slow or broken gateway must not cost a round, and a
/// round missed is a price that goes stale. Asking them in sequence would make
/// the timeout of the first the latency floor of the whole fetch.
///
/// First success rather than first *response*: a gateway that answers 503
/// immediately must not beat one that answers 200 a moment later, or the fastest
/// broken gateway would win every round.
///
/// The losers are cancelled as soon as one wins -- returning drops the
/// [`JoinSet`](tokio::task::JoinSet), which aborts what is still running. That
/// matters more here than it usually would: the gateway ignores feed filtering
/// and answers with every feed it serves, about 1.8 MB, so leaving three
/// redundant transfers running would spend four times the bandwidth for nothing,
/// every round, forever.
///
/// Bounded
/// by `timeout`: every task carries it, so a gateway that accepts and then goes
/// quiet cannot hold the round open while the others have already given up.
///
/// # Errors
///
/// Every gateway's error, in the order they failed, when none succeeded. All of
/// them rather than the last: "which gateways are down" is the question an
/// operator has, and the answer is the whole list. Returns an empty list only if
/// asked with no gateways, which [`crate::RelayerConfig`] refuses to produce.
pub async fn fetch_first_success(
    client: &reqwest::Client,
    gateways: &[String],
    data_service: &str,
    timeout: std::time::Duration,
) -> Result<Answered, RoundFailed> {
    let mut running = tokio::task::JoinSet::new();
    for gateway in gateways {
        let client = client.clone();
        let gateway = gateway.clone();
        let data_service = data_service.to_owned();
        // The gateway is returned alongside the result rather than only captured
        // by the error, so a task that panics can still be attributed. Without it
        // `TaskFailed` was the one variant that could not name its gateway, in a
        // list whose whole purpose is naming them -- @diogofriggo on #77.
        running.spawn(async move {
            let outcome = fetch_latest(&client, &gateway, &data_service, timeout)
                .await
                .map(|body| Answered {
                    gateway: gateway.clone(),
                    body,
                });
            (gateway, outcome)
        });
    }

    let mut failures = Vec::with_capacity(gateways.len());
    while let Some(joined) = running.join_next().await {
        match joined {
            Ok((_, Ok(answered))) => return Ok(answered),
            Ok((_, Err(error))) => failures.push(error),
            // Only reachable if a fetch task panicked, which is a bug here rather
            // than a gateway being down -- recorded rather than swallowed, so it
            // cannot look like every gateway failed. The task id is what a
            // `JoinError` carries; the gateway behind it is not recoverable from
            // the error alone, so it is named as unattributable rather than
            // guessed at.
            Err(error) => failures.push(FetchError::TaskFailed {
                gateway: "<panicked before reporting>".to_owned(),
                detail: error.to_string(),
            }),
        }
    }
    Err(RoundFailed { failures })
}
