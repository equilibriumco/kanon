//! The gateway's answers, read the way `kanon-relayer` and `kanon submit` read
//! them: through `kanon_sdk::payload::parse_latest`, which recovers each
//! signed integer from its rendered decimal and the signer from its signature.

use std::collections::BTreeMap;
use std::sync::Arc;

use kanon_test_gateway::{
    default_feeds, keys, parse_prices, price_url, refresh, render, round_of, scaled, serve, signer,
    Feed, State, DECIMALS,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const SERVICE: &str = "redstone-primary-prod";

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
        ("TEST-BTC".to_owned(), 6_500_012_345_678_u128),
        ("TEST-XMR".to_owned(), 31_250_000_000_u128),
    ]);
    let keys = keys(&[1, 2, 3]);
    let at = round_of(1_800_000_004_321);

    let body = render(&prices, &keys, at, SERVICE);
    let parsed = kanon_sdk::payload::parse_latest(&body, |_| true, |_| DECIMALS)
        .expect("the body is the shape a gateway serves");
    assert!(parsed.rejected.is_empty(), "{:?}", parsed.rejected);

    for (feed, value) in &prices {
        let kept = &parsed.kept[feed];
        assert_eq!(kept.len(), keys.len(), "{feed}");
        for (package, key) in kept.iter().zip(&keys) {
            assert_eq!(format!("0x{}", hex::encode(package.signer)), signer(key));
            assert_eq!(package.timestamp_ms, 1_800_000_000_000);
            assert_eq!(package.points, vec![(feed.clone(), word(*value))]);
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
fn a_price_is_scaled_through_its_decimal_text() {
    assert_eq!(scaled(65_000.123_456_78), Some(6_500_012_345_678));
    assert_eq!(scaled(0.1), Some(10_000_000));
    assert_eq!(scaled(1.0), Some(100_000_000));
    assert_eq!(scaled(0.000_000_01), Some(1));
    for unusable in [0.0, -1.0, f64::NAN, f64::INFINITY, 0.000_000_001] {
        assert_eq!(scaled(unusable), None, "{unusable}");
    }
}

#[test]
fn prices_are_read_by_source_id_and_a_missing_one_is_left_out() {
    let body = r#"{"bitcoin":{"usd":97123.45},"ethereum":{"usd":3500},"solana":{}}"#;
    let prices = parse_prices(body, &default_feeds());
    assert_eq!(
        prices,
        BTreeMap::from([
            ("TEST-BTC".to_owned(), 9_712_345_000_000),
            ("TEST-ETH".to_owned(), 350_000_000_000),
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
            source: "bitcoin".to_owned()
        })
    );
    for bad in [
        "TEST-BTC",
        "=bitcoin",
        "TEST-BTC=",
        "TE\"ST=bitcoin",
        &format!("{}=x", "A".repeat(33)),
    ] {
        assert!(Feed::parse(bad).is_err(), "{bad}");
    }
}

/// A one-shot HTTP server answering every request with `body`.
async fn answering(body: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut scratch = [0_u8; 4096];
            let _ = socket.read(&mut scratch).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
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

fn state(prices: BTreeMap<String, u128>) -> Arc<State> {
    behind(prices, 0)
}

fn behind(prices: BTreeMap<String, u128>, behind_ms: u64) -> Arc<State> {
    Arc::new(State {
        prices: tokio::sync::RwLock::new(prices),
        keys: keys(&[1, 2, 3, 4, 5]),
        data_service: SERVICE.to_owned(),
        behind_ms,
    })
}

#[tokio::test]
async fn packages_can_be_dated_behind_the_current_time() {
    // For a chain whose last block can be minutes old: dated four minutes
    // back, a package is not ahead of that block's clock. The round is still
    // a ten-second one.
    const BEHIND_MS: u64 = 240_000;
    let url = gateway(behind(
        BTreeMap::from([("TEST-BTC".to_owned(), 1)]),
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
    let parsed = kanon_sdk::payload::parse_latest(&body, |_| true, |_| DECIMALS).unwrap();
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
    let client = reqwest::Client::new();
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

    let parsed = kanon_sdk::payload::parse_latest(&body, |_| true, |_| DECIMALS).unwrap();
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
    let shared = state(BTreeMap::from([("TEST-BTC".to_owned(), 1)]));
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
    assert_eq!(shared.prices.read().await.get("TEST-BTC"), Some(&1));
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

    let priced = gateway(state(BTreeMap::from([("TEST-BTC".to_owned(), 1)]))).await;
    for path in ["/", "/data-packages/latest/another-service"] {
        let status = client
            .get(format!("{priced}{path}"))
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, reqwest::StatusCode::NOT_FOUND, "{path}");
    }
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
