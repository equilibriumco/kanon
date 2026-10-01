//! `kanon query` -- what the chain currently publishes for a feed (M4-14).
//!
//! The question a consumer asks before trusting a price, and the one an operator
//! asks when a dashboard looks wrong: what is on the account, and how old is it.
//!
//! Read-only. Nothing here signs anything or needs a key.

use borsh::BorshDeserialize as _;
use clap::Args as ClapArgs;

use crate::chain::{Endpoint, TIMEOUT};
use crate::Failure;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,
}

/// What the account holds, rendered for a person or a script.
#[derive(Debug, serde::Serialize)]
struct Published {
    feed: String,
    account: String,
    /// The price as the account stores it: `Q64.64`.
    price_q64_64: String,
    /// The price at the feed's registered decimals: the number that was signed,
    /// and what the dashboard shows. The exact rendering when the registration
    /// cannot be read, with `decimals` absent to say so.
    price: String,
    /// The stored value rendered exactly, which for a RedStone value is not the
    /// number that was signed (a tenth has no exact binary form).
    price_exact: String,
    /// The registered decimals `price` is rounded to, when the feed account is
    /// there to say.
    decimals: Option<u8>,
    /// The round the price came from, in milliseconds.
    timestamp_ms: u64,
}

/// Runs the query.
///
/// # Errors
///
/// [`Failure::Refused`] for an argument that cannot be read or an account that
/// is not this program's, and [`Failure::Chain`] when the sequencer would not
/// answer -- the distinction the exit code carries.
pub async fn run(args: &Args, endpoint: &Endpoint, json: bool) -> Result<(), Failure> {
    let program = endpoint.program()?;

    let feed_id = kanon_chain::padded_feed_id(&args.feed).ok_or_else(|| {
        Failure::Refused(format!(
            "the feed id {:?} is longer than the 32 bytes it is padded into on chain",
            args.feed
        ))
    })?;

    // The transport rule is `Endpoint::sequencer`'s now, since every command
    // needs it -- including the three that write, where a plaintext endpoint is
    // also somewhere to watch for a transaction before it lands.
    let sequencer = endpoint.sequencer()?;

    let feed_account = kanon_sdk::push::feed_selector(&program, &feed_id);
    let price_account = kanon_sdk::push::price_selector(&program, &feed_id);

    let client = kanon_chain::client()
        .map_err(|error| Failure::Chain(format!("cannot build an HTTPS client: {error}")))?;

    // Both at once: the registration only lends `price` its decimals, and a
    // price account outliving its feed is still worth reading.
    let (registration, data) = tokio::join!(
        kanon_chain::account_data(&client, sequencer, &feed_account, TIMEOUT),
        kanon_chain::account_data(&client, sequencer, &price_account, TIMEOUT),
    );
    let decimals = registration
        .ok()
        .flatten()
        .and_then(|data| kanon_sdk::push::registration(&data).ok())
        .map(|feed| feed.decimals);
    let data = data
        .map_err(|error| Failure::Chain(error.to_string()))?
        .ok_or_else(|| {
            Failure::Absent(format!(
                "nothing is published for {}: the price account {} has no data, which is what \
                 an unwritten account looks like",
                args.feed,
                hex(price_account.account_id.value())
            ))
        })?;

    let account = aggregator_program::kanon_idl::OraclePriceAccount::try_from_slice(&data)
        .map_err(|error| {
            Failure::Refused(format!(
                "the account at {} does not decode as a price account, so it is somebody \
                 else's: {error}",
                hex(price_account.account_id.value())
            ))
        })?;

    let published = Published {
        feed: args.feed.clone(),
        account: hex(price_account.account_id.value()),
        price_q64_64: account.price.to_string(),
        price: decimals.map_or_else(
            || kanon_sdk::feed::decimal(account.price),
            |decimals| kanon_sdk::feed::decimal_at(account.price, decimals),
        ),
        price_exact: kanon_sdk::feed::decimal(account.price),
        decimals,
        timestamp_ms: account.timestamp,
    };

    if json {
        // Not `Failure::Refused`, which is exit 2 -- "the arguments or the key
        // were wrong". A struct of `String` and `u64` that will not serialise is
        // neither, and the exit table is an interface, so it must not carry an
        // arm that says something false. @diogofriggo on #85.
        println!(
            "{}",
            serde_json::to_string_pretty(&published)
                .map_err(|error| Failure::Bug(format!("the answer would not render: {error}")))?
        );
    } else {
        println!("feed       {}", published.feed);
        println!("account    {}", published.account);
        match published.decimals {
            Some(decimals) => println!("price      {} ({decimals} decimals)", published.price),
            None => println!(
                "price      {} (no registration to round by)",
                published.price
            ),
        }
        println!("           {} (exact)", published.price_exact);
        println!("           {} (Q64.64)", published.price_q64_64);
        println!("observed   {} ms", published.timestamp_ms);
    }
    Ok(())
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        use std::fmt::Write as _;
        write!(text, "{byte:02x}").expect("writing to a String");
        text
    })
}
