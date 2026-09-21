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
//!
//! 3 is separate from 2 because the two are not alike to a caller. A feed that
//! has never published is a true answer to the question asked -- and a feed
//! registered an hour ago will publish later, so telling a script "retrying will
//! not help" would be wrong. It is not 0 either: a script asking for a price
//! must not read "no price" as success.
#![forbid(unsafe_code)]

use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod query;

/// Kanon's operator and user CLI.
#[derive(Debug, Parser)]
#[command(name = "kanon", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// Print a JSON object rather than a human rendering.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Read the canonical price account for a feed (M4-14).
    Query(query::Args),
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
}

impl Failure {
    const fn code(&self) -> u8 {
        match self {
            Self::Chain(_) => 1,
            Self::Refused(_) => 2,
            Self::Absent(_) => 3,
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
            Command::Query(args) => query::run(args, cli.json).await,
        }
    });

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("kanon: {failure}");
            ExitCode::from(failure.code())
        }
    }
}
