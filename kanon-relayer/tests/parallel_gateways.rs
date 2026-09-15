//! The parallel fetch, against sockets rather than a mock.
//!
//! Each fake gateway is a real listener on loopback that can be slow, can answer
//! 503, or can refuse to exist at all. Mocking `reqwest` would test that the code
//! calls the functions it calls; this tests what happens when a gateway behaves
//! the way gateways actually misbehave.

use std::time::Duration;

use kanon_relayer::gateway;

/// Short, because these gateways are on loopback and the point of each test is
/// what happens before the timeout rather than the timeout itself.
const TIMEOUT: Duration = Duration::from_secs(2);
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// A listener that answers every request the same way, after a delay.
///
/// Returned with its URL. The task is aborted when the handle drops, so a test
/// that finishes early does not leave a server behind.
struct FakeGateway {
    url: String,
    _task: tokio::task::JoinHandle<()>,
}

async fn fake_gateway(status: u16, body: &'static str, delay: Duration) -> FakeGateway {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );

    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                // Read the request head; the body is irrelevant to a GET.
                let mut scratch = [0_u8; 1024];
                let _ = socket.read(&mut scratch).await;
                tokio::time::sleep(delay).await;
                let reason = if status == 200 { "OK" } else { "Error" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });

    FakeGateway { url, _task: task }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .build()
        .expect("a client with default settings")
}

#[tokio::test]
async fn the_first_gateway_to_answer_wins_whatever_its_position_in_the_list() {
    let slow = fake_gateway(200, "slow", Duration::from_millis(400)).await;
    let quick = fake_gateway(200, "quick", Duration::from_millis(0)).await;

    // The slow one is listed first, so a sequential fetch would return "slow".
    let gateways = vec![slow.url.clone(), quick.url.clone()];
    let answered = gateway::fetch_first_success(&client(), &gateways, "svc", TIMEOUT)
        .await
        .expect("one of the two answers");

    assert_eq!(
        answered.body, "quick",
        "the fetch waited for the first gateway in the list instead of the first to answer"
    );
    assert_eq!(answered.gateway, quick.url, "the winner should be named");
}

#[tokio::test]
async fn a_gateway_that_fails_fast_does_not_beat_one_that_succeeds_slowly() {
    // The failure mode first-success exists to prevent: the fastest broken
    // gateway would otherwise win every round, forever.
    let broken = fake_gateway(503, "unavailable", Duration::from_millis(0)).await;
    let working = fake_gateway(200, "packages", Duration::from_millis(150)).await;

    let gateways = vec![broken.url.clone(), working.url.clone()];
    let answered = gateway::fetch_first_success(&client(), &gateways, "svc", TIMEOUT)
        .await
        .expect("the working gateway answers");

    assert_eq!(answered.body, "packages");
    assert_eq!(answered.gateway, working.url);
}

#[tokio::test]
async fn when_every_gateway_fails_each_failure_is_reported() {
    let broken = fake_gateway(503, "nope", Duration::from_millis(0)).await;
    // Nothing is listening here: a port that was bound and released.
    let dead = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a loopback port");
        let addr = listener.local_addr().expect("the bound address");
        drop(listener);
        format!("http://{addr}")
    };

    let gateways = vec![broken.url.clone(), dead.clone()];
    let failures = gateway::fetch_first_success(&client(), &gateways, "svc", TIMEOUT)
        .await
        .expect_err("no gateway could answer");

    assert_eq!(
        failures.len(),
        2,
        "both failures should be reported, not just the last: 'which gateways are down' is \
         the question, and one name is not the answer"
    );
    let reported = failures
        .iter()
        .map(std::string::ToString::to_string)
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(
        reported.contains(&broken.url) && reported.contains(&dead),
        "each failure should name its gateway; got {reported}"
    );
}

#[tokio::test]
async fn a_win_does_not_wait_for_the_losers() {
    // The bandwidth argument, as a timing property. The gateway answers with
    // every feed it serves -- about 1.8 MB -- so a fetch that waited for the
    // stragglers would pay for all of them every round.
    let quick = fake_gateway(200, "quick", Duration::from_millis(0)).await;
    let glacial = fake_gateway(200, "glacial", Duration::from_secs(30)).await;

    let gateways = vec![glacial.url.clone(), quick.url.clone()];
    let started = std::time::Instant::now();
    let answered = gateway::fetch_first_success(&client(), &gateways, "svc", TIMEOUT)
        .await
        .expect("the quick gateway answers");
    let elapsed = started.elapsed();

    assert_eq!(answered.body, "quick");
    assert!(
        elapsed < Duration::from_secs(5),
        "the fetch took {elapsed:?}, so it waited on a gateway it had already beaten"
    );
}

#[tokio::test]
async fn a_gateway_that_accepts_and_never_answers_cannot_hold_the_round_open() {
    // @diogofriggo on #77. reqwest applies no timeout of its own, and
    // `fetch_first_success` drains every task before reporting failure -- so one
    // gateway that accepts the connection and then goes quiet hangs the whole
    // round, even when the others have already failed. A hung round is worse than
    // a failed one: the daemon looks alive, the heartbeat never fires, and nothing
    // says why.
    //
    // Both gateways here accept and then say nothing. Without a timeout this test
    // does not fail, it hangs.
    let mute_one = mute_gateway().await;
    let mute_two = mute_gateway().await;

    let started = std::time::Instant::now();
    let failures = gateway::fetch_first_success(
        &client(),
        &[mute_one.clone(), mute_two.clone()],
        "svc",
        Duration::from_millis(250),
    )
    .await
    .expect_err("a gateway that never answers is not a success");

    assert_eq!(failures.len(), 2, "both mute gateways should be reported");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the fetch ran for {:?}, so the timeout did not bound it",
        started.elapsed()
    );
}

/// A listener that accepts connections and then never writes a response.
async fn mute_gateway() -> String {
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
            // Held rather than dropped: closing the socket would be an error the
            // client reports at once, which is not the case under test.
            held.push(socket);
        }
    });
    url
}
