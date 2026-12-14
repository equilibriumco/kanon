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

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use k256::ecdsa::SigningKey;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::RwLock;
use verifier_core::test_support::{address_of, signing_key, PayloadBuilder};
use verifier_core::value::MAX_DECIMALS;
use verifier_core::Payload;

/// The scale a feed is signed at unless `--feed` names another: RedStone's for
/// its USD feeds, and what `kanon register --decimals` defaults to.
pub const DEFAULT_DECIMALS: u8 = 8;

/// How finely timestamps are rounded down. RedStone's rounds are ten seconds
/// apart, and every package in one answer shares one, as a round's do.
pub const ROUND_MS: u64 = 10_000;

/// The most a request head may be. A gateway client sends one short line and
/// a few headers.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// How long a client has to send its request head. One that sends nothing
/// would otherwise hold its task for as long as it keeps the socket open.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// The most a price source's answer may weigh. Five prices are a few hundred
/// bytes; a megabyte is room for any number of feeds anyone would serve.
pub const MAX_PRICE_BYTES: usize = 1024 * 1024;

/// The header RedStone's gateways read their API key from, and that
/// `kanon_chain::gateway_key` sends.
const API_KEY_HEADER: &str = "x-api-key";

/// One feed served: the id it is signed under, where its price comes from, and
/// the scale it is signed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    /// The `RedStone` feed id the packages carry, and the one to register.
    pub id: String,
    /// The price source's id for the asset, e.g. `bitcoin`.
    pub source: String,
    /// The scale the value is signed at. It has to be the `--decimals` the
    /// feed was registered with: at any other, no candidate the client
    /// recovers verifies, and every package is dropped.
    pub decimals: u8,
}

impl Feed {
    /// Parses `ID=SOURCE` or `ID=SOURCE:DECIMALS`, e.g. `TEST-BTC=bitcoin` or
    /// `TEST-BTC=bitcoin:6`. Without `:DECIMALS`, [`DEFAULT_DECIMALS`].
    ///
    /// # Errors
    ///
    /// When either side is missing, the id is not one a feed can be registered
    /// under (at most 32 bytes, letters, digits, `-` and `_`), or the decimals
    /// are more than a feed can be registered with.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (id, rest) = text.split_once('=').ok_or_else(|| {
            format!("{text:?} is not ID=SOURCE[:DECIMALS], e.g. TEST-BTC=bitcoin")
        })?;
        let (source, decimals) = match rest.split_once(':') {
            None => (rest, DEFAULT_DECIMALS),
            Some((source, decimals)) => (
                source,
                decimals
                    .parse::<u8>()
                    .ok()
                    .filter(|d| *d <= MAX_DECIMALS)
                    .ok_or_else(|| {
                        format!("the decimals {decimals:?} must be 0 to {MAX_DECIMALS}")
                    })?,
            ),
        };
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
            decimals,
        })
    }
}

/// A price as signed: the integer, and the scale it is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    /// The value, scaled by `10^decimals`.
    pub value: u128,
    /// The feed's scale.
    pub decimals: u8,
}

/// The five feeds served unless others are named: F7's assets, under test ids,
/// at [`DEFAULT_DECIMALS`].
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
        decimals: DEFAULT_DECIMALS,
    })
    .collect()
}

/// Checks that `seeds` name keys that can sign, each once.
///
/// # Errors
///
/// On no seeds, a seed outside `1..=254` (which [`signing_key`] refuses), or a
/// seed named twice: its two packages would be byte-identical, and a client
/// keeps one of them, so the answer would look like more signers than it has.
pub fn check_seeds(seeds: &[u8]) -> Result<(), String> {
    if seeds.is_empty() {
        return Err("at least one seed has to sign".to_owned());
    }
    if let Some(seed) = seeds.iter().find(|seed| !(1..=254).contains(*seed)) {
        return Err(format!("seed {seed} is outside 1..=254"));
    }
    if let Some((i, seed)) = seeds
        .iter()
        .enumerate()
        .find(|(i, seed)| seeds[..*i].contains(seed))
    {
        return Err(format!(
            "seed {seed} is named twice (position {} and an earlier one)",
            i + 1
        ));
    }
    Ok(())
}

/// The signing keys for `seeds`.
///
/// # Panics
///
/// On a seed outside `1..=254`, which [`signing_key`] refuses. [`check_seeds`]
/// says so first.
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

/// A USD price as the integer signed at `decimals`, truncated to that scale, or
/// `None` for a price no feed can carry: not finite, zero or negative, too small
/// to show at that scale, or too large for one.
#[must_use]
pub fn scaled(price: f64, decimals: u8) -> Option<u128> {
    if !price.is_finite() || price <= 0.0 {
        return None;
    }
    // Through the decimal text rather than a multiplication, so 0.1 is
    // 10000000 and not 9999999. The shortest text that reads back as the same
    // f64 (`Display`, which never uses an exponent), not a fixed number of
    // places: at 18 places 0.1 prints as 0.100000000000000006, the binary
    // value's noise. Digits past the scale are dropped, not rounded.
    let text = price.to_string();
    let (whole, fraction) = text.split_once('.').unwrap_or((text.as_str(), ""));
    let places = usize::from(decimals);
    let fraction: String = fraction
        .chars()
        .chain(std::iter::repeat('0'))
        .take(places)
        .collect();
    let value = whole
        .parse::<u128>()
        .ok()?
        .checked_mul(10_u128.pow(u32::from(decimals)))?
        .checked_add(if places == 0 {
            0
        } else {
            fraction.parse().ok()?
        })?;
    (value > 0).then_some(value)
}

/// The prices in a `simple/price?vs_currencies=usd` answer, by feed id, each
/// at its feed's scale. A feed the answer has no usable price for is left out.
#[must_use]
pub fn parse_prices(body: &str, feeds: &[Feed]) -> BTreeMap<String, Price> {
    let Ok(answer) = serde_json::from_str::<serde_json::Value>(body) else {
        return BTreeMap::new();
    };
    feeds
        .iter()
        .filter_map(|feed| {
            let usd = answer.get(&feed.source)?.get("usd")?.as_f64()?;
            let price = Price {
                value: scaled(usd, feed.decimals)?,
                decimals: feed.decimals,
            };
            Some((feed.id.clone(), price))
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

/// The client prices are fetched with.
///
/// It follows no redirect, as `kanon_chain::client` does since audit #432
/// (K-04): a source is asked at the URL it was given, and an answer pointing
/// elsewhere is an error, not an instruction. `kanon-chain` itself is not a
/// dependency, because it would bring `lee` into this graph for one builder.
///
/// # Errors
///
/// When the TLS stack cannot be initialised.
pub fn client(timeout: Duration) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("kanon-test-gateway")
        .build()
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
    prices: &BTreeMap<String, Price>,
    keys: &[SigningKey],
    timestamp_ms: u64,
    data_service: &str,
) -> String {
    let feeds: Vec<String> = prices
        .iter()
        .map(|(feed, price)| {
            let packages: Vec<String> = keys
                .iter()
                .map(|key| package(feed, *price, key, timestamp_ms, data_service))
                .collect();
            format!(r#""{feed}":[{}]"#, packages.join(","))
        })
        .collect();
    format!("{{{}}}", feeds.join(","))
}

/// One package, as a gateway renders it.
///
/// This is the third copy of the rendering, after `e2e/tests/support/gateway.rs`
/// and `kanon-relayer/tests/support/fake_gateway.rs`. The other two are test
/// support inside their own workspaces, and sharing one would make `e2e` and the
/// relayer's tests depend on this crate, a follow-up rather than part of adding
/// it. All three are held to the one parser that matters: each is read back
/// through `kanon_sdk::payload::parse_latest` in its tests, so a copy that
/// drifted from the wire format would fail there, not on a chain.
fn package(feed: &str, price: Price, key: &SigningKey, timestamp_ms: u64, service: &str) -> String {
    let mut word = [0_u8; 32];
    word[16..].copy_from_slice(&price.value.to_be_bytes());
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
        value = decimal(price.value, price.decimals),
        signer = signer(key),
    )
}

/// `value` at `decimals` as a JSON number, trailing zeros trimmed, as the live
/// service renders it.
#[must_use]
pub fn decimal(value: u128, decimals: u8) -> String {
    let scale = 10_u128.pow(u32::from(decimals));
    let (whole, fraction) = (value / scale, value % scale);
    if fraction == 0 {
        return whole.to_string();
    }
    let digits = format!("{fraction:0width$}", width = usize::from(decimals));
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

/// What the gateway serves from: the latest prices, and who signs them.
pub struct State {
    /// The latest price of each feed, by feed id.
    pub prices: RwLock<BTreeMap<String, Price>>,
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
    /// The API key a request has to carry in `x-api-key`, as RedStone's
    /// gateways now require. `None` answers anyone.
    pub api_key: Option<String>,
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

/// Reads up to the end of the request head, or [`MAX_REQUEST_BYTES`].
async fn read_head(socket: &mut tokio::net::TcpStream) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_REQUEST_BYTES {
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..read]);
    }
    Ok(head)
}

async fn answer(mut socket: tokio::net::TcpStream, state: &State) -> std::io::Result<()> {
    let Ok(head) = tokio::time::timeout(READ_TIMEOUT, read_head(&mut socket)).await else {
        // Silent for too long: drop it without an answer.
        return Ok(());
    };
    let head = head?;
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let key = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case(API_KEY_HEADER)
            .then(|| value.trim())
    });

    let latest = format!("/data-packages/latest/{}", state.data_service);
    let (status, body) = if method != "GET" || path != latest {
        (
            "404 Not Found",
            format!(r#"{{"error":"this gateway serves GET {latest} only"}}"#),
        )
    } else if state
        .api_key
        .as_deref()
        .is_some_and(|want| key != Some(want))
    {
        (
            "403 Forbidden",
            r#"{"error":"this gateway needs its API key in x-api-key"}"#.to_owned(),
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
/// not take a feed off the gateway. The answer is read up to
/// [`MAX_PRICE_BYTES`] and no further, as `kanon_chain::rpc::read_limited`
/// reads a gateway's since audit #432 (K-05).
///
/// # Errors
///
/// When the request fails, the answer is not a success, is larger than
/// [`MAX_PRICE_BYTES`], or holds no usable price.
pub async fn refresh(
    client: &reqwest::Client,
    url: &str,
    feeds: &[Feed],
    state: &State,
) -> Result<usize, String> {
    let mut response = client.get(url).send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("the price source answered {status}"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if body.len() + chunk.len() > MAX_PRICE_BYTES {
            return Err(format!(
                "the price source's answer is over {MAX_PRICE_BYTES} bytes"
            ));
        }
        body.extend_from_slice(&chunk);
    }
    let fetched = parse_prices(&String::from_utf8_lossy(&body), feeds);
    if fetched.is_empty() {
        return Err("the price source's answer held no usable price".to_owned());
    }
    let count = fetched.len();
    state.prices.write().await.extend(fetched);
    Ok(count)
}
