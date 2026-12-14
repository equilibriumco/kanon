//! The gateway's answers, read the way `kanon-relayer` and `kanon submit` read
//! them: through `kanon_sdk::payload::parse_latest`, which recovers each
//! signed integer from its rendered decimal and the signer from its signature.

use std::collections::BTreeMap;
use std::sync::Arc;

use kanon_test_gateway::{
    check_seeds, client, default_feeds, keys, parse_prices, price_url, refresh, render, round_of,
    scaled, serve, signer, Feed, Price, State, DEFAULT_DECIMALS, MAX_PRICE_BYTES,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const SERVICE: &str = "redstone-primary-prod";

/// A price at the default scale.
fn usd8(value: u128) -> Price {
    Price {
        value,
        decimals: DEFAULT_DECIMALS,
    }
}

fn word(value: u128) -> [u8; 32] {
    let mut out = [0_u8; 32];
    out[16..].copy_from_slice(&value.to_be_bytes());
    out
}

#[test]
fn every_feed_comes_back_signed_by_every_key_at_the_integer_that_was_signed() {
    // Values with trailing digits, so the rendering's trimming and the client's
    // rescaling are both exercised.
    let prices = BTreeMap::from([
        ("TEST-BTC".to_owned(), usd8(6_500_012_345_678)),
        ("TEST-XMR".to_owned(), usd8(31_250_000_000)),
    ]);
    let keys = keys(&[1, 2, 3]);
    let at = round_of(1_800_000_004_321);

    let body = render(&prices, &keys, at, SERVICE);
    let parsed = kanon_sdk::payload::parse_latest(&body, |_| true, |_| DEFAULT_DECIMALS)
        .expect("the body is the shape a gateway serves");
    assert!(parsed.rejected.is_empty(), "{:?}", parsed.rejected);

    for (feed, price) in &prices {
        let kept = &parsed.kept[feed];
        assert_eq!(kept.len(), keys.len(), "{feed}");
        for (package, key) in kept.iter().zip(&keys) {
            assert_eq!(format!("0x{}", hex::encode(package.signer)), signer(key));
            assert_eq!(package.timestamp_ms, 1_800_000_000_000);
            assert_eq!(package.points, vec![(feed.clone(), word(price.value))]);
        }
    }
}

#[test]
fn the_signers_are_the_seeds_test_keys() {
    // What `--roster` prints is what a feed is registered with, so it has to be
    // the address the signatures recover to. Seed 1's is fixed by its key.
    let one = keys(&[1]);
    assert_eq!(
        signer(&one[0]),
        "0x1a642f0e3c3af545e7acbd38b07251b3990914f1"
    );
}

#[test]
fn a_feed_at_another_scale_is_signed_at_that_scale() {
    // A feed registered at 6 decimals: the client reads it at 6 and recovers
    // the integer signed at 6. Signed at 8 instead, as before `:DECIMALS`
    // existed, no candidate would verify and every package would be dropped.
    let feed = Feed::parse("TEST-BTC=bitcoin:6").unwrap();
    assert_eq!(feed.decimals, 6);
    let prices = parse_prices(r#"{"bitcoin":{"usd":97123.45}}"#, &[feed]);
    assert_eq!(
        prices["TEST-BTC"],
        Price {
            value: 97_123_450_000,
            decimals: 6
        }
    );
    let body = render(
        &prices,
        &keys(&[1, 2, 3]),
        round_of(1_800_000_000_000),
        SERVICE,
    );

    let at_six = kanon_sdk::payload::parse_latest(&body, |_| true, |_| 6).unwrap();
    assert_eq!(at_six.kept["TEST-BTC"].len(), 3);
    assert_eq!(at_six.kept["TEST-BTC"][0].points[0].1, word(97_123_450_000));
}

#[test]
fn a_price_is_scaled_through_its_decimal_text() {
    assert_eq!(scaled(65_000.123_456_78, 8), Some(6_500_012_345_678));
    assert_eq!(scaled(0.1, 8), Some(10_000_000));
    assert_eq!(scaled(1.0, 8), Some(100_000_000));
    assert_eq!(scaled(0.000_000_01, 8), Some(1));
    assert_eq!(scaled(65_000.4, 0), Some(65_000));
    assert_eq!(scaled(0.1, 18), Some(100_000_000_000_000_000));
    assert_eq!(scaled(0.1, 19), Some(1_000_000_000_000_000_000));
    // Past the scale, digits are dropped rather than rounded.
    assert_eq!(scaled(0.123_456_789, 8), Some(12_345_678));
    for unusable in [0.0, -1.0, f64::NAN, f64::INFINITY, 0.000_000_001] {
        assert_eq!(scaled(unusable, 8), None, "{unusable}");
    }
    // Too large for the scale: the whole part parses, its scaling overflows.
    assert_eq!(scaled(1e31, 8), None);
}

#[test]
fn prices_are_read_by_source_id_and_a_missing_one_is_left_out() {
    let body = r#"{"bitcoin":{"usd":97123.45},"ethereum":{"usd":3500},"solana":{}}"#;
    let prices = parse_prices(body, &default_feeds());
    assert_eq!(
        prices,
        BTreeMap::from([
            ("TEST-BTC".to_owned(), usd8(9_712_345_000_000)),
            ("TEST-ETH".to_owned(), usd8(350_000_000_000)),
        ])
    );
    assert!(parse_prices("not json", &default_feeds()).is_empty());
}

#[test]
fn one_request_asks_for_every_feed() {
    assert_eq!(
        price_url("https://api.example/v3/", &default_feeds()),
        "https://api.example/v3/simple/price?ids=bitcoin,ethereum,solana,monero,zcash\
         &vs_currencies=usd"
    );
}

#[test]
fn a_feed_id_is_one_a_feed_can_be_registered_under() {
    assert_eq!(
        Feed::parse("TEST-BTC=bitcoin"),
        Ok(Feed {
            id: "TEST-BTC".to_owned(),
            source: "bitcoin".to_owned(),
            decimals: DEFAULT_DECIMALS,
        })
    );
    assert_eq!(Feed::parse("TEST-BTC=bitcoin:19").unwrap().decimals, 19);
    for bad in [
        "TEST-BTC",
        "=bitcoin",
        "TEST-BTC=",
        "TE\"ST=bitcoin",
        &format!("{}=x", "A".repeat(33)),
        "TEST-BTC=bitcoin:",
        "TEST-BTC=bitcoin:20",
        "TEST-BTC=bitcoin:-1",
        "TEST-BTC=:8",
    ] {
        assert!(Feed::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn each_seed_signs_once_and_only_a_key_that_can() {
    assert_eq!(check_seeds(&[1, 2, 3, 4, 5]), Ok(()));
    assert_eq!(check_seeds(&[4, 6, 7]), Ok(()));
    assert_eq!(check_seeds(&[254]), Ok(()));
    for bad in [&[][..], &[0], &[255], &[1, 1], &[1, 2, 1]] {
        assert!(check_seeds(bad).is_err(), "{bad:?}");
    }
}

/// An HTTP server answering every request with `body`.
async fn answering(body: &'static str) -> String {
    answering_with("200 OK", "", body).await
}

/// An HTTP server answering every request with `status`, the extra header
/// lines `headers` (each ending in `\r\n`) and `body`.
async fn answering_with(status: &'static str, headers: &'static str, body: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut scratch = [0_u8; 4096];
            let _ = socket.read(&mut scratch).await;
            let response = format!(
                "HTTP/1.1 {status}\r\n{headers}Content-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    url
}

async fn gateway(state: Arc<State>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, state));
    url
}

fn state(prices: BTreeMap<String, Price>) -> Arc<State> {
    behind(prices, 0)
}

fn behind(prices: BTreeMap<String, Price>, behind_ms: u64) -> Arc<State> {
    Arc::new(State {
        prices: tokio::sync::RwLock::new(prices),
        keys: keys(&[1, 2, 3, 4, 5]),
        data_service: SERVICE.to_owned(),
        behind_ms,
        api_key: None,
    })
}

#[tokio::test]
async fn packages_can_be_dated_behind_the_current_time() {
    // For a chain whose last block can be minutes old: dated four minutes
    // back, a package is not ahead of that block's clock. The round is still
    // a ten-second one.
    const BEHIND_MS: u64 = 240_000;
    let url = gateway(behind(
        BTreeMap::from([("TEST-BTC".to_owned(), usd8(1))]),
        BEHIND_MS,
    ))
    .await;
    let before = round_of(now_ms() - BEHIND_MS);
    let body = reqwest::get(kanon_sdk::payload::latest_url(&url, SERVICE))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let after = round_of(now_ms() - BEHIND_MS);
    let parsed = kanon_sdk::payload::parse_latest(&body, |_| true, |_| DEFAULT_DECIMALS).unwrap();
    for package in parsed.kept.values().flatten() {
        assert!(
            (before..=after).contains(&package.timestamp_ms),
            "{} is not four minutes back",
            package.timestamp_ms
        );
    }
}

#[tokio::test]
async fn the_gateway_serves_fetched_prices_signed_now() {
    // End to end: prices fetched from a source, served on the path a client
    // asks, signed at the current round.
    let source = answering(r#"{"bitcoin":{"usd":97123.45},"monero":{"usd":312.5}}"#).await;
    let shared = state(BTreeMap::new());
    let client = client(std::time::Duration::from_secs(5)).unwrap();
    let feeds = default_feeds();
    let fetched = refresh(&client, &price_url(&source, &feeds), &feeds, &shared).await;
    assert_eq!(fetched, Ok(2));

    let url = gateway(Arc::clone(&shared)).await;
    let before = round_of(now_ms());
    let body = client
        .get(kanon_sdk::payload::latest_url(&url, SERVICE))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let after = round_of(now_ms());

    let parsed = kanon_sdk::payload::parse_latest(&body, |_| true, |_| DEFAULT_DECIMALS).unwrap();
    assert!(parsed.rejected.is_empty(), "{:?}", parsed.rejected);
    assert_eq!(
        parsed.kept.keys().collect::<Vec<_>>(),
        vec!["TEST-BTC", "TEST-XMR"]
    );
    for package in parsed.kept.values().flatten() {
        assert!(
            (before..=after).contains(&package.timestamp_ms),
            "{}",
            package.timestamp_ms
        );
    }
    assert_eq!(
        parsed.kept["TEST-BTC"][0].points[0].1,
        word(9_712_345_000_000)
    );
}

#[tokio::test]
async fn a_failed_fetch_keeps_the_last_prices() {
    let shared = state(BTreeMap::from([("TEST-BTC".to_owned(), usd8(1))]));
    let source = answering(r#"{"error":"rate limited"}"#).await;
    let feeds = default_feeds();
    let fetched = refresh(
        &reqwest::Client::new(),
        &price_url(&source, &feeds),
        &feeds,
        &shared,
    )
    .await;
    assert!(fetched.is_err());
    assert_eq!(shared.prices.read().await.get("TEST-BTC"), Some(&usd8(1)));
}

#[tokio::test]
async fn it_answers_only_the_latest_path_and_only_once_it_has_a_price() {
    let client = reqwest::Client::new();

    let empty = gateway(state(BTreeMap::new())).await;
    let status = client
        .get(kanon_sdk::payload::latest_url(&empty, SERVICE))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, reqwest::StatusCode::SERVICE_UNAVAILABLE);

    let priced = gateway(state(BTreeMap::from([("TEST-BTC".to_owned(), usd8(1))]))).await;
    for path in ["/", "/data-packages/latest/another-service"] {
        let status = client
            .get(format!("{priced}{path}"))
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, reqwest::StatusCode::NOT_FOUND, "{path}");
    }
    let status = client
        .post(kanon_sdk::payload::latest_url(&priced, SERVICE))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, reqwest::StatusCode::NOT_FOUND, "POST");
}

#[tokio::test]
async fn every_package_in_one_answer_shares_one_round() {
    // A round's packages share a timestamp, across feeds as well as signers;
    // `verify_feed` refuses a set that does not.
    let prices = (1..=5_u128)
        .map(|i| (format!("TEST-{i}"), usd8(i * 100_000_000)))
        .collect();
    let url = gateway(state(prices)).await;
    let body = reqwest::get(kanon_sdk::payload::latest_url(&url, SERVICE))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let parsed = kanon_sdk::payload::parse_latest(&body, |_| true, |_| DEFAULT_DECIMALS).unwrap();
    let stamps: std::collections::BTreeSet<u64> = parsed
        .kept
        .values()
        .flatten()
        .map(|package| package.timestamp_ms)
        .collect();
    assert_eq!(parsed.kept.values().flatten().count(), 25);
    assert_eq!(stamps.len(), 1, "{stamps:?}");
}

#[tokio::test]
async fn with_an_api_key_set_only_a_request_carrying_it_is_answered() {
    let shared = Arc::new(State {
        prices: tokio::sync::RwLock::new(BTreeMap::from([("TEST-BTC".to_owned(), usd8(1))])),
        keys: keys(&[1]),
        data_service: SERVICE.to_owned(),
        behind_ms: 0,
        api_key: Some("sesame".to_owned()),
    });
    let url = kanon_sdk::payload::latest_url(&gateway(shared).await, SERVICE);
    let client = reqwest::Client::new();
    for (key, want) in [
        (None, reqwest::StatusCode::FORBIDDEN),
        (Some("wrong"), reqwest::StatusCode::FORBIDDEN),
        (Some("sesame"), reqwest::StatusCode::OK),
    ] {
        let mut request = client.get(&url);
        if let Some(key) = key {
            request = request.header("X-Api-Key", key);
        }
        assert_eq!(request.send().await.unwrap().status(), want, "{key:?}");
    }
}

#[tokio::test]
async fn a_redirecting_price_source_is_not_followed() {
    // The redirect points at a source that would answer with a price: were it
    // followed, the refresh would succeed.
    let elsewhere = answering(r#"{"bitcoin":{"usd":1}}"#).await;
    let location: &'static str =
        Box::leak(format!("Location: {elsewhere}/simple/price\r\n").into_boxed_str());
    let source = answering_with("302 Found", location, "").await;
    let shared = state(BTreeMap::new());
    let feeds = default_feeds();
    let fetched = refresh(
        &client(std::time::Duration::from_secs(5)).unwrap(),
        &price_url(&source, &feeds),
        &feeds,
        &shared,
    )
    .await;
    assert!(fetched.is_err(), "{fetched:?}");
    assert!(shared.prices.read().await.is_empty());
}

#[tokio::test]
async fn an_oversized_price_answer_is_refused() {
    // A valid answer padded past the cap: were it read whole, it would parse.
    let padded: &'static str = Box::leak(
        format!(
            r#"{{"bitcoin":{{"usd":1}},"pad":"{}"}}"#,
            "x".repeat(MAX_PRICE_BYTES)
        )
        .into_boxed_str(),
    );
    let source = answering(padded).await;
    let shared = state(BTreeMap::new());
    let feeds = default_feeds();
    let fetched = refresh(
        &client(std::time::Duration::from_secs(5)).unwrap(),
        &price_url(&source, &feeds),
        &feeds,
        &shared,
    )
    .await;
    assert!(
        fetched.as_ref().is_err_and(|e| e.contains("bytes")),
        "{fetched:?}"
    );
    assert!(shared.prices.read().await.is_empty());
}

fn now_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}
