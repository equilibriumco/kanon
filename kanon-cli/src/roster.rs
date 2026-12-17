//! `kanon roster`: whether the signers a gateway serves are the feed's roster (M5-14).
//!
//! RedStone rotates its signers; the roster a feed is registered with is a copy,
//! updated only by an admin transaction. The gap between the two is what
//! `MANIPULATION-ANALYSIS.md`'s *Signer-set update delays* is about, and its
//! recommendation is a process that watches for it. This is that watch, as a
//! command a scheduler runs and alerts on:
//!
//! - **strangers**: signers the gateway serves that the roster does not hold.
//!   A signer added upstream, or a roster that is deliberately a subset. The
//!   relayer already leaves their packages out and says so.
//! - **silent**: roster signers absent from every round watched. A signer that is
//!   down, or one RedStone removed -- possibly because its key leaked, in which
//!   case it still holds a vote here. This is the direction that matters.
//!
//! Several rounds rather than one, because a single round missing a signer is
//! ordinary. The signers are the ones recovered from each package's signature by
//! [`kanon_sdk::payload::parse_latest`], not the addresses the gateway labels them
//! with.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::chain::{self, Endpoint};
use crate::gateway;
use crate::Failure;

#[derive(Debug, clap::Args)]
pub struct Args {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,

    /// The RedStone DDL gateway to watch.
    #[arg(long, env = "KANON_GATEWAY")]
    pub gateway: String,

    /// The data service the gateway serves, e.g. `redstone-primary-prod`.
    #[arg(long, default_value = gateway::DEFAULT_DATA_SERVICE)]
    pub data_service: String,

    /// A file holding the gateway's API key, which RedStone's gateways have asked
    /// for since November 2026. Its owner's alone (`chmod 600`); the key is sent
    /// as `x-api-key` and never printed.
    #[arg(long, env = "KANON_GATEWAY_KEY_FILE")]
    pub gateway_key_file: Option<String>,

    /// How many distinct rounds to watch before concluding.
    #[arg(long, default_value_t = 3)]
    pub rounds: usize,

    /// How long to wait for them, in seconds. A gateway that serves fewer new
    /// rounds than asked in that time is reported as not keeping up.
    #[arg(long, default_value_t = 90)]
    pub timeout_s: u64,
}

/// How often the gateway is asked while waiting for the next round. RedStone's
/// cadence is ten seconds; a round is noticed within this much of appearing.
const POLL: Duration = Duration::from_secs(2);

/// One round as the gateway served it.
#[derive(Debug, serde::Serialize)]
struct Round {
    timestamp_ms: u64,
    /// How old the round was when first fetched, by this machine's clock.
    age_ms: u64,
    signers: Vec<String>,
    /// How many of them are on the roster: what the threshold counts.
    on_roster: usize,
}

/// What the watch found.
#[derive(Debug, serde::Serialize)]
struct Report {
    feed: String,
    gateway: String,
    roster: Vec<String>,
    threshold: u8,
    rounds: Vec<Round>,
    strangers: Vec<String>,
    silent: Vec<String>,
    /// The most of the feed's packages any one fetch dropped because they did
    /// not reconstruct. Their signers are missing from the rounds, so a silent
    /// signer may be one of them rather than a removal.
    dropped: usize,
    drift: bool,
}

fn address(signer: &[u8; 20]) -> String {
    format!("0x{}", crate::admin::hex(signer))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Watches the gateway and compares what it serves with the feed's roster.
///
/// # Errors
///
/// [`Failure::Drift`] when the gateway serves a stranger or a roster signer is
/// silent in every round watched, after the report has been printed;
/// [`Failure::Chain`] when the gateway or the sequencer will not answer, or the
/// gateway serves fewer new rounds than asked within the timeout;
/// [`Failure::Absent`] when the feed is not registered or the gateway does not
/// serve it; [`Failure::Refused`] for an argument that cannot be right.
pub async fn run(args: &Args, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    if args.rounds == 0 {
        return Err(Failure::Refused("--rounds must be at least 1".to_owned()));
    }
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    gateway::check(&args.gateway)?;
    let gateway_key = gateway::key(args.gateway_key_file.as_deref())?;
    let feed_id = kanon_chain::padded_feed_id(&args.feed).ok_or_else(|| {
        Failure::Refused(format!(
            "the feed id {:?} is longer than the 32 bytes it is padded into on chain",
            args.feed
        ))
    })?;

    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;
    let registered =
        chain::registered_feed(&client, sequencer, program, &feed_id, &args.feed).await?;
    let roster: BTreeSet<[u8; 20]> = registered.signers.iter().copied().collect();

    let (seen, dropped) = watch(args, gateway_key.as_ref(), registered.decimals).await?;

    let served: BTreeSet<[u8; 20]> = seen
        .values()
        .flat_map(|(signers, _)| signers)
        .copied()
        .collect();
    let report = Report {
        feed: args.feed.clone(),
        gateway: args.gateway.clone(),
        roster: roster.iter().map(address).collect(),
        threshold: registered.threshold,
        rounds: seen
            .iter()
            .map(|(timestamp_ms, (signers, fetched_at))| Round {
                timestamp_ms: *timestamp_ms,
                age_ms: fetched_at.saturating_sub(*timestamp_ms),
                signers: signers.iter().map(address).collect(),
                on_roster: signers.intersection(&roster).count(),
            })
            .collect(),
        strangers: served.difference(&roster).map(address).collect(),
        silent: roster.difference(&served).map(address).collect(),
        dropped,
        drift: false,
    };
    let report = Report {
        drift: !report.strangers.is_empty() || !report.silent.is_empty(),
        ..report
    };

    print(&report, json)?;
    if report.drift {
        return Err(Failure::Drift(format!(
            "{} served signer{} not on the roster, {} roster signer{} silent in {} round{}",
            report.strangers.len(),
            if report.strangers.len() == 1 { "" } else { "s" },
            report.silent.len(),
            if report.silent.len() == 1 { "" } else { "s" },
            report.rounds.len(),
            if report.rounds.len() == 1 { "" } else { "s" },
        )));
    }
    Ok(())
}

/// Each distinct round the gateway served, keyed by its timestamp: the signers
/// recovered from its packages, and when it was first fetched.
type Rounds = BTreeMap<u64, (BTreeSet<[u8; 20]>, u64)>;

/// Polls the gateway until it has served `args.rounds` distinct rounds.
///
/// # Errors
///
/// [`Failure::Chain`] when it does not within `args.timeout_s`, or will not
/// answer; [`Failure::Absent`] when it does not serve the feed;
/// [`Failure::Refused`] when its answer is not a gateway's.
async fn watch(
    args: &Args,
    gateway_key: Option<&kanon_chain::ApiKey>,
    decimals: u8,
) -> Result<(Rounds, usize), Failure> {
    let mut seen = Rounds::new();
    let started = tokio::time::Instant::now();
    let deadline = started + Duration::from_secs(args.timeout_s);
    // Said once per distinct reason, as `dry-run` and `submit` say them: here
    // more than anywhere, because what this reports is which signers were
    // present, and a dropped package is a signer missing for another reason.
    // @diogofriggo on #117.
    let mut reasons = BTreeSet::new();
    let mut dropped = 0;
    loop {
        let body = gateway::fetch(&args.gateway, gateway_key, &args.data_service).await?;
        let fetched_at = now_ms();
        let reconstructed =
            kanon_sdk::payload::parse_latest(&body, |id| id == args.feed, |_| decimals).map_err(
                |error| {
                    Failure::Refused(format!(
                        "the gateway's response was not the documented shape, so its API has \
                         moved or --gateway is not a RedStone gateway: {error}"
                    ))
                },
            )?;
        let ours: Vec<String> = reconstructed
            .rejected
            .iter()
            .filter(|(feed, _)| *feed == args.feed)
            .map(|(_, error)| error.to_string())
            .collect();
        dropped = dropped.max(ours.len());
        for reason in ours {
            if reasons.insert(reason.clone()) {
                eprintln!("kanon: {}: a package was dropped: {reason}", args.feed);
            }
        }
        let packages = reconstructed
            .kept
            .get(&args.feed)
            .filter(|packages| !packages.is_empty())
            .ok_or_else(|| {
                Failure::Absent(format!(
                    "the gateway served no usable package for {}: check the feed id against \
                     FEEDS.md",
                    args.feed
                ))
            })?;
        for package in packages {
            let (signers, _) = seen
                .entry(package.timestamp_ms)
                .or_insert_with(|| (BTreeSet::new(), fetched_at));
            signers.insert(package.signer);
        }
        if seen.len() >= args.rounds {
            return Ok((seen, dropped));
        }
        if tokio::time::Instant::now() + POLL > deadline {
            return Err(Failure::Chain(format!(
                "the gateway served {} distinct round{} of {} in {} s; RedStone publishes one \
                 every ten seconds, so it is not keeping up",
                seen.len(),
                if seen.len() == 1 { "" } else { "s" },
                args.feed,
                started.elapsed().as_secs()
            )));
        }
        tokio::time::sleep(POLL).await;
    }
}

fn print(report: &Report, json: bool) -> Result<(), Failure> {
    if json {
        let text = serde_json::to_string_pretty(report)
            .map_err(|error| Failure::Bug(format!("the report would not render: {error}")))?;
        println!("{text}");
        return Ok(());
    }
    let list = |items: &[String]| {
        if items.is_empty() {
            "none".to_owned()
        } else {
            items.join(", ")
        }
    };
    let newest = report.rounds.last().map_or(0, |round| round.age_ms);
    let fewest = report
        .rounds
        .iter()
        .map(|round| round.on_roster)
        .min()
        .unwrap_or(0);
    println!("feed       {}", report.feed);
    println!(
        "roster     {} signers, threshold {}",
        report.roster.len(),
        report.threshold
    );
    println!(
        "rounds     {} watched, the newest {:.1} s old when fetched",
        report.rounds.len(),
        f64::from(u32::try_from(newest).unwrap_or(u32::MAX)) / 1000.0
    );
    println!("on roster  at least {fewest} per round");
    println!("strangers  {}", list(&report.strangers));
    println!("silent     {}", list(&report.silent));
    if report.dropped > 0 {
        println!(
            "dropped    up to {} package{} a fetch did not reconstruct; a silent signer may be one \
             of them rather than a removal",
            report.dropped,
            if report.dropped == 1 { "" } else { "s" }
        );
    }
    Ok(())
}
