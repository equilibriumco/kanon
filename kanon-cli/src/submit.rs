//! `kanon submit` -- push one price onto the chain (M4-13).
//!
//! The relayer's round, once, by hand: fetch a gateway, recover the exact signed
//! values, assemble the payload, sign a transaction and send it. What it is for
//! is a feed that has just been registered and has nothing on its account yet, a
//! chain being brought up, or an operator checking that a key and a program id
//! work before pointing a daemon at them.
//!
//! # What this is not
//!
//! Not a relayer. One gateway, one request, no retry, no heartbeat and no
//! deviation: if this fails, it says so and exits, and the operator decides. A
//! daemon that keeps a feed fresh is `kanon-relayer`, and the reason the two do
//! not share a loop is that this one has a person waiting at a terminal.
//!
//! The payload assembly *is* shared, through [`kanon_sdk::payload`]. That is the
//! one piece of this path where being subtly wrong is silent -- a package built
//! from the gateway's rendered value produces bytes whose signature does not
//! verify, which on chain is an unexplained rejection -- so there is one copy of
//! it and both callers use it.

use clap::Args as ClapArgs;

use crate::chain::{self, Endpoint, Key};
use crate::gateway;
use crate::Failure;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,

    /// A RedStone DDL gateway.
    #[arg(long, env = "KANON_GATEWAY")]
    pub gateway: String,

    /// The data service the gateway serves, e.g. `redstone-primary-prod`.
    #[arg(long, default_value = gateway::DEFAULT_DATA_SERVICE)]
    pub data_service: String,

    /// A file holding the gateway's API key, which RedStone's gateways have asked
    /// for since November 2026. Its owner's alone (`chmod 600`); the key is sent
    /// as `x-api-key` and never printed.
    #[arg(long, env = "KANON_GATEWAY_KEY_FILE")]
    pub gateway_key_file: Option<String>,

    #[command(flatten)]
    pub key: Key,
}

/// Submits one price.
///
/// # Errors
///
/// [`Failure::Refused`] for an argument that cannot be right or a key that will
/// not sign, [`Failure::Chain`] when the gateway or the sequencer would not
/// answer, and [`Failure::Absent`] when the gateway answered and served nothing
/// for this feed -- which is a true answer, not a fault, and is why it is 3.
pub async fn run(args: &Args, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;
    let sequencer = endpoint.sequencer()?;
    let feed_id = kanon_chain::padded_feed_id(&args.feed).ok_or_else(|| {
        Failure::Refused(format!(
            "the feed id {:?} is longer than the 32 bytes it is padded into on chain",
            args.feed
        ))
    })?;

    gateway::check(&args.gateway)?;
    let gateway_key = gateway::key(args.gateway_key_file.as_deref())?;
    let key = args.key.read()?;

    // The scale comes from the feed account, not from a flag. `register` wrote it
    // there and this command already has the sequencer and the program id in
    // hand, so asking an operator to restate it is asking them to get it wrong --
    // and a wrong scale fails as "the gateway served no usable package", which
    // reads like the gateway being down. @diogofriggo on #86.
    //
    // It also means submitting to an unregistered feed stops here, with exit 3
    // and the reason, rather than after a 1.8 MB fetch and a refusal on chain.
    let client = kanon_chain::client().map_err(|error| Failure::Chain(error.to_string()))?;
    let registered =
        chain::registered_feed(&client, sequencer, program, &feed_id, &args.feed).await?;
    let decimals = registered.decimals;

    let body = gateway::fetch(&args.gateway, gateway_key.as_ref(), &args.data_service).await?;
    let reconstructed = kanon_sdk::payload::parse_latest(&body, |id| id == args.feed, |_| decimals)
        .map_err(|error| {
            // Not `Chain`, which is exit 1 and promises a retry. A body that is
            // not the documented shape means the service changed its API, and no
            // back-off clears that. @diogofriggo on #86.
            Failure::Refused(format!(
                "the gateway's response was not the documented shape, so its API has moved \
                 or --gateway is not a RedStone gateway: {error}"
            ))
        })?;

    // Reported rather than swallowed, and before the count is checked. A package
    // that would not reconstruct is the difference between "the service is down"
    // and "the service changed something", and an operator who submits fewer
    // signers than were served should know they did.
    for (feed, error) in &reconstructed.rejected {
        eprintln!("kanon: {feed}: a package was dropped: {error}");
    }

    let packages = reconstructed
        .kept
        .get(&args.feed)
        .filter(|packages| !packages.is_empty())
        .ok_or_else(|| {
            Failure::Absent(format!(
                "the gateway served no usable package for {}: check the feed id against \
                 FEEDS.md, and --decimals if the service publishes it at another scale",
                args.feed
            ))
        })?;

    // Only the roster's packages are sent, as the relayer sends them: the
    // program refuses a whole payload over one stranger, and the refusal is
    // charged. Each stranger is named, because it is a roster that has drifted
    // from RedStone's.
    let on_roster = kanon_sdk::payload::on_roster(packages, &registered.signers);
    for stranger in &on_roster.strangers {
        eprintln!(
            "kanon: {}: left out a package from 0x{}, which the feed's roster does not hold",
            args.feed,
            crate::admin::hex(stranger)
        );
    }
    if on_roster.signers() < usize::from(registered.threshold) {
        // 1 rather than 2: a thin round is the gateway's, and the next may
        // serve enough. A roster that has drifted is the strangers above.
        return Err(Failure::Chain(format!(
            "the gateway served {} of {}'s roster signers and the threshold is {}, so nothing \
             was sent",
            on_roster.signers(),
            args.feed,
            registered.threshold
        )));
    }
    let packages = &on_roster.kept;
    let payload = kanon_sdk::payload::payload(packages);

    // Verified here first, against the registration and the chain's clock, as
    // `dry-run` does. The chain refuses a package past the feed's window before
    // the program runs, and refuses a payload that does not verify after, and
    // both are charged; worse, an accepted send is only queued, so this command
    // would report "submitted" for what the chain then drops. A stale package
    // is the case the audit found (iftech/qa-audits#73): it is refused here
    // with its cause and the chain's code, and nothing is sent.
    let clock_at = kanon_sdk::clock_actor();
    let clock = crate::dry_run::clock(&client, sequencer, &clock_at).await?;
    let signers: Vec<verifier_core::SignerAddress> = registered
        .signers
        .iter()
        .copied()
        .map(verifier_core::SignerAddress)
        .collect();
    let feed = kanon_sdk::Feed {
        feed_id: &registered.feed_id,
        assets: verifier_core::AssetPair::new(registered.base_asset, registered.quote_asset),
        decimals: registered.decimals,
        max_age_ms: registered.max_age_ms,
        signers: &signers,
        threshold: registered.threshold,
    };
    kanon_sdk::pull::verify(
        &payload,
        &feed,
        &args.data_service,
        clock_at.account_id.value(),
        &clock,
    )
    .map_err(|error| {
        let code = aggregator_program::SubmitError::Verify(error).code();
        Failure::Rejected(format!("{error}, so nothing was sent"), code)
    })?;

    // The registration read above sizes the gas and filters the roster; the
    // program verifies against the one it holds.
    let call = kanon_sdk::call::submit_price(&program, &registered.feed_id, payload);
    let gas_limit = endpoint
        .gas_limit
        .unwrap_or_else(|| kanon_sdk::call::submission_gas(registered.signers.len()));
    let accepted = chain::sign_and_send(sequencer, &call, key, gas_limit).await?;

    if !json {
        println!(
            "feed       {} ({} packages, {} decimals as registered)",
            args.feed,
            packages.len(),
            decimals
        );
    }
    chain::report_accepted(&accepted, json, "submitted")
}
