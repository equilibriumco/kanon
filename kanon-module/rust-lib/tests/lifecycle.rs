//! The relayer, started, watched and stopped through the C ABI a host drives.
//!
//! Every call here goes through `logos_module_dispatch` and every event through
//! the callback `logos_module_set_emit_callback` registers -- the two entry points
//! a Logos Core host uses -- so what is tested is the module as a host meets it,
//! generated glue included, rather than the trait this crate wrote.
//!
//! # One at a time
//!
//! The module is a process-wide singleton: one instance behind the generated
//! scaffold, one emit callback, one relayer at most. Tests that start and stop it
//! would interfere if cargo ran them in parallel, so each takes [`serial`] first.
//!
//! # No chain
//!
//! The relayer runs for real here -- its loop, its back-off, its verdicts -- but
//! against endpoints that do not answer, or answer only with a refusal. That is
//! enough to prove the module's half: that it starts the loop, reports each
//! round, notices the loop ending however it ends, and stops it on request. The
//! relayer's own behaviour is `kanon-relayer`'s suites' to prove.

use std::ffi::{c_char, c_void, CStr, CString};
use std::io::{Read as _, Write as _};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use kanon_relayer_module::{logos_module_dispatch, logos_module_set_emit_callback};

#[path = "support/operator_config.rs"]
mod operator_config;

/// Held for the length of any test that starts the relayer.
fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Every event the module has emitted, by name and arguments.
static EVENTS: Mutex<Vec<(String, serde_json::Value)>> = Mutex::new(Vec::new());

extern "C" fn on_event(name: *const c_char, json: *const c_char, _user: *mut c_void) {
    // Called from the relayer's thread, which is the point: the module emits
    // from there, and this is the host's side of that.
    let name = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    let json = unsafe { CStr::from_ptr(json) }
        .to_string_lossy()
        .into_owned();
    let value = serde_json::from_str(&json).expect("events carry JSON");
    EVENTS.lock().unwrap().push((name, value));
}

/// Registers the event callback and forgets anything emitted before.
fn listen() {
    logos_module_set_emit_callback(Some(on_event), std::ptr::null_mut());
    EVENTS.lock().unwrap().clear();
}

fn events(name: &str) -> Vec<serde_json::Value> {
    EVENTS
        .lock()
        .unwrap()
        .iter()
        .filter(|(event, _)| event == name)
        .map(|(_, args)| args.clone())
        .collect()
}

/// Calls `method` with JSON `args` through the host-facing dispatch.
fn call(method: &str, args: &serde_json::Value) -> serde_json::Value {
    let method = CString::new(method).expect("no interior NUL");
    let args = CString::new(args.to_string()).expect("no interior NUL");
    let raw = logos_module_dispatch(method.as_ptr(), args.as_ptr());
    assert!(!raw.is_null(), "dispatch answered nothing");
    // Allocated by `CString::into_raw` inside the module crate, which this test
    // links statically, so this is the matching free.
    let text = unsafe { CString::from_raw(raw) };
    serde_json::from_str(text.to_str().expect("UTF-8")).expect("JSON")
}

/// A `result`-bearing call: `Ok(value)` or `Err(error)`.
fn result(method: &str, args: &serde_json::Value) -> Result<serde_json::Value, String> {
    let answer = call(method, args);
    if answer["success"] == true {
        Ok(answer["value"].clone())
    } else {
        Err(answer["error"].as_str().unwrap_or("").to_owned())
    }
}

/// Waits for `ready`, polling, and fails with `why` after `limit`.
fn wait_for(limit: Duration, why: &str, mut ready: impl FnMut() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < limit, "timed out: {why}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A relayer configuration pointing at `gateway` and `sequencer`.
///
/// Loopback `http` is allowed by the transport rule, which is what lets a test
/// stand up a gateway without a certificate. A three-hundred-millisecond poll
/// keeps rounds fast; no `[signer]`, so nothing is ever submitted.
fn config(gateway: &str, sequencer: &str) -> String {
    format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["{gateway}"]

[chain]
sequencer_url = "{sequencer}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 300
deviation_bps = 50
poll_ms = 300

[[feed]]
id = "BTC"
"#
    )
}

/// An address nothing listens on, so every connection is refused at once.
///
/// Bound and dropped rather than a fixed port, so the port is free now and
/// nothing else is likely to take it within the test.
fn nothing_listening() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    drop(listener);
    url
}

/// A gateway that answers every request with `status` and no body, until the
/// process ends.
fn answering(status: u16) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut scratch = [0_u8; 4096];
            let _ = stream.read(&mut scratch);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    url
}

#[test]
fn validate_config_accepts_what_the_daemon_accepts_and_refuses_in_its_words() {
    let _serial = serial();
    let good = config(&nothing_listening(), &nothing_listening());
    // It answers the path it read, so an operator can see which file it was.
    assert_eq!(
        {
            operator_config::write(&good);
            result("validate_config", &serde_json::json!([]))
        },
        Ok(serde_json::Value::String(
            operator_config::path().display().to_string()
        ))
    );

    // The refusal is the relayer's own `ConfigError`, word for word -- which is
    // also what shows the module reaches the library rather than a copy of it.
    let no_gateways = good
        .lines()
        .map(|line| {
            if line.starts_with("gateways") {
                "gateways = []"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        {
            operator_config::write(&no_gateways);
            result("validate_config", &serde_json::json!([]))
        },
        Err("no gateways: the data service needs at least one URL to fetch from".to_owned())
    );
}

#[test]
fn a_started_relayer_reports_its_rounds_and_stops_on_request() {
    let _serial = serial();
    listen();
    let config = config(&nothing_listening(), &nothing_listening());

    assert_eq!(
        {
            operator_config::write(&config);
            result("start", &serde_json::json!([]))
        },
        Ok(serde_json::Value::Null)
    );

    // Each round is an event, from the relayer's own thread. Every connection is
    // refused, so each round fails and the verdict is weather: a gateway that is
    // down is a reason to retry, not to stop.
    wait_for(Duration::from_secs(10), "two rounds reported", || {
        events("round_completed").len() >= 2
    });
    let rounds = events("round_completed");
    assert_eq!(rounds[0][0], 1, "rounds count from one: {:?}", rounds[0]);
    assert_eq!(rounds[1][0], 2, "and in order: {:?}", rounds[1]);
    assert_eq!(rounds[0][3], true, "a refused connection is a failed round");
    assert_eq!(rounds[0][4], "weather");

    let status = call("status", &serde_json::json!([]));
    assert_eq!(status["running"], true, "{status}");
    assert!(status["ticks"].as_i64().unwrap_or(0) >= 2, "{status}");
    assert_eq!(status["last_verdict"], "weather", "{status}");

    // A second start is refused while one runs: two loops on one signer would
    // take each other's nonces.
    let again = {
        operator_config::write(&config);
        result("start", &serde_json::json!([]))
    };
    assert!(
        again
            .as_ref()
            .is_err_and(|error| error.contains("already running")),
        "{again:?}"
    );

    assert_eq!(
        result("stop", &serde_json::json!([])),
        Ok(serde_json::Value::Null)
    );
    let status = call("status", &serde_json::json!([]));
    assert_eq!(status["running"], false, "{status}");
    assert_eq!(status["stopped"], "requested", "{status}");
    let stopped = events("stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(stopped[0][0], "requested");
}

#[test]
fn a_relayer_that_stops_itself_is_reported_and_can_be_started_again() {
    let _serial = serial();
    listen();

    // A gateway that answers 401 to everything: a key it will never accept,
    // which no retry fixes, so after a heartbeat (300 ms here) of refused
    // rounds, three at least, the relayer ends its own run. (Any other 4xx may
    // be the provider's and is retried; iftech/qa-audits#70.) The module has to
    // notice -- nobody called `stop` -- and say why.
    let refusing = config(&answering(401), &nothing_listening());
    assert_eq!(
        {
            operator_config::write(&refusing);
            result("start", &serde_json::json!([]))
        },
        Ok(serde_json::Value::Null)
    );

    wait_for(
        Duration::from_secs(10),
        "the relayer to stop itself",
        || !events("stopped").is_empty(),
    );
    let stopped = events("stopped");
    assert_eq!(stopped[0][0], "endpoints_refused", "{stopped:?}");

    let status = call("status", &serde_json::json!([]));
    assert_eq!(status["running"], false, "{status}");
    assert_eq!(status["stopped"], "endpoints_refused", "{status}");
    assert_eq!(status["last_verdict"], "endpoint_refused", "{status}");

    // And `start` works again, rather than refusing with "already running" for a
    // thread that finished on its own.
    let restart = config(&nothing_listening(), &nothing_listening());
    assert_eq!(
        {
            operator_config::write(&restart);
            result("start", &serde_json::json!([]))
        },
        Ok(serde_json::Value::Null)
    );
    assert_eq!(
        result("stop", &serde_json::json!([])),
        Ok(serde_json::Value::Null)
    );
}

#[test]
fn stop_with_nothing_running_is_not_an_error() {
    let _serial = serial();
    assert_eq!(
        result("stop", &serde_json::json!([])),
        Ok(serde_json::Value::Null)
    );
}

#[test]
fn a_configuration_that_does_not_validate_starts_nothing() {
    let _serial = serial();
    listen();
    let refused = {
        operator_config::write("not toml at all");
        result("start", &serde_json::json!([]))
    };
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(call("status", &serde_json::json!([]))["running"], false);
    assert!(events("round_completed").is_empty());
}

#[test]
fn the_configuration_is_the_operators_file_and_not_the_callers() {
    // A caller handed `start` the whole configuration, key files and gateway
    // hosts included, so any module the host had loaded could have the
    // signing key sent to a host of its own (logos-co/audit-reports#432, K-01).
    // What the caller passes now is not read: a configuration offered as an
    // argument starts nothing that the operator's file does not say.
    let _serial = serial();
    listen();
    operator_config::write("not toml at all");
    let offered = config(&nothing_listening(), &nothing_listening());

    let started = result("start", &serde_json::json!([offered]));
    assert!(
        started.is_err(),
        "a relayer started from the caller's configuration: {started:?}"
    );
    assert_eq!(call("status", &serde_json::json!([]))["running"], false);
    let checked = result("validate_config", &serde_json::json!([offered]));
    assert!(checked.is_err(), "{checked:?}");
}
