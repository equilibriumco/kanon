//! A daemon whose log reader has gone away still stops cleanly when asked.
//!
//! The daemon logs to stdout, and `tracing-subscriber` reports a failed write
//! with `eprintln!` by default -- which panics when stderr is broken too. That
//! is the state a daemon is left in when whatever read its output dies: a log
//! shipper that crashed, a terminal that closed, a pipe to a process that
//! exited. The next log line panicked, and on a SIGTERM the next log line is
//! "stop requested", on the main thread: the daemon exited 101 instead of 0,
//! which a supervisor reads as a crash and restarts.
//!
//! Found in the Logos Core module first, where the host closes the module's
//! stderr on every unload and the same panic aborted the host process
//! (`kanon-module/rust-lib/tests/closed_stderr.rs`).
//!
//! Unix only: the stop is a real SIGTERM, sent with `kill`.
#![cfg(unix)]

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn a_daemon_whose_output_is_closed_still_exits_cleanly_on_sigterm() {
    // Nothing listens here, so every round fails and logs: the daemon keeps
    // writing into the closed pipes until the stop.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        listener.local_addr().expect("an address").port()
    };
    let config = std::env::temp_dir().join(format!(
        "kanon-relayer-closed-output-{}.toml",
        std::process::id()
    ));
    std::fs::write(
        &config,
        format!(
            r#"
[data_service]
name = "redstone-primary-prod"
gateways = ["http://127.0.0.1:{port}"]
timeout_ms = 100

[chain]
sequencer_url = "http://127.0.0.1:{port}"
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
        ),
    )
    .expect("the config is written");

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_kanon-relayer"))
        .arg(&config)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the daemon starts");

    // One line read, so the daemon is up and logging before the pipes close.
    let mut stdout = BufReader::new(daemon.stdout.take().expect("stdout"));
    let mut first = String::new();
    stdout
        .read_line(&mut first)
        .expect("the daemon's first log line");
    assert!(
        !first.is_empty(),
        "the daemon logged nothing before exiting"
    );

    // The reader goes away: both ends closed, as when a log shipper dies.
    drop(stdout);
    drop(daemon.stderr.take());
    // Long enough for several failed rounds to log into the closed pipes.
    std::thread::sleep(Duration::from_millis(300));

    let killed = Command::new("kill")
        .args(["-TERM", &daemon.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(killed.success(), "kill failed: {killed:?}");

    let status = daemon.wait().expect("the daemon ends");
    let _ = std::fs::remove_file(&config);
    assert!(
        status.success(),
        "a SIGTERM is an operator's stop and must exit 0; the daemon ended {status:?}"
    );
}
