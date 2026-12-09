//! What every command that talks to a chain needs, and the one way to do it.
//!
//! Three commands sign a transaction and one only reads, but all four name a
//! sequencer and a program, and the three that sign read a nonce, build an
//! envelope and send it in the same order for the same reasons. Written once
//! here: a second copy of a nonce read is a second place to get the
//! one-per-signer rule wrong, and that rule fails invisibly at the block builder
//! rather than at the send.

use std::time::Duration;

use clap::Args as ClapArgs;

use crate::Failure;

/// How long the sequencer gets to answer one call.
///
/// Fixed rather than configurable: a person waiting at a terminal has a much
/// shorter patience than a daemon on a heartbeat, and a CLI that hangs is worse
/// than one that says the sequencer is slow.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// The sequencer and the program, which every command needs.
#[derive(Debug, ClapArgs)]
pub struct Endpoint {
    /// The sequencer's JSON-RPC endpoint.
    #[arg(long, env = "KANON_SEQUENCER_URL", global = true)]
    pub sequencer: Option<String>,

    /// The deployed aggregator's program account, hex, as `TESTNET.md`
    /// publishes it. On LEZ v0.3 that is the account its program header lives
    /// in, not its image id.
    #[arg(long, env = "KANON_PROGRAM_ID", global = true)]
    pub program: Option<String>,

    /// The most cycles a signed transaction may run, overriding what the
    /// command would declare.
    ///
    /// LEZ v0.3 charges gas as cycles and refuses a transaction without a
    /// limit. Unset, `submit` declares what the feed's roster needs
    /// (`kanon_sdk::call::submission_gas`) and every other command
    /// `kanon_sdk::call::ADMIN_GAS`, because the limit is also what a block
    /// reserves for the transaction and what running out of gas is charged.
    #[arg(long, env = "KANON_GAS_LIMIT", global = true)]
    pub gas_limit: Option<u64>,

    /// The zone a signing command may sign for, hex, as the sequencer's
    /// `getZoneId` answers it.
    ///
    /// Each signature covers the zone the sequencer answers, so a sequencer
    /// naming another chain's zone gets a signature valid there. With this
    /// set, a command that signs refuses unless the sequencer answers it.
    #[arg(long, env = "KANON_ZONE_ID", global = true)]
    pub zone: Option<String>,
}

impl Endpoint {
    /// The sequencer URL, checked against the transport rule before it is used.
    ///
    /// The rule the daemon holds its own sequencer to. An account id on the wire
    /// says which feed is being asked about, or written, to whoever is on the
    /// path -- and for the three commands that sign, a plaintext endpoint is
    /// also somewhere to watch for a transaction before it lands.
    ///
    /// # Errors
    ///
    /// [`Failure::Refused`] when it is absent or is not one we will talk to.
    pub fn sequencer(&self) -> Result<&str, Failure> {
        let url = self.sequencer.as_deref().ok_or_else(|| {
            Failure::Refused("no sequencer: pass --sequencer or set KANON_SEQUENCER_URL".to_owned())
        })?;
        if !kanon_chain::is_transport_secure(url) {
            return Err(Failure::Refused(format!(
                "the sequencer {url:?} is not one this will talk to: https anywhere, or http \
                 on loopback only, and credentials in the URL are refused under either"
            )));
        }
        Ok(url)
    }

    /// The program id.
    ///
    /// # Errors
    ///
    /// [`Failure::Refused`] when it is absent or is not 32 bytes of hex.
    /// The zone signing commands are held to, if one was given.
    ///
    /// # Errors
    ///
    /// [`Failure::Refused`] when it is not 32 bytes of hex.
    pub fn zone(&self) -> Result<Option<[u8; 32]>, Failure> {
        self.zone
            .as_deref()
            .map(|hex| {
                kanon_chain::account_bytes(hex).ok_or_else(|| {
                    Failure::Refused(format!("the zone id {hex:?} is not 32 bytes of hex"))
                })
            })
            .transpose()
    }

    /// The program id, checked.
    ///
    /// # Errors
    ///
    /// [`Failure::Refused`] when it is absent or is not 32 bytes of hex.
    pub fn program(&self) -> Result<lee::AccountId, Failure> {
        let hex = self.program.as_deref().ok_or_else(|| {
            Failure::Refused("no program: pass --program or set KANON_PROGRAM_ID".to_owned())
        })?;
        kanon_chain::submit::program_id(hex).ok_or_else(|| {
            Failure::Refused(format!("the program id {hex:?} is not 32 bytes of hex"))
        })
    }
}

/// The key a command signs with.
#[derive(Debug, ClapArgs)]
pub struct Key {
    /// A file holding the signing key as 64 hex characters, readable only by you.
    #[arg(long, env = "KANON_KEY_FILE")]
    pub key_file: String,
}

impl Key {
    /// Reads the key, refusing one anybody else can read.
    ///
    /// # Errors
    ///
    /// [`Failure::Refused`] -- the file is an argument, and no retry fixes a key
    /// that is missing, exposed or not a key.
    pub fn read(&self) -> Result<[u8; 32], Failure> {
        kanon_chain::key_from_file(&self.key_file)
            .map_err(|error| Failure::Refused(error.to_string()))
    }
}

/// The feed as it is registered on chain.
///
/// Read rather than restated, wherever a command would otherwise take the same
/// value as a flag. The scale a feed is published at is the case that prompted
/// this: `submit` took `--decimals`, defaulted it to 8, and a feed registered at
/// 6 then failed as "the gateway served no usable package" -- which is
/// indistinguishable from the gateway being down until you read the hint.
/// @diogofriggo on #86.
///
/// # Errors
///
/// [`Failure::Absent`] when the feed is not registered, which is a true answer
/// rather than a fault; [`Failure::Chain`] when the sequencer would not answer;
/// [`Failure::Refused`] when the account holds something that is not a feed.
pub async fn registered_feed(
    client: &reqwest::Client,
    sequencer: &str,
    program: lee::AccountId,
    feed_id: &[u8; 32],
    named: &str,
) -> Result<aggregator_program::FeedAccount, Failure> {
    use kanon_sdk::push::RegistrationError;

    let actor = kanon_sdk::push::feed_actor(&program, feed_id);
    let data = kanon_chain::account_data(client, sequencer, &actor, TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?
        .unwrap_or_default();

    kanon_sdk::push::registration(&data).map_err(|error| match error {
        RegistrationError::Unregistered => Failure::Absent(format!(
            "{named} is not registered: the feed account has no data. `kanon register` \
             first, or check --program"
        )),
        RegistrationError::Retired => Failure::Absent(format!(
            "{named} was deregistered: `kanon register` it again to use it"
        )),
        RegistrationError::Undecodable => Failure::Refused(format!(
            "the aggregator's state on {named}'s feed account does not decode as a feed; \
             check --program"
        )),
    })
}

/// The aggregator's admin config as stored: `None` when no authority has been
/// established yet.
///
/// # Errors
///
/// [`Failure::Chain`] when the sequencer would not answer, and
/// [`Failure::Refused`] when the admin config holds something that is not one,
/// which means `--program` names something else.
pub async fn admin_config(
    client: &reqwest::Client,
    sequencer: &str,
    program: lee::AccountId,
) -> Result<Option<aggregator_program::admin::AdminAccount>, Failure> {
    let actor =
        lee_core::account::Actor::new(aggregator_program::admin_config_id(&program), program);
    let data = kanon_chain::account_data(client, sequencer, &actor, TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?
        .unwrap_or_default();
    if data.is_empty() {
        return Ok(None);
    }
    borsh::from_slice(&data).map(Some).map_err(|_| {
        Failure::Refused(
            "the aggregator's admin config does not decode as one; check --program".to_owned(),
        )
    })
}

/// What a signed, accepted submission leaves behind.
#[derive(Debug, serde::Serialize)]
pub struct Accepted {
    /// The transaction hash the sequencer answered with.
    pub hash: String,
    /// The account that signed, hex.
    pub signer: String,
    /// The nonce it signed at, as text.
    ///
    /// A string for the reason `query` renders the price as one: `serde_json`
    /// carries numbers in a `u64` unless `arbitrary_precision` is on, so a `u128`
    /// past that range fails to serialise. A nonce will not reach it -- and
    /// "will not" is the claim this avoids having to make.
    pub nonce: String,
}

/// Signs `call` with `key` and sends it, reading the nonce first.
///
/// The order is the whole of it. A nonce is read, the transaction is built at
/// that nonce, and only then is anything sent -- because `Ok` from
/// `sendTransaction` means *queued*, not executed, so a transaction built at a
/// stale nonce is dropped by the block builder with nothing said. On LEZ 0.4 a
/// transaction names the nonce it consumes for each account that signs it
/// (`Message`'s `nonces`, a map), so the one nonce read is the signer's: the
/// only key that signs, and the fee payer, which LEZ requires every transaction
/// to name. @diogofriggo on #127.
///
/// # Errors
///
/// [`Failure::Chain`] when the sequencer would not answer, and
/// [`Failure::Refused`] when the key will not sign or the call will not encode.
pub async fn sign_and_send(
    chain: &Endpoint,
    call: &kanon_sdk::Call,
    key: [u8; 32],
    gas_limit: u64,
) -> Result<Accepted, Failure> {
    let endpoint = chain.sequencer()?;
    let expected_zone = chain.zone()?;
    let signer = kanon_chain::submit::signing_account(&key)
        .map_err(|error| Failure::Refused(error.to_string()))?;

    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;

    let nonce =
        kanon_chain::account_nonces(&client, endpoint, std::slice::from_ref(&signer), TIMEOUT)
            .await
            .map_err(|error| Failure::Chain(error.to_string()))?
            .first()
            .copied()
            .ok_or_else(|| {
                // The call was answered and the answer had no nonce in it, which is
                // the sequencer's fault rather than nothing being there -- so this is
                // not `Absent`, which means "the chain answered and there is nothing".
                Failure::Chain(
                    "the sequencer answered getAccountsNonces with no nonce for the signing \
                 account"
                        .to_owned(),
                )
            })?;

    // The signature is bound to the chain's zone, asked for each time rather
    // than configured: a reset chain is a new zone (`kanon_chain::zone_id`).
    let zone = kanon_chain::zone_id(&client, endpoint, TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?;
    // A signature is valid wherever its zone is, so with `--zone` given, a
    // sequencer answering any other is not signed for. QA #432.
    if let Some(expected) = expected_zone.filter(|expected| *expected != zone) {
        return Err(Failure::Refused(format!(
            "the sequencer {endpoint} answers zone {}, not the {} --zone names; nothing was \
             signed",
            hex(&zone),
            hex(&expected)
        )));
    }

    // The signing key pays, and signs whether or not the call names it.
    let transaction = kanon_chain::submit::signed(
        call,
        lee_core::account::Nonce(nonce),
        &key,
        kanon_chain::submit::Fees::for_gas(gas_limit),
        &zone,
    )
    .map_err(|error| Failure::Refused(error.to_string()))?;

    let hash = kanon_chain::send_transaction(&client, endpoint, &transaction, TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?;

    Ok(Accepted {
        hash,
        signer: hex(&signer),
        nonce: nonce.to_string(),
    })
}

/// Prints what a signing command produced, for a person or a script.
///
/// # Errors
///
/// [`Failure::Bug`] when the answer will not render, which is exit 4 rather than
/// 2: the caller's arguments were fine. No input reaches it.
pub fn report_accepted(accepted: &Accepted, json: bool, what: &str) -> Result<(), Failure> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(accepted)
                .map_err(|error| Failure::Bug(format!("the answer would not render: {error}")))?
        );
    } else {
        println!("{what}");
        println!("signer     {}", accepted.signer);
        println!("nonce      {}", accepted.nonce);
        println!("hash       {}", accepted.hash);
        println!();
        println!("Queued, not executed. `kanon query` after the next block to see the effect.");
    }
    Ok(())
}

/// 32 bytes as the hex `TESTNET.md` publishes.
#[must_use]
pub fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        use std::fmt::Write as _;
        write!(text, "{byte:02x}").expect("writing to a String");
        text
    })
}
