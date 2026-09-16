//! Clean shutdown and recovery from an outage (M4-08, R4).
//!
//! R4 asks that temporary upstream errors leave the daemon *recoverable, able to
//! push again once feeds return*. M4-05 built the policy; this drives it through
//! the running loop against gateways that really are down and then really do come
//! back.
//!
//! # Why there is no persistence to test
//!
//! Crash recovery here is a claim rather than a mechanism, and the claim is that
//! **the daemon holds nothing worth saving**. What is published lives on the
//! chain, so the comparison a trigger needs is a read rather than a memory. The
//! failure streak is worth nothing across a restart: a daemon coming back up
//! should try immediately, not resume somebody else's back-off. And the
//! configuration comes from a file.
//!
//! So a restart recovers by starting. The tests below state that as a property --
//! two runs are independent, and the second does not inherit the first's streak
//! -- because it is the kind of claim that quietly stops being true the moment
//! somebody adds a cache.

#[path = "support/fake_gateway.rs"]
mod fake_gateway;

use std::time::Duration;

use kanon_relayer::{Relayer, RelayerConfig};

/// A real gateway response, so a recovered round reaches the per-feed
/// reconstruction rather than stopping at an empty object.
const SERVED: &str = include_str!("fixtures/gateway-latest.json");

/// A configuration whose derived timeout and back-off both fit inside a heartbeat
/// short enough to test with.
fn config(gateways: &[String]) -> RelayerConfig {
    timed_config(gateways, 300, None)
}

/// A configuration with an explicit heartbeat and, optionally, an explicit
/// back-off -- needed when a test has to observe the back-off itself rather than
/// the heartbeat.
fn timed_config(
    gateways: &[String],
    heartbeat_ms: u64,
    retry: Option<(u64, u64, u64)>,
) -> RelayerConfig {
    let list = gateways
        .iter()
        .map(|url| format!("{url:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let (timeout_line, retry_section) = match retry {
        Some((timeout_ms, base_ms, max_ms)) => (
            format!("timeout_ms = {timeout_ms}"),
            format!("\n[retry]\nbase_ms = {base_ms}\nmax_ms = {max_ms}\n"),
        ),
        None => (String::new(), String::new()),
    };
    let text = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = [{list}]
{timeout_line}

[chain]
sequencer_url = "https://testnet.lez.logos.co"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {heartbeat_ms}
deviation_bps = 50

[[feed]]
id = "BTC"
{retry_section}
"#
    );
    RelayerConfig::parse(&text).expect("the fixture config is valid")
}

#[tokio::test]
async fn a_stop_during_a_fetch_does_not_wait_for_the_gateway() {
    // The half of clean shutdown the skeleton could not have: with nothing in
    // flight there was nothing to abandon. A fetch may take as long as the
    // timeout, and an operator who asked a daemon to stop should not wait out a
    // gateway.
    let glacial = fake_gateway::fixed(200, "{}", Duration::from_secs(30)).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&glacial.url)));

    let started = std::time::Instant::now();
    let outcome = relayer
        .run(async {
            // Long enough for the first round to be in flight, far short of the
            // gateway.
            tokio::time::sleep(Duration::from_millis(400)).await;
        })
        .await;
    let elapsed = started.elapsed();

    assert!(
        outcome.stopped_on_request,
        "the loop stopped for another reason"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "the stop took {elapsed:?}, so it waited on a gateway mid-round"
    );
}

/// A body that parses and whose every package is permanently unusable.
///
/// The signature is well-formed base64 of the right length and the signer address
/// is well-formed hex, so reconstruction gets as far as recovering a signer and
/// finding it does not match -- `NoCandidateVerifies`, which
/// `reject::Reason::is_transient` declares permanent.
const UNVERIFIABLE: &str = r#"{"BTC":[{"timestampMilliseconds":1758000000000,
"signature":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB",
"signerAddress":"0x0000000000000000000000000000000000000001",
"dataPoints":[{"dataFeedId":"BTC","value":77756.79}]}]}"#;

#[tokio::test]
async fn a_service_serving_only_unusable_packages_is_not_treated_as_weather() {
    // The round marked itself transient whenever no gateway served anything
    // usable, whatever the reason -- so a service whose every package fails
    // verification was retried politely forever, against a taxonomy that declares
    // exactly that reason permanent. Nothing would ever have cleared it and
    // nothing would ever have paged. Copilot on #82.
    let bad = fake_gateway::fixed(200, UNVERIFIABLE, Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&bad.url)));

    // A stop that never comes: the daemon has to end this itself. Wrapped in a
    // timeout so that a regression *fails* rather than hanging -- an unbounded
    // `pending()` here would leave the suite spinning forever against the very
    // forever-retry this test exists to rule out.
    let outcome = tokio::time::timeout(Duration::from_secs(5), relayer.run(std::future::pending()))
        .await
        .expect("the daemon stops itself on a permanent fault rather than retrying forever");

    assert!(
        !outcome.stopped_on_request,
        "the daemon stopped itself, which is what a permanent fault must do"
    );
    assert!(
        outcome.failures >= 1,
        "the round failed before the daemon gave up"
    );
}

#[tokio::test]
async fn a_data_gap_is_still_weather_even_though_no_feed_was_served() {
    // The other half, and the reason the old blanket `transient: true` was there
    // at all. An empty body carries no rejection reason, so nothing says the
    // gateway is broken -- a feed may simply not be served this minute, and a
    // daemon that took itself down over a data gap is worse than one that waits.
    let empty = fake_gateway::fixed(200, "{}", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&empty.url)));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(400)).await })
        .await;

    assert!(
        outcome.stopped_on_request,
        "an empty body is weather, so the daemon should still have been running \
         when the stop arrived"
    );
    assert!(outcome.failures >= 1, "the round still produced nothing");
}

#[tokio::test]
async fn the_fallback_through_disqualified_gateways_shares_one_timeout() {
    // Each disqualified gateway sends the round around again, and every pass used
    // to start a fresh full timeout -- so N unusable-but-slow gateways cost N
    // times the budget, while validation reserves exactly one and the heartbeat is
    // sized against that. A round that outlasts its heartbeat postpones the very
    // recovery the back-off exists to schedule. Copilot on #82.
    //
    // Two gateways, each answering a parseable but useless body after 200 ms,
    // against a 300 ms timeout. Shared: the first pass spends 200 ms, the second
    // has 100 ms left and times out, so the round ends at about 300 ms. Per pass:
    // the second gateway answers at 200 ms too and the round ends at about 400 ms.
    let slow_a = fake_gateway::fixed(200, "{}", Duration::from_millis(200)).await;
    let slow_b = fake_gateway::fixed(200, "{}", Duration::from_millis(200)).await;
    let relayer = Relayer::new(timed_config(
        &[slow_a.url.clone(), slow_b.url.clone()],
        2_000,
        Some((300, 10, 50)),
    ));

    let started = std::time::Instant::now();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(1_500)).await })
        .await;
    let elapsed_per_round = started.elapsed() / outcome.failures.max(1);

    assert!(
        outcome.failures >= 1,
        "neither gateway served anything usable, so every round failed"
    );
    assert!(
        elapsed_per_round < Duration::from_millis(380),
        "a round took {elapsed_per_round:?}, so each disqualified gateway bought \
         itself a fresh timeout instead of sharing the round's"
    );
}

#[tokio::test]
async fn the_wallet_read_and_the_round_share_a_tick_rather_than_queueing() {
    // Both are bounded by `fetch_timeout`, and validation reserves one of it
    // inside the heartbeat -- not two. Run one after the other, a slow sequencer
    // and a slow gateway spend the budget twice and the tick outlasts the
    // heartbeat it belongs to. Copilot on #82. They share no state, so they run
    // together and the tick costs the longer rather than the sum.
    let mute_sequencer = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let sequencer_url = format!(
        "http://{}",
        mute_sequencer.local_addr().expect("the bound address")
    );
    let held = tokio::spawn(async move {
        // Accepted and never answered, so the read runs to its whole timeout.
        let mut sockets = Vec::new();
        while let Ok((socket, _)) = mute_sequencer.accept().await {
            sockets.push(socket);
        }
    });

    let gateway = fake_gateway::fixed(200, SERVED, Duration::from_millis(250)).await;
    let text = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["{}"]
timeout_ms = 300

[chain]
sequencer_url = "{sequencer_url}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 5000
deviation_bps = 50

[retry]
base_ms = 10
max_ms = 50

[wallet]
account = "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392"
warn_below = 1000
critical_below = 100

[[feed]]
id = "BTC"
"#,
        gateway.url
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    // The stop lands between the two possible completions, which is what makes
    // this a measurement rather than a stopwatch on `run` -- `run` returns when
    // the stop fires, whenever that is. Together the tick completes at about
    // 300 ms, the longer of the read and the round, and is counted. In sequence
    // it completes at about 550 ms, so at 400 ms it is still running, is
    // abandoned, and is not counted.
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(400)).await })
        .await;
    held.abort();

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.ticks, 1,
        "no tick completed inside 400 ms, so the 300 ms wallet read and the 250 ms \
         round ran one after the other instead of together"
    );
}

#[tokio::test]
async fn a_stop_during_the_back_off_does_not_wait_it_out() {
    // The back-off has to span the shutdown or this proves nothing. With the
    // 300 ms fixture the first delay is a handful of milliseconds and is long over
    // by any plausible stop, so the test passed whether or not the sleep could be
    // cancelled -- Copilot on #82.
    //
    // The timing is built from the loop as it now runs, not as it used to. The
    // first attempt is immediate, so the round against a dead port fails at once,
    // near t=0, and the back-off starts there rather than after a heartbeat --
    // the second correction Copilot made on #82, against a comment that still
    // described the old lifecycle. A five-second first delay, jittered down to no
    // less than 3750 ms, means a stop at 200 ms is inside it by construction
    // rather than by arithmetic.
    let dead = fake_gateway::dead_url().await;
    let relayer = Relayer::new(timed_config(
        std::slice::from_ref(&dead),
        6_000,
        Some((100, 5_000, 5_000)),
    ));

    let started = std::time::Instant::now();
    let outcome = relayer
        .run(async {
            tokio::time::sleep(Duration::from_millis(200)).await;
        })
        .await;
    let elapsed = started.elapsed();

    assert!(outcome.stopped_on_request);
    assert!(
        outcome.failures >= 1,
        "the round should have failed against a dead gateway"
    );
    assert!(
        elapsed < Duration::from_millis(1_000),
        "the stop took {elapsed:?}, so it waited out a back-off of at least 3750 ms \
         instead of being honoured during it"
    );
}

#[tokio::test]
async fn an_outage_is_retried_and_a_recovery_clears_the_streak() {
    // Fault injection, and R4's actual sentence: the gateway is down for the
    // first two requests and then is not, and the daemon has to come back.
    let gateway = fake_gateway::recovering(2, SERVED).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&gateway.url)));

    let outcome = relayer
        .run(async {
            tokio::time::sleep(Duration::from_millis(1_500)).await;
        })
        .await;

    assert!(outcome.stopped_on_request);
    assert!(
        gateway.served() >= 3,
        "the daemon gave up after {} requests instead of retrying through the outage",
        gateway.served()
    );
    assert_eq!(
        outcome.failures, 0,
        "a round succeeded after the outage, so the streak must be clear -- a daemon that \
         backs off correctly but never resets comes back slower and slower across a week \
         of brief blips"
    );
    // The body is a real gateway response, so the recovered round has to have
    // reached the per-feed reconstruction. With an empty object it would have
    // cleared the streak on data that never arrived, which is the second thing
    // Copilot caught on #82.
    assert!(
        outcome.ticks >= 3,
        "expected at least the two failures and the recovery, saw {} ticks",
        outcome.ticks
    );
}

#[tokio::test]
async fn a_restart_inherits_nothing_from_the_run_before_it() {
    // The crash-recovery claim, stated as a property: nothing is persisted, so a
    // second run starts from zero and tries immediately rather than resuming
    // someone else's back-off.
    //
    // The second run has to reach an attempt, or the assertion is vacuous --
    // `failures` would be zero simply because nothing had happened yet. Copilot
    // on #82.
    let dead = fake_gateway::dead_url().await;
    let config = timed_config(std::slice::from_ref(&dead), 400, Some((100, 200, 200)));

    let first = Relayer::new(config.clone())
        .run(async { tokio::time::sleep(Duration::from_millis(1_500)).await })
        .await;
    assert!(
        first.failures >= 3,
        "the first run should have built a streak, saw {}",
        first.failures
    );

    // Long enough for exactly one round and no more: the first attempt is
    // immediate, and the next would follow the 200 ms back-off.
    let second = Relayer::new(config)
        .run(async { tokio::time::sleep(Duration::from_millis(120)).await })
        .await;
    assert_eq!(
        second.ticks, 1,
        "the second run should have reached exactly one round, or this proves nothing"
    );
    assert_eq!(
        second.failures, 1,
        "a restart resumed the previous run's streak instead of starting over"
    );
}

#[tokio::test]
async fn one_gateway_serving_nonsense_does_not_defeat_the_others() {
    // A gateway that answers 200 with something unreadable wins the race and
    // cancels the rest, so before this it failed the round on its own -- one
    // broken gateway defeating the redundancy the parallel fetch exists for.
    // Copilot on #82. The good one is deliberately slower, so the broken one wins.
    let broken = fake_gateway::fixed(200, "not json", Duration::ZERO).await;
    let good = fake_gateway::fixed(200, SERVED, Duration::from_millis(30)).await;

    let relayer = Relayer::new(config(&[broken.url.clone(), good.url.clone()]));
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(700)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.failures, 0,
        "the round fell back to the healthy gateway, so nothing should have failed"
    );
    assert!(
        broken.served() > 0 && good.served() > 0,
        "both should have been asked: broken {}, good {}",
        broken.served(),
        good.served()
    );
}

#[tokio::test]
async fn a_round_that_assesses_nothing_is_not_a_recovery() {
    // An empty object is a successful HTTP request that produced no price.
    // Counting it as a good round clears an outage streak on data that never
    // arrived -- missing data masquerading as recovery. Copilot on #82.
    let empty = fake_gateway::fixed(200, "{}", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&empty.url)));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(900)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert!(
        outcome.failures >= 1,
        "a round that assessed no configured feed must not clear the streak"
    );
}

#[tokio::test]
async fn a_failure_no_retry_can_clear_stops_the_daemon() {
    // A 404 is a wrong URL or a revoked credential: retrying it politely forever
    // generates traffic, never recovers, and never tells a supervisor anything.
    // Stopping is what surfaces it -- the exit is non-zero and an operator sees a
    // daemon that will not start, rather than one quietly publishing nothing.
    // Copilot on #82.
    let refusing = fake_gateway::fixed(404, "no such service", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&refusing.url)));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_secs(5)).await })
        .await;

    assert!(
        !outcome.stopped_on_request,
        "a permanently failing round should end the run rather than wait for a stop"
    );
    assert!(
        refusing.served() < 5,
        "it kept retrying a permanent failure: {} requests",
        refusing.served()
    );
}
