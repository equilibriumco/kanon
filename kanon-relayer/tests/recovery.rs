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

#[tokio::test]
async fn a_stop_during_the_back_off_does_not_wait_it_out() {
    // The back-off has to span the shutdown or this proves nothing. With the
    // 300 ms fixture the first delay is a handful of milliseconds and is long over
    // by any plausible stop, so the test passed whether or not the sleep could be
    // cancelled -- Copilot on #82. Here the first failure waits 800 ms and the stop
    // arrives in the middle of it.
    let dead = fake_gateway::dead_url().await;
    let relayer = Relayer::new(timed_config(
        std::slice::from_ref(&dead),
        1_000,
        Some((100, 800, 800)),
    ));

    let started = std::time::Instant::now();
    let outcome = relayer
        .run(async {
            // The first round fires at 1000 ms and fails at once; the back-off then
            // runs to ~1800 ms.
            tokio::time::sleep(Duration::from_millis(1_400)).await;
        })
        .await;
    let elapsed = started.elapsed();

    assert!(outcome.stopped_on_request);
    assert!(
        outcome.failures >= 1,
        "the round should have failed against a dead gateway"
    );
    assert!(
        elapsed < Duration::from_millis(1_700),
        "the stop took {elapsed:?}, so it waited out a back-off that ran to about 1800 ms"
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
