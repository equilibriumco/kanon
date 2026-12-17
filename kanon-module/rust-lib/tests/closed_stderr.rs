//! A host that stops reading the module's stderr must not take the relayer down.
//!
//! A Logos Core host runs each module in a `logos_host` process of its own and
//! reads that process's stderr into the daemon's log. On unload or shutdown the
//! daemon stops reading before the module has finished, so the relayer's last
//! log lines -- "shutdown requested, stopping" among them -- are written to a
//! pipe with no reader, and fail with EPIPE.
//!
//! `tracing-subscriber` reports a failed write with `eprintln!` by default, and
//! `eprintln!` panics when stderr is broken. With the release profile's
//! `panic = "abort"` that aborted the host process in the middle of the
//! relayer's clean stop: seen in a headless `logoscore`, where every unload
//! left a core dump (`host-check.sh` is what found it). This reproduces the
//! closed pipe without a host.
//!
//! # Shape
//!
//! The test runs its own binary again as a child with its stderr on a pipe.
//! The child starts the relayer, says so, and waits; the parent closes the
//! pipe and tells the child to stop. A debug build unwinds rather than aborts,
//! so the failure shows as `stop` answering "the relayer's thread panicked"
//! rather than as a signal -- which the child reports on stdout.

use std::ffi::CString;
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};
use std::time::Duration;

use kanon_relayer_module::logos_module_dispatch;

#[path = "support/operator_config.rs"]
mod operator_config;

/// Set in the child, which does the relayer's half.
const CHILD: &str = "KANON_MODULE_CLOSED_STDERR_CHILD";
/// What the child prints once the relayer runs. Searched for rather than
/// matched as a line: with `--nocapture` libtest prints `test NAME ... ` with
/// no newline before running the test, so the marker lands at the end of that.
const STARTED: &str = "kanon-module-child: started";
const NAME: &str = "a_relayer_whose_stderr_is_closed_still_stops_cleanly";

fn call(method: &str, args: &serde_json::Value) -> serde_json::Value {
    let method = CString::new(method).expect("no interior NUL");
    let args = CString::new(args.to_string()).expect("no interior NUL");
    let raw = logos_module_dispatch(method.as_ptr(), args.as_ptr());
    assert!(!raw.is_null(), "dispatch answered nothing");
    let text = unsafe { CString::from_raw(raw) };
    serde_json::from_str(text.to_str().expect("UTF-8")).expect("JSON")
}

fn nothing_listening() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    drop(listener);
    url
}

/// The child: start, report, wait for the word, stop, report how that went.
fn child() {
    let config = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["{gateway}"]

[chain]
sequencer_url = "{gateway}"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 300
deviation_bps = 50
poll_ms = 300

[[feed]]
id = "BTC"
"#,
        gateway = nothing_listening()
    );
    let started = {
        operator_config::write(&config);
        call("start", &serde_json::json!([]))
    };
    assert_eq!(started["success"], true, "{started}");
    // `println!` rather than a raw write: stdout is the one stream the parent
    // keeps reading, and it has to arrive before the parent acts on it.
    println!("{STARTED}");
    std::io::stdout().flush().expect("stdout");

    let mut line = String::new();
    std::io::stdin().read_line(&mut line).expect("stdin");
    // Rounds keep failing against the closed port, and each one logs, so the
    // relayer has written to the closed pipe several times before this.
    std::thread::sleep(Duration::from_millis(300));

    let stopped = call("stop", &serde_json::json!([]));
    println!(
        "stop: {}",
        if stopped["success"] == true {
            "ok".to_owned()
        } else {
            stopped["error"].as_str().unwrap_or("").to_owned()
        }
    );
}

#[test]
fn a_relayer_whose_stderr_is_closed_still_stops_cleanly() {
    if std::env::var_os(CHILD).is_some() {
        return child();
    }

    // `--nocapture`, or libtest would buffer the fallback `eprintln!` itself
    // and it would never meet the closed pipe.
    let mut process = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the child starts");

    let mut stdout = BufReader::new(process.stdout.take().expect("stdout"));
    let mut seen = Vec::new();
    loop {
        let mut line = String::new();
        let read = stdout.read_line(&mut line).expect("the child's stdout");
        assert!(
            read > 0,
            "the child ended before starting the relayer: {seen:?}"
        );
        if line.contains(STARTED) {
            break;
        }
        seen.push(line);
    }

    // What the daemon does: stop reading, and close its end.
    drop(process.stderr.take());
    // And then the stop.
    writeln!(process.stdin.take().expect("stdin"), "stop").expect("the child's stdin");

    let mut rest = String::new();
    std::io::Read::read_to_string(&mut stdout, &mut rest).expect("the child's stdout");
    let status = process.wait().expect("the child ends");

    let answer = rest
        .lines()
        .find_map(|line| line.strip_prefix("stop: "))
        .unwrap_or("<no answer>");
    assert_eq!(
        answer, "ok",
        "the relayer did not survive its stderr closing: {rest}"
    );
    assert!(status.success(), "{status:?}: {rest}");
}
