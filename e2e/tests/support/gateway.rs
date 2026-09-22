//! A `RedStone` DDL gateway serving packages this test signed.
//!
//! `kanon submit` takes a gateway and nothing else, so exercising it against a
//! real chain needs a gateway whose packages the chain will accept. RedStone's
//! own cannot be: the chain reads its clock in real time, `MAX_MAX_AGE_MS` caps a
//! feed at fifteen minutes, and the committed captures are weeks old. The push
//! suite's header sets that out in full and this is the same deviation, for the
//! same reason -- **this test's keys, live timestamps, real chain**.
//!
//! # Rendered the way a gateway renders
//!
//! The one thing that would make this fixture worthless is serving the exact
//! integer. A real gateway renders each value as a JSON *number*, which is lossy
//! against the integer the signature covers, and recovering that integer is the
//! whole of what `kanon_sdk::payload` does. So the value goes out as a decimal
//! string at the feed's scale, exactly as `oracle-gateway-1` would send it, and
//! the CLI has to scale it back and find the candidate that verifies.
//!
//! # Built by signing and then decoding
//!
//! The signature is produced by `PayloadBuilder`, which is the same code the
//! conformance suite signs with, and then read back out through `Payload::decode`
//! rather than re-derived. Signing a second way here would be a second
//! implementation of the one span that has to be byte-exact.

#![allow(dead_code)] // Each test drives a different subset.

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use k256::ecdsa::SigningKey;
use verifier_core::test_support::{address_of, PayloadBuilder};
use verifier_core::Payload;

/// One package to serve: who signs it, and the exact integer they sign.
pub struct Package<'a> {
    pub key: &'a SigningKey,
    /// The value the signature covers, at `decimals`.
    pub value: u128,
}

/// The `latest` body a gateway would serve for one feed.
///
/// # Panics
///
/// If the payload it just built will not decode, which would be a bug in
/// `PayloadBuilder` rather than in a test.
#[must_use]
pub fn body(feed: &str, packages: &[Package<'_>], decimals: u8, timestamp_ms: u64) -> String {
    // One payload per package, because `for_each_package` visits them last-first
    // and zipping the signatures back against the keys in order therefore pairs
    // every signature with the wrong declared address.
    //
    // Which its doc comment says, in bold -- "**Order is last-first.** The
    // payload is walked backwards" -- and `decode.rs` has a test for it. The
    // first version of this did it anyway, and the round-trip test below caught
    // it as `NoCandidateVerifies` on every package. So that test confirmed the
    // documentation rather than discovering anything; what it is worth is turning
    // a fixture bug into a message about the fixture instead of "no usable
    // package for CLITEST" three hundred lines away. @diogofriggo on #87
    // corrected the record.
    //
    // One package per payload has no order to get wrong.
    let rendered: Vec<String> = packages
        .iter()
        .map(|package| {
            let value = big_endian_32(package.value);
            let bytes = PayloadBuilder::default()
                .signed_package(package.key, &[(feed.as_bytes(), &value)], timestamp_ms)
                .build();

            // Read back through the decoder rather than sliced out by offset:
            // the framing is what `decode` owns, and reproducing it here to find
            // a signature would be a second copy of it.
            let payload =
                Payload::decode(&bytes).expect("a payload this module just built decodes");
            let mut found: Option<[u8; 65]> = None;
            payload
                .for_each_package::<(), _>(|decoded| {
                    found = Some(decoded.signature.0);
                    Ok(())
                })
                .expect("the framing decodes")
                .expect("the visitor never fails");
            let signature = found.expect("one package in, one package out");

            let signature = base64::engine::general_purpose::STANDARD.encode(signature);
            let address = address_of(package.key);
            format!(
                r#"{{"dataFeedId":"{feed}","dataPackageId":"{feed}","dataPoints":[{{"dataFeedId":"{feed}","value":{value}}}],"dataServiceId":"{service}","isSignatureValid":true,"signature":"{signature}","signerAddress":"0x{addr}","timestampMilliseconds":{timestamp_ms}}}"#,
                value = decimal(package.value, decimals),
                service = "redstone-primary-prod",
                addr = hex::encode(address.0),
            )
        })
        .collect();

    format!(r#"{{"{feed}":[{}]}}"#, rendered.join(","))
}

/// `value` at `decimals`, as a JSON number a gateway would render.
///
/// Exact: the integer is split at the decimal point rather than divided through
/// a float, so scaling it back recovers the integer that was signed. Trailing
/// zeros are trimmed, which is what the live service does -- `77772.695` rather
/// than `77772.69500000`.
fn decimal(value: u128, decimals: u8) -> String {
    let scale = 10_u128.pow(u32::from(decimals));
    let whole = value / scale;
    let fraction = value % scale;
    if fraction == 0 {
        return whole.to_string();
    }
    let digits = format!("{fraction:0width$}", width = decimals as usize);
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

fn big_endian_32(value: u128) -> [u8; 32] {
    let mut out = [0_u8; 32];
    out[16..].copy_from_slice(&value.to_be_bytes());
    out
}

/// A gateway on loopback serving one body until dropped.
pub struct FakeGateway {
    pub url: String,
    paths: Arc<Mutex<Vec<String>>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeGateway {
    pub fn paths(&self) -> Vec<String> {
        self.paths.lock().expect("no test panicked").clone()
    }
}

impl Drop for FakeGateway {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Serves `body` to every request, on loopback, until dropped.
///
/// Its own thread and runtime, because the tests run the CLI as a child process
/// and block on it. Driving both from one runtime would stop polling the fixture
/// exactly while the thing it serves is running.
#[must_use]
pub fn serving(body: String) -> FakeGateway {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel();
    let paths = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&paths);

    let thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a current-thread runtime");
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("a loopback port");
            let url = format!(
                "http://{}",
                listener.local_addr().expect("the bound address")
            );
            ready_tx.send(url).expect("the test is still waiting");

            loop {
                let accepted = tokio::select! {
                    _ = &mut stop_rx => return,
                    accepted = listener.accept() => accepted,
                };
                let Ok((mut socket, _)) = accepted else {
                    return;
                };
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

                let mut scratch = vec![0_u8; 8192];
                let read = socket.read(&mut scratch).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&scratch[..read]).into_owned();
                if let Some(path) = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                {
                    record
                        .lock()
                        .expect("no test panicked")
                        .push(path.to_owned());
                }

                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
    });

    let url = ready_rx.recv().expect("the fixture bound a port");
    FakeGateway {
        url,
        paths,
        stop: Some(stop_tx),
        thread: Some(thread),
    }
}

/// The rendering survives the round trip the CLI puts it through.
///
/// Needs no chain, and runs wherever this binary does. It is here because a
/// wrong rendering fails the end-to-end test as "the gateway served no usable
/// package for CLITEST", which points at the feed id and the scale rather than
/// at this file -- and because the recovery it exercises is the whole reason a
/// fixture that served the exact integer would be worthless.
#[test]
fn a_rendered_body_reconstructs_to_the_integers_that_were_signed() {
    use verifier_core::test_support::signing_key;

    // Deliberately a value with trailing digits, so trimming and scaling are both
    // exercised. 65000.12345678 at eight decimals.
    const VALUE: u128 = 6_500_012_345_678;
    const TIMESTAMP: u64 = 1_800_000_000_000;

    let keys = [signing_key(11), signing_key(12)];
    let packages: Vec<Package<'_>> = keys
        .iter()
        .map(|key| Package { key, value: VALUE })
        .collect();

    let body = body("CLITEST", &packages, 8, TIMESTAMP);
    assert!(
        body.contains("\"value\":65000.12345678"),
        "the value is not rendered as a gateway renders it: {body}"
    );

    let reconstructed = kanon_sdk::payload::parse_latest(&body, |id| id == "CLITEST", |_| 8)
        .expect("the body is the shape the gateway documents");
    assert!(
        reconstructed.rejected.is_empty(),
        "packages were dropped: {:?}",
        reconstructed.rejected
    );

    let kept = reconstructed
        .kept
        .get("CLITEST")
        .expect("the feed the body carries");
    assert_eq!(kept.len(), keys.len());

    for (package, key) in kept.iter().zip(&keys) {
        assert_eq!(
            package.signer,
            address_of(key).0,
            "the address recovered from the signature is not the signer's, so the value \
             the recovery settled on is not the one that was signed"
        );
        assert_eq!(package.timestamp_ms, TIMESTAMP);

        let (feed, value) = &package.points[0];
        assert_eq!(feed, "CLITEST");
        let mut expected = [0_u8; 32];
        expected[16..].copy_from_slice(&VALUE.to_be_bytes());
        assert_eq!(
            *value, expected,
            "the recovered integer is not the one the signature covers"
        );
    }
}

/// A value with no fractional part renders without a decimal point.
#[test]
fn a_whole_value_renders_without_a_point() {
    assert_eq!(decimal(6_500_000_000_000, 8), "65000");
    assert_eq!(decimal(6_500_012_345_678, 8), "65000.12345678");
    // Trailing zeros trimmed, which is what the live service does.
    assert_eq!(decimal(6_500_010_000_000, 8), "65000.1");
    assert_eq!(decimal(1, 8), "0.00000001");
}
