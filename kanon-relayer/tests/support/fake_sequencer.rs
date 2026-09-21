//! A sequencer that answers the four calls a round makes.
//!
//! The round reads the chain now: the clock account for the time a heartbeat is
//! measured against, the price account for what is published, the signer's nonce,
//! and `sendTransaction` to submit. Pointing a test fixture at the public testnet
//! would make every round cost a network trip and every cadence assertion a
//! measurement of somebody else's latency -- which is exactly what happened the
//! first time this was wired.
//!
//! Answers are canned and the transactions are collected rather than executed:
//! what these suites assert is what the daemon *sent* and when, which is the half
//! that lives here. Whether the chain accepts it is `e2e/`'s, against a real
//! sequencer.

#![allow(dead_code)] // Each suite drives a different subset.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// What the fake was asked to do.
#[derive(Debug, Default)]
pub struct Seen {
    /// Every `sendTransaction` parameter, base64 as it went on the wire.
    pub submissions: Vec<String>,
    /// Every method name, in order.
    pub methods: Vec<String>,
}

pub struct FakeSequencer {
    pub url: String,
    seen: Arc<Mutex<Seen>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeSequencer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeSequencer {
    pub fn submissions(&self) -> Vec<String> {
        self.seen
            .lock()
            .expect("no test panicked")
            .submissions
            .clone()
    }

    pub fn methods(&self) -> Vec<String> {
        self.seen.lock().expect("no test panicked").methods.clone()
    }
}

/// The clock account's data, as `kanon_clock::LezClock` decodes it.
///
/// Borsh: a `u64` block id then a `u64` millisecond timestamp, which is what
/// `from_account` reads. Built by hand rather than through the crate so the
/// fixture states the bytes it is serving.
fn clock_data(now_ms: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&1_u64.to_le_bytes());
    out.extend_from_slice(&now_ms.to_le_bytes());
    out
}

/// A sequencer whose clock reads `now_ms` and whose price accounts are empty.
///
/// An empty price account is the first-publication case, so every configured feed
/// is due on every round -- which is what a suite about *cadence* wants, since it
/// removes the trigger as a variable.
pub async fn at(now_ms: u64) -> FakeSequencer {
    spawn(now_ms, std::time::Duration::ZERO, false).await
}

/// The clock reads; every other account refuses.
///
/// A sequencer having a bad minute rather than one that is gone: the round can
/// establish the time and then cannot learn what is published. That distinction
/// is the whole of the price-read finding -- an unreadable account must not be
/// mistaken for an unwritten one.
pub async fn refusing_price_reads(now_ms: u64) -> FakeSequencer {
    spawn(now_ms, std::time::Duration::ZERO, true).await
}

/// The same, but `getAccountBalance` alone takes `stall` to answer.
///
/// One call slow and the rest prompt, which is what separates the wallet read
/// from the round it runs beside. Stalling the whole sequencer cannot: the round
/// reads the clock and the price account from it too, so both halves would slow
/// together and the measurement would show nothing.
pub async fn stalling_the_balance(now_ms: u64, stall: std::time::Duration) -> FakeSequencer {
    spawn(now_ms, stall, false).await
}

async fn spawn(
    now_ms: u64,
    balance_stall: std::time::Duration,
    refuse_price_reads: bool,
) -> FakeSequencer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    let seen = Arc::new(Mutex::new(Seen::default()));
    let record = Arc::clone(&seen);

    let task = tokio::spawn(async move {
        // Each connection on its own task. Serving them one at a time made
        // `stalling_the_balance` a lie: the 400 ms sleep blocked the round's
        // clock and price reads from the same fixture, so both halves slowed
        // together and the concurrency test it exists for measured nothing.
        // @diogofriggo on #84.
        //
        // The handles are held rather than detached, so aborting the listener
        // task takes the responders with it -- the same reason `fake_gateway`
        // serves serially, achieved without serialising.
        let mut connections = Vec::new();
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let record = Arc::clone(&record);
            connections.push(tokio::spawn(async move {
            let mut scratch = vec![0_u8; 8192];
            let read = socket.read(&mut scratch).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&scratch[..read]).into_owned();

            let method = between(&request, "\"method\":\"", "\"").unwrap_or_default();
            {
                let mut seen = record.lock().expect("no test panicked");
                seen.methods.push(method.clone());
                if method == "sendTransaction" {
                    if let Some(tx) = between(&request, "\"params\":[\"", "\"") {
                        seen.submissions.push(tx);
                    }
                }
            }

            let result = match method.as_str() {
                "getAccount" => {
                    // The clock account carries data; everything else is default,
                    // which is what an unwritten price account looks like.
                    if request.contains(&base58(&kanon_clock::CLOCK_ACCOUNT_ID)) {
                        let data: Vec<String> = clock_data(now_ms)
                            .into_iter()
                            .map(|byte| byte.to_string())
                            .collect();
                        format!(
                            r#"{{"program_owner":[0,0,0,0,0,0,0,0],"balance":0,"data":[{}],"nonce":0}}"#,
                            data.join(",")
                        )
                    } else if refuse_price_reads {
                        String::new()
                    } else {
                        r#"{"program_owner":[0,0,0,0,0,0,0,0],"balance":0,"data":[],"nonce":0}"#
                            .to_owned()
                    }
                }
                "getAccountsNonces" => "[0]".to_owned(),
                "getAccountBalance" => {
                    tokio::time::sleep(balance_stall).await;
                    "0".to_owned()
                }
                "sendTransaction" => "\"0xaccepted\"".to_owned(),
                _ => "null".to_owned(),
            };

            // An empty result stands for a refusal, which goes back as the
            // JSON-RPC error a sequencer would send rather than as a result the
            // caller has to interpret.
            let body = if result.is_empty() {
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no such account"}}"#
                    .to_owned()
            } else {
                format!(r#"{{"jsonrpc":"2.0","id":1,"result":{result}}}"#)
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
            }));
        }
    });

    FakeSequencer { url, seen, task }
}

fn between(haystack: &str, open: &str, close: &str) -> Option<String> {
    let start = haystack.find(open)? + open.len();
    let rest = haystack.get(start..)?;
    let end = rest.find(close)?;
    Some(rest.get(..end)?.to_owned())
}

/// The base58 an account id goes on the wire as, so the fixture can tell which
/// account is being asked for.
fn base58(bytes: &[u8; 32]) -> String {
    bs58::encode(bytes).into_string()
}
