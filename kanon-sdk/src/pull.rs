//! Pull mode: verify a payload inline, without an aggregator.
//!
//! A thin call onto [`pull_lib::verify_price`], and thin on purpose: `[M3-01:01]`
//! records that the pull library is a call rather than a layer, and adding a
//! layer here to make the two modes look alike would be the same mistake one
//! crate later.
//!
//! What this does add is the shared shape. It takes the same [`Feed`] push takes
//! and returns the same [`Price`], so a caller switching modes changes which
//! function it calls and not how it holds a payload or reads an answer — which is
//! what U1 asks for.

use pull_lib::{verify_price, AssetPair, InProgramBackend, PullConfig, VerifyError};

use crate::feed::{Feed, Price};

/// Verifies a payload against a feed's own configuration.
///
/// `clock_account_id` and `clock_data` are the pinned clock account and its
/// bytes, exactly as the transaction supplied them. Nothing here can check they
/// came from the same account — `pull-lib`'s header is blunt about that — so a
/// caller passing anything else is misleading its own users about freshness.
///
/// `data_service_id` is carried for the caller's own records and read by nothing:
/// no payload attests to a data service, and the signer set is the binding.
///
/// # Errors
///
/// [`VerifyError`], one variant per failure mode, the same taxonomy the push
/// path answers with for the same causes (M3-04).
pub fn verify(
    payload: &[u8],
    feed: &Feed<'_>,
    data_service_id: &str,
    clock_account_id: &[u8; 32],
    clock_data: &[u8],
) -> Result<Price, VerifyError> {
    verify_expecting(
        payload,
        feed,
        &feed.assets,
        data_service_id,
        clock_account_id,
        clock_data,
    )
}

/// As [`verify`], against the pair the caller expects rather than the feed's
/// own.
///
/// A package names a feed and nothing else, so the pair is a comparison between
/// what the feed is configured to price and what the caller believes it prices.
/// [`verify`] takes both from the feed and so can never answer
/// `AssetMismatch`; a consumer whose own records name the pair, as a pull
/// consumer's order does, passes them here.
///
/// # Errors
///
/// As [`verify`], and [`VerifyError::AssetMismatch`] when `expected` is not
/// `feed.assets`.
pub fn verify_expecting(
    payload: &[u8],
    feed: &Feed<'_>,
    expected: &AssetPair,
    data_service_id: &str,
    clock_account_id: &[u8; 32],
    clock_data: &[u8],
) -> Result<Price, VerifyError> {
    let config = PullConfig {
        data_service_id,
        feed: feed.config()?,
    };

    verify_price(
        payload,
        &config,
        expected,
        clock_account_id,
        clock_data,
        &InProgramBackend::new(),
    )
    .map(Price::from)
}
