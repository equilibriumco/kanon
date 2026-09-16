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

/// A configuration whose derived timeout and back-off both fit inside a heartbeat
/// short enough to test with.
fn config(gateways: &[String]) -> RelayerConfig {
    let list = gateways
        .iter()
        .map(|url| format!("{url:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let text = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = [{list}]

[chain]
sequencer_url = "https://testnet.lez.logos.co"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 300
deviation_bps = 50

[[feed]]
id = "BTC"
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
    // A failed round is followed by a wait that reaches a minute at the ceiling.
    // Sleeping through it on the way to a shutdown is the difference between a
    // clean restart and an operator reaching for kill -9.
    let dead = fake_gateway::dead_url().await;
    let relayer = Relayer::new(config(&[dead]));

    let started = std::time::Instant::now();
    let outcome = relayer
        .run(async {
            // After the first round has failed and the back-off has begun.
            tokio::time::sleep(Duration::from_millis(400)).await;
        })
        .await;

    assert!(outcome.stopped_on_request);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the stop waited out the back-off"
    );
    assert!(
        outcome.failures >= 1,
        "the round should have failed against a dead gateway"
    );
}

#[tokio::test]
async fn an_outage_is_retried_and_a_recovery_clears_the_streak() {
    // Fault injection, and R4's actual sentence: the gateway is down for the
    // first two requests and then is not, and the daemon has to come back.
    let gateway = fake_gateway::recovering(2, "{}").await;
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
}

#[tokio::test]
async fn a_restart_inherits_nothing_from_the_run_before_it() {
    // The crash-recovery claim, stated as a property. Nothing is persisted, so a
    // second run starts from zero -- and a daemon coming back up tries
    // immediately rather than resuming someone else's back-off.
    let dead = fake_gateway::dead_url().await;
    let config = config(&[dead]);

    let first = Relayer::new(config.clone())
        .run(async { tokio::time::sleep(Duration::from_millis(700)).await })
        .await;
    assert!(
        first.failures >= 1,
        "the first run should have failed rounds"
    );

    let second = Relayer::new(config)
        .run(async { tokio::time::sleep(Duration::from_millis(50)).await })
        .await;
    assert_eq!(
        second.failures, 0,
        "the second run inherited a streak from the first, which means something was kept \
         that the restart claim says is not"
    );
}
