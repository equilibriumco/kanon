//! `kanon submit` -- push one price onto the chain (M4-13).
//!
//! The relayer's round, once, by hand: fetch a gateway, recover the exact signed
//! values, assemble the payload, sign a transaction and send it. What it is for
//! is a feed that has just been registered and has nothing on its account yet, a
//! chain being brought up, or an operator checking that a key and a program id
//! work before pointing a daemon at them.
//!
//! # What this is not
//!
//! Not a relayer. One gateway, one request, no retry, no heartbeat and no
//! deviation: if this fails, it says so and exits, and the operator decides. A
//! daemon that keeps a feed fresh is `kanon-relayer`, and the reason the two do
//! not share a loop is that this one has a person waiting at a terminal.
//!
//! The payload assembly *is* shared, through [`kanon_sdk::payload`]. That is the
//! one piece of this path where being subtly wrong is silent -- a package built
//! from the gateway's rendered value produces bytes whose signature does not
//! verify, which on chain is an unexplained rejection -- so there is one copy of
//! it and both callers use it.

use clap::Args as ClapArgs;

use crate::chain::{self, Endpoint, Key};
use crate::Failure;

/// The data service to fetch from when none is named.
///
/// What `FEEDS.md` records the signer roster against, and what the relayer's
/// example configuration ships with.
const DEFAULT_DATA_SERVICE: &str = "redstone-primary-prod";

/// The most a gateway answer may weigh.
///
/// The live service serves about 1.8 MB for every feed it has. Eight megabytes
/// is four times that and still nothing a one-shot command has to think about.
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,

    /// A RedStone DDL gateway.
    #[arg(long, env = "KANON_GATEWAY")]
    pub gateway: String,

    /// The data service the gateway serves, e.g. `redstone-primary-prod`.
    #[arg(long, default_value = DEFAULT_DATA_SERVICE)]
    pub data_service: String,

    #[command(flatten)]
    pub key: Key,
}

/// Submits one price.
///
/// # Errors
///
/// [`Failure::Refused`] for an argument that cannot be right or a key that will
/// not sign, [`Failure::Chain`] when the gateway or the sequencer would not
/// answer, and [`Failure::Absent`] when the gateway answered and served nothing
/// for this feed -- which is a true answer, not a fault, and is why it is 3.
pub async fn run(args: &Args, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let feed_id = kanon_chain::padded_feed_id(&args.feed).ok_or_else(|| {
        Failure::Refused(format!(
            "the feed id {:?} is longer than the 32 bytes it is padded into on chain",
            args.feed
        ))
    })?;

    // The gateway is held to the same rule as the sequencer. It is the weaker
    // case of the two -- the packages are signed, so a tamperer cannot forge one
    // this will submit -- but plaintext still lets anyone on the path *withhold*
    // a feed, and a submission built from a stale body is one the chain accepts.
    if !kanon_chain::is_transport_secure(&args.gateway) {
        return Err(Failure::Refused(format!(
            "the gateway {:?} is not one this will fetch from: https anywhere, or http on \
             loopback only",
            args.gateway
        )));
    }

    let key = args.key.read()?;

    // The scale comes from the feed account, not from a flag. `register` wrote it
    // there and this command already has the sequencer and the program id in
    // hand, so asking an operator to restate it is asking them to get it wrong --
    // and a wrong scale fails as "the gateway served no usable package", which
    // reads like the gateway being down. @diogofriggo on #86.
    //
    // It also means submitting to an unregistered feed stops here, with exit 3
    // and the reason, rather than after a 1.8 MB fetch and a refusal on chain.
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;
    let registered =
        chain::registered_feed(&client, sequencer, program, &feed_id, &args.feed).await?;
    let decimals = registered.decimals;

    let body = fetch(&args.gateway, &args.data_service).await?;
    let reconstructed = kanon_sdk::payload::parse_latest(&body, |id| id == args.feed, |_| decimals)
        .map_err(|error| {
            // Not `Chain`, which is exit 1 and promises a retry. A body that is
            // not the documented shape means the service changed its API, and no
            // back-off clears that. @diogofriggo on #86.
            Failure::Refused(format!(
                "the gateway's response was not the documented shape, so its API has moved \
                 or --gateway is not a RedStone gateway: {error}"
            ))
        })?;

    // Reported rather than swallowed, and before the count is checked. A package
    // that would not reconstruct is the difference between "the service is down"
    // and "the service changed something", and an operator who submits fewer
    // signers than were served should know they did.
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

    let call =
        kanon_sdk::call::submit_price(&program, &feed_id, kanon_sdk::payload::payload(packages));
    let accepted = chain::sign_and_send(sequencer, program, &call, key).await?;

    if !json {
        println!(
            "feed       {} ({} packages, {} decimals as registered)",
            args.feed,
            packages.len(),
            decimals
        );
    }
    chain::report_accepted(&accepted, json, "submitted")
}

/// Which statuses a retry could clear, and which need a person.
///
/// The exit code is the machine-readable half of this interface and `1` says
/// retrying may help, so routing every non-success status to it makes a 404 from
/// a mistyped `--data-service` exit 1 forever. @diogofriggo on #86.
///
/// The table is `kanon-relayer`'s `classify_status`, deliberately rather than
/// coincidentally: an operator running both should not find the daemon backing
/// off where the CLI says their arguments are wrong. 5xx is a server having a
/// bad day; most 4xx is asking for something that does not exist; 408 and 429 are
/// the two that mean *later* rather than *never*; 1xx and 3xx reach here because
/// anything that is not a success does, after `reqwest` has followed the
/// redirects it is willing to.
// Not merged, for the reason the relayer's is not: two pairs share a body, and
// collapsing them would put 408 beside 5xx and a redirect beside a 404, which is
// where the reasoning lives.
#[allow(clippy::match_same_arms)]
fn status_failure(url: &str, status: u16) -> Failure {
    let said = format!("{url}: answered {status}");
    match status {
        408 | 429 => Failure::Chain(said),
        400..=499 => Failure::Refused(format!(
            "{said}. Check --gateway and --data-service; no retry changes a 4xx"
        )),
        500..=599 => Failure::Chain(said),
        _ => Failure::Refused(format!(
            "{said}, which is neither a success nor a server fault. Check --gateway"
        )),
    }
}

/// One GET, with a timeout and a bounded body.
///
/// Its own function rather than the relayer's `fetch_latest`, which carries a
/// reject taxonomy and a disqualification rule that exist for racing several
/// gateways over fifteen minutes. This races nothing.
async fn fetch(gateway: &str, data_service: &str) -> Result<String, Failure> {
    let url = kanon_sdk::payload::latest_url(gateway, data_service);
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;

    let response = client
        .get(&url)
        .timeout(chain::TIMEOUT)
        .send()
        .await
        .map_err(|error| Failure::Chain(format!("{url}: {error}")))?;

    let status = response.status();
    if !status.is_success() {
        return Err(status_failure(&url, status.as_u16()));
    }

    // Bounded as it streams rather than after the fact, because after the fact is
    // too late to be a bound: `text()` buffers whatever arrives, and the gateway
    // is an operator-supplied endpoint.
    let mut body: Vec<u8> = Vec::new();
    let mut response = response;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| Failure::Chain(format!("{url}: {error}")))?
    {
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(Failure::Refused(format!(
                "{url}: the answer passed {MAX_BODY_BYTES} bytes, which no gateway response \
                 needs; it was abandoned rather than buffered. Check that --gateway points \
                 at a gateway"
            )));
        }
        body.extend_from_slice(&chunk);
    }

    String::from_utf8(body).map_err(|error| Failure::Chain(format!("{url}: not UTF-8: {error}")))
}
