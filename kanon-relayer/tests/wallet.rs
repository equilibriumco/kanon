//! Levels, thresholds, the one that must not page, and the read behind them.
//!
//! The balance nothing spends today is still worth watching: fees arrive with
//! LEZ v0.2.5, and a relayer that learns its wallet is empty by having
//! submissions rejected has learned it in the one window where prices stop
//! updating.
//!
//! Three of these assert on captured `tracing` events rather than on return
//! values, which is deliberate and is a review point from #81. `assess` returning
//! `Level::Low` and `log_balance` emitting it at a severity a filtered pipeline
//! keeps are different claims, and the tests that only checked the first passed
//! whether or not the second held.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use kanon_relayer::{
    config::Wallet,
    wallet::{assess, Level},
    ConfigError, Relayer, RelayerConfig,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[path = "support/capture.rs"]
mod capture;

/// The admin account `TESTNET.md` publishes, which is a real account id rather
/// than a placeholder that happens to be the right length.
const ACCOUNT: &str = "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392";
/// The same account as the sequencer's wire spells it.
const ACCOUNT_BASE58: &str = "78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG5";

fn thresholds() -> Wallet {
    Wallet {
        account: ACCOUNT.to_owned(),
        warn_below: 1_000,
        critical_below: 100,
    }
}

#[test]
fn the_levels_are_reached_in_order_and_on_their_boundaries() {
    let t = thresholds();
    assert_eq!(assess(0, &t), Level::Empty);
    assert_eq!(assess(1, &t), Level::Critical);
    assert_eq!(assess(99, &t), Level::Critical);
    // Thresholds are exclusive: at the threshold you are not below it.
    assert_eq!(assess(100, &t), Level::Low);
    assert_eq!(assess(999, &t), Level::Low);
    assert_eq!(assess(1_000, &t), Level::Ample);
}

#[test]
fn a_balance_wider_than_a_u64_is_ample_rather_than_empty() {
    // The widening in `assess` is what this pins, and the value matters.
    // `u128::MAX` does not test it: narrowed with `as u64` that is still
    // `u64::MAX`, which is above every threshold and still reads `Ample`, so the
    // regression passes. One past `u64::MAX` narrows to zero -- which `assess`
    // reports as `Empty`, the level that pages. Copilot on #81.
    let t = thresholds();
    let past_u64 = u128::from(u64::MAX) + 1;
    assert_eq!(assess(past_u64, &t), Level::Ample);
    assert_eq!(assess(u128::MAX, &t), Level::Ample);
}

#[test]
fn empty_is_its_own_level_rather_than_the_bottom_of_critical() {
    // Zero is the one value where the next submission certainly fails once fees
    // exist, and an operator scanning a dashboard should not have to compare two
    // numbers to see it.
    let t = thresholds();
    assert_ne!(assess(0, &t), assess(1, &t));
    assert!(
        assess(0, &t) > assess(1, &t),
        "empty is the worse of the two"
    );
}

#[test]
fn low_does_not_page_and_critical_does() {
    // If Low paged, the two thresholds would collapse into one and the warning
    // would stop being useful -- it exists so an operator can act in working
    // hours.
    assert!(!Level::Ample.pages());
    assert!(!Level::Low.pages());
    assert!(Level::Critical.pages());
    assert!(Level::Empty.pages());
}

#[test]
fn the_level_codes_are_stable() {
    // An alert built on one of these strings breaks silently if it is renamed.
    let codes: Vec<&str> = [Level::Ample, Level::Low, Level::Critical, Level::Empty]
        .iter()
        .map(|level| level.code())
        .collect();
    assert_eq!(codes, ["ample", "low", "critical", "empty"]);
}

#[test]
fn each_level_is_logged_at_the_severity_a_filtered_pipeline_needs() {
    // The severity itself, observed, rather than the `pages()` taxonomy it is
    // derived from. `Low` at info is the regression this exists for: a pipeline
    // filtered to warnings and above -- which is most of them -- would drop the
    // only notice between "fine" and "wake up", and every assertion on `pages()`
    // would stay green. Copilot on #81.
    let expected = [
        (Level::Ample, tracing::Level::INFO),
        (Level::Low, tracing::Level::WARN),
        (Level::Critical, tracing::Level::ERROR),
        (Level::Empty, tracing::Level::ERROR),
    ];

    for (level, severity) in expected {
        let capture = capture::Capture::start();
        kanon_relayer::wallet::log_balance(ACCOUNT, 42, level);
        let events = capture.events();

        assert_eq!(events.len(), 1, "{level:?} logged {events:#?}");
        assert_eq!(
            events[0].level, severity,
            "{level:?} was logged at {:?}, not {severity:?}",
            events[0].level
        );
        assert_eq!(events[0].field("level"), Some(level.code()));
        assert_eq!(events[0].field("balance"), Some("42"));
        assert_eq!(events[0].field("account"), Some(ACCOUNT));
    }
}

/// A configuration with a `[wallet]` section appended, and a sequencer of the
/// caller's choosing.
fn with_wallet(sequencer_url: &str, section: &str) -> String {
    format!(
        r#"
[data_service]
name = "redstone-primary-prod"
# A port nothing listens on, so a round that fetches fails at once rather than
# reaching the real gateways. Nothing here is about prices; what is under test is
# the balance read that happens beside them.
gateways = ["http://127.0.0.1:1"]
timeout_ms = 100

[chain]
sequencer_url = "{sequencer_url}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 300
deviation_bps = 50
# Equal to the heartbeat: this suite is about the wallet read, so one interval
# rather than two keeps the tick arithmetic readable.
poll_ms = 300

[retry]
base_ms = 10
max_ms = 50

[[feed]]
id = "BTC"
{section}
"#
    )
}

/// The same, against the public testnet, for the cases that never run a daemon.
fn parsed(section: &str) -> Result<RelayerConfig, ConfigError> {
    RelayerConfig::parse(&with_wallet("https://testnet.lez.logos.co", section))
}

#[test]
fn no_thresholds_means_no_wallet_section_at_all() {
    // Off rather than defaulted: there is no fee schedule to size a threshold
    // against, so any default would be a number invented to look responsible.
    let config = parsed("").expect("no [wallet] is valid");
    assert!(config.wallet.is_none());
}

#[tokio::test]
async fn a_daemon_with_no_thresholds_says_so_at_startup() {
    // The other half of the claim above, and the one the configuration
    // documentation actually promises. A regression removing the announcement
    // leaves `wallet.is_none()` true and every configuration test green, while
    // making a monitor that is off indistinguishable from one that is on and
    // content -- which is what an operator assumes. Copilot on #81.
    let capture = capture::Capture::start();
    let relayer = Relayer::new(parsed("").expect("no [wallet] is valid"));

    let outcome = relayer.run(std::future::ready(())).await;

    assert!(outcome.stopped_on_request);
    let event = capture.reason("no_wallet_thresholds");
    assert_eq!(
        event.level,
        tracing::Level::WARN,
        "an announcement at info is one a filtered pipeline never sees"
    );
}

#[tokio::test]
async fn a_daemon_with_thresholds_does_not_announce_that_monitoring_is_off() {
    let capture = capture::Capture::start();
    let config = parsed(&format!(
        "\n[wallet]\naccount = \"{ACCOUNT}\"\nwarn_below = 1000\ncritical_below = 100\n"
    ))
    .expect("thresholds are valid");

    let outcome = Relayer::new(config).run(std::future::ready(())).await;

    assert!(outcome.stopped_on_request);
    assert!(
        capture
            .events()
            .iter()
            .all(|event| event.field("reason") != Some("no_wallet_thresholds")),
        "monitoring is configured, so saying it is off would be false: {:#?}",
        capture.events()
    );
}

#[test]
fn a_critical_threshold_at_or_above_the_warning_one_is_refused() {
    // The warning could never fire on its own, and the two levels exist to be
    // reached in order.
    for critical_below in [1_000_u64, 1_001] {
        assert_eq!(
            parsed(&format!(
                "\n[wallet]\naccount = \"{ACCOUNT}\"\nwarn_below = 1000\ncritical_below = {critical_below}\n"
            )),
            Err(ConfigError::WalletThresholdsInverted {
                warn_below: 1_000,
                critical_below,
            }),
            "critical_below = {critical_below} should be refused"
        );
    }
}

#[test]
fn a_wallet_section_without_an_account_or_with_a_zero_warning_is_refused() {
    assert_eq!(
        parsed("\n[wallet]\naccount = \"\"\nwarn_below = 1000\ncritical_below = 100\n"),
        Err(ConfigError::WalletAccountEmpty)
    );
    assert_eq!(
        parsed(&format!(
            "\n[wallet]\naccount = \"{ACCOUNT}\"\nwarn_below = 0\ncritical_below = 0\n"
        )),
        Err(ConfigError::WalletWarnBelowZero)
    );
}

#[test]
fn an_account_that_is_not_32_bytes_of_hex_is_refused_at_load() {
    // Refused here rather than at the first read, because an address the
    // sequencer cannot parse would otherwise come up looking monitored and log a
    // refusal every tick forever. `"abc"` is the one this suite used to pass in,
    // which is exactly the shape that would have done it.
    for account in [
        "abc",
        // One byte short.
        "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b3",
        // Right length, not hex.
        "zz0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392",
        // Right length, and `u8::from_str_radix` would have taken every pair.
        &"+1".repeat(32),
    ] {
        assert_eq!(
            parsed(&format!(
                "\n[wallet]\naccount = \"{account}\"\nwarn_below = 1000\ncritical_below = 100\n"
            )),
            Err(ConfigError::WalletAccountMalformed(account.to_owned())),
            "{account:?} is not an account id"
        );
    }
}

#[test]
fn a_plaintext_sequencer_is_refused_but_loopback_is_allowed() {
    // The daemon now sends the watched account to this endpoint, so the rule the
    // gateways have applies here too: https anywhere, http on loopback only --
    // which is what lets the tests below stand one up without a certificate.
    assert_eq!(
        RelayerConfig::parse(&with_wallet("http://sequencer.example.com", "")),
        Err(ConfigError::InsecureSequencer(
            "http://sequencer.example.com".to_owned()
        ))
    );
    assert!(RelayerConfig::parse(&with_wallet("http://127.0.0.1:3055", "")).is_ok());
}

/// A sequencer that answers every JSON-RPC call the same way, recording what it
/// was asked.
///
/// A real listener on loopback rather than a mock of `reqwest`, for the reason
/// `parallel_gateways.rs` gives: this tests what the daemon puts on the wire and
/// what it does with what comes back, not that it calls the functions it calls.
struct FakeSequencer {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    connected: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeSequencer {
    fn drop(&mut self) {
        // Aborted rather than detached: a dropped `JoinHandle` leaves the
        // listener running.
        self.task.abort();
    }
}

impl FakeSequencer {
    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("no test panicked").clone()
    }

    /// Resolves once the daemon has opened a connection.
    ///
    /// A signal rather than a sleep, and that is what makes the abandoned-tick
    /// test deterministic: at the moment this resolves the daemon is inside the
    /// read, waiting on a sequencer that will never answer. Timing it with a
    /// clock instead means guessing where in the loop's cadence the stop lands,
    /// and the cadence is M4-05's to change.
    async fn first_connection(&self) {
        self.connected.notified().await;
    }
}

async fn fake_sequencer(status: u16, body: impl Into<String>) -> FakeSequencer {
    let body = body.into();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let connected = Arc::new(tokio::sync::Notify::new());
    let opened = Arc::clone(&connected);

    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            opened.notify_waiters();
            let mut scratch = [0_u8; 2048];
            let read = socket.read(&mut scratch).await.unwrap_or(0);
            seen.lock()
                .expect("no test panicked")
                .push(String::from_utf8_lossy(&scratch[..read]).into_owned());
            let reason = if status == 200 { "OK" } else { "Error" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let response = response.as_str();
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });

    FakeSequencer {
        url,
        requests,
        connected,
        task,
    }
}

/// A relayer pointed at `sequencer`, watching [`ACCOUNT`] at the usual
/// thresholds.
fn watching(sequencer: &FakeSequencer) -> Relayer {
    let text = with_wallet(
        &sequencer.url,
        &format!("\n[wallet]\naccount = \"{ACCOUNT}\"\nwarn_below = 1000\ncritical_below = 100\n"),
    );
    Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"))
}

/// Long enough for one tick at the fixture's 300 ms heartbeat, short enough that
/// the suite stays quick. Real time rather than paused: these drive a real
/// socket, and a paused clock auto-advances past the request timeout.
const ONE_TICK: Duration = Duration::from_millis(450);

#[tokio::test]
async fn the_daemon_reads_the_configured_account_from_the_sequencer_each_tick() {
    // The whole of what #81's review said was missing: a valid `[wallet]` used to
    // change nothing at runtime, because nothing ever read a balance. Delete the
    // call in `check_wallet` and this fails on an empty request list.
    let sequencer = fake_sequencer(200, r#"{"jsonrpc":"2.0","id":1,"result":500}"#).await;
    let capture = capture::Capture::start();

    let outcome = watching(&sequencer).run(tokio::time::sleep(ONE_TICK)).await;

    assert!(outcome.stopped_on_request);
    assert!(outcome.ticks >= 1, "at least one heartbeat elapsed");

    // One read per tick, however many ticks elapsed. Counted against `ticks`
    // rather than against a number, so this stays true on a loop whose pacing is
    // M4-05's to change.
    let requests = sequencer.requests();
    assert_eq!(
        u64::try_from(requests.len()).expect("a plausible number of ticks"),
        outcome.ticks,
        "one tick, one balance read: {requests:#?}"
    );
    // Parsed rather than grepped. A substring check passes on a body that names
    // the method but sends `params` as an object, or omits it, or answers under
    // the wrong id -- each of which a real sequencer rejects while this stayed
    // green. Copilot on #81.
    let request = &requests[0];
    assert!(
        request.starts_with("POST "),
        "a JSON-RPC call is a POST: {request}"
    );
    let (_, body) = request
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("a request with a body: {request}"));
    let sent: serde_json::Value =
        serde_json::from_str(body).unwrap_or_else(|error| panic!("{error}: {body}"));

    assert_eq!(sent["jsonrpc"], "2.0", "{sent}");
    assert_eq!(sent["id"].as_u64(), Some(1), "{sent}");
    assert_eq!(sent["method"], "getAccountBalance", "{sent}");
    assert_eq!(
        sent["params"],
        serde_json::json!([ACCOUNT_BASE58]),
        "params is a one-element array holding the account as base58, not the \
         hex an operator writes: {sent}"
    );

    // 500 is below warn_below and above critical_below, so the operator-facing
    // claim is "top up when convenient" at a severity a filter keeps.
    let logged = capture.with_message("the relayer's wallet is low; top it up when convenient");
    assert_eq!(
        u64::try_from(logged.len()).expect("a plausible number of ticks"),
        outcome.ticks,
        "what was logged: {:#?}",
        capture.events()
    );
    assert_eq!(logged[0].level, tracing::Level::WARN);
    assert_eq!(logged[0].field("level"), Some("low"));
    assert_eq!(logged[0].field("balance"), Some("500"));
}

/// A sequencer that accepts the connection and then never answers.
///
/// The one shape a timeout exists for, and the one that makes a stop arrive
/// mid-read rather than between reads.
async fn mute_sequencer() -> FakeSequencer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let connected = Arc::new(tokio::sync::Notify::new());
    let opened = Arc::clone(&connected);

    let task = tokio::spawn(async move {
        // Sockets are held rather than dropped: a closed connection is a failed
        // read, and what this fixture is for is a read that never finishes.
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            seen.lock().expect("no test panicked").push(String::new());
            held.push(socket);
            opened.notify_waiters();
        }
    });

    FakeSequencer {
        url,
        requests,
        connected,
        task,
    }
}

#[tokio::test]
async fn a_tick_abandoned_part_way_is_not_counted_as_one_that_happened() {
    // `RunOutcome::ticks` documents completed ticks. The counter was raised on
    // entry, so a stop arriving while the sequencer was slow reported work the
    // daemon had just thrown away -- and nothing was logged for it either, so the
    // number disagreed with the log it sat beside. Copilot on #81.
    let sequencer = mute_sequencer().await;

    // The stop fires the moment the daemon opens the connection, so it lands
    // inside the read by construction rather than by arithmetic on the heartbeat.
    let outcome = watching(&sequencer).run(sequencer.first_connection()).await;

    assert!(outcome.stopped_on_request);
    assert_eq!(
        sequencer.requests().len(),
        1,
        "the tick did start, so this is an abandoned tick rather than no tick"
    );
    assert_eq!(
        outcome.ticks, 0,
        "the one tick that started was abandoned, so none completed"
    );
}

#[tokio::test]
async fn an_answer_too_large_to_be_one_is_refused_rather_than_buffered() {
    // The sequencer is an operator-configured endpoint, and `Response::text()`
    // buffers whatever arrives: a misconfigured or hostile one can answer with
    // a body of any size, once per tick, for as long as the daemon runs.
    // Copilot on #81.
    //
    // The padding is what makes this a test of the bound rather than of the JSON
    // parser. The envelope is perfectly valid and carries a real balance, so
    // without the limit this answer is *accepted* and the test sees `ample`;
    // with it, the read stops at 64 KiB and reports a malformed answer.
    let bloated = format!(
        r#"{{"jsonrpc":"2.0","id":1,"result":9999,"padding":"{}"}}"#,
        "x".repeat(200_000)
    );
    let sequencer = fake_sequencer(200, bloated).await;
    let capture = capture::Capture::start();

    let outcome = watching(&sequencer).run(tokio::time::sleep(ONE_TICK)).await;

    assert!(outcome.stopped_on_request);
    let event = capture.reason("sequencer_answer_malformed");
    assert_eq!(event.level, tracing::Level::WARN);
    assert!(
        capture
            .events()
            .iter()
            .all(|event| event.field("level") != Some("ample")),
        "a balance was read out of an answer that should never have been \
         buffered: {:#?}",
        capture.events()
    );
}

#[tokio::test]
async fn a_sequencer_that_accepts_and_goes_quiet_is_a_timeout_not_an_unreachable_one() {
    // `reqwest` folds every transport failure into one type, and calling all of
    // them "unreachable" collapses the two things an operator does differently:
    // an endpoint that is down, and one that is up and not answering. The
    // gateway path already splits them; this one said `sequencer_unreachable`
    // for both. Copilot on #81.
    let sequencer = mute_sequencer().await;
    let capture = capture::Capture::start();

    // Long enough for the tick at 300 ms and the read's own 100 ms timeout to
    // both have run, so the read fails on the timeout rather than being
    // abandoned by the stop.
    let outcome = watching(&sequencer)
        .run(tokio::time::sleep(Duration::from_millis(600)))
        .await;

    assert!(outcome.stopped_on_request);
    let event = capture.reason("sequencer_timeout");
    assert_eq!(event.level, tracing::Level::WARN);
    assert_eq!(event.field("account"), Some(ACCOUNT));
}

#[tokio::test]
async fn a_sequencer_that_is_not_listening_is_unreachable() {
    // The other half of the split: nothing accepted the connection at all.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    drop(listener);

    let text = with_wallet(
        &url,
        &format!("\n[wallet]\naccount = \"{ACCOUNT}\"\nwarn_below = 1000\ncritical_below = 100\n"),
    );
    let relayer = Relayer::new(RelayerConfig::parse(&text).expect("the fixture config is valid"));

    let capture = capture::Capture::start();
    let outcome = relayer.run(tokio::time::sleep(ONE_TICK)).await;

    assert!(outcome.stopped_on_request);
    let event = capture.reason("sequencer_unreachable");
    assert_eq!(event.level, tracing::Level::WARN);
    assert_eq!(event.field("account"), Some(ACCOUNT));
}

#[tokio::test]
async fn a_sequencer_that_refuses_the_call_warns_rather_than_reporting_a_balance() {
    // The failure mode this rules out is a balance that defaults to zero when the
    // read fails: that pages an operator about an empty wallet every time the
    // endpoint is wrong, which is the fastest way to make the alert ignored.
    let sequencer = fake_sequencer(500, "upstream is having a bad afternoon").await;
    let capture = capture::Capture::start();

    let outcome = watching(&sequencer).run(tokio::time::sleep(ONE_TICK)).await;

    assert!(outcome.stopped_on_request);
    let event = capture.reason("sequencer_status");
    assert_eq!(event.level, tracing::Level::WARN);
    assert!(
        capture
            .events()
            .iter()
            .all(|event| event.field("level") != Some("empty")),
        "an unreadable balance is not an empty one: {:#?}",
        capture.events()
    );
}
