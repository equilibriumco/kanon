//! Fetching a `RedStone` DDL gateway, for the two commands that need one.
//!
//! `submit` pushes what a gateway served and `dry-run` asks whether it would
//! verify, so the fetch itself is written once. What both get is one GET, a
//! timeout and a bounded body -- and neither gets a retry, because both have a
//! person waiting at a terminal.
//!
//! Not the relayer's `fetch_latest`, which carries a reject taxonomy and a
//! disqualification rule that exist for racing several gateways over fifteen
//! minutes. Neither command here races anything.

use crate::chain::TIMEOUT;
use crate::Failure;

/// The data service to fetch from when none is named.
///
/// What `FEEDS.md` records the signer roster against, and what the relayer's
/// example configuration ships with.
pub const DEFAULT_DATA_SERVICE: &str = "redstone-primary-prod";

/// The most a gateway answer may weigh.
///
/// The live service serves about 1.8 MB for every feed it has. Eight megabytes
/// is four times that and still nothing a one-shot command has to think about.
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

/// Whether a gateway is one we will fetch from.
///
/// The same rule the sequencer is held to. It is the weaker case of the two --
/// the packages are signed, so a tamperer cannot forge one that would verify --
/// but plaintext still lets anyone on the path *withhold* a feed, and a payload
/// built from a body that was quietly held back is one the chain accepts.
///
/// # Errors
///
/// [`Failure::Refused`]: a URL is an argument, and no retry fixes it.
pub fn check(gateway: &str) -> Result<(), Failure> {
    if kanon_chain::is_transport_secure(gateway) {
        return Ok(());
    }
    Err(Failure::Refused(format!(
        "the gateway {gateway:?} is not one this will fetch from: https anywhere, or http on \
         loopback only"
    )))
}

/// The gateway key from the file `path` names, when one was given.
///
/// # Errors
///
/// [`Failure::Refused`] naming the file and what was wrong with it, never the
/// key: no retry fixes a missing or exposed key file.
pub fn key(path: Option<&str>) -> Result<Option<kanon_chain::ApiKey>, Failure> {
    path.map(|path| {
        kanon_chain::api_key_from_file(path).map_err(|error| Failure::Refused(error.to_string()))
    })
    .transpose()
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
        401 | 403 => Failure::Refused(format!(
            "{said}. RedStone's gateways refuse a request without a valid API key: check \
             --gateway-key-file, and that the key belongs to this gateway"
        )),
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
/// # Errors
///
/// [`Failure::Chain`] when the gateway would not answer, answered a non-success
/// status, or sent more than a gateway response needs.
pub async fn fetch(
    gateway: &str,
    key: Option<&kanon_chain::ApiKey>,
    data_service: &str,
) -> Result<String, Failure> {
    let url = kanon_sdk::payload::latest_url(gateway, data_service);
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;

    let response = kanon_chain::authorise(client.get(&url), key)
        .timeout(TIMEOUT)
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
