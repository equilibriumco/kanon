//! Kanon's relayer as a Logos Core module (F8).
//!
//! The shell, and only the shell. The relaying itself is `kanon_relayer`, a plain
//! library, which is how `logos-chat-module` is arranged and why the relayer was
//! written as a library rather than a `main` in the first place (M4-01): this
//! module and the headless daemon are two thin wrappers over one implementation,
//! so there is exactly one relayer to review.
//!
//! The contract is `kanon_relayer.lidl`. `logos-lidl-gen` turns it into a trait,
//! [`KanonRelayerModule`], plus the C ABI the builder's Qt glue drives; this crate
//! implements the trait and registers the implementation.
//!
//! # Threads
//!
//! The host calls every method on its dispatch thread, and the relayer's loop
//! runs until it is told to stop, so it cannot run there. `start` hands the loop
//! a thread and a tokio runtime of its own; `stop` signals it and joins. What the
//! loop reports -- each round, and how it ended -- goes into [`Shared`] for
//! `status` and out as an event, both from the loop's thread. The generated
//! emitters take a lock and call the host's callback, so they are safe to call
//! from there; `logos-chat-module` emits from its worker threads the same way.

use std::sync::{Arc, Mutex, Once, PoisonError};
use std::thread::JoinHandle;

use kanon_relayer::{Relayer, RelayerConfig, RunOutcome, Tick};

// The module-impl C ABI scaffold generated from `kanon_relayer.lidl`: the trait,
// `install`, dispatch, the event emitters, and the `#[no_mangle] logos_module_*`
// exports. Machine output rather than hand-maintained, so it opts out of the
// lints the rest of this crate is held to -- the arrangement `logos-chat-module`
// uses.
mod generated {
    #![allow(warnings)]
    #![allow(clippy::all)]
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/generated/provider_gen.rs"
    ));
}
pub use generated::*;

mod reads;

/// Why a run ended, in the vocabulary `Status.stopped` and the `stopped` event use.
fn stop_reason(outcome: &RunOutcome) -> &'static str {
    if outcome.stopped_on_request {
        "requested"
    } else if outcome.endpoints_refused {
        "endpoints_refused"
    } else {
        // The loop ended without being asked and without a refusal: it could not
        // run at all. Today that is a TLS stack that would not build.
        "failed"
    }
}

/// A count as the contract's `int`, which the generated code carries as `i64`.
fn int(value: impl TryInto<i64>) -> i64 {
    value.try_into().unwrap_or(i64::MAX)
}

/// What the loop has reported, read by `status` and written from the loop's thread.
#[derive(Debug, Default)]
struct Shared {
    running: bool,
    ticks: u64,
    failures: u32,
    last_verdict: Option<&'static str>,
    stopped: Option<&'static str>,
}

/// A relayer that `start` launched and `stop` has not yet joined.
struct Running {
    stop: tokio::sync::oneshot::Sender<()>,
    thread: JoinHandle<()>,
}

/// The contract's implementation.
#[derive(Default)]
pub struct KanonRelayer {
    running: Option<Running>,
    shared: Arc<Mutex<Shared>>,
    /// The relayer `start` last launched, kept after it stops, for the gateway
    /// keys `dry_run` sends: the contract's `dry_run` names a gateway by URL and
    /// carries no key, so a gateway its configuration gives a key file is sent
    /// the key the relayer's next round would send. @diogofriggo on #144.
    relayer: Option<Arc<Relayer>>,
}

impl KanonRelayer {
    /// The shared state, whatever a panicking writer left it as.
    ///
    /// Recovered rather than propagated: the crate builds with `panic = "abort"`
    /// in release, so a poisoned lock is only reachable in a debug build, and a
    /// `status` that answers is more use than one that fails.
    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Joins a loop that has already ended on its own, so `start` can run again.
    ///
    /// A relayer that stopped itself -- its gateways refused, or it could not run
    /// -- leaves its thread finished but not joined. Without this, `start` would
    /// refuse forever with "already running" for a relayer that is not.
    ///
    /// With `reported`, a loop that has reported itself stopped counts as ended
    /// too, though its thread may still be dropping its runtime: the report
    /// comes first, so a `start` sent on the `stopped` event could land in
    /// between and be refused for a relayer that had already said it was gone.
    /// Joining such a thread waits for that drop, which waits for any blocking
    /// work still in flight -- a DNS lookup, which reqwest does on the blocking
    /// pool -- so only `start` asks for it. `status` is a liveness probe and
    /// must not wait on the network: it joins only a thread already finished.
    /// @diogofriggo on #146.
    fn reap(&mut self, reported: bool) {
        let ended = reported && !self.shared().running;
        if self
            .running
            .as_ref()
            .is_some_and(|running| ended || running.thread.is_finished())
        {
            if let Some(running) = self.running.take() {
                let _ = running.thread.join();
            }
        }
    }
}

/// The variable that names the operator's configuration file.
pub const CONFIG_VARIABLE: &str = "KANON_RELAYER_CONFIG";

/// The most a configuration file may weigh. A relayer's is a few kilobytes.
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Where the operator's configuration is: [`CONFIG_VARIABLE`], else
/// `$XDG_CONFIG_HOME/kanon/relayer.toml`, else `~/.config/kanon/relayer.toml`.
///
/// From the host's environment, which is the operator's, and never from a
/// caller. `start` took the configuration as text, and a configuration names
/// the key files the relayer reads and the hosts it sends keys to; the host
/// does not limit which module may call this one, so any loaded module could
/// name the signing key's file as a gateway key and a host of its own as the
/// gateway, and receive the key on the first round. logos-co/audit-reports#432,
/// K-01. `validate_config` took text too, and its errors said which paths
/// held keys.
fn config_path() -> Result<std::path::PathBuf, String> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(path) = set(CONFIG_VARIABLE) {
        return Ok(path.into());
    }
    if let Some(dir) = set("XDG_CONFIG_HOME") {
        return Ok(std::path::PathBuf::from(dir).join("kanon/relayer.toml"));
    }
    if let Some(home) = set("HOME") {
        return Ok(std::path::PathBuf::from(home).join(".config/kanon/relayer.toml"));
    }
    Err(format!(
        "no relayer configuration: set {CONFIG_VARIABLE} to its path in the host's environment"
    ))
}

/// The operator's configuration, read from [`config_path`] and validated as
/// the daemon validates it, with the path it came from.
fn operator_config() -> Result<(std::path::PathBuf, RelayerConfig), String> {
    let (path, text) = operator_text()?;
    let config = RelayerConfig::parse(&text).map_err(|error| error.to_string())?;
    Ok((path, config))
}

/// The operator's configuration file's text, and its path.
fn operator_text() -> Result<(std::path::PathBuf, String), String> {
    use std::io::Read as _;

    let path = config_path()?;
    let unreadable = |detail: String| {
        format!(
            "the relayer configuration {} could not be read: {detail}",
            path.display()
        )
    };
    let file = std::fs::File::open(&path).map_err(|error| unreadable(error.to_string()))?;
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|error| unreadable(error.to_string()))?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(unreadable(format!(
            "it passes {MAX_CONFIG_BYTES} bytes, which no configuration needs"
        )));
    }
    Ok((path, text))
}

/// The sequencer and gateways the operator's configuration names, and the
/// file's path.
///
/// Through [`RelayerConfig::endpoints`], which reads no key and checks no
/// other rule: the dashboard's reads need these two fields, and validating
/// the whole configuration read the signing key on every poll and failed the
/// reads over a key mid-rotation or a trigger typo. @diogofriggo on #148.
///
/// What goes back to the caller is that the configuration could not be read
/// and where it is, never why: any module may call the reads, and the reason
/// can name files. The reason is logged, which is the operator's.
fn operator_endpoints() -> Result<(std::path::PathBuf, kanon_relayer::Endpoints), String> {
    let refused = |path: Option<&std::path::Path>, detail: &str| {
        logging();
        tracing::warn!(
            reason = "relayer_configuration_unreadable",
            detail,
            "the dashboard's reads could not read the operator's relayer configuration"
        );
        match path {
            Some(path) => format!(
                "the operator's relayer configuration {} could not be read, so no read is \
                 made; its log says why",
                path.display()
            ),
            None => "the operator's relayer configuration could not be found, so no read is \
                     made; set KANON_RELAYER_CONFIG in the host's environment"
                .to_owned(),
        }
    };
    let path = config_path().map_err(|error| refused(None, &error))?;
    let (path, text) = operator_text().map_err(|error| refused(Some(&path), &error))?;
    let endpoints = RelayerConfig::endpoints(&text)
        .map_err(|error| refused(Some(&path), &error.to_string()))?;
    Ok((path, endpoints))
}

/// The configured sequencer, if `sequencer_url` names it, in the
/// configuration's own spelling, which is what the read then uses.
///
/// The reads took any URL from their caller, and the host does not limit which
/// module may call this one, so any loaded module had requests to any HTTPS
/// host or loopback port, with a path and query of its choosing, and the
/// answer's status and error text back (logos-co/audit-reports#432, K-06). The
/// operator's configuration is the one list of hosts this machine is meant to
/// reach for Kanon. Nothing is sent before this passes. URLs match as
/// [`kanon_relayer::gateway::same_url`] says.
fn operator_sequencer(sequencer_url: &str) -> Result<String, String> {
    let (path, endpoints) = operator_endpoints()?;
    configured_sequencer(&path, &endpoints, sequencer_url)
}

/// As [`operator_sequencer`], and the configured gateway `gateway` names too.
fn operator_sequencer_and_gateway(
    sequencer_url: &str,
    gateway: &str,
) -> Result<(String, String), String> {
    let (path, endpoints) = operator_endpoints()?;
    let sequencer = configured_sequencer(&path, &endpoints, sequencer_url)?;
    let gateway = endpoints
        .gateways
        .iter()
        .find(|configured| kanon_relayer::gateway::same_url(configured, gateway))
        .cloned()
        .ok_or_else(|| {
            format!(
                "{gateway} is not a gateway the relayer configuration {} names; reads go only \
                 to the operator's configured endpoints",
                path.display()
            )
        })?;
    Ok((sequencer, gateway))
}

fn configured_sequencer(
    path: &std::path::Path,
    endpoints: &kanon_relayer::Endpoints,
    sequencer_url: &str,
) -> Result<String, String> {
    if kanon_relayer::gateway::same_url(sequencer_url, &endpoints.sequencer_url) {
        Ok(endpoints.sequencer_url.clone())
    } else {
        Err(format!(
            "{sequencer_url} is not the sequencer the relayer configuration {} names; reads go \
             only to the operator's configured endpoints",
            path.display()
        ))
    }
}

/// Installs a log subscriber once per process, so the relayer's logs go somewhere.
///
/// The daemon installs its own in `main`; inside a host nothing does. `try_init`
/// rather than `init`, because another module in the same process may already
/// have installed one, and refusing to start a relayer over logging would be the
/// wrong way round. `KANON_RELAYER_LOG` filters, as it does for the daemon.
fn logging() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let filter = tracing_subscriber::EnvFilter::try_from_env("KANON_RELAYER_LOG")
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
        // No colour: the host captures stderr into its own log file, where
        // escape codes are noise. Seen in a headless `logoscore`'s log before
        // this was set.
        //
        // No internal-error reports: on a failed write the subscriber falls
        // back to `eprintln!`, which panics when stderr is broken -- and a host
        // closes the module's stderr on unload, before the relayer has logged
        // its own stop. Under `panic = "abort"` that killed the host process
        // mid-shutdown, every time (`tests/closed_stderr.rs`). A log line
        // nobody is reading is not worth a crash.
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .with_ansi(false)
            .log_internal_errors(false)
            .try_init();
    });
}

impl KanonRelayerModule for KanonRelayer {
    fn version(&mut self) -> String {
        // The relayer library's version rather than this crate's: the question a
        // host asks is which relayer it has loaded.
        kanon_relayer::VERSION.to_owned()
    }

    fn validate_config(&mut self) -> Result<serde_json::Value, String> {
        // The daemon's own validation, so a configuration this accepts is one the
        // daemon would start with, and the refusal is word for word the daemon's.
        let (path, _) = operator_config()?;
        Ok(serde_json::Value::String(path.display().to_string()))
    }

    fn start(&mut self) -> Result<serde_json::Value, String> {
        let (_, config) = operator_config()?;
        // The gateway key files are read now, as the daemon reads them at
        // startup, so a missing or exposed one is `start`'s error rather than a
        // run of refused rounds. What was read seeds the rounds' last good keys.
        let gateways = config.gateways().map_err(|error| error.to_string())?;

        self.reap(true);
        if self.running.is_some() {
            return Err("a relayer is already running; stop it first".to_owned());
        }

        // Built here rather than on the new thread, so a runtime that cannot be
        // built is an error `start` returns rather than a thread that dies with
        // nobody to tell.
        let runtime = tokio::runtime::Runtime::new()
            .map_err(|error| format!("cannot start the async runtime: {error}"))?;

        logging();
        let relayer = Arc::new(Relayer::new(config).with_keys(gateways));
        self.relayer = Some(Arc::clone(&relayer));
        *self.shared() = Shared {
            running: true,
            ..Shared::default()
        };

        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let shared = Arc::clone(&self.shared);
        let thread = std::thread::Builder::new()
            .name("kanon-relayer".to_owned())
            .spawn(move || {
                let observed = Arc::clone(&shared);
                let outcome = runtime.block_on(relayer.run_observed(
                    // A dropped sender means the module is going away, which is a
                    // stop too.
                    async {
                        let _ = stopped.await;
                    },
                    move |tick: &Tick<'_>| {
                        let verdict = tick.outcome.verdict.code();
                        {
                            let mut state = observed.lock().unwrap_or_else(PoisonError::into_inner);
                            state.ticks = tick.number;
                            state.failures = tick.failures;
                            state.last_verdict = Some(verdict);
                        }
                        emit_round_completed(
                            int(tick.number),
                            int(tick.outcome.assessed),
                            int(tick.outcome.due),
                            tick.outcome.failed(),
                            verdict,
                            int(tick.failures),
                        );
                    },
                ));

                let reason = stop_reason(&outcome);
                {
                    let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
                    state.running = false;
                    state.ticks = outcome.ticks;
                    state.failures = outcome.failures;
                    state.stopped = Some(reason);
                }
                emit_stopped(reason, int(outcome.ticks));
            });

        // `Shared` already says running, so a thread that never started has to
        // take that back, or `status` reports a relayer that does not exist until
        // the next successful `start` -- and a failed spawn is resource
        // exhaustion, which is exactly when an operator reads `status`.
        // `"failed"` is the contract's word for a run that could not run at all.
        // @diogofriggo on #89.
        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => {
                *self.shared() = Shared {
                    stopped: Some("failed"),
                    ..Shared::default()
                };
                return Err(format!("cannot start the relayer's thread: {error}"));
            }
        };

        self.running = Some(Running { stop, thread });
        Ok(serde_json::Value::Null)
    }

    fn stop(&mut self) -> Result<serde_json::Value, String> {
        let Some(running) = self.running.take() else {
            return Ok(serde_json::Value::Null);
        };
        // Refused only if the loop has already ended, in which case there is
        // nothing to signal and the join below returns at once.
        let _ = running.stop.send(());
        running
            .thread
            .join()
            .map_err(|_| "the relayer's thread panicked".to_owned())?;
        Ok(serde_json::Value::Null)
    }

    fn status(&mut self) -> Status {
        self.reap(false);
        let state = self.shared();
        Status {
            running: state.running,
            ticks: int(state.ticks),
            failures: int(state.failures),
            last_verdict: state.last_verdict.map(str::to_owned),
            stopped: state.stopped.map(str::to_owned),
        }
    }

    fn feed_status(
        &mut self,
        sequencer_url: String,
        program_id: String,
        feed: String,
    ) -> FeedStatus {
        let sequencer_url = match operator_sequencer(&sequencer_url) {
            Ok(sequencer_url) => sequencer_url,
            Err(error) => return reads::refused_status(&feed, error),
        };
        reads::feed_status(&sequencer_url, &program_id, &feed)
    }

    fn dry_run(
        &mut self,
        sequencer_url: String,
        program_id: String,
        feed: String,
        gateway: String,
        data_service: String,
    ) -> DryRun {
        let (sequencer_url, gateway) =
            match operator_sequencer_and_gateway(&sequencer_url, &gateway) {
                Ok(both) => both,
                Err(error) => return reads::refused_dry_run(&feed, error),
            };
        // The keys `start`'s configuration gives this gateway, if any, as the
        // relayer's next round would send them: re-read, or the last good one
        // while a rotation is in progress, and never one from an exposed file.
        // A gateway it does not name is fetched without one, which `RedStone`'s
        // refuse. URLs match as `same_url` says, so the form's URL finds the
        // configured one with or without a trailing `/` or a default port.
        //
        // Every key for the URL is a candidate, tried in order until one is
        // answered, as the round tries every entry: the dry run used only the
        // first key that read, so a revoked key listed before a valid one made
        // it fail where live rounds succeed. @diogofriggo on #144.
        let mut first_error = None;
        let mut candidates = Vec::new();
        if let Some(relayer) = &self.relayer {
            let entries = &relayer.config().data_service.gateways;
            for (entry, key) in entries.iter().zip(relayer.keys_preview()) {
                if !kanon_relayer::gateway::same_url(entry.url(), &gateway) {
                    continue;
                }
                match key {
                    Ok(configured) => candidates.push(kanon_relayer::Gateway {
                        url: entry.url().to_owned(),
                        ..configured
                    }),
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                }
            }
        }
        if candidates.is_empty() {
            match first_error {
                Some(error) => return reads::refused_dry_run(&feed, error.to_string()),
                None => candidates.push(kanon_relayer::Gateway::open(gateway)),
            }
        }
        reads::dry_run(
            &sequencer_url,
            &program_id,
            &feed,
            &candidates,
            &data_service,
        )
    }

    fn about_to_unload(&mut self) -> logos_rust_sdk::Shutdown {
        // Stopped and joined before the host unloads the image the loop's code
        // lives in. Synchronous, because by the time this returns there is
        // nothing left running.
        //
        // The join cannot stall the host's unload, although a round can spend a
        // full `timeout_ms` on a gateway: the loop races every round against the
        // stop in one `select!`, so the stop abandons a round in flight rather
        // than waiting it out, and the thread returns promptly. In
        // `kanon-relayer` that is `a_stop_during_a_fetch_does_not_wait_for_the_gateway`
        // mid-round and `a_stop_during_the_wait_is_honoured_without_waiting_out_the_heartbeat`
        // between rounds; the host check's unload steps are the same property
        // seen from a host.
        let _ = self.stop();
        logos_rust_sdk::Shutdown::Synchronous
    }
}

/// Registers [`KanonRelayer`] as this module's implementation.
///
/// Called by the generated scaffold through a declared-but-undefined symbol,
/// which is how static linking guarantees this object is pulled in.
#[no_mangle]
pub extern "Rust" fn logos_module_install() {
    install::<KanonRelayer>();
}
