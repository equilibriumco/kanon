//! A RedStone DDL gateway that serves one canned body.
//!
//! `kanon submit` makes one GET and no retries, so this is one route and no
//! behaviour. What it is for is the two things a submission turns on: that the
//! body reaches `kanon_sdk::payload` at all, and that a body carrying nothing for
//! the feed asked for is a *true answer* rather than a fault.

#![allow(dead_code)] // Each test drives a different subset.

use std::sync::{Arc, Mutex};

pub struct FakeGateway {
    pub url: String,
    paths: Arc<Mutex<Vec<String>>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeGateway {
    /// Every path the gateway was asked for, in order.
    ///
    /// Empty means the binary never made a request, which is the assertion for
    /// an argument it should refuse before touching the network.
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

/// Serves `body` with `status` to every request, until dropped.
pub fn serving(status: u16, body: &'static str) -> FakeGateway {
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
                if let Some(line) = request.lines().next() {
                    if let Some(path) = line.split_whitespace().nth(1) {
                        record
                            .lock()
                            .expect("no test panicked")
                            .push(path.to_owned());
                    }
                }

                let response = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n\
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
