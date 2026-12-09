//! `kanon register`, `kanon deregister`, `kanon signers`, `kanon pause` and
//! `kanon unpause` -- the feed-scoped admin half of U3 (M4-15, M5-03).
//!
//! One command per decision rather than one with a mode flag, because they
//! have different blast radii: bringing a feed into existence, retiring one,
//! changing who is allowed to sign for it, and stopping it for a while.
//!
//! # All five need the admin's key
//!
//! The aggregator's admin instructions name the admin account and require it to
//! sign; the program checks the signature against the admin config it stores.
//! On LEZ v0.3 a refused transaction is still charged, so each command reads
//! that config first and refuses here, before anything is signed, when the key
//! is not the admin's -- the same courtesy check the authority commands make,
//! for the same reason (`authority.rs`). `pause` and `unpause` also read the
//! feed, and refuse a lever already in the position asked for. A read that
//! fails is said, and the command sends anyway: the chain is the authority on
//! its own rules.
//!
//! Pausing is the one lever that does not change what a price means: the
//! roster, threshold, window and pair stay as they are, so unpausing restores
//! exactly the feed that was paused. The relayer skips a paused feed rather
//! than paying for a refusal.
//!
//! Moving the authority itself is `authority.rs`.

use clap::Args as ClapArgs;
use verifier_core::{AssetPair, SignerAddress};

use crate::chain::{self, Endpoint, Key};
use crate::Failure;

#[derive(Debug, ClapArgs)]
pub struct RegisterArgs {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,

    /// The base asset's account id, hex: the thing being priced.
    #[arg(long)]
    pub base: String,

    /// The quote asset's account id, hex: what the price is denominated in.
    #[arg(long)]
    pub quote: String,

    /// The power of ten the signers scale values by.
    #[arg(long)]
    pub decimals: u8,

    /// How old the oldest package behind a price may be, in milliseconds.
    #[arg(long)]
    pub max_age_ms: u64,

    /// An authorised signer's Ethereum address, hex. Repeat for each.
    #[arg(long = "signer", required = true)]
    pub signers: Vec<String>,

    /// How many of them must agree.
    #[arg(long)]
    pub threshold: u8,

    #[command(flatten)]
    pub key: Key,
}

#[derive(Debug, ClapArgs)]
pub struct FeedArgs {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,

    #[command(flatten)]
    pub key: Key,
}

#[derive(Debug, ClapArgs)]
pub struct SignersArgs {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,

    /// An authorised signer's Ethereum address, hex. Repeat for each.
    ///
    /// The set **replaces** the stored one; it is not added to. Passing one
    /// address leaves that address as the only authorised signer.
    #[arg(long = "signer", required = true)]
    pub signers: Vec<String>,

    /// How many of them must agree.
    #[arg(long)]
    pub threshold: u8,

    #[command(flatten)]
    pub key: Key,
}

/// Registers a feed.
///
/// # Errors
///
/// [`Failure::Refused`] for an argument that cannot be right, and
/// [`Failure::Chain`] when the sequencer would not answer.
pub async fn register(args: &RegisterArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    // Checked first, so a refused endpoint is the error rather than a later one.
    endpoint.sequencer()?;
    let feed_id = feed_id(&args.feed)?;

    let base = account("--base", &args.base)?;
    let quote = account("--quote", &args.quote)?;
    let signers = signer_set(&args.signers)?;
    threshold_fits(args.threshold, signers.len())?;

    let feed = kanon_sdk::Feed {
        feed_id: &feed_id,
        assets: AssetPair::new(base, quote),
        decimals: args.decimals,
        max_age_ms: args.max_age_ms,
        signers: &signers,
        threshold: args.threshold,
    };

    // Validated through the verifier's own rules before anything is sent, rather
    // than left to the program to refuse. `Feed::config` is what a pull consumer
    // validates with, so a feed this accepts is one a consumer can later use --
    // and the alternative is a transaction that costs a round trip to be told
    // `max_age_ms` is zero.
    feed.config().map_err(|error| {
        Failure::Refused(format!("this feed would not verify anything: {error}"))
    })?;

    // Read last, once every argument that can be judged without it has been.
    // `key_from_file`'s own doc comment is the argument -- a key kept around is a
    // key in every core dump -- and `--threshold 0` used to pull one into memory
    // and then refuse on a number. @diogofriggo on #86.
    let key = args.key.read()?;
    let admin = lee_core::account::AccountId::new(signing_account(&key)?);
    crate::authority::check_admin(endpoint, program, &admin, "register a feed").await?;
    let call = kanon_sdk::call::register_feed(&program, admin, &feed);
    let accepted = chain::sign_and_send(
        endpoint,
        &call,
        key,
        endpoint.gas_limit.unwrap_or(kanon_sdk::call::ADMIN_GAS),
    )
    .await?;

    if !json {
        println!(
            "feed       {} ({} signers, threshold {})",
            args.feed,
            signers.len(),
            args.threshold
        );
    }
    chain::report_accepted(&accepted, json, "registered")
}

/// Retires a feed.
///
/// # Errors
///
/// As [`register`].
pub async fn deregister(args: &FeedArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    // Checked first, so a refused endpoint is the error rather than a later one.
    endpoint.sequencer()?;
    let feed_id = feed_id(&args.feed)?;
    let key = args.key.read()?;

    let admin = lee_core::account::AccountId::new(signing_account(&key)?);
    crate::authority::check_admin(endpoint, program, &admin, "deregister a feed").await?;
    let call = kanon_sdk::call::deregister_feed(&program, admin, feed_id);
    let accepted = chain::sign_and_send(
        endpoint,
        &call,
        key,
        endpoint.gas_limit.unwrap_or(kanon_sdk::call::ADMIN_GAS),
    )
    .await?;

    if !json {
        println!("feed       {}", args.feed);
    }
    chain::report_accepted(&accepted, json, "deregistered")
}

/// Stops a feed accepting submissions, reversibly.
///
/// # Errors
///
/// As [`register`].
pub async fn pause(args: &FeedArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    feed_lever(
        args,
        endpoint,
        json,
        kanon_sdk::call::pause_feed,
        true,
        "paused",
    )
    .await
}

/// Lets a paused feed accept submissions again.
///
/// # Errors
///
/// As [`register`].
pub async fn unpause(args: &FeedArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    feed_lever(
        args,
        endpoint,
        json,
        kanon_sdk::call::unpause_feed,
        false,
        "unpaused",
    )
    .await
}

/// The shape `pause` and `unpause` share: one feed, the admin's key, one call.
async fn feed_lever(
    args: &FeedArgs,
    endpoint: &Endpoint,
    json: bool,
    call: fn(
        &lee_core::account::AccountId,
        lee_core::account::AccountId,
        [u8; 32],
    ) -> kanon_sdk::Call,
    paused: bool,
    done: &str,
) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let feed_id = feed_id(&args.feed)?;
    let key = args.key.read()?;

    let admin = lee_core::account::AccountId::new(signing_account(&key)?);
    let want = if paused {
        "pause a feed"
    } else {
        "unpause a feed"
    };
    crate::authority::check_admin(endpoint, program, &admin, want).await?;
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;
    match chain::registered_feed(&client, sequencer, program, &feed_id, &args.feed).await {
        Ok(feed) if feed.paused == paused => {
            return Err(Failure::Refused(format!("{} is already {done}", args.feed)));
        }
        Ok(_) => {}
        Err(Failure::Chain(error)) => {
            eprintln!("kanon: the feed could not be read, so its state was not checked: {error}");
        }
        Err(other) => return Err(other),
    }
    let call = call(&program, admin, feed_id);
    let accepted = chain::sign_and_send(
        endpoint,
        &call,
        key,
        endpoint.gas_limit.unwrap_or(kanon_sdk::call::ADMIN_GAS),
    )
    .await?;

    if !json {
        println!("feed       {}", args.feed);
    }
    chain::report_accepted(&accepted, json, done)
}

/// Replaces a feed's signer set and threshold.
///
/// # Errors
///
/// As [`register`].
pub async fn signers(args: &SignersArgs, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let feed_id = feed_id(&args.feed)?;

    let set = signer_set(&args.signers)?;
    threshold_fits(args.threshold, set.len())?;

    // What is about to be replaced, shown before it is. This is the highest blast
    // radius of the four commands -- it can leave a feed with one signer, or with
    // a roster nobody holds a key for -- and until now the only guard was a
    // sentence in `--help`, which is not where the mistake happens.
    // @diogofriggo on #86.
    //
    // A read that fails is not fatal: the command's job is the replacement, and
    // refusing to do it because the *warning* could not be printed would be the
    // tail wagging the dog. It is said, and it goes ahead.
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;
    match chain::registered_feed(&client, sequencer, program, &feed_id, &args.feed).await {
        Ok(current) => {
            if !json {
                println!(
                    "replacing  {} signers, threshold {}",
                    current.signers.len(),
                    current.threshold
                );
                for signer in &current.signers {
                    println!("           0x{}", hex(signer));
                }
            }
        }
        Err(error) => eprintln!("kanon: the current signer set could not be read: {error}"),
    }

    // As `register`: the key is the last thing read.
    let key = args.key.read()?;
    let admin = lee_core::account::AccountId::new(signing_account(&key)?);
    crate::authority::check_admin(endpoint, program, &admin, "replace a signer set").await?;
    let call = kanon_sdk::call::update_signer_set(
        &program,
        admin,
        feed_id,
        set.iter().map(|signer| signer.0).collect(),
        args.threshold,
    );
    let accepted = chain::sign_and_send(
        endpoint,
        &call,
        key,
        endpoint.gas_limit.unwrap_or(kanon_sdk::call::ADMIN_GAS),
    )
    .await?;

    if !json {
        println!(
            "feed       {} ({} signers, threshold {})",
            args.feed,
            set.len(),
            args.threshold
        );
    }
    chain::report_accepted(&accepted, json, "signer set replaced")
}

/// An Ethereum address as it is written, without the prefix.
pub(crate) fn hex(address: &[u8; SignerAddress::LEN]) -> String {
    address.iter().fold(String::new(), |mut text, byte| {
        use std::fmt::Write as _;
        write!(text, "{byte:02x}").expect("writing to a String");
        text
    })
}

fn feed_id(feed: &str) -> Result<[u8; 32], Failure> {
    kanon_chain::padded_feed_id(feed).ok_or_else(|| {
        Failure::Refused(format!(
            "the feed id {feed:?} is longer than the 32 bytes it is padded into on chain"
        ))
    })
}

pub(crate) fn signing_account(key: &[u8; 32]) -> Result<[u8; 32], Failure> {
    kanon_chain::submit::signing_account(key).map_err(|error| Failure::Refused(error.to_string()))
}

pub(crate) fn account(flag: &str, hex: &str) -> Result<[u8; 32], Failure> {
    kanon_chain::account_bytes(hex)
        .ok_or_else(|| Failure::Refused(format!("{flag} {hex:?} is not 32 bytes of hex")))
}

/// The signer set, refusing a duplicate.
///
/// A repeated address is refused rather than deduplicated, because the two
/// readings differ and only the operator knows which they meant: `--threshold 2`
/// with one address given twice is either a typo or a belief that one signer can
/// satisfy a quorum of two. Registering it would make the second true.
pub(crate) fn signer_set(addresses: &[String]) -> Result<Vec<SignerAddress>, Failure> {
    let mut set: Vec<SignerAddress> = Vec::with_capacity(addresses.len());
    for address in addresses {
        let bytes = ethereum_address(address)?;
        if set.iter().any(|seen| seen.0 == bytes) {
            return Err(Failure::Refused(format!(
                "the signer {address:?} was given more than once; a repeated address does not \
                 make a second signature, so a threshold counting it could never be met"
            )));
        }
        set.push(SignerAddress(bytes));
    }
    Ok(set)
}

/// A threshold no set can satisfy is refused here rather than on chain.
///
/// A feed whose threshold exceeds its roster accepts no price at all, and it
/// fails as "not enough signatures" on every submission afterwards -- which
/// sends an operator looking at the gateway.
pub(crate) fn threshold_fits(threshold: u8, signers: usize) -> Result<(), Failure> {
    if threshold == 0 {
        return Err(Failure::Refused(
            "--threshold 0 would accept a price no signer vouched for".to_owned(),
        ));
    }
    if usize::from(threshold) > signers {
        return Err(Failure::Refused(format!(
            "--threshold {threshold} against {signers} signers can never be met, so the feed \
             would accept no price at all"
        )));
    }
    Ok(())
}

/// A 20-byte Ethereum address, with or without `0x`.
fn ethereum_address(text: &str) -> Result<[u8; SignerAddress::LEN], Failure> {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    if digits.len() != SignerAddress::LEN * 2 {
        return Err(Failure::Refused(format!(
            "the signer {text:?} is not {} hex bytes",
            SignerAddress::LEN
        )));
    }
    let bytes = digits.as_bytes();
    let mut out = [0_u8; SignerAddress::LEN];
    for (index, byte) in out.iter_mut().enumerate() {
        let high = char::from(bytes[index * 2]).to_digit(16);
        let low = char::from(bytes[index * 2 + 1]).to_digit(16);
        let (Some(high), Some(low)) = (high, low) else {
            return Err(Failure::Refused(format!("the signer {text:?} is not hex")));
        };
        // Not `unwrap_or(0)`. Both nibbles are below sixteen so the sum is below
        // 256 and this cannot fail -- but substituting a zero byte into an
        // *address* if it ever could is the wrong default, and the test helper
        // beside this one already refuses rather than substitutes.
        // @diogofriggo on #86.
        *byte = u8::try_from(high * 16 + low).map_err(|_| {
            Failure::Bug(format!(
                "a hex nibble pair in {text:?} did not fit a byte, which is arithmetically \
                 impossible; please report this"
            ))
        })?;
    }
    Ok(out)
}
