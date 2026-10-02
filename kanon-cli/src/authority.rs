//! `kanon init`, `kanon nominate`, `kanon accept` and `kanon revoke` -- the
//! aggregator's admin authority itself (M5-03).
//!
//! The authority is one account in the aggregator's config shard, and every
//! administrative instruction checks its signer against it. It is established
//! once, by the genesis key the build carries, and moves in two steps --
//! nominate, then accept with the nominee's own signature -- because a
//! one-step transfer makes a mistyped key the authority at once, and that
//! state is terminal (`[M2-06:01]`).
//!
//! # Each command reads the config first
//!
//! On LEZ v0.3 a refused transaction is still charged, so where the stored
//! config already shows the program will refuse -- an authority that is
//! already established, a signer that is not the admin, a signer that is not
//! the nominee -- the command refuses here instead, before anything is signed.
//! A read that fails is said and the command goes ahead: the chain is the
//! authority on its own rules, and this is only a courtesy check.
//!
//! What cannot be checked here is `init`'s: whether the signer is the genesis
//! key is a property of the deployed guest, compiled in, and only the program
//! knows it (806).

use clap::Args as ClapArgs;
use lee_core::account::AccountId;

use crate::admin::{account, signing_account};
use crate::chain::{self, Endpoint, Key};
use crate::Failure;

/// Just a key: `init`, `accept`.
#[derive(Debug, ClapArgs)]
pub struct KeyArgs {
    #[command(flatten)]
    pub key: Key,
}

#[derive(Debug, ClapArgs)]
pub struct NominateArgs {
    /// The successor's account, as 32 bytes of hex. They become the admin when
    /// they `kanon accept` with their own key.
    pub successor: String,

    #[command(flatten)]
    pub key: Key,
}

#[derive(Debug, ClapArgs)]
pub struct RevokeArgs {
    /// Required. Revoking leaves nobody able to register, rotate, pause or
    /// retire a feed, for good: no instruction can establish an authority
    /// again on this deployment.
    #[arg(long)]
    pub permanently: bool,

    #[command(flatten)]
    pub key: Key,
}

/// Establishes the deployment's admin authority, once, as the signing key.
///
/// # Errors
///
/// [`Failure::Refused`] when an authority is already established, or for the
/// key; [`Failure::Chain`] when the sequencer would not answer.
pub async fn init(args: &KeyArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let key = args.key.read()?;
    let signer = AccountId::new(signing_account(&key)?);

    if let Some(config) = stored(endpoint, program).await? {
        return Err(Failure::Refused(format!(
            "this deployment's authority is already established ({}); `init` runs once",
            describe(&config)
        )));
    }

    send(
        endpoint,
        sequencer,
        program,
        &kanon_sdk::call::initialise_admin(&program, signer),
        key,
        json,
        "established",
    )
    .await
}

/// Nominates a successor admin. Nothing moves until they accept.
///
/// # Errors
///
/// [`Failure::Refused`] for a malformed or zero successor, or when the signing
/// key is not the admin; [`Failure::Absent`] when no authority is established.
pub async fn nominate(args: &NominateArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let successor = account("the successor", &args.successor)?;
    if successor == [0; 32] {
        return Err(Failure::Refused(
            "the zero account cannot be nominated: nobody holds its key, so the nomination \
             could never be accepted"
                .to_owned(),
        ));
    }
    // As `register`: the key is the last thing read.
    let key = args.key.read()?;
    let signer = AccountId::new(signing_account(&key)?);

    if let Some(config) = established(endpoint, program).await? {
        must_be_admin(&config, &signer, "nominate")?;
        if let Some(pending) = config.pending {
            if !json {
                println!(
                    "replacing  the pending nomination of {}",
                    chain::hex(&pending)
                );
            }
        }
    }

    send(
        endpoint,
        sequencer,
        program,
        &kanon_sdk::call::nominate_admin(&program, signer, successor),
        key,
        json,
        "nominated",
    )
    .await
}

/// Accepts a nomination, as the nominee.
///
/// # Errors
///
/// [`Failure::Refused`] when the signing key is not the pending nominee;
/// [`Failure::Absent`] when no authority is established.
pub async fn accept(args: &KeyArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let key = args.key.read()?;
    let signer = AccountId::new(signing_account(&key)?);

    if let Some(config) = established(endpoint, program).await? {
        if config.pending.is_none() {
            return Err(Failure::Refused(format!(
                "nobody has been nominated ({}): the admin runs `kanon nominate` first",
                describe(&config)
            )));
        }
        if config.pending != Some(*signer.value()) {
            return Err(Failure::Refused(format!(
                "{} is not the pending nominee ({}): only the nominated key can accept",
                chain::hex(signer.value()),
                describe(&config)
            )));
        }
    }

    send(
        endpoint,
        sequencer,
        program,
        &kanon_sdk::call::accept_admin(&program, signer),
        key,
        json,
        "accepted",
    )
    .await
}

/// Gives the authority up for good.
///
/// # Errors
///
/// [`Failure::Refused`] without `--permanently`, or when the signing key is not
/// the admin; [`Failure::Absent`] when no authority is established.
pub async fn revoke(args: &RevokeArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    if !args.permanently {
        return Err(Failure::Refused(
            "revoking leaves nobody able to administer this deployment, and it cannot be \
             undone: pass --permanently to mean it"
                .to_owned(),
        ));
    }
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let key = args.key.read()?;
    let signer = AccountId::new(signing_account(&key)?);

    if let Some(config) = established(endpoint, program).await? {
        must_be_admin(&config, &signer, "revoke")?;
    }

    send(
        endpoint,
        sequencer,
        program,
        &kanon_sdk::call::revoke_admin(&program, signer),
        key,
        json,
        "revoked",
    )
    .await
}

/// The stored config, or `None` when the read could not be made -- said, and
/// the command goes ahead.
async fn stored(
    endpoint: &Endpoint,
    program: AccountId,
) -> Result<Option<aggregator_program::admin::AdminAccount>, Failure> {
    let sequencer = endpoint.sequencer()?;
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;
    match chain::admin_config(&client, sequencer, program).await {
        Ok(config) => Ok(config),
        Err(Failure::Chain(error)) => {
            eprintln!("kanon: the admin config could not be read, so it was not checked: {error}");
            Ok(None)
        }
        Err(other) => Err(other),
    }
}

/// The stored config of an established authority: [`Failure::Absent`] when
/// there is none, `None` when it could not be read.
async fn established(
    endpoint: &Endpoint,
    program: AccountId,
) -> Result<Option<aggregator_program::admin::AdminAccount>, Failure> {
    let sequencer = endpoint.sequencer()?;
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;
    match chain::admin_config(&client, sequencer, program).await {
        Ok(Some(config)) => Ok(Some(config)),
        Ok(None) => Err(Failure::Absent(
            "no authority is established on this deployment: `kanon init` first, with the \
             genesis key, or check --program"
                .to_owned(),
        )),
        Err(Failure::Chain(error)) => {
            eprintln!("kanon: the admin config could not be read, so it was not checked: {error}");
            Ok(None)
        }
        Err(other) => Err(other),
    }
}

/// The courtesy check every admin command makes: refuses here when the stored
/// config shows `signer` is not the admin, or that no authority exists.
///
/// # Errors
///
/// As [`established`] and [`must_be_admin`].
pub(crate) async fn check_admin(
    endpoint: &Endpoint,
    program: AccountId,
    signer: &AccountId,
    what: &str,
) -> Result<(), Failure> {
    if let Some(config) = established(endpoint, program).await? {
        must_be_admin(&config, signer, what)?;
    }
    Ok(())
}

fn must_be_admin(
    config: &aggregator_program::admin::AdminAccount,
    signer: &AccountId,
    what: &str,
) -> Result<(), Failure> {
    if config.admin == Some(*signer.value()) {
        return Ok(());
    }
    Err(Failure::Refused(format!(
        "{} is not the admin ({}): only the admin can {what}",
        chain::hex(signer.value()),
        describe(config)
    )))
}

fn describe(config: &aggregator_program::admin::AdminAccount) -> String {
    let admin = config.admin.map_or_else(
        || "revoked".to_owned(),
        |admin| format!("admin {}", chain::hex(&admin)),
    );
    match config.pending {
        Some(pending) => format!("{admin}, nominee {}", chain::hex(&pending)),
        None => admin,
    }
}

async fn send(
    endpoint: &Endpoint,
    sequencer: &str,
    program: AccountId,
    call: &kanon_sdk::Call,
    key: [u8; 32],
    json: bool,
    done: &str,
) -> Result<(), Failure> {
    let accepted = chain::sign_and_send(
        sequencer,
        program,
        call,
        key,
        endpoint.gas_limit.unwrap_or(kanon_sdk::call::ADMIN_GAS),
    )
    .await?;
    chain::report_accepted(&accepted, json, done)
}
