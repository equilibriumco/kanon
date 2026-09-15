//! The daemon's lifecycle: it ticks on the heartbeat, and it stops when asked.
//!
//! Worth testing at the skeleton rather than after the relaying works, because
//! "clean shutdown" (M4-08) is a property of the loop's *shape*. A loop that only
//! checks for a stop between ticks cannot be made prompt later without rewriting
//! it, and at a fifteen-minute heartbeat that is the difference between a clean
//! restart and an operator reaching for `kill -9`.
//!
//! Time is paused, so these assert the loop's behaviour rather than the clock's.

use kanon_relayer::{Relayer, RelayerConfig};

fn relayer(heartbeat_ms: u64) -> Relayer {
    let text = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["https://oracle-gateway-1.a.redstone.finance"]
# Smaller than every heartbeat these tests use, because the daemon refuses a
# timeout that could outlast the round it is for -- including the one-second
# heartbeat below, which the 30s default would fail.
timeout_ms = 100

[chain]
sequencer_url = "https://testnet.lez.logos.co"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {heartbeat_ms}
deviation_bps = 50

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

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_stop_during_the_wait_is_honoured_without_waiting_out_the_heartbeat() {
    // A whole day of heartbeat: if the loop only noticed the stop between ticks,
    // this test would hang rather than fail, which is why the heartbeat is absurd.
    let relayer = relayer(86_400_000);

    let outcome = relayer.run(std::future::ready(())).await;

    assert!(
        outcome.stopped_on_request,
        "the loop stopped for some reason other than being asked to"
    );
    assert_eq!(
        outcome.ticks, 0,
        "nothing should have ticked: the stop was already pending when the loop started"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_loop_ticks_on_the_heartbeat_and_not_before() {
    let relayer = relayer(1_000);

    // Stops after three heartbeats have elapsed. The sleep is what advances the
    // paused clock, so this is the loop's own cadence and not a wall-clock race.
    let outcome = relayer
        .run(async {
            tokio::time::sleep(std::time::Duration::from_millis(3_500)).await;
        })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.ticks, 3,
        "three heartbeats elapsed, so three ticks: an immediate first tick would \
         make this four and would mean the daemon republishes the instant it starts"
    );
}
