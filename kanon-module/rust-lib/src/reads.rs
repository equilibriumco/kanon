//! The dashboard's reads (U2): what the chain holds for a feed, and what pull mode
//! would make of a payload fetched now.
//!
//! Composed from the code a consumer program runs rather than re-implemented. The
//! registration is `aggregator_program::FeedAccount`, the push-mode verdict is
//! `kanon_sdk::push::read_price`, and the dry run is `kanon_sdk::pull::verify`,
//! refusing with the aggregator's own code for each cause. So what the dashboard
//! shows is what a program on chain would conclude, not a second opinion.
//!
//! Nothing here needs the relayer running, a key, or a transaction. Each read runs
//! on a runtime of its own, because the host calls the module on its dispatch
//! thread, and every call is bounded by [`TIMEOUT`] so a quiet sequencer or
//! gateway cannot hold that thread.

use std::time::Duration;

use aggregator_program::kanon_idl::OraclePriceAccount;
use aggregator_program::verifier_core::backend::SignerAddress;
use aggregator_program::verifier_core::error::VerifyError;
use aggregator_program::verifier_core::feed::AssetPair;
use aggregator_program::verifier_core::time::TimeError;
use aggregator_program::{FeedAccount, SubmitError};
use borsh::BorshDeserialize as _;
use kanon_sdk::push::ReadError;
use kanon_sdk::{Feed, LezClock};

use crate::generated::{DryRun, FeedStatus};

/// How long one chain or gateway call may take.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// LEZ's program id: eight words.
type ProgramId = [u32; 8];

/// A count as the contract's `int`, saturating as `crate::int` does.
fn int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The chain arguments every read takes, checked before anything is sent.
///
/// The transport rule is the CLI's: plaintext only to loopback. A dashboard that
/// read prices over an interceptable connection would be showing whatever the
/// interceptor chose.
fn endpoint(
    sequencer_url: &str,
    program_id: &str,
    feed: &str,
) -> Result<(ProgramId, [u8; 32]), String> {
    if !kanon_chain::is_transport_secure(sequencer_url) {
        return Err(format!(
            "{sequencer_url} is plaintext and not loopback; a price read over it could be anyone's"
        ));
    }
    let program = kanon_chain::submit::program_id(program_id)
        .ok_or_else(|| format!("`{program_id}` is not a 64-hex-digit program id"))?;
    let feed_id = kanon_chain::padded_feed_id(feed)
        .ok_or_else(|| format!("the feed id `{feed}` is longer than 32 bytes"))?;
    Ok((program, feed_id))
}

/// Runs `future` to completion on a runtime of its own.
fn block_on<T>(future: impl std::future::Future<Output = T>) -> Result<T, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start the async runtime: {error}"))?;
    Ok(runtime.block_on(future))
}

/// The verdict word for a push-mode read that refused.
fn verdict(error: &ReadError) -> &'static str {
    match error {
        ReadError::Unavailable => "unpublished",
        ReadError::Stale { .. } => "stale",
        ReadError::AheadOfClock { .. } => "ahead_of_clock",
        ReadError::WrongAccount => "wrong_account",
        ReadError::NotTheAggregators => "not_the_aggregators",
        ReadError::Undecodable => "undecodable",
        ReadError::NotRedStone => "not_redstone",
        ReadError::AssetMismatch => "asset_mismatch",
    }
}

/// An empty status, as far as it has been read: the verdict and the error say
/// how far that was.
fn unavailable(feed: &str, verdict: &str, error: Option<String>) -> FeedStatus {
    FeedStatus {
        feed: feed.to_owned(),
        feed_account: None,
        registered: false,
        base_asset: None,
        quote_asset: None,
        decimals: None,
        max_age_ms: None,
        threshold: None,
        paused: None,
        signers: Vec::new(),
        price_q64: None,
        price: None,
        timestamp_ms: None,
        now_ms: None,
        age_ms: None,
        verdict: verdict.to_owned(),
        error,
    }
}

/// Why the clock could not be read, for the operator reading the dashboard.
fn clock_problem(error: TimeError) -> &'static str {
    match error {
        TimeError::Missing => "the clock account was not supplied",
        TimeError::WrongAccount => "the account read is not the pinned clock account",
        TimeError::Undecodable => "the clock account's data is not a clock, or is truncated",
        TimeError::Unavailable => "the clock reads zero, which LEZ uses for no valid time",
    }
}

/// Why a payload did not verify, in words, beside the aggregator's code.
///
/// Exhaustive over the top level, so a new cause does not compile until it has a
/// sentence. The four wrapping variants name their family and the inner cause's
/// name; the code already identifies that cause exactly.
fn refusal(error: VerifyError) -> String {
    match error {
        VerifyError::Malformed(cause) => format!("the payload is malformed ({cause:?})"),
        VerifyError::InvalidSignature(cause) => {
            format!("a signature is malformed or recovers to no key ({cause:?})")
        }
        VerifyError::InvalidConfig(cause) => {
            format!("the feed's registered configuration is unusable ({cause:?})")
        }
        VerifyError::NoClock(cause) => {
            format!("no trustworthy clock: {}", clock_problem(cause))
        }
        VerifyError::UnauthorisedSigner => {
            "a package was signed by an address outside the registered signer set".to_owned()
        }
        VerifyError::ThresholdNotMet { met, required } => {
            format!("{met} authorised signers, and the feed requires {required}")
        }
        VerifyError::TimestampMismatch { expected, found } => {
            format!("the packages describe different moments: {expected} ms and {found} ms")
        }
        VerifyError::TooManyPackages { max } => {
            format!("more packages for this feed than the {max} verification will recover")
        }
        VerifyError::StalePackage => {
            "a package is older than the feed's registered maxAge".to_owned()
        }
        VerifyError::FuturePackage => {
            "a package is dated further ahead of the chain's clock than skew allows".to_owned()
        }
        VerifyError::AssetMismatch => {
            "the feed is registered against a different asset pair".to_owned()
        }
        VerifyError::ValueOutOfRange => {
            "a package carries a zero, negative or over-wide value".to_owned()
        }
        VerifyError::ScalingOutOfRange => {
            "the agreed price cannot be represented on the price account's scale".to_owned()
        }
    }
}

/// What the chain holds for `feed` now. See the contract's `feed_status`.
pub fn feed_status(sequencer_url: &str, program_id: &str, feed: &str) -> FeedStatus {
    let (program, feed_id) = match endpoint(sequencer_url, program_id, feed) {
        Ok(checked) => checked,
        Err(error) => return unavailable(feed, "unavailable", Some(error)),
    };
    let mut status = match block_on(read_status(sequencer_url, program, feed_id, feed)) {
        Ok(Ok(status)) => status,
        Ok(Err(error)) | Err(error) => unavailable(feed, "unavailable", Some(error)),
    };
    // Known from the arguments alone, so it is there whatever the chain said.
    let feed_account = aggregator_program::feed_account_id(&program, &feed_id);
    status.feed_account = Some(kanon_chain::wire_account(feed_account.value()));
    status
}

async fn read_status(
    sequencer: &str,
    program: ProgramId,
    feed_id: [u8; 32],
    feed: &str,
) -> Result<FeedStatus, String> {
    let client = kanon_chain::client().map_err(|error| error.to_string())?;
    let read = |id: [u8; 32]| {
        let client = client.clone();
        async move {
            kanon_chain::rpc::account(&client, sequencer, &id, TIMEOUT)
                .await
                .map_err(|error| error.to_string())
        }
    };

    // All three addresses follow from the arguments alone, so the reads go out at
    // once: one TIMEOUT in the worst case rather than three, on the host's
    // dispatch thread. The answers are still taken in this order, so a feed
    // nobody registered is `unregistered` whatever the other two reads did.
    let feed_account_id = aggregator_program::feed_account_id(&program, &feed_id);
    let clock_id = kanon_sdk::clock_account_id();
    let price_id = aggregator_program::price_account_id_for_feed(&program, &feed_id);
    let (feed_account, clock_account, price_account) = tokio::join!(
        read(*feed_account_id.value()),
        read(*clock_id.value()),
        read(*price_id.value())
    );
    let feed_account = feed_account?;
    if feed_account.data.as_ref().is_empty() {
        return Ok(unavailable(feed, "unregistered", None));
    }
    let registered = FeedAccount::try_from_slice(feed_account.data.as_ref()).map_err(|error| {
        format!(
            "the feed account does not decode as a feed, so it is not this aggregator's: {error}"
        )
    })?;

    let mut status = FeedStatus {
        feed: feed.to_owned(),
        feed_account: None,
        registered: true,
        base_asset: Some(hex(&registered.base_asset)),
        quote_asset: Some(hex(&registered.quote_asset)),
        decimals: Some(i64::from(registered.decimals)),
        max_age_ms: Some(int(registered.max_age_ms)),
        threshold: Some(i64::from(registered.threshold)),
        paused: Some(registered.paused),
        signers: registered.signers.iter().map(|s| hex(s)).collect(),
        price_q64: None,
        price: None,
        timestamp_ms: None,
        now_ms: None,
        age_ms: None,
        verdict: String::new(),
        error: None,
    };

    let clock_account = clock_account?;
    let clock =
        LezClock::from_account(clock_id.value(), clock_account.data.as_ref()).map_err(|error| {
            format!(
                "the chain's clock account cannot be read: {}",
                clock_problem(error)
            )
        })?;
    status.now_ms = Some(int(clock.timestamp_ms()));

    let price_account = price_account?;

    // Shown whenever the account decodes, fresh or not: a stale price is exactly
    // what an operator opens the dashboard to see.
    if let Ok(published) = OraclePriceAccount::try_from_slice(price_account.data.as_ref()) {
        status.price_q64 = Some(published.price.to_string());
        status.price = Some(kanon_sdk::feed::decimal_at(
            published.price,
            registered.decimals,
        ));
        status.timestamp_ms = Some(int(published.timestamp));
        status.age_ms = Some(int(clock
            .timestamp_ms()
            .saturating_sub(published.timestamp)));
    }

    let signers: Vec<SignerAddress> = registered
        .signers
        .iter()
        .map(|s| SignerAddress(*s))
        .collect();
    let config = Feed {
        feed_id: &registered.feed_id,
        assets: AssetPair::new(registered.base_asset, registered.quote_asset),
        decimals: registered.decimals,
        max_age_ms: registered.max_age_ms,
        signers: &signers,
        threshold: registered.threshold,
    };
    status.verdict =
        match kanon_sdk::push::read_price(&program, &config, &price_id, &price_account, &clock) {
            Ok(_) => "fresh".to_owned(),
            Err(error) => verdict(&error).to_owned(),
        };
    Ok(status)
}

/// What pull mode would make of a payload fetched now. See the contract's
/// `dry_run`.
pub fn dry_run(
    sequencer_url: &str,
    program_id: &str,
    feed: &str,
    gateway: &str,
    data_service: &str,
) -> DryRun {
    let refused = |error: String| DryRun {
        feed: feed.to_owned(),
        verified: false,
        price_q64: None,
        price: None,
        timestamp_ms: None,
        signers: None,
        code: None,
        error: Some(error),
    };
    let (program, feed_id) = match endpoint(sequencer_url, program_id, feed) {
        Ok(checked) => checked,
        Err(error) => return refused(error),
    };
    if !kanon_chain::is_transport_secure(gateway) {
        return refused(format!(
            "{gateway} is plaintext and not loopback; a payload fetched over it could be anyone's"
        ));
    }
    // The id is spliced into the request's path, and any module the host has
    // loaded can call this one, so it is held to an id's shape before anything
    // is sent.
    if !kanon_sdk::payload::is_data_service_id(data_service) {
        return refused(format!(
            "`{data_service}` is not a data service id: letters, digits and dashes, like \
             redstone-primary-prod"
        ));
    }
    match block_on(run_dry(
        sequencer_url,
        program,
        feed_id,
        feed,
        gateway,
        data_service,
    )) {
        Ok(Ok(result)) => result,
        Ok(Err(error)) | Err(error) => refused(error),
    }
}

async fn run_dry(
    sequencer: &str,
    program: ProgramId,
    feed_id: [u8; 32],
    feed: &str,
    gateway: &str,
    data_service: &str,
) -> Result<DryRun, String> {
    let client = kanon_chain::client().map_err(|error| error.to_string())?;

    // The registration first: its decimals are what the payload is reconstructed
    // at, as `kanon dry-run` does it.
    let feed_account_id = aggregator_program::feed_account_id(&program, &feed_id);
    let data = kanon_chain::account_data(&client, sequencer, feed_account_id.value(), TIMEOUT)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{feed} is not registered"))?;
    let registered = FeedAccount::try_from_slice(&data)
        .map_err(|error| format!("the feed account does not decode as a feed: {error}"))?;

    let body = kanon_relayer::gateway::fetch_latest(&client, gateway, data_service, TIMEOUT)
        .await
        .map_err(|error| error.to_string())?;
    let reconstructed =
        kanon_relayer::gateway::parse_latest(&body, |id| id == feed, |_| registered.decimals)
            .map_err(|error| {
                format!("the gateway's answer is not the documented shape: {error}")
            })?;
    let packages = reconstructed
        .kept
        .get(feed)
        .filter(|packages| !packages.is_empty())
        .ok_or_else(|| format!("the gateway served no usable package for {feed}"))?;
    let payload = kanon_relayer::gateway::payload(packages);

    let clock_id = kanon_sdk::clock_account_id();
    let clock = kanon_chain::account_data(&client, sequencer, clock_id.value(), TIMEOUT)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "the chain's clock account has no data".to_owned())?;

    let signers: Vec<SignerAddress> = registered
        .signers
        .iter()
        .map(|s| SignerAddress(*s))
        .collect();
    let config = Feed {
        feed_id: &registered.feed_id,
        assets: AssetPair::new(registered.base_asset, registered.quote_asset),
        decimals: registered.decimals,
        max_age_ms: registered.max_age_ms,
        signers: &signers,
        threshold: registered.threshold,
    };

    Ok(
        match kanon_sdk::pull::verify(&payload, &config, data_service, clock_id.value(), &clock) {
            Ok(price) => DryRun {
                feed: feed.to_owned(),
                verified: true,
                price_q64: Some(price.price_q64.to_string()),
                price: Some(kanon_sdk::feed::decimal_at(
                    price.price_q64,
                    registered.decimals,
                )),
                timestamp_ms: Some(int(price.timestamp_ms)),
                signers: price.signers.map(i64::from),
                code: None,
                error: None,
            },
            // The chain's own number for the cause, from the chain's own mapping,
            // as `kanon dry-run` reports it.
            Err(error) => DryRun {
                feed: feed.to_owned(),
                verified: false,
                price_q64: None,
                price: None,
                timestamp_ms: None,
                signers: None,
                code: Some(i64::from(SubmitError::Verify(error).code())),
                error: Some(refusal(error)),
            },
        },
    )
}
