//! Fetching signed packages from the `RedStone` DDL gateways (M4-02, M4-03).
//!
//! # What is here, and what moved
//!
//! The transport: one request, several gateways raced, the first usable answer
//! taken, and a taxonomy for why a gateway did not produce one. All of it is
//! about running a loop for fifteen minutes at a time, which is the daemon's
//! problem and nobody else's.
//!
//! Turning a gateway's body into the bytes the aggregator verifies is
//! [`kanon_sdk::payload`] now, re-exported below so this module's callers are
//! unchanged. It moved when `kanon submit` needed it: a CLI cannot depend on a
//! daemon, and the alternative was a second copy of the one piece of code in this
//! repository where being subtly wrong is silent -- a package assembled from the
//! gateway's *rendered* value produces bytes whose signature does not verify,
//! which on chain is an unexplained rejection rather than an error anyone can
//! read. The SDK's module header carries that argument in full.
//!
//! Re-exported rather than referenced through, so `use crate::gateway::...` keeps
//! meaning what it meant and the relayer's public surface does not move for a
//! change that is about where code lives.

pub use kanon_sdk::payload::{
    latest_url, newest_round, on_roster, parse_latest, payload, OnRoster, PackageError,
    Reconstructed, SignedPackage,
};

pub use kanon_chain::ApiKey;

/// One gateway: where it is, and the key it asks for.
///
/// The key is `None` for a gateway that asks for none, which is what a local
/// test gateway is. `RedStone`'s own have asked for one since November 2026,
/// and hand out the URL together with the key (`FEEDS.md`, *Gateways*). Its
/// `Debug` prints no part of the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gateway {
    /// The gateway's base URL.
    pub url: String,
    /// The `x-api-key` it is sent, if any.
    pub key: Option<ApiKey>,
    /// The file the key was read from, which is not secret: it is how a log
    /// line tells two keys for one URL apart.
    pub key_file: Option<String>,
}

impl Gateway {
    /// A gateway that asks for no key.
    #[must_use]
    pub fn open(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            key: None,
            key_file: None,
        }
    }

    /// What every log line and error names this gateway by: its URL, and for a
    /// keyed one the key file too. `RedStone` hands out one URL with several
    /// keys, and "which key was refused" is the question when one is revoked.
    /// @diogofriggo on #144.
    #[must_use]
    pub fn name(&self) -> String {
        match &self.key_file {
            Some(file) => format!("{} (key {file})", self.url),
            None => self.url.clone(),
        }
    }
}

/// Whether two gateway URLs name the same gateway: the scheme and host
/// compared without case, a default port written out ignored, and a trailing
/// `/` ignored, as a configuration and a form field may write the same gateway
/// differently. The path stays case-sensitive, and the query is compared as
/// written: a different query can be a different service. @diogofriggo on
/// #144, twice.
///
/// A fragment and any `user:password@` are not compared. A fragment is never
/// sent, and credentials in the URL are not how a gateway's key is given (that
/// is `api_key_file`), so neither tells two gateways apart. @diogofriggo on #146.
#[must_use]
pub fn same_url(a: &str, b: &str) -> bool {
    fn normal(url: &str) -> String {
        let url = url.trim();
        // Parsed, so the host's case and a default port are the URL standard's
        // business; anything that does not parse is compared as written.
        reqwest::Url::parse(url).map_or_else(
            |_| url.trim_end_matches('/').to_owned(),
            |parsed| {
                format!(
                    "{}://{}:{}{}?{}",
                    parsed.scheme(),
                    parsed.host_str().unwrap_or_default(),
                    parsed
                        .port_or_known_default()
                        .map_or_else(String::new, |port| port.to_string()),
                    parsed.path().trim_end_matches('/'),
                    parsed.query().unwrap_or_default()
                )
            },
        )
    }
    normal(a) == normal(b)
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

    #[error(
        "{gateway}: answered {status}{}{}",
        if *keyed { "" } else { " (sent no key)" },
        if (300..400).contains(status) {
            ", a redirect, which is not followed: configure the URL it points to"
        } else {
            ""
        }
    )]
    Status {
        gateway: String,
        status: u16,
        /// Whether the request carried an `x-api-key`. `RedStone`'s gateways
        /// answer 403 to one that does not, so a 403 without a key is a
        /// configuration to fix, and the log says so.
        keyed: bool,
    },

    #[error("{gateway}: the fetch did not run to completion: {detail}")]
    TaskFailed { gateway: String, detail: String },

    #[error(
        "{gateway}: the answer passed {limit} bytes, which no gateway response needs; it was \
         abandoned rather than buffered"
    )]
    TooLarge { gateway: String, limit: usize },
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
    gateway: &Gateway,
    data_service: &str,
    timeout: std::time::Duration,
) -> Result<String, FetchError> {
    let url = latest_url(&gateway.url, data_service);
    let response = kanon_chain::authorise(client.get(&url), gateway.key.as_ref())
        .timeout(timeout)
        .send()
        .await
        .map_err(|source| FetchError::Transport {
            gateway: gateway.name(),
            source,
        })?;

    let status = response.status();
    if !status.is_success() {
        return Err(FetchError::Status {
            gateway: gateway.name(),
            status: status.as_u16(),
            keyed: gateway.key.is_some(),
        });
    }

    // Bounded as it streams: `text()` buffered whatever a gateway sent, and a
    // gateway -- or, through the module's dry run, any host its caller names --
    // could make the daemon or the Logos host hold as much as it liked for as
    // long as the timeout allowed. logos-co/audit-reports#432, K-05. Lossy, as
    // `text()` was: a body that is not UTF-8 fails to parse next, and says so.
    let body = kanon_chain::read_limited(response, kanon_chain::GATEWAY_BODY_BYTES)
        .await
        .map_err(|error| match error {
            kanon_chain::LimitedRead::Transport(source) => FetchError::Transport {
                gateway: gateway.name(),
                source,
            },
            kanon_chain::LimitedRead::TooLarge(limit) => FetchError::TooLarge {
                gateway: gateway.name(),
                limit,
            },
        })?;
    Ok(String::from_utf8_lossy(&body).into_owned())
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
            | Self::TaskFailed { gateway, .. }
            | Self::TooLarge { gateway, .. } => gateway,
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
    /// The gateway that won, by [`Gateway::name`], for the log line an
    /// operator reads.
    pub gateway: String,
    /// The entry that won, so the caller can drop exactly that one when its
    /// body proves useless. By URL alone, two keys for one gateway were dropped
    /// together and the second key never tried. @diogofriggo on #144.
    pub from: Gateway,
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
    gateways: &[Gateway],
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
                    gateway: gateway.name(),
                    from: gateway.clone(),
                    body,
                });
            (gateway.url, outcome)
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
