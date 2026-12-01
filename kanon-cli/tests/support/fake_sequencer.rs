//! A sequencer that answers the calls the CLI makes.
//!
//! Modelled on `kanon-relayer/tests/support/fake_sequencer.rs`, which
//! @diogofriggo pointed at on #85: it answers `getAccountView` and models "the
//! actor state is empty", which is most of what the exit codes turn on. Not
//! shared between the two crates, because they are separate workspaces and a
//! `#[path]` include across one is a dependency edge drawn in the dark.
//!
//! # Its own thread, and why
//!
//! The tests run the built binary as a child process, which blocks. The server
//! therefore owns a thread and a current-thread runtime of its own, so a test
//! body can be an ordinary `#[test]` that waits on the child while the fixture
//! keeps answering. Driving both from one runtime would mean the fixture stops
//! being polled exactly while the thing it serves is running.

#![allow(dead_code)] // Each test drives a different subset.

use std::sync::{Arc, Mutex};

/// What the fixture was asked for: the base58 account id of each
/// `getAccountView`.
pub type Asked = Arc<Mutex<Vec<String>>>;

/// What the fixture saw, beyond the accounts it was asked about.
#[derive(Debug, Default)]
pub struct Seen {
    /// Every method name, in order.
    pub methods: Vec<String>,
    /// Every `sendTransaction` parameter, base64 as it went on the wire.
    pub submissions: Vec<String>,
}

pub struct FakeSequencer {
    pub url: String,
    asked: Asked,
    seen: Arc<Mutex<Seen>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeSequencer {
    /// Every account the fixture was asked about, in order.
    ///
    /// Empty means the binary never made a request -- which is the assertion for
    /// every argument it is supposed to refuse before touching the network.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().expect("no test panicked").clone()
    }

    /// Every method the fixture was called with, in order.
    pub fn methods(&self) -> Vec<String> {
        self.seen.lock().expect("no test panicked").methods.clone()
    }

    /// Every transaction the fixture was sent, base64 as it went on the wire.
    pub fn submissions(&self) -> Vec<String> {
        self.seen
            .lock()
            .expect("no test panicked")
            .submissions
            .clone()
    }
}

impl Drop for FakeSequencer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How the fixture answers a `getAccountView`, in the actor state it was asked for.
#[derive(Debug, Clone)]
pub enum Answer {
    /// An account carrying these bytes as `data`, whichever account is asked for.
    Data(Vec<u8>),
    /// An account with no data, which is what an unwritten one looks like.
    Empty,
    /// A JSON-RPC error, which is a sequencer that would not answer.
    Refusal,
    /// Per account, by the base58 the wire spells it as.
    ///
    /// `dry-run` reads two different accounts in one run -- the feed as
    /// registered and the clock -- and answering both with the same bytes would
    /// make the test prove nothing. Anything not listed comes back empty, which
    /// is what an unwritten account looks like.
    PerAccount(Vec<(String, Vec<u8>)>),
}

/// The nonce the fixture answers `getAccountsNonces` with.
///
/// Not zero, so a transaction built at a default rather than at what was read
/// does not pass by coincidence.
pub const NONCE: u128 = 7;

/// The transaction hash the fixture accepts a submission with.
pub const HASH: &str = "0xaccepted";

/// The zone this fake chain answers `getZoneId` with: what every signature sent
/// to it must be bound to.
pub const ZONE: [u8; 32] = [0x2C; 32];

/// Borsh bytes for a clock account reading `now_ms`.
///
/// A `u64` block id then a `u64` millisecond timestamp, built by hand so the
/// fixture states the bytes it serves.
pub fn clock_data(now_ms: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&1_u64.to_le_bytes());
    out.extend_from_slice(&now_ms.to_le_bytes());
    out
}

/// Serves `answer` to every `getAccountView`, on loopback, until dropped.
pub fn serving(answer: Answer) -> FakeSequencer {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel();
    let asked: Asked = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&asked);
    let seen: Arc<Mutex<Seen>> = Arc::new(Mutex::new(Seen::default()));
    let witness = Arc::clone(&seen);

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
                let Ok((socket, _)) = accepted else { return };
                serve(socket, &answer, &record, &witness).await;
            }
        });
    });

    let url = ready_rx.recv().expect("the fixture bound a port");
    FakeSequencer {
        url,
        asked,
        seen,
        stop: Some(stop_tx),
        thread: Some(thread),
    }
}

async fn serve(
    mut socket: tokio::net::TcpStream,
    answer: &Answer,
    record: &Asked,
    witness: &Arc<Mutex<Seen>>,
) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    // A signed transaction is larger than an account id, so the buffer has to
    // hold a whole `sendTransaction` body rather than the first eight kilobytes
    // of one.
    let mut scratch = vec![0_u8; 256 * 1024];
    let read = socket.read(&mut scratch).await.unwrap_or(0);
    let request = String::from_utf8_lossy(&scratch[..read]).into_owned();

    let method = between(&request, "\"method\":\"", "\"").unwrap_or_default();
    {
        let mut seen = witness.lock().expect("no test panicked");
        seen.methods.push(method.clone());
        if method == "sendTransaction" {
            if let Some(transaction) = between(&request, "\"params\":[\"", "\"") {
                seen.submissions.push(transaction);
            }
        }
    }
    // An actor: `{"account_id":"<base58>","program_account_id":"<base58>"}`.
    let asked = between(&request, "\"params\":[{\"account_id\":\"", "\"").unwrap_or_default();
    let program = between(&request, "\"program_account_id\":\"", "\"").unwrap_or_default();
    if method == "getAccountView" {
        record.lock().expect("no test panicked").push(asked.clone());
    }

    let body = match method.as_str() {
        // Answered whatever `answer` is: these two are the signing path, and a
        // test about a submission is not a test about what the price account
        // holds.
        "getAccountsNonces" => format!(r#"{{"jsonrpc":"2.0","id":1,"result":[{NONCE}]}}"#),
        "sendTransaction" => format!(r#"{{"jsonrpc":"2.0","id":1,"result":"{HASH}"}}"#),
        "getZoneId" => format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":"{}"}}"#,
            ZONE.iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ),
        _ => match answer {
            Answer::Refusal => {
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no such account"}}"#
                    .to_owned()
            }
            Answer::Empty => format!(
                r#"{{"jsonrpc":"2.0","id":1,"result":{}}}"#,
                account_json(&program, &[])
            ),
            Answer::Data(data) => format!(
                r#"{{"jsonrpc":"2.0","id":1,"result":{}}}"#,
                account_json(&program, data)
            ),
            Answer::PerAccount(accounts) => {
                let data = accounts
                    .iter()
                    .find(|(account, _)| *account == asked)
                    .map_or(&[][..], |(_, data)| data.as_slice());
                format!(
                    r#"{{"jsonrpc":"2.0","id":1,"result":{}}}"#,
                    account_json(&program, data)
                )
            }
        },
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
}

/// An account holding `data` as `program`'s actor state (base58), serialised as
/// LEZ serialises one.
fn account_json(program: &str, data: &[u8]) -> String {
    use lee_core::account::{Account, AccountId, ActorState};

    let mut account = Account::default();
    if let Ok(bytes) = bs58::decode(program).into_vec() {
        if let Ok(id) = <[u8; 32]>::try_from(bytes) {
            account = account.with_actor_state(AccountId::new(id), ActorState::from(data.to_vec()));
        }
    }
    serde_json::to_string(&account).expect("an account serialises")
}

fn between(haystack: &str, open: &str, close: &str) -> Option<String> {
    let start = haystack.find(open)? + open.len();
    let rest = haystack.get(start..)?;
    let end = rest.find(close)?;
    Some(rest.get(..end)?.to_owned())
}

/// The base58 an account id goes on the wire as.
pub fn wire(account: &[u8; 32]) -> String {
    bs58::encode(account).into_string()
}
