//! A sequencer that answers the one call `kanon query` makes.
//!
//! Modelled on `kanon-relayer/tests/support/fake_sequencer.rs`, which
//! @diogofriggo pointed at on #85: it already answers `getAccount` and already
//! models "the account has no data", which is most of what the exit codes turn
//! on. Not shared between the two crates, because they are separate workspaces
//! and a `#[path]` include across one is a dependency edge drawn in the dark.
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

/// What the fixture was asked for: the base58 account id of each `getAccount`.
pub type Asked = Arc<Mutex<Vec<String>>>;

pub struct FakeSequencer {
    pub url: String,
    asked: Asked,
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

/// How the fixture answers a `getAccount`.
#[derive(Debug, Clone)]
pub enum Answer {
    /// An account carrying these bytes as `data`.
    Data(Vec<u8>),
    /// An account with no data, which is what an unwritten one looks like.
    Empty,
    /// A JSON-RPC error, which is a sequencer that would not answer.
    Refusal,
}

/// Serves `answer` to every `getAccount`, on loopback, until dropped.
pub fn serving(answer: Answer) -> FakeSequencer {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel();
    let asked: Asked = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&asked);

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
                serve(socket, &answer, &record).await;
            }
        });
    });

    let url = ready_rx.recv().expect("the fixture bound a port");
    FakeSequencer {
        url,
        asked,
        stop: Some(stop_tx),
        thread: Some(thread),
    }
}

async fn serve(mut socket: tokio::net::TcpStream, answer: &Answer, record: &Asked) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let mut scratch = vec![0_u8; 8192];
    let read = socket.read(&mut scratch).await.unwrap_or(0);
    let request = String::from_utf8_lossy(&scratch[..read]).into_owned();

    if let Some(account) = between(&request, "\"params\":[\"", "\"") {
        record.lock().expect("no test panicked").push(account);
    }

    let body = match answer {
        Answer::Refusal => {
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no such account"}}"#
                .to_owned()
        }
        Answer::Empty => format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":{}}}"#,
            account_json(&[])
        ),
        Answer::Data(data) => format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":{}}}"#,
            account_json(data)
        ),
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
}

fn account_json(data: &[u8]) -> String {
    let bytes: Vec<String> = data.iter().map(ToString::to_string).collect();
    format!(
        r#"{{"program_owner":[0,0,0,0,0,0,0,0],"balance":0,"data":[{}],"nonce":0}}"#,
        bytes.join(",")
    )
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
