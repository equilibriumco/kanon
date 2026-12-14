//! A RedStone-shaped gateway that serves recent prices signed by test keys.
//!
//! It answers `GET /data-packages/latest/{data_service}` the way RedStone's
//! gateways do, so `kanon-relayer` and `kanon submit` can use it unchanged. Every
//! answer is signed when it is served, with the current time rounded down to a
//! ten-second round, so the chain's timestamp window accepts it. The prices
//! come from a public price API and are refreshed in the background. A price a
//! minute or two old is fine, because this is test data, not an oracle.
//!
//! A feed accepts these packages only if it was registered with these keys as
//! its roster. The keys are [`verifier_core::test_support::signing_key`]'s,
//! derived from a one-byte seed, so anyone can sign anything with them. That is
//! the point: a demonstration nobody has to be trusted for.
//!
//! # Rendered the way a gateway renders
//!
//! As in `e2e/tests/support/gateway.rs`, which this follows: each value goes
//! out as a decimal JSON number at the feed's scale, which is lossy against the
//! signed integer, and the client recovers that integer by finding the candidate
//! that verifies. Serving the exact integer would skip the step every real
//! client depends on.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::Engine as _;
use k256::ecdsa::SigningKey;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::RwLock;
use verifier_core::test_support::{address_of, signing_key, PayloadBuilder};
use verifier_core::Payload;

/// The scale every value is signed at: RedStone's for its USD feeds.
pub const DECIMALS: u8 = 8;

/// How finely timestamps are rounded down. RedStone's rounds are ten seconds
/// apart, and every package in one answer shares one, as a round's do.
pub const ROUND_MS: u64 = 10_000;

/// The most a request head may be. A gateway client sends one short line and
/// a few headers.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// One feed served: the id it is signed under, and where its price comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    /// The `RedStone` feed id the packages carry, and the one to register.
    pub id: String,
    /// The price source's id for the asset, e.g. `bitcoin`.
    pub source: String,
}

impl Feed {
    /// Parses `ID=SOURCE`, e.g. `TEST-BTC=bitcoin`.
    ///
    /// # Errors
    ///
    /// When either side is missing, or the id is not one a feed can be
    /// registered under: at most 32 bytes, letters, digits, `-` and `_`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (id, source) = text
            .split_once('=')
            .ok_or_else(|| format!("{text:?} is not ID=SOURCE, e.g. TEST-BTC=bitcoin"))?;
        let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if id.is_empty() || id.len() > 32 || !id.chars().all(allowed) {
            return Err(format!(
                "the feed id {id:?} must be 1 to 32 letters, digits, '-' or '_'"
            ));
        }
        if source.is_empty() || !source.chars().all(allowed) {
            return Err(format!("the source id {source:?} is not one"));
        }
        Ok(Self {
            id: id.to_owned(),
            source: source.to_owned(),
        })
    }
}

/// The five feeds served unless others are named: F7's assets, under test ids.
#[must_use]
pub fn default_feeds() -> Vec<Feed> {
    [
        ("TEST-BTC", "bitcoin"),
        ("TEST-ETH", "ethereum"),
        ("TEST-SOL", "solana"),
        ("TEST-XMR", "monero"),
        ("TEST-ZEC", "zcash"),
    ]
    .into_iter()
    .map(|(id, source)| Feed {
        id: id.to_owned(),
        source: source.to_owned(),
    })
    .collect()
}

/// The signing keys for `seeds`.
///
/// # Panics
///
/// On a seed outside `1..=254`, which [`signing_key`] refuses.
#[must_use]
pub fn keys(seeds: &[u8]) -> Vec<SigningKey> {
    seeds.iter().map(|seed| signing_key(*seed)).collect()
}

/// A key's address as `kanon register --signer` takes it: `0x` and 40 hex digits.
#[must_use]
pub fn signer(key: &SigningKey) -> String {
    format!("0x{}", hex::encode(address_of(key).0))
}

/// `now_ms` rounded down to its round.
#[must_use]
pub const fn round_of(now_ms: u64) -> u64 {
    now_ms - now_ms % ROUND_MS
}

/// A USD price as the integer signed at [`DECIMALS`], or `None` for a price no
/// feed can carry: not finite, zero or negative.
#[must_use]
pub fn scaled(price: f64) -> Option<u128> {
    if !price.is_finite() || price <= 0.0 {
        return None;
    }
    // Through the decimal text rather than a multiplication, so 0.1 is
    // 10000000 and not 9999999.
    let text = format!("{price:.prec$}", prec = usize::from(DECIMALS));
    let (whole, fraction) = text.split_once('.')?;
    let value = whole
        .parse::<u128>()
        .ok()?
        .checked_mul(10_u128.pow(u32::from(DECIMALS)))?
        .checked_add(fraction.parse::<u128>().ok()?)?;
    (value > 0).then_some(value)
}

/// The prices in a `simple/price?vs_currencies=usd` answer, by feed id. A feed
/// the answer has no usable price for is left out.
#[must_use]
pub fn parse_prices(body: &str, feeds: &[Feed]) -> BTreeMap<String, u128> {
    let Ok(answer) = serde_json::from_str::<serde_json::Value>(body) else {
        return BTreeMap::new();
    };
    feeds
        .iter()
        .filter_map(|feed| {
            let usd = answer.get(&feed.source)?.get("usd")?.as_f64()?;
            Some((feed.id.clone(), scaled(usd)?))
        })
        .collect()
}

/// The URL asking `source` for every feed's USD price in one request.
#[must_use]
pub fn price_url(source: &str, feeds: &[Feed]) -> String {
    let ids: Vec<&str> = feeds.iter().map(|feed| feed.source.as_str()).collect();
    format!(
        "{}/simple/price?ids={}&vs_currencies=usd",
        source.trim_end_matches('/'),
        ids.join(",")
    )
}

/// The `latest` answer for `prices`, every feed signed by every key at
/// `timestamp_ms`.
///
/// # Panics
///
/// If a payload this function just built does not decode, which would be a bug
/// in `PayloadBuilder` rather than in a caller.
#[must_use]
pub fn render(
    prices: &BTreeMap<String, u128>,
    keys: &[SigningKey],
    timestamp_ms: u64,
    data_service: &str,
) -> String {
    let feeds: Vec<String> = prices
        .iter()
        .map(|(feed, value)| {
            let packages: Vec<String> = keys
                .iter()
                .map(|key| package(feed, *value, key, timestamp_ms, data_service))
                .collect();
            format!(r#""{feed}":[{}]"#, packages.join(","))
        })
        .collect();
    format!("{{{}}}", feeds.join(","))
}

/// One package, as a gateway renders it.
fn package(feed: &str, value: u128, key: &SigningKey, timestamp_ms: u64, service: &str) -> String {
    let mut word = [0_u8; 32];
    word[16..].copy_from_slice(&value.to_be_bytes());
    let bytes = PayloadBuilder::default()
        .signed_package(key, &[(feed.as_bytes(), &word)], timestamp_ms)
        .build();

    // Read back through the decoder rather than sliced out by offset: the
    // framing is the decoder's, and a second copy of it here would be a second
    // implementation of the one span that has to be byte-exact.
    let payload = Payload::decode(&bytes).expect("a payload this module just built decodes");
    let mut signature: Option<[u8; 65]> = None;
    payload
        .for_each_package::<(), _>(|decoded| {
            signature = Some(decoded.signature.0);
            Ok(())
        })
        .expect("the framing decodes")
        .expect("the visitor never fails");
    let signature = base64::engine::general_purpose::STANDARD
        .encode(signature.expect("one package in, one package out"));

    format!(
        r#"{{"dataFeedId":"{feed}","dataPackageId":"{feed}","dataPoints":[{{"dataFeedId":"{feed}","value":{value}}}],"dataServiceId":"{service}","isSignatureValid":true,"signature":"{signature}","signerAddress":"{signer}","timestampMilliseconds":{timestamp_ms}}}"#,
        value = decimal(value),
        signer = signer(key),
    )
}

/// `value` at [`DECIMALS`] as a JSON number, trailing zeros trimmed, as the
/// live service renders it.
#[must_use]
pub fn decimal(value: u128) -> String {
    let scale = 10_u128.pow(u32::from(DECIMALS));
    let (whole, fraction) = (value / scale, value % scale);
    if fraction == 0 {
        return whole.to_string();
    }
    let digits = format!("{fraction:0width$}", width = usize::from(DECIMALS));
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

/// What the gateway serves from: the latest prices, and who signs them.
pub struct State {
    /// The latest price of each feed, by feed id.
    pub prices: RwLock<BTreeMap<String, u128>>,
    /// The keys every package is signed by, one package each.
    pub keys: Vec<SigningKey>,
    /// The data service answered for, as in the request path.
    pub data_service: String,
    /// How far behind the current time packages are dated, in milliseconds.
    ///
    /// The chain's clock is its last block's time, and the relayer and
    /// `kanon dry-run` refuse a package dated more than three minutes ahead of
    /// it (`verifier_core::MAX_AHEAD_MS`, RedStone's own default). On a chain
    /// whose blocks can be minutes apart, a package signed now is refused until
    /// the next block. Dating it back by a few minutes keeps it behind the
    /// last block, and still inside a feed's window if that is wider than the
    /// back-dating plus the gap.
    pub behind_ms: u64,
}

/// Answers requests on `listener` until it fails.
///
/// # Errors
///
/// When the listener stops accepting.
pub async fn serve(listener: tokio::net::TcpListener, state: Arc<State>) -> std::io::Result<()> {
    loop {
        let (socket, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let _ = answer(socket, &state).await;
        });
    }
}

async fn answer(mut socket: tokio::net::TcpStream, state: &State) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_REQUEST_BYTES {
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..read]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));

    let latest = format!("/data-packages/latest/{}", state.data_service);
    let (status, body) = if method != "GET" || path != latest {
        (
            "404 Not Found",
            format!(r#"{{"error":"this gateway serves GET {latest} only"}}"#),
        )
    } else {
        let prices = state.prices.read().await;
        if prices.is_empty() {
            (
                "503 Service Unavailable",
                r#"{"error":"no price has been fetched yet"}"#.to_owned(),
            )
        } else {
            let now_ms = u64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
            )
            .unwrap_or(u64::MAX);
            (
                "200 OK",
                render(
                    &prices,
                    &state.keys,
                    round_of(now_ms.saturating_sub(state.behind_ms)),
                    &state.data_service,
                ),
            )
        }
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await?;
    socket.shutdown().await
}

/// Fetches every feed's price from `url` and stores those it got.
///
/// A feed the answer leaves out keeps its last price, so one bad answer does
/// not take a feed off the gateway.
///
/// # Errors
///
/// When the request fails or the answer holds no usable price.
pub async fn refresh(
    client: &reqwest::Client,
    url: &str,
    feeds: &[Feed],
    state: &State,
) -> Result<usize, String> {
    let response = client.get(url).send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    let body = response.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("the price source answered {status}"));
    }
    let fetched = parse_prices(&body, feeds);
    if fetched.is_empty() {
        return Err("the price source's answer held no usable price".to_owned());
    }
    let count = fetched.len();
    state.prices.write().await.extend(fetched);
    Ok(count)
}
