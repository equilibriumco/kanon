//! A gateway that misbehaves on purpose.
//!
//! Shared by the parallel-fetch suite and the recovery suite rather than written
//! twice, which is the `e2e/tests/support` idiom: included by path from each
//! test, so no library edge exists to drag these into anything shipped.

#![allow(dead_code)] // Each suite drives a different subset of the misbehaviour.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// A listener that answers every request the same way, after a delay.
///
/// Aborted on drop, explicitly: a `JoinHandle` that is merely dropped is
/// *detached*, not cancelled, so the listener and its responders would outlive
/// the fixture.
pub struct FakeGateway {
    pub url: String,
    task: tokio::task::JoinHandle<()>,
    served: Arc<AtomicUsize>,
}

impl Drop for FakeGateway {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeGateway {
    /// How many requests it has answered.
    pub fn served(&self) -> usize {
        self.served.load(Ordering::Relaxed)
    }
}

/// Answers `status` with `body` after `delay`, forever.
pub async fn fixed(status: u16, body: &'static str, delay: Duration) -> FakeGateway {
    spawn(move |_| (status, body.to_owned(), delay)).await
}

/// Fails for the first `failures` requests, then answers 200 with `body`.
///
/// The fault injection R4 asks for: a gateway that is down and then is not.
pub async fn recovering(failures: usize, body: &'static str) -> FakeGateway {
    spawn(move |served| {
        if served < failures {
            (503, "unavailable".to_owned(), Duration::ZERO)
        } else {
            (200, body.to_owned(), Duration::ZERO)
        }
    })
    .await
}

/// Answers `status` for the first `failures` requests, then 200 with `body`.
///
/// The status is the caller's, unlike [`recovering`]'s fixed 503, because a
/// provider-wide 403 that clears is a different claim from a gateway that was
/// briefly unavailable -- one is the blip that must not end the run, the other is
/// the outage the back-off is for.
pub async fn refusing_then_recovering(
    failures: usize,
    status: u16,
    body: &'static str,
) -> FakeGateway {
    spawn(move |served| {
        if served < failures {
            (status, "refused".to_owned(), Duration::ZERO)
        } else {
            (200, body.to_owned(), Duration::ZERO)
        }
    })
    .await
}

/// Answers 200 with `body` to a request carrying `x-api-key: <key>`, and 403
/// to any other, as `RedStone`'s authenticated gateways do.
pub async fn requiring_key(key: &'static str, body: &'static str) -> FakeGateway {
    spawn_seeing(move |_, request| {
        let sent = request.lines().any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("x-api-key") && value.trim() == key
            })
        });
        if sent {
            (200, body.to_owned(), Duration::ZERO)
        } else {
            (403, "Forbidden".to_owned(), Duration::ZERO)
        }
    })
    .await
}

/// A gateway with a body per `x-api-key`, answering 403 to any other key or
/// none, as `RedStone`'s does.
pub async fn by_key(answers: &'static [(&'static str, &'static str)]) -> FakeGateway {
    by_key_after(answers, &[]).await
}

/// As [`by_key`], with each key in `slow` answered only after its delay, so a
/// test can fix which key's answer arrives first.
pub async fn by_key_after(
    answers: &'static [(&'static str, &'static str)],
    slow: &'static [(&'static str, Duration)],
) -> FakeGateway {
    spawn_seeing(move |_, request| {
        let sent = request.lines().find_map(|line| {
            line.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("x-api-key"))
                .map(|(_, value)| value.trim().to_owned())
        });
        match answers
            .iter()
            .find(|(key, _)| Some(*key) == sent.as_deref())
        {
            Some((key, body)) => {
                let delay = slow
                    .iter()
                    .find(|(slow_key, _)| slow_key == key)
                    .map_or(Duration::ZERO, |(_, delay)| *delay);
                (200, (*body).to_owned(), delay)
            }
            None => (403, "Forbidden".to_owned(), Duration::ZERO),
        }
    })
    .await
}

/// A listener whose answer is decided per request by `decide`.
async fn spawn<F>(decide: F) -> FakeGateway
where
    F: Fn(usize) -> (u16, String, Duration) + Send + Sync + 'static,
{
    spawn_seeing(move |served, _| decide(served)).await
}

/// A listener whose answer is decided per request by `decide`, which also sees
/// the request's head.
async fn spawn_seeing<F>(decide: F) -> FakeGateway
where
    F: Fn(usize, &str) -> (u16, String, Duration) + Send + Sync + 'static,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    let served = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&served);

    // Connections are served on this task rather than spawned onto their own, so
    // aborting it takes the responders with it.
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut scratch = [0_u8; 4096];
            let read = socket.read(&mut scratch).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&scratch[..read]).into_owned();
            let seen = counter.fetch_add(1, Ordering::Relaxed);
            let (status, body, delay) = decide(seen, &request);
            tokio::time::sleep(delay).await;
            let reason = if status == 200 { "OK" } else { "Error" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });

    FakeGateway { url, task, served }
}

/// A port nothing listens on, which refuses every connection at once.
///
/// Bound and never listened on, and held for the rest of the test process.
/// A port bound and released was free for the next test to bind, and tests in
/// one binary run in parallel: a fake gateway serving real packages could be
/// handed it and answer, and a round meant to fail would succeed
/// (`a_stop_during_the_back_off_does_not_wait_it_out`, once in CI). Bound and
/// not listening is the version that does both: a listener that never accepts
/// would let the kernel complete the handshake into its backlog, and a round
/// against it would hang until its timeout rather than fail at once.
///
/// One port for every caller in a process, since all of them want the same
/// thing, and one socket held rather than one per call.
pub fn dead_url() -> String {
    static DEAD: OnceLock<String> = OnceLock::new();
    DEAD.get_or_init(|| {
        let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
        // What keeps the port ours: `SO_REUSEADDR` stays off, as `new_v4`
        // leaves it. Linux lets a second socket bind a port when both set it
        // and the holder is not listening -- which this one never is -- and
        // the other fixtures bind through `TcpListener`, which sets it. So
        // `socket.set_reuseaddr(true)` here would quietly bring back the flake
        // this fixture exists to prevent, and no test would fail to say so.
        socket
            .bind("127.0.0.1:0".parse().expect("an address"))
            .expect("a loopback port");
        let addr = socket.local_addr().expect("the bound address");
        // Leaked on purpose: closing it would release the port.
        std::mem::forget(socket);
        format!("http://{addr}")
    })
    .clone()
}

/// A listener that accepts and then never writes a response.
pub async fn mute() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            // Held rather than dropped: closing would be an error the client
            // reports at once, which is not the case under test.
            held.push(socket);
        }
    });
    url
}

/// Answers every request with `302` to `location`, as a gateway's host
/// redirecting elsewhere -- an open redirect, or a response it does not control.
pub async fn redirecting_to(location: String) -> FakeGateway {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    let served = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&served);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut scratch = [0_u8; 4096];
            let _ = socket.read(&mut scratch).await;
            counter.fetch_add(1, Ordering::Relaxed);
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    FakeGateway { url, task, served }
}

/// Answers 200 with a body of `bytes` bytes of JSON-looking padding.
pub async fn oversized(bytes: usize) -> FakeGateway {
    let body: &'static str =
        Box::leak(format!("{{\"pad\":\"{}\"}}", "x".repeat(bytes)).into_boxed_str());
    fixed(200, body, Duration::ZERO).await
}
