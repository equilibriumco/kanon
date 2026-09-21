//! `kanon query` -- what the chain currently publishes for a feed (M4-14).
//!
//! The question a consumer asks before trusting a price, and the one an operator
//! asks when a dashboard looks wrong: what is on the account, and how old is it.
//!
//! Read-only. Nothing here signs anything or needs a key.

use std::time::Duration;

use borsh::BorshDeserialize as _;
use clap::Args as ClapArgs;

use crate::Failure;

/// How long the sequencer gets to answer.
///
/// Fixed rather than configurable: a person waiting at a terminal has a much
/// shorter patience than a daemon on a heartbeat, and a CLI that hangs is worse
/// than one that says the sequencer is slow.
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The RedStone feed id, e.g. `BTC`.
    pub feed: String,

    /// The sequencer's JSON-RPC endpoint.
    #[arg(long, env = "KANON_SEQUENCER_URL")]
    pub sequencer: String,

    /// The deployed aggregator's program id, hex, as `TESTNET.md` publishes it.
    #[arg(long, env = "KANON_PROGRAM_ID")]
    pub program: String,
}

/// What the account holds, rendered for a person or a script.
#[derive(Debug, serde::Serialize)]
struct Published {
    feed: String,
    account: String,
    /// The price as the account stores it: `Q64.64`.
    price_q64_64: String,
    /// The same, rendered in decimal, which is what a person came for.
    price: String,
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
pub async fn run(args: &Args, json: bool) -> Result<(), Failure> {
    let program = kanon_chain::submit::program_id(&args.program).ok_or_else(|| {
        Failure::Refused(format!(
            "the program id {:?} is not 32 bytes of hex",
            args.program
        ))
    })?;

    let feed_id = kanon_chain::padded_feed_id(&args.feed).ok_or_else(|| {
        Failure::Refused(format!(
            "the feed id {:?} is longer than the 32 bytes it is padded into on chain",
            args.feed
        ))
    })?;

    // The same rule the daemon holds its sequencer to, and for the same reason:
    // the account id on the wire says which feed is being asked about to whoever
    // is on the path. A read-only command discloses that no less than a write
    // does. Refused here rather than at the first request, because `--sequencer`
    // also arrives from `KANON_SEQUENCER_URL`, where a typo is easy and invisible.
    // @diogofriggo on #85.
    if !kanon_chain::is_transport_secure(&args.sequencer) {
        return Err(Failure::Refused(format!(
            "the sequencer {:?} is not one this will talk to: https anywhere, or http on \
             loopback only, and credentials in the URL are refused under either",
            args.sequencer
        )));
    }

    let feed_account = kanon_sdk::feed_account_id(&program, &feed_id);
    let price_account = kanon_sdk::price_account_id(&program, &feed_account);

    let client = kanon_chain::client()
        .map_err(|error| Failure::Chain(format!("cannot build an HTTPS client: {error}")))?;

    let data = kanon_chain::account_data(&client, &args.sequencer, price_account.value(), TIMEOUT)
        .await
        .map_err(|error| Failure::Chain(error.to_string()))?
        .ok_or_else(|| {
            Failure::Absent(format!(
                "nothing is published for {}: the price account {} has no data, which is what \
                 an unwritten account looks like",
                args.feed,
                hex(price_account.value())
            ))
        })?;

    let account = aggregator_program::kanon_idl::OraclePriceAccount::try_from_slice(&data)
        .map_err(|error| {
            Failure::Refused(format!(
                "the account at {} does not decode as a price account, so it is somebody \
                 else's: {error}",
                hex(price_account.value())
            ))
        })?;

    let published = Published {
        feed: args.feed.clone(),
        account: hex(price_account.value()),
        price_q64_64: account.price.to_string(),
        price: decimal(account.price),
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
        println!("price      {}", published.price);
        println!("           {} (Q64.64)", published.price_q64_64);
        println!("observed   {} ms", published.timestamp_ms);
    }
    Ok(())
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A `Q64.64` fixed-point value in decimal.
///
/// Rendered rather than approximated through a float: the fractional part is
/// taken digit by digit, so what is printed is the stored value and not the
/// nearest `f64` to it. Eighteen digits, which is past what any feed's decimals
/// carry.
fn decimal(raw: u128) -> String {
    const DIGITS: u32 = 18;
    let whole = raw >> 64;
    let mut fraction = raw & ((1_u128 << 64) - 1);

    let mut out = String::new();
    for _ in 0..DIGITS {
        fraction *= 10;
        out.push(char::from_digit(u32::try_from(fraction >> 64).unwrap_or(0), 10).unwrap_or('0'));
        fraction &= (1_u128 << 64) - 1;
    }
    let trimmed = out.trim_end_matches('0');
    if trimmed.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{trimmed}")
    }
}

#[cfg(test)]
mod tests {
    use super::decimal;

    #[test]
    fn a_q64_64_renders_as_the_value_stored_rather_than_the_nearest_float() {
        assert_eq!(decimal(0), "0");
        assert_eq!(decimal(1_u128 << 64), "1");
        assert_eq!(decimal(3_u128 << 63), "1.5");
        // A tenth is not representable in binary, so this is the exact value the
        // account holds rather than "0.1" -- which is the point of rendering it
        // digit by digit instead of through an `f64`.
        let tenth = (1_u128 << 64) / 10;
        assert_eq!(
            decimal(tenth),
            "0.099999999999999999",
            "the stored value, computed rather than guessed at"
        );
        assert_ne!(
            decimal(tenth),
            "0.1",
            "rounding to the nearest float is what this renderer exists to avoid"
        );
    }
}
