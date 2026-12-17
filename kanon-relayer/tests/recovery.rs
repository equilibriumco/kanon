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

#[path = "support/capture.rs"]
mod capture;
#[path = "support/fake_gateway.rs"]
mod fake_gateway;
#[path = "support/fake_sequencer.rs"]
mod fake_sequencer;

use std::time::Duration;

use kanon_relayer::{Relayer, RelayerConfig};

/// A real gateway response, so a recovered round reaches the per-feed
/// reconstruction rather than stopping at an empty object.
const SERVED: &str = include_str!("fixtures/gateway-latest.json");

/// A configuration whose derived timeout and back-off both fit inside a heartbeat
/// short enough to test with.
fn config(gateways: &[String], sequencer: &str) -> RelayerConfig {
    timed_config(gateways, 300, None, sequencer)
}

/// A configuration with an explicit heartbeat and, optionally, an explicit
/// back-off -- needed when a test has to observe the back-off itself rather than
/// the heartbeat.
fn timed_config(
    gateways: &[String],
    heartbeat_ms: u64,
    retry: Option<(u64, u64, u64)>,
    sequencer: &str,
) -> RelayerConfig {
    let list = gateways
        .iter()
        .map(|url| format!("{url:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    entries_config(&list, heartbeat_ms, retry, sequencer)
}

/// As [`timed_config`], with the `gateways` list given as TOML, for keyed
/// entries.
fn entries_config(
    list: &str,
    heartbeat_ms: u64,
    retry: Option<(u64, u64, u64)>,
    sequencer: &str,
) -> RelayerConfig {
    polled_config(list, heartbeat_ms, heartbeat_ms, retry, sequencer)
}

/// As [`entries_config`], with a poll shorter than the heartbeat, for a test
/// that tells the two apart.
fn polled_config(
    list: &str,
    heartbeat_ms: u64,
    poll_ms: u64,
    retry: Option<(u64, u64, u64)>,
    sequencer: &str,
) -> RelayerConfig {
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
sequencer_url = "{sequencer}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = {heartbeat_ms}
deviation_bps = 50
# Equal to the heartbeat unless a test says otherwise: these tests are about the
# back-off and recovery, so one interval rather than two keeps their arithmetic
# readable. The poll is what paces rounds -- `the_loop_polls_faster_than_it_publishes`
# is that property.
poll_ms = {poll_ms}

[[feed]]
id = "BTC"
{retry_section}
"#
    );
    RelayerConfig::parse(&text).expect("the fixture config is valid")
}

#[tokio::test]
async fn a_stop_during_a_fetch_does_not_wait_for_the_gateway() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // The half of clean shutdown the skeleton could not have: with nothing in
    // flight there was nothing to abandon. A fetch may take as long as the
    // timeout, and an operator who asked a daemon to stop should not wait out a
    // gateway.
    let glacial = fake_gateway::fixed(200, "{}", Duration::from_secs(30)).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&glacial.url), &chain.url));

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
async fn a_service_serving_only_unusable_packages_keeps_going_rather_than_exiting() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // This asserted the opposite a commit ago, and @diogofriggo on #82 is why.
    // `PackageValueMalformed` and `PackageUnverifiable` are permanent, but they
    // are permanent about *this round's bytes*: the next round is new data. The
    // live service already serves `1e-7` for `MOG` and `SWELL/ETH`, which
    // `scale_decimal` refuses, so a daemon that exited here would be a daemon
    // that exits because RedStone used exponent notation -- one rendering change
    // away from BTC, and not a misconfiguration anybody can act on.
    let bad = fake_gateway::fixed(200, UNVERIFIABLE, Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&bad.url), &chain.url));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(600)).await })
        .await;

    assert!(
        outcome.stopped_on_request,
        "the daemon ended its own run over data that the next round replaces"
    );
    assert!(
        outcome.failures >= 1,
        "the rounds still failed and still backed off"
    );
    assert!(
        bad.served() >= 2,
        "it should have kept trying across rounds, not stopped at the first: {} requests",
        bad.served()
    );
}

#[tokio::test]
async fn a_data_gap_is_still_weather_even_though_no_feed_was_served() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // The other half, and the reason the old blanket `transient: true` was there
    // at all. An empty body carries no rejection reason, so nothing says the
    // gateway is broken -- a feed may simply not be served this minute, and a
    // daemon that took itself down over a data gap is worse than one that waits.
    let empty = fake_gateway::fixed(200, "{}", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&empty.url), &chain.url));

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
    let chain = fake_sequencer::at(1_800_000_000_000).await;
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
        &chain.url,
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
    //
    // The balance call alone is stalled, and that is now load-bearing: the round
    // reads the clock and the price account from this same sequencer, so a
    // sequencer that stalled everything would slow both halves together and the
    // measurement would show nothing.
    let chain =
        fake_sequencer::stalling_the_balance(1_800_000_000_000, Duration::from_millis(400)).await;
    let sequencer_url = chain.url.clone();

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
    // Together the tick completes at about 300 ms, the longer of the read and the
    // round; in sequence at about 550 ms. 425 ms is the midpoint, which is the
    // most slack this comparison can be given -- 125 ms either side.
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(425)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.ticks, 1,
        "no tick completed inside 400 ms, so the 300 ms wallet read and the 250 ms \
         round ran one after the other instead of together"
    );
}

#[tokio::test]
async fn a_stop_during_the_back_off_does_not_wait_it_out() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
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
    // less than 3750 ms, means a stop at 500 ms is inside it by construction
    // rather than by arithmetic, with room on a loaded runner for the first
    // round to have failed before it.
    let dead = fake_gateway::dead_url();
    let relayer = Relayer::new(timed_config(
        std::slice::from_ref(&dead),
        6_000,
        Some((100, 5_000, 5_000)),
        &chain.url,
    ));

    let started = std::time::Instant::now();
    let outcome = relayer
        .run(async {
            tokio::time::sleep(Duration::from_millis(500)).await;
        })
        .await;
    let elapsed = started.elapsed();

    assert!(outcome.stopped_on_request);
    assert!(
        outcome.failures >= 1,
        "the round should have failed against a dead gateway"
    );
    assert!(
        elapsed < Duration::from_millis(1_500),
        "the stop took {elapsed:?}, so it waited out a back-off of at least 3750 ms \
         instead of being honoured during it"
    );
}

#[tokio::test]
async fn an_outage_is_retried_and_a_recovery_clears_the_streak() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // Fault injection, and R4's actual sentence: the gateway is down for the
    // first two requests and then is not, and the daemon has to come back.
    let gateway = fake_gateway::recovering(2, SERVED).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&gateway.url), &chain.url));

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
async fn after_an_outage_the_daemon_pushes_again() {
    // R4's own words are "able to push again once feeds return", and the test
    // above stops one step short of them: its configuration has no `[signer]`,
    // so the daemon it recovers could not have pushed anything whatever it did.
    // What it proves is that the fetch-and-decide half comes back. This proves
    // the half that puts state somewhere.
    //
    // Two things have to be true for the assertion below to pass, and each is
    // load-bearing. The outage has to end -- a round that never fetches never
    // reaches the chain, so a daemon stuck in its back-off submits nothing. And
    // submission has to work -- a daemon that recovers and then cannot sign
    // clears its streak and leaves the chain untouched. Either failing leaves
    // `submissions()` empty.
    let chain = fake_sequencer::at(1_789_384_825_000).await;
    let gateway = fake_gateway::recovering(2, SERVED).await;

    let key = key_file("pushes-again");
    let mut config = config(std::slice::from_ref(&gateway.url), &chain.url);
    config.signer = Some(kanon_relayer::config::Signer {
        key_file: key.display().to_string(),
    });

    let outcome = Relayer::new(config)
        .run(async {
            tokio::time::sleep(Duration::from_millis(1_500)).await;
        })
        .await;

    assert!(outcome.stopped_on_request);
    assert!(
        gateway.served() >= 3,
        "the outage was not retried through: {} gateway requests",
        gateway.served()
    );
    assert_eq!(
        outcome.failures, 0,
        "a recovered round must clear the streak"
    );

    // The push. Every round that fails fails at the fetch, before the chain is
    // touched at all -- so a submission here can only have come from a round
    // after the gateway came back.
    let submissions = chain.submissions();
    assert!(
        !submissions.is_empty(),
        "the daemon recovered and never pushed: the gateway served {} times, the \
         sequencer saw {:?}",
        gateway.served(),
        chain.methods()
    );
    // And no more than the rounds that could have produced one: the first two
    // requests were the outage.
    assert!(
        submissions.len() <= gateway.served() - 2,
        "{} submissions from {} successful fetches -- something was sent during the \
         outage",
        submissions.len(),
        gateway.served() - 2
    );
}

/// A signing key, owner-only, in a directory of its own.
///
/// A committed throwaway: the sequencer here is a fixture that records rather
/// than executes, so it signs nothing that reaches a chain.
fn key_file(name: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = std::env::temp_dir().join(format!(
        "kanon-relayer-recovery-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).expect("a writable temporary directory");
    let path = dir.join("relayer.key");
    std::fs::write(&path, "11".repeat(32)).expect("the key file is writable");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .expect("the mode is settable");
    path
}

#[tokio::test]
async fn a_restart_inherits_nothing_from_the_run_before_it() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // The crash-recovery claim, stated as a property: nothing is persisted, so a
    // second run starts from zero and tries immediately rather than resuming
    // someone else's back-off.
    //
    // The second run has to reach an attempt, or the assertion is vacuous --
    // `failures` would be zero simply because nothing had happened yet. Copilot
    // on #82.
    let dead = fake_gateway::dead_url();
    let config = timed_config(
        std::slice::from_ref(&dead),
        400,
        Some((100, 200, 200)),
        &chain.url,
    );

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
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // A gateway that answers 200 with something unreadable wins the race and
    // cancels the rest, so before this it failed the round on its own -- one
    // broken gateway defeating the redundancy the parallel fetch exists for.
    // Copilot on #82. The good one is deliberately slower, so the broken one wins.
    let broken = fake_gateway::fixed(200, "not json", Duration::ZERO).await;
    let good = fake_gateway::fixed(200, SERVED, Duration::from_millis(30)).await;

    let relayer = Relayer::new(config(&[broken.url.clone(), good.url.clone()], &chain.url));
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
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // An empty object is a successful HTTP request that produced no price.
    // Counting it as a good round clears an outage streak on data that never
    // arrived -- missing data masquerading as recovery. Copilot on #82.
    let empty = fake_gateway::fixed(200, "{}", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&empty.url), &chain.url));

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
async fn a_truncated_body_stays_weather_even_beside_a_permanently_broken_gateway() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // The exemption for an unparseable body used to be "leave it out of the
    // reasons", which held only while nothing *else* recorded one -- and the
    // fallback loop exists to visit several gateways in a round. One truncated
    // response plus one gateway serving permanently-bad packages read as
    // permanent. A response that may simply have been cut short must not become
    // permanent because a different gateway was independently broken.
    // @diogofriggo on #82.
    let truncated = fake_gateway::fixed(200, "{\"BTC\": [{\"timesta", Duration::ZERO).await;
    let unusable = fake_gateway::fixed(200, UNVERIFIABLE, Duration::ZERO).await;
    let relayer = Relayer::new(config(
        &[truncated.url.clone(), unusable.url.clone()],
        &chain.url,
    ));

    let capture = capture::Capture::start();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(400)).await })
        .await;

    assert!(outcome.stopped_on_request);
    let event = capture.reason("no_gateway_served_a_usable_body");
    assert_eq!(
        event.field("verdict"),
        Some("weather"),
        "one gateway's truncated body was made permanent by another gateway's \
         packages: {:#?}",
        capture.events()
    );
    assert_eq!(event.field("unparseable"), Some("true"));
}

#[tokio::test]
async fn the_round_that_stops_the_daemon_does_not_promise_a_retry_first() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // The fields are an interface, and the order they were emitted in made one of
    // them lie: a populated `retry_in_ms`, and only then "stopping". Anything
    // reading that field -- a dashboard, or a human at 3am -- was told about a
    // retry that never happened. @diogofriggo on #82.
    let refusing = fake_gateway::fixed(401, "missing or invalid api key", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&refusing.url), &chain.url));

    let capture = capture::Capture::start();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_secs(5)).await })
        .await;

    assert!(!outcome.stopped_on_request, "the daemon stopped itself");
    let promised: Vec<_> = capture
        .events()
        .into_iter()
        .filter(|event| event.field("retry_in_ms").is_some())
        .collect();
    assert_eq!(
        u32::try_from(promised.len()).expect("a plausible number of rounds"),
        outcome.failures - 1,
        "every failing round but the last promises a retry, and the last one \
         stops instead: {:#?}",
        capture.events()
    );
}

#[tokio::test]
async fn a_body_that_would_not_parse_beside_a_refusing_endpoint_is_not_a_wrong_url() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // @diogofriggo on #82, with a repro. The `unparseable` flag exists so the
    // benefit of the doubt *composes*, and it only reached one of the round's two
    // exits: the `remaining.is_empty()` path consults it, the fetch-failure path
    // decides from `round.failures` alone and throws away everything the round
    // already learned.
    //
    // Two gateways and one pass of the fallback loop reach it. A answers 200 with
    // a body that will not parse, so it is dropped; the loop goes round again
    // with only B, which 403s; `fetch_first_success` returns `Err` and the round
    // reads as a wrong URL. That is the bot-challenge shape rather than a
    // contrived one -- a WAF in front of one provider serves an HTML interstitial
    // on one host and a 403 on the other, which is one event.
    //
    // Deterministic because `fetch_first_success` takes the first *success*: B's
    // 403 is not one, so A always wins the first pass.
    let truncated = fake_gateway::fixed(200, "{\"BTC\": [{\"timesta", Duration::ZERO).await;
    let refusing = fake_gateway::fixed(403, "bot challenge", Duration::ZERO).await;
    let relayer = Relayer::new(config(
        &[truncated.url.clone(), refusing.url.clone()],
        &chain.url,
    ));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(1_200)).await })
        .await;

    assert!(
        outcome.stopped_on_request,
        "the daemon ended its own run over one unparseable body and one 403, \
         which together are one provider-wide event"
    );
}

#[tokio::test]
async fn unusable_packages_beside_a_refusing_endpoint_are_not_a_wrong_url_either() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // The `refusals` half of the same finding, which @diogofriggo asked for by
    // name. A gateway serving only packages that fail to reconstruct proves the
    // endpoint was reached just as an unparseable body does, so a second gateway
    // refusing at the fetch level must not make the round a configuration error.
    //
    // Not hypothetical: the live service already serves `1e-7` for MOG and
    // SWELL/ETH, which `scale_decimal` refuses.
    let unusable = fake_gateway::fixed(200, UNVERIFIABLE, Duration::ZERO).await;
    let refusing = fake_gateway::fixed(403, "bot challenge", Duration::ZERO).await;
    let relayer = Relayer::new(config(
        &[unusable.url.clone(), refusing.url.clone()],
        &chain.url,
    ));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(1_200)).await })
        .await;

    assert!(
        outcome.stopped_on_request,
        "the daemon ended its own run over unusable packages and a 403, which \
         together say the endpoints were reached"
    );
}

#[tokio::test]
async fn a_refusal_longer_than_the_stopping_streak_is_outlasted() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // The audit's repro, past the three rounds that would once have stopped the
    // daemon: five rounds of a 404 mid-migration, then the gateway answers
    // again. R.4 asks the daemon to push again once upstream recovers, so it has
    // to still be running when that happens. iftech/qa-audits#70. (A 403 is a
    // key refusal and stops, below.)
    let blip = fake_gateway::refusing_then_recovering(5, 404, SERVED).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&blip.url), &chain.url));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_secs(4)).await })
        .await;

    assert!(
        blip.served() > 5,
        "the gateway was asked {} times, so the recovery was never reached",
        blip.served()
    );
    assert!(
        outcome.stopped_on_request,
        "five refused rounds ended the run, so the daemon was gone when the \
         gateway recovered"
    );
    assert!(
        !outcome.endpoints_refused,
        "a 404 is not a permanent refusal"
    );
    assert_eq!(
        outcome.failures, 0,
        "the streak should have cleared when the gateway came back"
    );
}

#[tokio::test]
async fn one_provider_wide_refusal_does_not_end_the_run() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // The shipped example points at two gateways behind one provider -- same WAF,
    // same DNS zone -- so a bot-challenge 403 or a 404 during a path change
    // reaches both at once. That is one event, and on the first round it is
    // indistinguishable from the wrong URL that stopping exists to surface.
    // Exiting there means the supervisor restarts into the same 403 and prices
    // stop: the outcome the forever-retry was rejected for, from the other side.
    // @diogofriggo on #82.
    let blip = fake_gateway::refusing_then_recovering(2, 403, SERVED).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&blip.url), &chain.url));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(900)).await })
        .await;

    assert!(
        outcome.stopped_on_request,
        "two refusing rounds ended the run, so one provider-wide blip takes the \
         daemon down"
    );
    assert!(
        !outcome.endpoints_refused,
        "nothing refused permanently for long enough, so the exit code must not \
         say the endpoints did"
    );
    assert_eq!(
        outcome.failures, 0,
        "the streak should have cleared when the gateway came back"
    );
}

#[tokio::test]
async fn a_failure_no_retry_can_clear_stops_the_daemon() {
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // A 401 is a missing or wrong key: retrying it politely forever
    // generates traffic, never recovers, and never tells a supervisor anything.
    // Stopping is what surfaces it -- the exit is non-zero and an operator sees a
    // daemon that will not start, rather than one quietly publishing nothing.
    // Copilot on #82.
    let refusing = fake_gateway::fixed(401, "missing or invalid api key", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&refusing.url), &chain.url));

    let started = std::time::Instant::now();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_secs(5)).await })
        .await;
    let lasted = started.elapsed();

    assert!(
        !outcome.stopped_on_request,
        "a permanently failing round should end the run rather than wait for a stop"
    );
    assert!(
        outcome.endpoints_refused,
        "the run must say *why* it ended, so `main` can report a refusal as its \
         own exit code rather than as the restart-me one"
    );
    // A heartbeat of refusals and no more: 300 ms here. Bounded by time rather
    // than by how many requests the back-off fits into it, which the next
    // back-off change would move. Two heartbeats leaves the round in flight
    // when the window closes, and a loaded runner, room. @diogofriggo on #146.
    assert!(
        lasted < Duration::from_millis(2 * 300 + 300),
        "it kept retrying a permanent failure for {lasted:?}, {} requests",
        refusing.served()
    );
    assert!(
        outcome.failures >= 3,
        "it stopped after {} failed rounds; a refusal has to persist across \
         several before the daemon may conclude the configuration is wrong",
        outcome.failures
    );
}

#[tokio::test]
async fn the_observer_sees_every_round_the_one_that_ends_the_run_included() {
    // `run_observed` exists for a host that shows the loop as it runs -- the
    // Logos Core module turns each round into an event. Its one promise that is
    // easy to break is the last round: the branch that stops the daemon over
    // repeated refusals returns early, so an observer placed inside the ordinary
    // path would be told about every round except the one that matters most.
    //
    // A refusing gateway drives exactly that path: three refused rounds, then the
    // run ends by itself.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let refusing = fake_gateway::fixed(401, "missing or invalid api key", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&refusing.url), &chain.url));

    let mut seen: Vec<(u64, bool, u32)> = Vec::new();
    let outcome = relayer
        .run_observed(
            async { tokio::time::sleep(Duration::from_secs(5)).await },
            |tick| seen.push((tick.number, tick.outcome.failed(), tick.failures)),
        )
        .await;

    assert!(
        outcome.endpoints_refused,
        "the run should have ended over refusals"
    );
    assert_eq!(
        seen.len() as u64,
        outcome.ticks,
        "the observer saw {} of {} rounds: {seen:?}",
        seen.len(),
        outcome.ticks
    );
    // Numbered from one, in order, with nothing skipped.
    let numbers: Vec<u64> = seen.iter().map(|(number, _, _)| *number).collect();
    assert_eq!(numbers, (1..=outcome.ticks).collect::<Vec<_>>());
    // And the streak it reports is the streak after the round, so the last
    // observed round carries the count the run ended with.
    let last = seen.last().expect("at least one round");
    assert!(last.1, "the last round failed");
    assert_eq!(
        last.2, outcome.failures,
        "the last round reported a failure count the run did not end with"
    );
}

/// A gateway key file of this test's own, its owner's alone, holding `key`.
fn gateway_key_file(name: &str, key: &str) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("kanon-recovery-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let path = dir.join(name);
    std::fs::write(&path, key).expect("the key file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("its mode");
    path.to_str().expect("a UTF-8 path").to_owned()
}

#[tokio::test]
async fn a_useless_body_for_one_key_still_tries_the_other_key_for_the_same_url() {
    const KEY_TWO_LATE: &[(&str, Duration)] = &[("key-two", Duration::from_millis(50))];
    // `RedStone` hands out one URL with several keys, and the example config
    // lists it twice. The round used to drop a disqualified gateway by URL, so
    // a useless body for the first key dropped the second entry with it and
    // the second key was never tried. @diogofriggo on #144.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    // Key two answers late, so key one's useless body always arrives first and
    // the round has to drop that entry and go on to key two. Both at once, key
    // two often won the race and the drop was never exercised. @diogofriggo
    // on #144.
    let gateway = fake_gateway::by_key_after(
        &[("key-one", "not json"), ("key-two", SERVED)],
        KEY_TWO_LATE,
    )
    .await;
    let one = gateway_key_file("same-url-one.key", "key-one");
    let two = gateway_key_file("same-url-two.key", "key-two");
    let list = format!(
        r#"{{ url = "{url}", api_key_file = "{one}" }}, {{ url = "{url}", api_key_file = "{two}" }}"#,
        url = gateway.url
    );
    let relayer = Relayer::new(entries_config(&list, 300, None, &chain.url));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(700)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.failures, 0,
        "the second key's answer was usable, so no round should have failed"
    );
}

#[tokio::test]
async fn a_key_file_that_stops_reading_mid_run_keeps_its_last_good_key() {
    // Rotation passes through states that do not read: here the file is
    // emptied, as a non-atomic rewrite leaves it, and written again a round
    // later. The round keeps the key it last read rather than failing and
    // counting toward a stop. @diogofriggo on #144.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let gateway = fake_gateway::by_key(&[("rotated-key", SERVED)]).await;
    let path = gateway_key_file("rotating.key", "rotated-key");
    let list = format!(r#"{{ url = "{}", api_key_file = "{path}" }}"#, gateway.url);
    let relayer = Relayer::new(entries_config(&list, 300, None, &chain.url));

    let rewritten = path.clone();
    let outcome = relayer
        .run(async move {
            // Rounds at 0, 300 and 600 ms: the second finds the file empty.
            tokio::time::sleep(Duration::from_millis(150)).await;
            std::fs::write(&rewritten, "").expect("emptied");
            tokio::time::sleep(Duration::from_millis(300)).await;
            std::fs::write(&rewritten, "rotated-key").expect("written again");
            tokio::time::sleep(Duration::from_millis(500)).await;
        })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.failures, 0,
        "a round failed over the unreadable key file"
    );
    assert!(
        gateway.served() >= 3,
        "rounds while the file did not read must still have fetched: {}",
        gateway.served()
    );
}

#[tokio::test]
async fn a_key_file_that_becomes_exposed_is_not_sent_again() {
    // A key file anyone else can read may have been read by them. Falling back
    // to the key last read from it kept sending a possibly leaked key forever;
    // it is forgotten instead, and with no other gateway the daemon stops.
    // @diogofriggo on #144.
    use std::os::unix::fs::PermissionsExt as _;
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let gateway = fake_gateway::by_key(&[("leaked-key", SERVED)]).await;
    let path = gateway_key_file("exposed.key", "leaked-key");
    let list = format!(r#"{{ url = "{}", api_key_file = "{path}" }}"#, gateway.url);
    let relayer = Relayer::new(entries_config(&list, 300, None, &chain.url));

    let after_exposure = std::sync::atomic::AtomicUsize::new(0);
    let outcome = relayer
        .run(async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                .expect("its mode");
            // Past any round already in flight when the mode changed.
            tokio::time::sleep(Duration::from_millis(100)).await;
            after_exposure.store(gateway.served(), std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(5)).await;
        })
        .await;

    assert_eq!(
        gateway.served(),
        after_exposure.load(std::sync::atomic::Ordering::SeqCst),
        "the gateway was asked again after its key file became exposed"
    );
    assert!(
        !outcome.stopped_on_request && outcome.endpoints_refused,
        "with its only key exposed, the daemon should stop as for a refusal"
    );
}

#[tokio::test]
async fn a_key_file_still_unreadable_a_poll_later_is_not_used() {
    // The fallback is for a rotation in progress. A key file deleted to retire
    // its key must stop being sent: past the fallback window the entry is left
    // out, and with no other gateway the daemon stops. @diogofriggo on #144.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let gateway = fake_gateway::by_key(&[("retired-key", SERVED)]).await;
    let path = gateway_key_file("retired.key", "retired-key");
    let list = format!(r#"{{ url = "{}", api_key_file = "{path}" }}"#, gateway.url);
    let relayer = Relayer::new(entries_config(&list, 300, None, &chain.url));

    let outcome = relayer
        .run(async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            std::fs::remove_file(&path).expect("removed");
            tokio::time::sleep(Duration::from_secs(5)).await;
        })
        .await;

    assert!(
        !outcome.stopped_on_request && outcome.endpoints_refused,
        "a key file gone for good should stop the daemon"
    );
}

#[tokio::test]
async fn a_retired_key_stops_being_sent_long_before_a_long_heartbeat_is_up() {
    // The fallback was bounded by the refusal window, the shortest heartbeat,
    // so on F7's fifteen-minute heartbeat a key file deleted to retire its key
    // kept that key in use for fifteen minutes. A rotation takes seconds; the
    // fallback is bounded by the poll, capped at 30 s. @diogofriggo on #146.
    //
    // Here the heartbeat is ten polls: rounds every 200 ms, a 2 s heartbeat.
    // The file goes at 100 ms; the round at 200 ms may still send the key, the
    // one at 400 ms must not, and from 600 ms on nothing reaches the gateway.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let gateway = fake_gateway::by_key(&[("retired-key", SERVED)]).await;
    let path = gateway_key_file("retired-long.key", "retired-key");
    let list = format!(r#"{{ url = "{}", api_key_file = "{path}" }}"#, gateway.url);
    let relayer = Relayer::new(polled_config(&list, 2_000, 200, None, &chain.url));

    let after_window = std::sync::atomic::AtomicUsize::new(0);
    let outcome = relayer
        .run(async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            std::fs::remove_file(&path).expect("removed");
            tokio::time::sleep(Duration::from_millis(500)).await;
            after_window.store(gateway.served(), std::sync::atomic::Ordering::SeqCst);
            // Still inside the heartbeat: the old bound was sending it here.
            tokio::time::sleep(Duration::from_secs(1)).await;
        })
        .await;

    assert_eq!(
        gateway.served(),
        after_window.load(std::sync::atomic::Ordering::SeqCst),
        "the retired key was still being sent a second after its file was removed"
    );
    assert!(
        outcome.stopped_on_request,
        "inside the heartbeat, the refusals should not have stopped the daemon yet"
    );
}

#[test]
fn the_key_fallback_is_the_poll_capped_at_thirty_seconds() {
    // F7's heartbeat is fifteen minutes and its derived poll a quarter of
    // that; neither is how long a rotation takes.
    let list = r#""https://gateway.example""#;
    let fifteen_minutes = Relayer::new(polled_config(
        list,
        900_000,
        225_000,
        None,
        "http://127.0.0.1:1",
    ));
    assert_eq!(
        fifteen_minutes.key_fallback_window(),
        kanon_relayer::KEY_FALLBACK_CAP
    );
    assert_eq!(kanon_relayer::KEY_FALLBACK_CAP, Duration::from_secs(30));
    let quick = Relayer::new(polled_config(
        list,
        60_000,
        15_000,
        None,
        "http://127.0.0.1:1",
    ));
    assert_eq!(quick.key_fallback_window(), Duration::from_secs(15));
}

#[test]
fn a_preview_of_the_keys_changes_nothing_the_next_round_gets() {
    // The module's dry run asks which keys the next round would send. Asking
    // advanced the fallback's clock, forgot an exposed file's key and logged
    // round-shaped errors, so a dry run during a rotation shortened the
    // rotation's grace. @diogofriggo on #146.
    use std::os::unix::fs::PermissionsExt as _;
    let path = gateway_key_file("preview.key", "preview-key");
    let list = format!(r#"{{ url = "https://gateway.example", api_key_file = "{path}" }}"#);
    // A 100 ms fallback window, so previews spread over longer than it would
    // have run it out had the first one started its clock.
    let config = polled_config(&list, 60_000, 100, None, "http://127.0.0.1:1");
    let read = config.gateways().expect("the key reads");
    let relayer = Relayer::new(config).with_keys(read);

    std::fs::write(&path, "").expect("emptied, as mid-rotation");
    let captured = capture::Capture::start();
    for _ in 0..3 {
        let preview = relayer.keys_preview();
        assert!(
            preview[0]
                .as_ref()
                .is_ok_and(|gateway| gateway.key.is_some()),
            "mid-rotation, the next round would still send the last good key: {preview:?}"
        );
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(
        captured.events().is_empty(),
        "a preview logged: {:#?}",
        captured.events()
    );
    drop(captured);

    // An exposed file: the preview says the round would leave it out, and the
    // key is still known, so a file whose mode is put back loses nothing.
    std::fs::write(&path, "preview-key").expect("written again");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("its mode");
    assert!(relayer.keys_preview()[0].is_err());
    std::fs::write(&path, "").expect("emptied");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("its mode");
    assert!(
        relayer.keys_preview()[0].is_ok(),
        "the preview of an exposed file forgot the last good key"
    );
}

#[tokio::test]
async fn the_keys_read_at_startup_are_a_fallback_for_the_first_round() {
    // The daemon reads every key file at startup to validate it. That read
    // was thrown away, so a rotation landing just before the first round left
    // the entry with nothing to fall back on. @diogofriggo on #144.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let gateway = fake_gateway::by_key(&[("startup-key", SERVED)]).await;
    let path = gateway_key_file("startup.key", "startup-key");
    let list = format!(r#"{{ url = "{}", api_key_file = "{path}" }}"#, gateway.url);
    let config = entries_config(&list, 300, None, &chain.url);
    let read = config.gateways().expect("the key reads at startup");
    std::fs::write(&path, "").expect("emptied before the first round");
    let relayer = Relayer::new(config).with_keys(read);

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_millis(200)).await })
        .await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        outcome.failures, 0,
        "the first round had the startup key to use"
    );
    assert!(gateway.served() >= 1, "the first round fetched nothing");
}

#[tokio::test]
async fn a_key_the_gateway_refuses_with_403_stops_the_daemon() {
    // RedStone answers 403, not 401, to no key and to a wrong one (checked
    // against the live gateway, 2026-12-07). Retried as weather, a revoked key
    // left the daemon running forever and publishing nothing. @diogofriggo on
    // #145.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let refusing = fake_gateway::fixed(403, "Forbidden", Duration::ZERO).await;
    let relayer = Relayer::new(config(std::slice::from_ref(&refusing.url), &chain.url));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_secs(5)).await })
        .await;

    assert!(
        !outcome.stopped_on_request && outcome.endpoints_refused,
        "a 403 on every round should end the run as a refusal"
    );
    assert!(
        outcome.failures >= 3,
        "stopped after {} rounds",
        outcome.failures
    );
}

/// A heartbeat long enough to hold many back-off rounds, with a back-off short
/// enough to fit them: the shape the refusal window is about.
fn fast_backoff_config(gateway: &str, heartbeat_ms: u64, sequencer: &str) -> RelayerConfig {
    timed_config(
        &[gateway.to_owned()],
        heartbeat_ms,
        Some((200, 10, 50)),
        sequencer,
    )
}

#[tokio::test]
async fn a_403_that_lasts_more_than_three_rounds_but_less_than_a_heartbeat_is_outlasted() {
    // With the derived back-off, three refused rounds take about a second (a
    // 60 s heartbeat polls every 15 s and backs off from 375 ms to 3.75 s), so
    // a WAF or Cloudflare challenge on every gateway stopped the daemon almost
    // at once: R.4 undone from the 403 side. Ten refused rounds here, all well
    // inside the heartbeat, and the daemon must still be there when the
    // gateway answers again. @diogofriggo on #145.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let blip = fake_gateway::refusing_then_recovering(10, 403, SERVED).await;
    let relayer = Relayer::new(fast_backoff_config(&blip.url, 3_000, &chain.url));

    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_secs(2)).await })
        .await;

    assert!(
        blip.served() > 10,
        "the gateway was asked {} times, so the recovery was never reached",
        blip.served()
    );
    assert!(
        outcome.stopped_on_request && !outcome.endpoints_refused,
        "ten quick 403 rounds ended the run inside one heartbeat"
    );
    assert_eq!(
        outcome.failures, 0,
        "the streak should have cleared when the gateway came back"
    );
}

#[tokio::test]
async fn a_refusal_stops_the_daemon_only_once_it_has_lasted_a_heartbeat() {
    // The other half: a key the gateway will never accept still stops the
    // daemon, but not before every gateway has refused for a whole heartbeat,
    // however many rounds the back-off fits into it.
    let chain = fake_sequencer::at(1_800_000_000_000).await;
    let refusing = fake_gateway::fixed(403, "Forbidden", Duration::ZERO).await;
    let relayer = Relayer::new(fast_backoff_config(&refusing.url, 1_000, &chain.url));

    let started = std::time::Instant::now();
    let outcome = relayer
        .run(async { tokio::time::sleep(Duration::from_secs(5)).await })
        .await;
    let lasted = started.elapsed();

    assert!(
        !outcome.stopped_on_request && outcome.endpoints_refused,
        "a 403 on every round for longer than a heartbeat should end the run"
    );
    assert!(
        lasted >= Duration::from_secs(1),
        "stopped after {lasted:?}, inside the 1 s heartbeat"
    );
    assert!(
        refusing.served() > 3,
        "only {} rounds: the back-off should fit many into a heartbeat",
        refusing.served()
    );
}
