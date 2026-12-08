//! The headless daemon: the Logos Core shell over [`kanon_relayer`].
//!
//! Takes one argument, the path to an operator's TOML configuration, and runs
//! until the process is asked to stop. Everything it does is in the library, so
//! the Logos module shell can be the same few lines against the same `Relayer`.
//!
//! ```sh
//! kanon-relayer /etc/kanon/relayer.toml
//! ```
//!
//! `relayer.example.toml` beside this crate is a working starting point, with the
//! reasoning for each value; `tests/example_config.rs` parses it, so it cannot
//! drift from what the daemon accepts.

use std::process::ExitCode;

use kanon_relayer::{Relayer, RelayerConfig};

fn main() -> ExitCode {
    // JSON off a flag rather than always: an operator tailing a terminal wants
    // lines, and a log shipper wants objects. M4-06 owns the field set; this is
    // the seam it fills.
    let json_logs = std::env::var("KANON_RELAYER_LOG_JSON").is_ok();
    let filter = tracing_subscriber::EnvFilter::try_from_env("KANON_RELAYER_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    //
    // No internal-error reports, in either format: on a failed write the
    // subscriber falls back to `eprintln!`, which panics when stderr is broken
    // too. A daemon whose log reader died then panicked on its next line, and on
    // a SIGTERM that line is "stop requested" -- exit 101 for an operator's
    // stop, which a supervisor restarts (`tests/closed_output.rs`). A log line
    // nobody is reading is not worth the exit code.
    if json_logs {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .log_internal_errors(false)
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .log_internal_errors(false)
            .init();
    }

    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: kanon-relayer <config.toml>");
        return ExitCode::from(2);
    };

    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            tracing::error!(path = %path, %error, "cannot read the config");
            return ExitCode::from(2);
        }
    };

    // Validated before the runtime starts, so a bad config costs a message and not
    // a daemon that comes up and then fails on its first tick.
    let config = match RelayerConfig::parse(&text) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(path = %path, %error, "the config was refused");
            return ExitCode::from(2);
        }
    };

    // The gateway keys are read at startup too, not only each round, so a
    // missing or exposed key file stops the daemon here with the file named,
    // rather than as a run of refused rounds. What was read seeds the rounds'
    // last good keys (`Relayer::with_keys`).
    let gateways = match config.gateways() {
        Ok(gateways) => gateways,
        Err(error) => {
            tracing::error!(path = %path, %error, "a gateway key was refused");
            return ExitCode::from(2);
        }
    };

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "cannot start the async runtime");
            return ExitCode::FAILURE;
        }
    };

    // The shutdown future must resolve to `()`, so whether it was a real request
    // is carried out of it rather than returned from it.
    let listening = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = std::sync::Arc::clone(&listening);
    let outcome = runtime.block_on(async move {
        Relayer::new(config)
            .with_keys(gateways)
            .run(async move {
                let requested = shutdown_signal().await;
                observed.store(requested, std::sync::atomic::Ordering::SeqCst);
            })
            .await
    });
    let requested = listening.load(std::sync::atomic::Ordering::SeqCst);

    // `outcome.stopped_on_request` is the loop's view: its shutdown future
    // resolved. That is true even when the future resolved because the signal
    // handlers could not be registered, so logging it raw claimed a clean
    // operator shutdown beside an exit code that says failure -- the log and the
    // exit contradicting each other in the one place an operator reads both.
    // Copilot on #82. What is logged now is what the exit code is derived from,
    // with `signal_registered` there to explain a `false`.
    tracing::info!(
        ticks = outcome.ticks,
        stopped_on_request = outcome.stopped_on_request && requested,
        signal_registered = requested,
        failures = outcome.failures,
        "relayer stopped"
    );

    // A daemon that fell out of its own loop must not report success. A
    // supervisor reads the exit code and nothing else, and a clean exit is an
    // instruction not to restart -- which is the opposite of what a loop that
    // ended without being asked needs. Copilot on #82.
    //
    // Three codes rather than two, and the third is the correction @diogofriggo
    // brought on #83. The one condition the daemon ends its own run for is that
    // every gateway refused for a reason no retry can change, which `RELAYER.md`
    // correctly calls a configuration error -- and it was reported as
    // `FAILURE`, the code the same document tells a supervisor to restart on.
    // The supervisor would walk it into the same 403, a heartbeat later,
    // forever: the crash loop `REFUSALS_BEFORE_STOPPING` exists to avoid,
    // arrived at more slowly.
    //
    // A failing config *file* and a failing config *endpoint* are distinguishable
    // at three in the morning and worth distinguishing, so the endpoint case gets
    // its own code rather than borrowing 2. What stays true of both is that
    // restarting will not help.
    if outcome.stopped_on_request && requested {
        ExitCode::SUCCESS
    } else if outcome.endpoints_refused {
        ExitCode::from(3)
    } else {
        ExitCode::FAILURE
    }
}

/// Resolves when the process is asked to stop, or when it cannot listen.
///
/// The `bool` distinguishes the two. Both end the run, but only one is an
/// operator's request: a daemon that could not register its handlers stopped
/// because it is broken, and reporting that as a clean exit tells a supervisor
/// not to restart it. Copilot on #82.
///
/// Both signals, because the two arrive from different places and mean the same
/// thing here: SIGINT from an operator's terminal, SIGTERM from a service manager
/// or a container runtime. Treating only one of them as a stop is how a daemon
/// ends up being killed instead of shut down -- the same reason
/// `scripts/lez-sequencer.sh` stops the sequencer with SIGINT rather than a
/// default `docker stop`.
async fn shutdown_signal() -> bool {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut interrupt = match signal(SignalKind::interrupt()) {
            Ok(stream) => stream,
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGINT");
                return false;
            }
        };
        let mut terminate = match signal(SignalKind::terminate()) {
            Ok(stream) => stream,
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                return false;
            }
        };
        tokio::select! {
            _ = interrupt.recv() => tracing::info!(signal = "SIGINT", "stop requested"),
            _ = terminate.recv() => tracing::info!(signal = "SIGTERM", "stop requested"),
        }
        true
    }

    #[cfg(not(unix))]
    {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for ctrl-c");
            return false;
        }
        true
    }
}
