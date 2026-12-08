//! `kanon dry-run` -- would this payload verify, and if not, why (M4-16).
//!
//! Pull mode without a chain. The same verification a consumer program runs
//! inline, run here instead, so the answer arrives before a transaction is spent
//! finding it out.
//!
//! # The typed codes, and why they are the chain's
//!
//! M3-04 asks that the dry-run report the same typed error codes the on-chain
//! pull library returns. There is exactly one mapping from a [`VerifyError`] to a
//! number and it belongs to the program: `SubmitError::Verify(error).code()`.
//! This calls it rather than restating it, so a code cannot mean one thing here
//! and another on chain -- which is the only way the promise could be broken
//! without anybody noticing.
//!
//! The wrapping variants dispatch to their cause, so a malformed payload answers
//! with the decoder's number (4xx) and a bad signature with the primitives'
//! (5xx), exactly as a rejected submission would.
//!
//! Staleness is the one place the two differ on LEZ v0.3. A submission is
//! verified at the moment its packages were signed, and the chain refuses one
//! outside its timestamp window before the program runs, with no program code
//! at all. This command reads the chain's clock and answers 605 or 606 instead,
//! which are the numbers the program still reserves for exactly those causes.
//!
//! # Against the feed as registered
//!
//! The configuration is read from the chain rather than retyped as flags. A
//! dry-run against a configuration nobody is enforcing answers a question nobody
//! asked: what an operator wants to know is whether *this* payload would verify
//! against *this* feed, and the signer set and `maxAge` doing the rejecting are
//! the ones in the feed account.
//!
//! It also means a feed that is not registered is a first-class answer -- exit 3
//! -- rather than a verification failure blamed on the payload.
//!
//! # Or against a pull consumer's own terms
//!
//! A pull consumer needs no registration: it holds its own roster, window and
//! pair (F9). U3 asks the dry run to take the `(dataServiceId, feedId,
//! base_asset, quote_asset, maxAge)` a consumer uses, so each can be given:
//! `--base`/`--quote` are the pair the consumer expects, compared with the
//! feed's as the program compares them (`AssetMismatch`, 607, when they
//! differ); `--max-age-ms` is its window; and `--signer`/`--threshold`/
//! `--decimals` are its roster, which an unregistered feed requires. Anything
//! not given is the registration's. iftech/qa-audits#72.

use clap::Args as ClapArgs;
use verifier_core::{AssetPair, SignerAddress};

use crate::chain::{self, Endpoint, TIMEOUT};
use crate::gateway;
use crate::Failure;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,

    /// A RedStone DDL gateway to fetch a fresh payload from. `KANON_GATEWAY`
    /// when not given.
    #[arg(long, conflicts_with = "payload")]
    pub gateway: Option<String>,

    /// A file holding a payload to check instead of fetching one.
    #[arg(long, conflicts_with = "gateway")]
    pub payload: Option<std::path::PathBuf>,

    /// The data service the gateway serves, e.g. `redstone-primary-prod`.
    #[arg(long, default_value = gateway::DEFAULT_DATA_SERVICE)]
    pub data_service: String,

    /// A file holding the gateway's API key, which RedStone's gateways have asked
    /// for since November 2026. Its owner's alone (`chmod 600`); the key is sent
    /// as `x-api-key` and never printed. `KANON_GATEWAY_KEY_FILE` when not
    /// given.
    #[arg(long, conflicts_with = "payload")]
    pub gateway_key_file: Option<String>,

    /// The base asset the consumer expects the feed to price, hex. Defaults to
    /// the registration's; required for an unregistered feed.
    #[arg(long)]
    pub base: Option<String>,

    /// The quote asset the consumer expects, hex. Defaults to the
    /// registration's; required for an unregistered feed.
    #[arg(long)]
    pub quote: Option<String>,

    /// The consumer's window, in milliseconds. Defaults to the registration's;
    /// required for an unregistered feed.
    #[arg(long)]
    pub max_age_ms: Option<u64>,

    /// A signer the consumer authorises, hex. Repeat for each. Given, it
    /// replaces the registered roster; required for an unregistered feed.
    #[arg(long = "signer", requires = "threshold")]
    pub signers: Vec<String>,

    /// How many of `--signer` must agree.
    #[arg(long, requires = "signers")]
    pub threshold: Option<u8>,

    /// The scale the signers publish at, when verifying against `--signer`.
    /// The registration's when not given, else 8, which is what
    /// `redstone-primary-prod` publishes at.
    #[arg(long, requires = "signers")]
    pub decimals: Option<u8>,
}

/// The scale `redstone-primary-prod` publishes at (`FEEDS.md`), for an
/// unregistered feed verified against `--signer` with no `--decimals`.
const DEFAULT_DECIMALS: u8 = 8;

/// What a dry run verifies against: the registration, with whatever the
/// consumer's own terms replace.
struct Terms {
    feed_id: [u8; 32],
    /// The pair the feed is configured to price.
    assets: AssetPair,
    /// The pair the consumer expects it to.
    expected: AssetPair,
    decimals: u8,
    max_age_ms: u64,
    signers: Vec<[u8; 20]>,
    threshold: u8,
}

impl Terms {
    /// The registration, or `None` for an unregistered feed, with each flag
    /// given put in its place.
    fn new(
        args: &Args,
        feed_id: [u8; 32],
        registered: Option<&aggregator_program::FeedAccount>,
    ) -> Result<Self, Failure> {
        let missing = |flag: &str| {
            Failure::Absent(format!(
                "{} is not registered, so the dry run has no {flag} to verify against: pass \
                 --base, --quote, --max-age-ms, --signer and --threshold for the consumer's own \
                 terms",
                args.feed
            ))
        };
        let base = match (&args.base, registered) {
            (Some(hex), _) => Some(crate::admin::account("--base", hex)?),
            (None, Some(feed)) => Some(feed.base_asset),
            (None, None) => None,
        };
        let quote = match (&args.quote, registered) {
            (Some(hex), _) => Some(crate::admin::account("--quote", hex)?),
            (None, Some(feed)) => Some(feed.quote_asset),
            (None, None) => None,
        };
        let expected = AssetPair::new(
            base.ok_or_else(|| missing("pair"))?,
            quote.ok_or_else(|| missing("pair"))?,
        );
        let max_age_ms = args
            .max_age_ms
            .or(registered.map(|feed| feed.max_age_ms))
            .ok_or_else(|| missing("window"))?;

        let (signers, threshold, decimals) = if args.signers.is_empty() {
            let feed = registered.ok_or_else(|| missing("roster"))?;
            (feed.signers.clone(), feed.threshold, feed.decimals)
        } else {
            let set = crate::admin::signer_set(&args.signers)?;
            let threshold = args.threshold.ok_or_else(|| missing("threshold"))?;
            crate::admin::threshold_fits(threshold, set.len())?;
            // The registration's scale unless replaced: a default of 8 used
            // even for a feed registered at 6 put the price 100x off, or
            // failed it as out of range. @diogofriggo on #145.
            let decimals = args
                .decimals
                .or(registered.map(|feed| feed.decimals))
                .unwrap_or(DEFAULT_DECIMALS);
            (set.iter().map(|s| s.0).collect(), threshold, decimals)
        };

        Ok(Self {
            feed_id,
            // The feed's own pair is the registration's; with none, the
            // consumer's terms are the whole configuration.
            assets: registered.map_or(expected, |feed| {
                AssetPair::new(feed.base_asset, feed.quote_asset)
            }),
            expected,
            decimals,
            max_age_ms,
            signers,
            threshold,
        })
    }
}

/// What the dry run concluded.
#[derive(Debug, serde::Serialize)]
#[allow(
    clippy::struct_field_names,
    reason = "the field names are the keys of the JSON the command prints"
)]
struct Verified {
    feed: String,
    verified: bool,
    /// The price on RFP-019's `Q64.64` scale, as text.
    price_q64_64: String,
    /// The price at the feed's registered decimals: the number that was signed,
    /// and what the dashboard shows.
    price: String,
    /// The stored value rendered exactly, which for a RedStone value is not the
    /// number that was signed (a tenth has no exact binary form).
    price_exact: String,
    /// The registered decimals `price` is rounded to.
    decimals: u8,
    /// When the oldest package behind it was signed.
    timestamp_ms: u64,
    /// How many authorised signers stood behind it.
    ///
    /// Always `Some` here: pull mode recovers them and counts, which is the
    /// whole reason a consumer needing to see the quorum wants pull mode.
    signers: Option<u8>,
}

/// Runs the dry run.
///
/// # Errors
///
/// [`Failure::Rejected`] when the payload does not verify -- which is the
/// command working, not failing, and carries the chain's own code.
/// [`Failure::Absent`] when the feed is not registered, [`Failure::Chain`] when
/// the sequencer or gateway would not answer, and [`Failure::Refused`] for an
/// argument that cannot be right.
pub async fn run(args: &Args, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let feed_id = kanon_chain::padded_feed_id(&args.feed).ok_or_else(|| {
        Failure::Refused(format!(
            "the feed id {:?} is longer than the 32 bytes it is padded into on chain",
            args.feed
        ))
    })?;

    // The feed first, and the payload after it, because the scale to reconstruct
    // at is the registered one. `submit` reads it for the same reason -- a
    // reconstruction at the wrong scale drops every package and reads like the
    // gateway being down. @diogofriggo on #86, applied here for consistency.
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;
    let registered =
        match chain::registered_feed(&client, sequencer, program, &feed_id, &args.feed).await {
            Ok(feed) => Some(feed),
            // A pull consumer needs no registration; its own roster stands in.
            Err(Failure::Absent(_)) if !args.signers.is_empty() => None,
            Err(failure) => return Err(failure),
        };
    let terms = Terms::new(args, feed_id, registered.as_ref())?;

    let payload = payload(args, &terms).await?;

    // The clock program's state on the clock account, through the
    // SDK rather than by taking a dependency on `kanon-clock`.
    let clock_at = kanon_sdk::clock_actor();
    let clock = clock(&client, sequencer, &clock_at).await?;

    let signers: Vec<SignerAddress> = terms.signers.iter().copied().map(SignerAddress).collect();
    let feed = kanon_sdk::Feed {
        feed_id: &terms.feed_id,
        assets: terms.assets,
        decimals: terms.decimals,
        max_age_ms: terms.max_age_ms,
        signers: &signers,
        threshold: terms.threshold,
    };

    let price = kanon_sdk::pull::verify_expecting(
        &payload,
        &feed,
        &terms.expected,
        &args.data_service,
        clock_at.account_id.value(),
        &clock,
    )
    .map_err(|error| {
        // The chain's own number, from the chain's own mapping. See the module
        // header: restating it here is how the two would drift.
        let code = aggregator_program::SubmitError::Verify(error).code();
        Failure::Rejected(error.to_string(), code)
    })?;

    let verified = Verified {
        feed: args.feed.clone(),
        verified: true,
        price_q64_64: price.price_q64.to_string(),
        price: kanon_sdk::feed::decimal_at(price.price_q64, terms.decimals),
        price_exact: kanon_sdk::feed::decimal(price.price_q64),
        decimals: terms.decimals,
        timestamp_ms: price.timestamp_ms,
        signers: price.signers,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&verified)
                .map_err(|error| Failure::Bug(format!("the answer would not render: {error}")))?
        );
    } else {
        println!("feed       {}", verified.feed);
        println!("verified   yes");
        println!("price      {}", verified.price);
        println!("           {} (exact)", verified.price_exact);
        println!("           {} (Q64.64)", verified.price_q64_64);
        println!("observed   {} ms", verified.timestamp_ms);
        match verified.signers {
            Some(count) => println!(
                "signers    {count} of {} authorised, threshold {}",
                terms.signers.len(),
                terms.threshold
            ),
            // Unreachable in pull mode, which counts. Printed rather than
            // asserted, because a CLI that panics tells an operator less than one
            // that says what it got.
            None => println!("signers    not reported"),
        }
    }
    Ok(())
}

/// The payload to check: fetched, or read from a file.
///
/// A fetched payload is the one `submit` would send: the roster's packages,
/// each stranger named. A file is checked as it is, because whoever wrote it
/// chose what is in it.
async fn payload(args: &Args, terms: &Terms) -> Result<Vec<u8>, Failure> {
    let decimals = terms.decimals;
    if let Some(path) = &args.payload {
        // Bounded like the fetch beside it. A local file the operator named is
        // not a security question, but the asymmetry was: one path streams to a
        // ceiling and the other read whatever was there, so pointing `--payload`
        // at something large was an OOM rather than a diagnostic.
        // @diogofriggo on #87.
        let weight = std::fs::metadata(path)
            .map_err(|error| Failure::Refused(format!("{}: {error}", path.display())))?
            .len();
        if weight > gateway::MAX_BODY_BYTES as u64 {
            return Err(Failure::Refused(format!(
                "{} is {weight} bytes, past the {} a payload can be; this is not one",
                path.display(),
                gateway::MAX_BODY_BYTES
            )));
        }
        return std::fs::read(path)
            .map_err(|error| Failure::Refused(format!("{}: {error}", path.display())));
    }

    // The two environment variables are read here, past the `--payload`
    // branch, rather than through clap's `env`: clap counts an environment
    // value as given when it checks conflicts, so an exported KANON_GATEWAY or
    // KANON_GATEWAY_KEY_FILE -- which `doc-packets/cli.md` lists to export --
    // refused every `--payload` run. Both flags given explicitly are still a
    // conflict. @diogofriggo on #144.
    let gateway_flag = match args.gateway.clone() {
        Some(url) => Some(url),
        None => from_env("KANON_GATEWAY")?,
    };
    let key_file = match args.gateway_key_file.clone() {
        Some(path) => Some(path),
        None => from_env("KANON_GATEWAY_KEY_FILE")?,
    };
    let Some(url) = &gateway_flag else {
        return Err(Failure::Refused(
            "no payload: pass --gateway to fetch one, or --payload to check a file".to_owned(),
        ));
    };
    gateway::check(url)?;
    let gateway_key = gateway::key(key_file.as_deref())?;

    let body = gateway::fetch(url, gateway_key.as_ref(), &args.data_service).await?;
    let reconstructed = kanon_sdk::payload::parse_latest(&body, |id| id == args.feed, |_| decimals)
        .map_err(|error| {
            // As `submit`: a body that is not the documented shape means the
            // service changed its API, and no back-off clears that. The status
            // table is shared through `gateway::fetch`; this call site was not.
            // @diogofriggo on #86 and again on #87.
            Failure::Refused(format!(
                "the gateway's response was not the documented shape, so its API has moved \
                 or --gateway is not a RedStone gateway: {error}"
            ))
        })?;

    for (feed, error) in &reconstructed.rejected {
        eprintln!("kanon: {feed}: a package was dropped: {error}");
    }

    let packages = reconstructed
        .kept
        .get(&args.feed)
        .filter(|packages| !packages.is_empty())
        .ok_or_else(|| {
            Failure::Absent(format!(
                "the gateway served no usable package for {}: check the feed id against \
                 FEEDS.md, and --decimals if the service publishes it at another scale",
                args.feed
            ))
        })?;

    let on_roster = kanon_sdk::payload::on_roster(packages, &terms.signers);
    for stranger in &on_roster.strangers {
        eprintln!(
            "kanon: {}: left out a package from 0x{}, which the feed's roster does not hold",
            args.feed,
            crate::admin::hex(stranger)
        );
    }
    // Checked again after the filter. A roster with nothing in common with the
    // service would otherwise pass the check above, build an empty payload and
    // exit 5, blaming the payload for what is a roster question.
    // @diogofriggo on #110.
    if on_roster.kept.is_empty() {
        return Err(Failure::Absent(format!(
            "none of the {} packages the gateway served for {} is from a signer the feed's \
             roster holds; each is named above",
            packages.len(),
            args.feed
        )));
    }
    Ok(kanon_sdk::payload::payload(&on_roster.kept))
}

/// The chain's clock: the clock program's state on the clock
/// account, which is the time the chain holds a submission's window to.
///
/// Read rather than taken from this machine's clock, and that is the point:
/// `pull-lib` refuses to verify without a trustworthy clock because verifying
/// without one means accepting a package of any age. A dry-run against the local
/// wall clock would answer a different question from the one the chain answers,
/// which is the one thing this command must not do.
pub(crate) async fn clock(
    client: &reqwest::Client,
    sequencer: &str,
    actor: &lee_core::account::Actor,
) -> Result<Vec<u8>, Failure> {
    kanon_chain::account_data(client, sequencer, actor, TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?
        .ok_or_else(|| {
            Failure::Chain(
                "the clock account has no data, so no package's age can be judged".to_owned(),
            )
        })
}

/// An environment variable's value, unless it is unset or empty, as clap's
/// `env` treats it; one that is not UTF-8 is refused, as clap refused it,
/// rather than treated as unset. @diogofriggo on #144.
fn from_env(name: &str) -> Result<Option<String>, Failure> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(|value| {
            value
                .into_string()
                .map_err(|_| Failure::Refused(format!("{name} is not valid UTF-8")))
        })
        .transpose()
}
