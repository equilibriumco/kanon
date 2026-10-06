//! `kanon freshness`: whether each feed's published price is inside its window (M5-11).
//!
//! The relayer says when it submits; nothing in it says when it has stopped. This
//! reads only the chain -- each feed's registration, its price account, and the
//! chain's own clock -- so it tells the truth about a feed whether or not the
//! relayer is running, and a scheduler alerting on its exit code catches the
//! relayer dying, losing its key, or running dry, as well as the chain refusing
//! what it sends.
//!
//! A feed is judged against its own registered window, the one its submissions
//! are verified against: older than that, consumers using the same window refuse
//! it. "Going stale" is less than `--warn-ms` of it left, by default the time a
//! submission is allowed to land: with less than that remaining, the next
//! heartbeat can no longer arrive in time.

use crate::chain::{Endpoint, TIMEOUT};
use crate::Failure;

#[derive(Debug, clap::Args)]
pub struct Args {
    /// The RedStone feed ids, e.g. `BTC ETH SOL XMR ZEC`.
    #[arg(required = true)]
    pub feeds: Vec<String>,

    /// Warn when a feed has less than this many milliseconds of its window left.
    #[arg(long, default_value_t = 30_000)]
    pub warn_ms: u64,
}

/// One feed's state, from the alert's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    /// Inside its window with more than `--warn-ms` to spare.
    Fresh,
    /// Inside its window with less than `--warn-ms` left.
    GoingStale,
    /// Older than its window: consumers using it refuse the price.
    Stale,
    /// Registered and never written.
    Unpublished,
    /// Paused by the admin; stale by design, so not an alert.
    Paused,
}

impl State {
    const fn alerts(self) -> bool {
        matches!(self, Self::GoingStale | Self::Stale | Self::Unpublished)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::GoingStale => "going stale",
            Self::Stale => "STALE",
            Self::Unpublished => "never published",
            Self::Paused => "paused",
        }
    }
}

#[derive(Debug, serde::Serialize)]
#[allow(
    clippy::struct_field_names,
    reason = "the field names are the keys of the JSON the command prints"
)]
struct Feed {
    feed: String,
    state: State,
    window_ms: u64,
    /// When the published price was observed, if there is one.
    observed_ms: Option<u64>,
    age_ms: Option<u64>,
    /// How long until it is older than its window; zero once it is.
    remaining_ms: Option<u64>,
}

#[derive(Debug, serde::Serialize)]
struct Report {
    /// The chain's time the ages are measured against.
    now_ms: u64,
    feeds: Vec<Feed>,
}

/// Reads every named feed against the chain's clock.
///
/// # Errors
///
/// [`Failure::Stale`] when a feed is stale, going stale, or never published,
/// after the report has been printed; [`Failure::Absent`] when a feed is not
/// registered; [`Failure::Chain`] when the sequencer will not answer;
/// [`Failure::Refused`] for a feed id that cannot be right or an account that is
/// not a price account.
pub async fn run(args: &Args, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;

    let clock_at = kanon_sdk::clock_selector();
    let clock_data = kanon_chain::account_data(&client, sequencer, &clock_at, TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?
        .ok_or_else(|| Failure::Chain("the clock account has no data".to_owned()))?;
    let now_ms = kanon_sdk::LezClock::from_account(clock_at.account_id.value(), &clock_data)
        .map_err(|error| Failure::Chain(format!("the clock account did not decode: {error:?}")))?
        .timestamp_ms();

    let mut feeds = Vec::with_capacity(args.feeds.len());
    for name in &args.feeds {
        feeds.push(feed(&client, sequencer, program, name, now_ms, args.warn_ms).await?);
    }
    let report = Report { now_ms, feeds };
    print(&report, json)?;

    let alerting: Vec<String> = report
        .feeds
        .iter()
        .filter(|feed| feed.state.alerts())
        .map(|feed| format!("{} {}", feed.feed, feed.state.label()))
        .collect();
    if alerting.is_empty() {
        Ok(())
    } else {
        Err(Failure::Stale(alerting.join(", ")))
    }
}

async fn feed(
    client: &reqwest::Client,
    sequencer: &str,
    program: lee::AccountId,
    name: &str,
    now_ms: u64,
    warn_ms: u64,
) -> Result<Feed, Failure> {
    let feed_id = kanon_chain::padded_feed_id(name).ok_or_else(|| {
        Failure::Refused(format!(
            "the feed id {name:?} is longer than the 32 bytes it is padded into on chain"
        ))
    })?;
    let registered =
        crate::chain::registered_feed(client, sequencer, program, &feed_id, name).await?;
    let price_at = kanon_sdk::push::price_selector(&program, &feed_id);
    let data = kanon_chain::account_data(client, sequencer, &price_at, TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?;

    let window_ms = registered.max_age_ms;
    let observed_ms = match data {
        None => None,
        Some(data) if data.is_empty() => None,
        Some(data) => Some(
            <aggregator_program::kanon_idl::OraclePriceAccount as borsh::BorshDeserialize>::try_from_slice(&data)
                .map_err(|error| {
                    Failure::Refused(format!(
                        "{name}'s price account does not decode as a price account: {error}"
                    ))
                })?
                .timestamp,
        ),
    };
    let age_ms = observed_ms.map(|observed| now_ms.saturating_sub(observed));
    let remaining_ms = age_ms.map(|age| window_ms.saturating_sub(age));

    let state = match (registered.paused, age_ms, remaining_ms) {
        (true, _, _) => State::Paused,
        (false, None, _) => State::Unpublished,
        (false, Some(age), _) if age > window_ms => State::Stale,
        (false, _, Some(remaining)) if remaining < warn_ms => State::GoingStale,
        _ => State::Fresh,
    };
    Ok(Feed {
        feed: name.to_owned(),
        state,
        window_ms,
        observed_ms,
        age_ms,
        remaining_ms,
    })
}

fn seconds(ms: u64) -> String {
    format!("{}.{} s", ms / 1000, ms % 1000 / 100)
}

fn print(report: &Report, json: bool) -> Result<(), Failure> {
    if json {
        let text = serde_json::to_string_pretty(report)
            .map_err(|error| Failure::Bug(format!("the report would not render: {error}")))?;
        println!("{text}");
        return Ok(());
    }
    for feed in &report.feeds {
        match (feed.age_ms, feed.remaining_ms) {
            (Some(age), Some(remaining)) => println!(
                "{:<6} {:<15} age {}, {} of its {} window left",
                feed.feed,
                feed.state.label(),
                seconds(age),
                seconds(remaining),
                seconds(feed.window_ms)
            ),
            _ => println!(
                "{:<6} {:<15} window {}",
                feed.feed,
                feed.state.label(),
                seconds(feed.window_ms)
            ),
        }
    }
    Ok(())
}
