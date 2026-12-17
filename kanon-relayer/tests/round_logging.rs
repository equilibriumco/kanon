//! A round really logs what went wrong, through the loop rather than beside it.
//!
//! `reject.rs` tests the loggers themselves: that a rejection carries its
//! gateway, its feed and a stable reason. What it cannot show is that the loop
//! calls them. Delete the `reject::log_fetch_failures` call from the round and
//! every test there stays green -- and F8's structured logging would be a
//! taxonomy nobody emits. These drive one real round each, through
//! `run_observed`, and assert on what the round logged.
//!
//! One test per call site, because the two are reached by different failures:
//! a fetch that fails outright, and a fetch that succeeds with a package the
//! signature does not cover.

#[path = "support/capture.rs"]
mod capture;
#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use std::time::Duration;

use kanon_relayer::{Relayer, RelayerConfig};

const SERVED: &str = include_str!("fixtures/gateway-latest.json");

fn relayer(gateway: &str, sequencer: &str) -> Relayer {
    let text = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["{gateway}"]
timeout_ms = 100

[chain]
sequencer_url = "{sequencer}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 300
deviation_bps = 50
poll_ms = 300

[retry]
base_ms = 10
max_ms = 50

[[feed]]
id = "BTC"
"#
    );
    Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"))
}

/// Runs exactly one round: the observer ends the run after the first.
async fn one_round(relayer: &Relayer) {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let mut stop = Some(stop);
    let outcome = relayer
        .run_observed(
            async {
                let _ = stopped.await;
            },
            move |_| {
                if let Some(stop) = stop.take() {
                    let _ = stop.send(());
                }
            },
        )
        .await;
    assert_eq!(outcome.ticks, 1, "one round, then the stop: {outcome:?}");
}

// Current-thread, because the capture's guard is per-thread: every poll of the
// round has to happen on the thread that installed it.
#[tokio::test(flavor = "current_thread")]
async fn a_round_whose_gateway_is_down_logs_why_with_the_gateway_in_its_own_field() {
    let dead = fake_gateway::dead_url();
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let relayer = relayer(&dead, &chain.url);

    let capture = capture::Capture::start();
    one_round(&relayer).await;

    let event = capture.reason("gateway_unreachable");
    assert_eq!(event.field("gateway"), Some(dead.as_str()), "{event:#?}");
    assert_eq!(event.field("transient"), Some("true"), "{event:#?}");
    // Warn, not info: a pipeline filtered to warning and above is most of them,
    // and a gateway going down is exactly what it is filtered for.
    assert_eq!(event.level, tracing::Level::WARN, "{event:#?}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_round_that_drops_a_package_logs_the_package_its_feed_and_its_gateway() {
    // BTC's first value moved out of reach of every candidate, as in
    // `gateway.rs`: that package drops, the other four still reconstruct, so the
    // round goes on with a winner -- and the drop has to be logged against it.
    let tampered: &'static str = Box::leak(
        SERVED
            .replacen("\"value\":", "\"value\": 1.0, \"ignored\":", 1)
            .into_boxed_str(),
    );
    let gateway = fake_gateway::fixed(200, tampered, Duration::ZERO).await;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let relayer = relayer(&gateway.url, &chain.url);

    let capture = capture::Capture::start();
    one_round(&relayer).await;

    let event = capture.reason("package_unverifiable");
    assert_eq!(
        event.field("gateway"),
        Some(gateway.url.as_str()),
        "{event:#?}"
    );
    assert_eq!(event.field("feed"), Some("BTC"), "{event:#?}");
}

#[test]
fn only_a_401_or_403_without_a_key_is_told_to_add_one() {
    // A 302 is refused too, through the 1xx/3xx arm, and a captive portal
    // redirecting an unkeyed request is not a missing key: telling the operator
    // to add an api_key_file sends them the wrong way. @diogofriggo on #145.
    let capture = capture::Capture::start();
    let failed = |status| kanon_relayer::gateway::RoundFailed {
        failures: vec![kanon_relayer::gateway::FetchError::Status {
            gateway: "https://gw.example".to_owned(),
            status,
            keyed: false,
        }],
    };
    for status in [401_u16, 403, 302] {
        kanon_relayer::reject::log_fetch_failures(&failed(status));
    }
    let told: Vec<_> = capture
        .events()
        .into_iter()
        .filter(|event| event.message.contains("api_key_file"))
        .filter_map(|event| event.field("detail").map(str::to_owned))
        .collect();
    assert_eq!(told.len(), 2, "{told:#?}");
    assert!(
        told.iter().all(|detail| !detail.contains("302")),
        "a redirect was told to add a key: {told:#?}"
    );
}
