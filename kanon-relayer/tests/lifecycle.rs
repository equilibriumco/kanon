//! The daemon's lifecycle: it ticks on the heartbeat, and it stops when asked.
//!
//! Worth testing at the skeleton rather than after the relaying works, because
//! "clean shutdown" (M4-08) is a property of the loop's *shape*. A loop that only
//! checks for a stop between ticks cannot be made prompt later without rewriting
//! it, and at a fifteen-minute heartbeat that is the difference between a clean
//! restart and an operator reaching for `kill -9`.
//!
//! Time is paused, so these assert the loop's behaviour rather than the clock's.

#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use kanon_relayer::{Relayer, RelayerConfig};

/// A real gateway response, so a round can succeed and the heartbeat can be what
/// paces the loop.
const SERVED: &str = include_str!("fixtures/gateway-latest.json");

fn relayer(heartbeat_ms: u64, gateways: &[String], sequencer: &str) -> Relayer {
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
# Smaller than every heartbeat these tests use, because the daemon refuses a
# timeout that could outlast the round it is for -- including the one-second
# heartbeat below, which the 30s default would fail.
timeout_ms = 100

[chain]
sequencer_url = "{sequencer}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {heartbeat_ms}
deviation_bps = 50
# Equal to the heartbeat, so these tests measure one interval rather than two.
# What paces the loop is the poll; the heartbeat only decides when a price is
# due. Their separation is `the_loop_polls_faster_than_it_publishes`.
poll_ms = {heartbeat_ms}

# Below every heartbeat these tests use, for the same reason `timeout_ms` is: the
# daemon refuses a back-off ceiling that could swallow a round, and the defaults
# are sized for a realistic heartbeat rather than a one-second one.
[retry]
base_ms = 10
max_ms = 50

[[feed]]
id = "BTC"
"#
    );
    Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"))
}

/// A relayer whose timeout leaves room for a deliberately slow gateway.
fn slow_relayer(
    heartbeat_ms: u64,
    timeout_ms: u64,
    gateways: &[String],
    sequencer: &str,
) -> Relayer {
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
timeout_ms = {timeout_ms}

[chain]
sequencer_url = "{sequencer}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {heartbeat_ms}
deviation_bps = 50
# Equal to the heartbeat, so these tests measure one interval rather than two.
# What paces the loop is the poll; the heartbeat only decides when a price is
# due. Their separation is `the_loop_polls_faster_than_it_publishes`.
poll_ms = {heartbeat_ms}

[retry]
base_ms = 5
max_ms = 40

[[feed]]
id = "BTC"
"#
    );
    Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"))
}

#[tokio::test]
async fn the_heartbeat_does_not_grow_by_the_time_a_round_takes() {
    // The interval was set from the round's *completion*, so every round's own
    // duration was added to it: a 150 ms round on a 300 ms heartbeat publishes
    // every 450 ms and drifts further with each one, against a heartbeat
    // documented as the longest a feed may go without a submission. Copilot on
    // #82.
    //
    // The gateway is slow on purpose, because that is the whole difference.
    // Anchored to the deadline, rounds complete at 150, 450, 750 and 1050 ms --
    // four inside the window. Anchored to completion they fall at 150, 600 and
    // 1050 ms, and only three fit. A fast gateway cannot tell the two apart,
    // which is why the existing cadence test could not have caught this.
    let gateway = fake_gateway::fixed(200, SERVED, std::time::Duration::from_millis(150)).await;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let relayer = slow_relayer(300, 250, std::slice::from_ref(&gateway.url), &chain.url);

    let outcome = relayer
        .run(async {
            // Anchored, completions fall at 150, 450, 750 and 1050 ms and the
            // fifth at 1350. Drifting, they fall at 150, 600, 1050 and 1500. So
            // exactly four versus exactly three holds for any `T` in
            // [1050, 1350), and 1200 ms is its midpoint -- 150 ms of slack either
            // way, which is the most this comparison can be given.
            tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
        })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.failures, 0,
        "the gateway answered every time, so nothing failed"
    );
    assert_eq!(
        outcome.ticks, 4,
        "three ticks means the heartbeat grew by the round's own duration"
    );
}

/// A relayer that looks more often than it publishes.
fn polling_relayer(
    heartbeat_ms: u64,
    poll_ms: u64,
    gateways: &[String],
    sequencer: &str,
) -> Relayer {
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
timeout_ms = 60

[chain]
sequencer_url = "{sequencer}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {heartbeat_ms}
deviation_bps = 50
poll_ms = {poll_ms}

[retry]
base_ms = 5
max_ms = 20

[[feed]]
id = "BTC"
"#
    );
    Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"))
}

#[tokio::test]
async fn the_loop_polls_faster_than_it_publishes() {
    // The whole of why `poll_ms` exists. Until it did, the loop looked once a
    // heartbeat -- so by the time it looked, `elapsed >= heartbeat` was always
    // true and `decide` returned `Heartbeat` before it ever examined the price
    // move. `deviation_bps` was configuration the code could not act on.
    //
    // A ten-second heartbeat with a 150 ms poll: inside one second the loop must
    // have looked several times, and cannot have been paced by the heartbeat.
    let gateway = fake_gateway::fixed(200, SERVED, std::time::Duration::ZERO).await;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let relayer = polling_relayer(10_000, 150, std::slice::from_ref(&gateway.url), &chain.url);

    let outcome = relayer
        .run(async {
            tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
        })
        .await;

    assert!(outcome.stopped_on_request);
    assert!(
        outcome.ticks >= 5,
        "only {} rounds in a second at a 150 ms poll, so the loop is still paced \
         by the 10 s heartbeat and a price move cannot be noticed between \
         publications",
        outcome.ticks
    );
    assert_eq!(
        outcome.failures, 0,
        "the gateway answered every time, so nothing failed"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_stop_during_the_wait_is_honoured_without_waiting_out_the_heartbeat() {
    // A whole day of heartbeat: if the loop only noticed the stop between ticks,
    // this test would hang rather than fail, which is why the heartbeat is absurd.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let relayer = relayer(
        86_400_000,
        &["https://oracle-gateway-1.a.redstone.finance".to_owned()],
        &chain.url,
    );

    let outcome = relayer.run(std::future::ready(())).await;

    assert!(
        outcome.stopped_on_request,
        "the loop stopped for some reason other than being asked to"
    );
    // No longer "nothing ticked": since Copilot's finding on #82 the first attempt
    // is immediate, because a daemon that waited a heartbeat would be silent for
    // fifteen minutes after a crash on F7's. At most one round can have started
    // before a stop that was already pending.
    assert!(
        outcome.ticks <= 1,
        "a day-long heartbeat cannot have produced {} rounds",
        outcome.ticks
    );
}

#[tokio::test]
async fn a_round_that_succeeds_is_followed_by_the_heartbeat_and_not_sooner() {
    // Against a gateway that answers, the heartbeat is what paces the loop. It is
    // deliberately *not* what paces a failing one: since Copilot's finding on #82
    // a failed round sets the next attempt from the back-off, so this test needs a
    // gateway that works or it would be measuring the retry delay instead.
    let gateway = fake_gateway::fixed(200, SERVED, std::time::Duration::ZERO).await;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let relayer = relayer(300, std::slice::from_ref(&gateway.url), &chain.url);

    let outcome = relayer
        .run(async {
            // The window, written down rather than guessed, because
            // @diogofriggo flagged these on #82 as the tests that flake first.
            //
            // Attempts are now anchored to the deadline that fired, so with a
            // round costing `r` the fourth completes at `900 + r` and the fifth
            // at `1200 + r`. Exactly four needs `900 + r <= T < 1200 + r`. The
            // widest safe `T` is the one furthest from both bounds for a round
            // that could take anything from nothing to most of the timeout: at
            // 1100 ms this holds for every `r` up to 200 ms, against a round that
            // is a loopback fetch and one reconstruction of a two-feed fixture.
            //
            // It was 1190 ms, which was right for the *drifting* schedule this
            // PR replaced and left only about 10 ms of headroom under the
            // anchored one. That is the kind of arithmetic that silently stops
            // matching when the thing it describes changes.
            tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.ticks, 4,
        "one round at startup and then one per heartbeat: at 0, 300, 600 and 900 ms. \
         Three would mean the first was deferred, which is the fifteen minutes of silence \
         after a crash that Copilot flagged on #82"
    );
    assert_eq!(
        outcome.failures, 0,
        "the gateway answered, so nothing failed"
    );
}
