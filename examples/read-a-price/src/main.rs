//! A Kanon price, read both ways.
//!
//! ```sh
//! read-a-price <sequencer-url> <program-id-hex> <feed> <gateway-url>
//! ```
//!
//! `RedStone`'s gateways ask for an API key: set `KANON_GATEWAY_KEY_FILE` to a
//! file holding it (`chmod 600`), and it is sent as `x-api-key`.
//!
//! Push mode reads what the aggregator published: one account, decoded and
//! checked, no signature verified here. Pull mode verifies what the gateway
//! serves now, against the same registration, without the aggregator. Both
//! take one [`kanon_sdk::Feed`] and answer one [`kanon_sdk::Price`], which is
//! the point: switching modes changes which function is called, not how the
//! feed is held or the answer read.
//!
//! This runs off chain, as a Logos module or a dashboard would. A consumer
//! *program* does the same inside its own transaction; the reference
//! consumers in `reference-consumers/` are those.

use std::time::Duration;

use kanon_sdk::lee_core::account::AccountId;
use kanon_sdk::{payload, pull, push, Feed, LezClock, Price};
use verifier_core::{AssetPair, SignerAddress};

const TIMEOUT: Duration = Duration::from_secs(30);

/// The command line, as `doc-packets/sdk.md` quotes it.
const USAGE: &str = "usage: read-a-price <sequencer-url> <program-id-hex> <feed> <gateway-url>";

/// The RedStone data service the five day-one feeds are signed on.
const DATA_SERVICE: &str = "redstone-primary-prod";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [sequencer, program, feed_name, gateway] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let program = AccountId::new(
        kanon_chain::account_bytes(program).ok_or("the program id is not 32 bytes of hex")?,
    );
    let feed_id =
        kanon_chain::padded_feed_id(feed_name).ok_or("the feed id is longer than 32 bytes")?;
    let client = kanon_chain::client().map_err(fail)?;

    // The registration both modes verify against: the roster, the threshold,
    // the pair and the window, as the aggregator's admin registered them.
    let state = kanon_chain::account_data(
        &client,
        sequencer,
        &push::feed_actor(&program, &feed_id),
        TIMEOUT,
    )
    .await
    .map_err(fail)?
    .unwrap_or_default();
    let registration = push::registration(&state).map_err(fail)?;
    let signers: Vec<SignerAddress> = registration
        .signers
        .iter()
        .copied()
        .map(SignerAddress)
        .collect();
    let feed = Feed {
        feed_id: &feed_id,
        assets: AssetPair::new(registration.base_asset, registration.quote_asset),
        decimals: registration.decimals,
        max_age_ms: registration.max_age_ms,
        signers: &signers,
        threshold: registration.threshold,
    };

    // The chain's time, not this machine's: staleness is the chain's question.
    let clock = kanon_sdk::clock_actor();
    let clock_data = kanon_chain::account_data(&client, sequencer, &clock, TIMEOUT)
        .await
        .map_err(fail)?
        .unwrap_or_default();
    let now = LezClock::from_account(clock.account_id.value(), &clock_data).map_err(fail)?;

    // Push: the price account the aggregator wrote.
    let actor = push::price_actor(&program, &feed_id);
    let published = kanon_chain::account_data(&client, sequencer, &actor, TIMEOUT)
        .await
        .map_err(fail)?
        .unwrap_or_default();
    let pushed = report(
        "push",
        &feed,
        push::read_price(&program, &feed, &actor, &published, &now).map_err(fail),
    );

    // Pull: what the gateway serves now, verified here against the same feed.
    let key = std::env::var("KANON_GATEWAY_KEY_FILE")
        .ok()
        .map(|path| kanon_chain::api_key_from_file(&path).map_err(fail))
        .transpose()?;
    let body = kanon_chain::authorise(
        client.get(payload::latest_url(gateway, DATA_SERVICE)),
        key.as_ref(),
    )
    .timeout(TIMEOUT)
    .send()
    .await
    .map_err(fail)?;
    // Bounded, as every gateway read in this repository is: `text()` would
    // hold whatever the gateway sent.
    let body = kanon_chain::read_limited(body, kanon_chain::GATEWAY_BODY_BYTES)
        .await
        .map_err(|error| match error {
            kanon_chain::LimitedRead::Transport(error) => fail(error),
            kanon_chain::LimitedRead::TooLarge(limit) => {
                format!("the gateway's answer passes {limit} bytes")
            }
        })?;
    let body = String::from_utf8_lossy(&body);
    let served =
        payload::parse_latest(&body, |id| id == feed_name, |_| feed.decimals).map_err(fail)?;
    let packages = served
        .kept
        .get(feed_name.as_str())
        .ok_or("the gateway served no usable package for this feed")?;
    let verified = pull::verify(
        &payload::payload(packages),
        &feed,
        DATA_SERVICE,
        clock.account_id.value(),
        &clock_data,
    )
    .map_err(fail);
    let pulled = report("pull", &feed, verified);
    // A refusal is printed, and is also the run's answer: this is the check
    // the SDK packet names as its success command, so it exits non-zero
    // unless both modes produced a price. @diogofriggo on #102.
    if pushed && pulled {
        Ok(())
    } else {
        Err("a mode refused; see the line above".into())
    }
}

/// Prints one mode's answer, and says whether it was a price.
fn report(mode: &str, feed: &Feed<'_>, price: Result<Price, String>) -> bool {
    let produced = price.is_ok();
    match price {
        Ok(price) => println!(
            "{mode}  {} at {} ms{}",
            kanon_sdk::feed::decimal_at(price.price_q64, feed.decimals),
            price.timestamp_ms,
            price
                .signers
                .map_or_else(String::new, |signers| format!(", {signers} signers")),
        ),
        Err(why) => println!("{mode}  refused: {why}"),
    }
    produced
}

/// The SDK's errors are `no_std` types that implement `Debug` only.
fn fail(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

#[cfg(test)]
mod tests {
    /// Every invocation of this example in the SDK packet, as its arguments.
    /// A line ending in `\` continues on the next.
    fn quoted() -> Vec<Vec<String>> {
        let packet = include_str!("../../../doc-packets/sdk.md");
        let mut found = Vec::new();
        let mut pending = String::new();
        for line in packet.lines() {
            let line = line.trim();
            if let Some(head) = line.strip_suffix('\\') {
                pending.push_str(head);
                pending.push(' ');
                continue;
            }
            pending.push_str(line);
            let logical = std::mem::take(&mut pending);
            if let Some((_, args)) =
                logical.split_once("--manifest-path examples/read-a-price/Cargo.toml --")
            {
                found.push(args.split_whitespace().map(str::to_owned).collect());
            }
        }
        found
    }

    #[test]
    fn the_sdk_packets_invocation_is_one_this_example_accepts() {
        // The packet's success command is ours, so it is held to the binary as
        // its `kanon` invocations are (`kanon-cli/tests/operator_doc.rs`).
        // @diogofriggo on #102.
        let expected = super::USAGE
            .split_whitespace()
            .filter(|w| w.starts_with('<'))
            .count();
        let invocations = quoted();
        assert!(
            !invocations.is_empty(),
            "the packet quotes no invocation, so this checks nothing"
        );
        for args in invocations {
            assert_eq!(args.len(), expected, "{args:?} against `{}`", super::USAGE);
            assert!(
                kanon_chain::account_bytes(&args[1]).is_some(),
                "{} is not a program id",
                args[1]
            );
            assert!(
                kanon_chain::padded_feed_id(&args[2]).is_some(),
                "{} is not a feed id",
                args[2]
            );
            for url in [&args[0], &args[3]] {
                assert!(
                    kanon_chain::is_transport_secure(url),
                    "{url} would be refused"
                );
            }
        }
    }
}
