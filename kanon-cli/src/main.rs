//! The Kanon CLI: `kanon`.
//!
//! U3 asks for one tool covering both modes -- submit, query, register and
//! deregister feeds, update signer sets, and an off-chain pull dry-run. This is
//! the shell over it; each subcommand lives in its own module.
//!
//! # Two audiences, one surface
//!
//! An operator at a terminal and a script are both callers, and they want
//! different things from the same command. Every subcommand therefore prints a
//! human rendering by default and a JSON object under `--json`, and **the exit
//! code is the machine-readable part either way**: a script that only checks
//! status never has to parse anything.
//!
//! `--json` covers failures too, and that is deliberate rather than incidental.
//! Exit 3 -- "the chain answered and there is nothing there" -- is a *normal*
//! answer to a script's question, so "prints a JSON object under `--json`" and
//! "prints a sentence under `--json`" would be two contracts for one flag.
//! Under the flag a failure is `{"error": ..., "code": ...}` on stderr; without
//! it, a sentence. @diogofriggo on #85.
//!
//! # What the exit codes mean
//!
//! Borrowed from the relayer's, because an operator running both should not have
//! to learn two schemes:
//!
//! | code | meaning |
//! | --- | --- |
//! | 0 | it worked |
//! | 1 | the chain or the network would not cooperate; retrying may help |
//! | 2 | the arguments or the key were wrong; retrying will not help |
//! | 3 | the chain answered and there is nothing there |
//! | 4 | a bug in `kanon`: it produced an answer it could not render |
//!
//! 4 exists so the other three stay true. There was one reachable-in-principle
//! path -- a `serde_json` failure on the `--json` rendering -- reported as 2,
//! which told a caller their arguments were wrong when they were not. No input
//! reaches it today, and that is the point: an exit table presented as an
//! interface should not carry an arm that says something false.
//!
//! 3 is separate from 2 because the two are not alike to a caller. A feed that
//! has never published is a true answer to the question asked -- and a feed
//! registered an hour ago will publish later, so telling a script "retrying will
//! not help" would be wrong. It is not 0 either: a script asking for a price
//! must not read "no price" as success.
#![forbid(unsafe_code)]

use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod admin;
mod chain;
mod query;
mod submit;

/// Kanon's operator and user CLI.
#[derive(Debug, Parser)]
#[command(name = "kanon", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    #[command(flatten)]
    endpoint: chain::Endpoint,

    /// Print a JSON object rather than a human rendering.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Read the canonical price account for a feed (M4-14).
    Query(query::Args),

    /// Fetch a gateway and push one price onto the chain (M4-13).
    Submit(submit::Args),

    /// Bring a feed into existence (M4-15). Admin only.
    Register(admin::RegisterArgs),

    /// Retire a feed (M4-15). Admin only.
    Deregister(admin::FeedArgs),

    /// Replace a feed's signer set and threshold (M4-15). Admin only.
    Signers(admin::SignersArgs),
}

/// What went wrong, at the resolution the exit code turns on.
#[derive(Debug, thiserror::Error)]
enum Failure {
    /// The chain or the network. Retrying may help.
    #[error("{0}")]
    Chain(String),

    /// The arguments, the key, or what came back. Retrying will not help.
    #[error("{0}")]
    Refused(String),

    /// The chain answered, and there is nothing there.
    #[error("{0}")]
    Absent(String),

    /// `kanon` itself. Not the caller's doing, and not retryable.
    #[error("{0}")]
    Bug(String),
}

impl Failure {
    const fn code(&self) -> u8 {
        match self {
            Self::Chain(_) => 1,
            Self::Refused(_) => 2,
            Self::Absent(_) => 3,
            Self::Bug(_) => 4,
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    // A current-thread runtime: the CLI runs one command and exits, so a thread
    // pool is a pool of one plus the cost of building it.
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("kanon: cannot start the async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    let result = runtime.block_on(async {
        match &cli.command {
            Command::Query(args) => query::run(args, &cli.endpoint, cli.json).await,
            Command::Submit(args) => submit::run(args, &cli.endpoint, cli.json).await,
            Command::Register(args) => admin::register(args, &cli.endpoint, cli.json).await,
            Command::Deregister(args) => admin::deregister(args, &cli.endpoint, cli.json).await,
            Command::Signers(args) => admin::signers(args, &cli.endpoint, cli.json).await,
        }
    });

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            report(&failure, cli.json);
            ExitCode::from(failure.code())
        }
    }
}

/// Puts a failure where the caller asked for its output.
///
/// stderr under both renderings, so a script redirecting stdout still gets the
/// answer on the channel it expects and the diagnosis on the other. The JSON
/// carries the exit code as a field as well, because a shell pipeline that reads
/// the object has often already lost `$?`.
///
/// The message goes through `serde_json::Value`, whose `Display` is infallible,
/// rather than through `to_string`, which returns a `Result`. The one thing this
/// must not do is fail to render a failure -- and escaping a string by hand to
/// avoid that would be the worse of the two, since a message carrying a quote or
/// a newline is exactly what a diagnostic does carry.
fn report(failure: &Failure, json: bool) {
    if json {
        eprintln!(
            "{{\n  \"error\": {},\n  \"code\": {}\n}}",
            serde_json::Value::String(failure.to_string()),
            failure.code()
        );
    } else {
        eprintln!("kanon: {failure}");
    }
}
