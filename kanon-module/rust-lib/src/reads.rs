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
use aggregator_program::verifier_core::feed::{AssetPair, MAX_SIGNERS};
use aggregator_program::verifier_core::time::TimeError;
use aggregator_program::SubmitError;
use borsh::BorshDeserialize as _;
use kanon_sdk::push::{ReadError, RegistrationError};
use kanon_sdk::{Feed, LezClock};

use crate::generated::{DryRun, FeedStatus};

/// How long one chain or gateway call may take.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// A program on LEZ v0.3: the account its header lives in.
type ProgramId = kanon_sdk::lee_core::account::AccountId;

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
    let read = |actor: kanon_sdk::lee_core::account::Actor| {
        let client = client.clone();
        async move {
            kanon_chain::account_data(&client, sequencer, &actor, TIMEOUT)
                .await
                .map(Option::unwrap_or_default)
                .map_err(|error| error.to_string())
        }
    };

    // All three actors follow from the arguments alone, so the reads go out at
    // once: one TIMEOUT in the worst case rather than three, on the host's
    // dispatch thread. The answers are still taken in this order, so a feed
    // nobody registered is `unregistered` whatever the other two reads did.
    let clock_at = kanon_sdk::clock_actor();
    let price_at = kanon_sdk::push::price_actor(&program, &feed_id);
    let (feed_data, clock_data, price_data) = tokio::join!(
        read(kanon_sdk::push::feed_actor(&program, &feed_id)),
        read(clock_at),
        read(price_at)
    );
    let registered = match kanon_sdk::push::registration(&feed_data?) {
        Ok(registered) => registered,
        Err(RegistrationError::Unregistered) => return Ok(unavailable(feed, "unregistered", None)),
        Err(RegistrationError::Retired) => return Ok(unavailable(feed, "retired", None)),
        Err(RegistrationError::Undecodable) => {
            return Err(
                "the feed account does not decode as a feed, so it is not this aggregator's"
                    .to_owned(),
            )
        }
    };

    // The roster is echoed to the caller as hex, so a registration no
    // aggregator would hold is not rendered: the chain caps it at
    // MAX_SIGNERS, and a sequencer serving more is serving bytes of its own
    // choosing. logos-co/audit-reports#432, K-06.
    if registered.signers.len() > MAX_SIGNERS {
        return Err(format!(
            "the feed account lists {} signers and a registration holds at most {MAX_SIGNERS}, \
             so it is not this aggregator's",
            registered.signers.len()
        ));
    }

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

    let clock =
        LezClock::from_account(clock_at.account_id.value(), &clock_data?).map_err(|error| {
            format!(
                "the chain's clock account cannot be read: {}",
                clock_problem(error)
            )
        })?;
    status.now_ms = Some(int(clock.timestamp_ms()));

    let price_data = price_data?;

    // Shown whenever the account decodes, fresh or not: a stale price is exactly
    // what an operator opens the dashboard to see.
    if let Ok(published) = OraclePriceAccount::try_from_slice(&price_data) {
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
        match kanon_sdk::push::read_price(&program, &config, &price_at, &price_data, &clock) {
            Ok(_) => "fresh".to_owned(),
            Err(error) => verdict(&error).to_owned(),
        };
    Ok(status)
}

/// A status refused before anything was read, saying why.
pub fn refused_status(feed: &str, error: String) -> FeedStatus {
    unavailable(feed, "unavailable", Some(error))
}

/// A dry run that did not get as far as a verdict, saying why.
pub fn refused_dry_run(feed: &str, error: String) -> DryRun {
    DryRun {
        feed: feed.to_owned(),
        verified: false,
        price_q64: None,
        price: None,
        timestamp_ms: None,
        signers: None,
        code: None,
        error: Some(error),
    }
}

/// What pull mode would make of a payload fetched now. See the contract's
/// `dry_run`.
///
/// `gateways` are one gateway's candidate keys, in the configuration's order:
/// each is tried until one is answered, as a round tries every entry.
pub fn dry_run(
    sequencer_url: &str,
    program_id: &str,
    feed: &str,
    gateways: &[kanon_relayer::Gateway],
    data_service: &str,
) -> DryRun {
    let refused = |error: String| refused_dry_run(feed, error);
    // Public, so held here rather than trusted to the module's caller: with no
    // key to try, the loop below would report its failures as an empty string.
    // @diogofriggo on #146.
    if gateways.is_empty() {
        return refused("no gateway to fetch from".to_owned());
    }
    let (program, feed_id) = match endpoint(sequencer_url, program_id, feed) {
        Ok(checked) => checked,
        Err(error) => return refused(error),
    };
    if let Some(gateway) = gateways
        .iter()
        .find(|gateway| !kanon_chain::is_transport_secure(&gateway.url))
    {
        return refused(format!(
            "{} is plaintext and not loopback; a payload fetched over it could be anyone's",
            gateway.url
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
        gateways,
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
    gateways: &[kanon_relayer::Gateway],
    data_service: &str,
) -> Result<DryRun, String> {
    let client = kanon_chain::client().map_err(|error| error.to_string())?;

    // The registration first: its decimals are what the payload is reconstructed
    // at, as `kanon dry-run` does it.
    let data = kanon_chain::account_data(
        &client,
        sequencer,
        &kanon_sdk::push::feed_actor(&program, &feed_id),
        TIMEOUT,
    )
    .await
    .map_err(|error| error.to_string())?
    .unwrap_or_default();
    let registered = kanon_sdk::push::registration(&data).map_err(|error| match error {
        RegistrationError::Unregistered => format!("{feed} is not registered"),
        RegistrationError::Retired => format!("{feed} was deregistered"),
        RegistrationError::Undecodable => "the feed account does not decode as a feed".to_owned(),
    })?;
    // As `read_status` refuses it, so the two reads agree on what is a
    // registration. @diogofriggo on #148.
    if registered.signers.len() > MAX_SIGNERS {
        return Err(format!(
            "the feed account lists {} signers and a registration holds at most {MAX_SIGNERS}, \
             so it is not this aggregator's",
            registered.signers.len()
        ));
    }

    // Each key in turn until one is answered; every refusal is reported if
    // none is, since each names its key file.
    let mut failures = Vec::new();
    let mut fetched = None;
    for gateway in gateways {
        match kanon_relayer::gateway::fetch_latest(&client, gateway, data_service, TIMEOUT).await {
            Ok(body) => {
                fetched = Some(body);
                break;
            }
            Err(error) => failures.push(error.to_string()),
        }
    }
    let body = fetched.ok_or_else(|| failures.join("; "))?;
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

    let clock_at = kanon_sdk::clock_actor();
    let clock = kanon_chain::account_data(&client, sequencer, &clock_at, TIMEOUT)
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
        match kanon_sdk::pull::verify(
            &payload,
            &config,
            data_service,
            clock_at.account_id.value(),
            &clock,
        ) {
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
