//! Reading the chain the daemon submits to (M4-07).
//!
//! # One call, hand-rolled, and why
//!
//! LEZ publishes a typed RPC client, `sequencer_service_rpc`, and `e2e/` uses
//! it. It cannot be used here. Resolving that client pulls the whole Bedrock node
//! behind it -- `common`, `logos-blockchain-http-client`, 38 `logos-blockchain-*`
//! crates, `jf-poseidon2` -- which took `e2e`'s lockfile from 384 packages to 798
//! and introduced seven git sources `deny.toml` marks `# harness-only`. That
//! marker is enforced, not argued: `traceability/tests/source_boundary.rs`
//! asserts those sources appear in the harness's lockfile and in **no** lockfile
//! for something delivered. The relayer is delivered, so adding the client here
//! fails that test by construction.
//!
//! What is left is the wire, and for a *read* the wire is small. `TESTNET.md`
//! already documents it: a JSON-RPC POST at the sequencer, account ids in as
//! base58. The warning in `e2e/tests/support/chain.rs` -- do not hand-roll this
//! -- is about **sending**, where hand-rolling the envelope means hand-rolling a
//! transaction, a signature and a nonce, and where a wrong guess is accepted into
//! the mempool and then silently does nothing. Nothing on this path signs
//! anything or changes any state. If submission ever lands, it brings the typed
//! client and this module goes away with the argument for it.
//!
//! # What a balance means at the pinned LEZ
//!
//! Nothing spends it. See [`crate::wallet`] for the whole of that argument; the
//! short version is that no released LEZ has fees, so the number this reads does
//! not move because of anything the relayer does. It is read anyway, because a
//! relayer that learns its wallet is empty by having submissions rejected has
//! learned it in the one window where prices stop updating.

use std::time::Duration;

use serde::Deserialize;

/// Why a balance could not be read.
///
/// Every variant names the sequencer, for the reason [`crate::gateway::FetchError`]
/// names the gateway: an operator reading this at 3am is about to ask which
/// endpoint, and a message that does not say is unactionable.
#[derive(Debug, thiserror::Error)]
pub enum BalanceError {
    #[error("{url}: {source}")]
    Transport {
        url: String,
        #[source]
        source: reqwest::Error,
    },

    #[error("{url}: answered {status}")]
    Status { url: String, status: u16 },

    #[error("{url}: the answer was not a JSON-RPC result carrying a balance: {detail}")]
    Malformed { url: String, detail: String },

    #[error("{url}: the sequencer refused getAccountBalance: {message} (code {code})")]
    Refused {
        url: String,
        code: i64,
        message: String,
    },
}

impl BalanceError {
    /// The stable code, emitted as the `reason` field.
    ///
    /// Pinned by a test for the reason [`crate::reject::Reason`]'s codes are: an
    /// alert built on one of these strings breaks silently if it is renamed.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Transport { .. } => "sequencer_unreachable",
            Self::Status { .. } => "sequencer_status",
            Self::Malformed { .. } => "sequencer_answer_malformed",
            Self::Refused { .. } => "sequencer_refused_the_call",
        }
    }
}

/// The JSON-RPC method that answers with an account's balance.
///
/// A method of its own on the sequencer -- `getAccountBalance(AccountId) -> u128`
/// -- rather than a field picked out of `getAccount`. Both work; this one is a
/// number rather than a whole account, so nothing here has to agree with LEZ's
/// account encoding to read it.
const METHOD: &str = "getAccountBalance";

/// What the sequencer answers.
///
/// `result` and `error` are both optional because JSON-RPC sends exactly one of
/// them, and which one is the thing being tested. Deserialised into this rather
/// than into `serde_json::Value`: `arbitrary_precision` is on for the gateway's
/// sake, and under it a `Value` number is a string, so a balance read through
/// `Value` would need converting back. Straight into `u128` avoids the question.
#[derive(Debug, Deserialize)]
struct Answer {
    #[serde(default)]
    result: Option<u128>,
    #[serde(default)]
    error: Option<Refusal>,
}

#[derive(Debug, Deserialize)]
struct Refusal {
    code: i64,
    #[serde(default)]
    message: String,
}

/// Reads one account's balance from the sequencer.
///
/// `account` is the 32 bytes the chain names an account by; it goes on the wire
/// as base58, which is how `AccountId` serialises itself (`SerializeDisplay` over
/// a base58 `Display`) and what `TESTNET.md` tells an operator to paste into
/// `curl`. The configuration takes it as hex, because that is how `TESTNET.md`
/// publishes the addresses and how `program_id` is already spelled beside it --
/// [`crate::config::account_bytes`] is the one place the two meet.
///
/// `timeout` is a parameter rather than a property of the client for the reason
/// [`crate::gateway::fetch_latest`]'s is: `reqwest` applies none, and a sequencer
/// that accepts the connection and goes quiet would otherwise hold a tick open
/// for as long as the socket stays up.
///
/// # Errors
///
/// [`BalanceError`], which the caller logs rather than fails a round over. A
/// balance that cannot be read is not a round that produced no price.
pub async fn account_balance(
    client: &reqwest::Client,
    sequencer_url: &str,
    account: &[u8; 32],
    timeout: Duration,
) -> Result<u128, BalanceError> {
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": METHOD,
        "params": [wire_account(account)],
    });

    // Serialised and typed by hand rather than through `RequestBuilder::json`.
    // That helper is behind reqwest's `json` feature, which is deliberately off:
    // it carries its own `serde_json` without `arbitrary_precision`, and the
    // gateway's rendered values need it. See `kanon-relayer/Cargo.toml`.
    let response = client
        .post(sequencer_url)
        .timeout(timeout)
        .header("content-type", "application/json")
        .body(request.to_string())
        .send()
        .await
        .map_err(|source| BalanceError::Transport {
            url: sequencer_url.to_owned(),
            source,
        })?;

    let status = response.status();
    if !status.is_success() {
        return Err(BalanceError::Status {
            url: sequencer_url.to_owned(),
            status: status.as_u16(),
        });
    }

    let body = response
        .text()
        .await
        .map_err(|source| BalanceError::Transport {
            url: sequencer_url.to_owned(),
            source,
        })?;

    parse_answer(sequencer_url, &body)
}

/// An account id as the wire spells it.
///
/// Base58, which is what `AccountId`'s `SerializeDisplay` produces and what
/// `TESTNET.md` tells an operator to paste into `curl`. Its own function so the
/// encoding is pinned by a test against an address that document publishes.
fn wire_account(account: &[u8; 32]) -> String {
    bs58::encode(account).into_string()
}

/// Turns one answer into a balance, so the wire format is testable without one.
fn parse_answer(url: &str, body: &str) -> Result<u128, BalanceError> {
    let answer: Answer = serde_json::from_str(body).map_err(|error| BalanceError::Malformed {
        url: url.to_owned(),
        detail: error.to_string(),
    })?;

    // Checked before `result`, because JSON-RPC sends one or the other and an
    // error carrying a null result would otherwise read as a malformed answer --
    // hiding the reason the sequencer actually gave.
    if let Some(refusal) = answer.error {
        return Err(BalanceError::Refused {
            url: url.to_owned(),
            code: refusal.code,
            message: refusal.message,
        });
    }

    answer.result.ok_or_else(|| BalanceError::Malformed {
        url: url.to_owned(),
        detail: "neither a result nor an error".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::{parse_answer, wire_account};

    const URL: &str = "https://testnet.lez.logos.co";

    /// The admin account `TESTNET.md` publishes, as hex and as base58.
    ///
    /// The base58 is not derived here: it is the string that `getAccount`
    /// answers for on the live testnet, which is what makes it a vector rather
    /// than a second implementation of the same encoder.
    const ADMIN_HEX: &str = "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392";
    const ADMIN_BASE58: &str = "78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG5";

    fn admin() -> [u8; 32] {
        crate::config::account_bytes(ADMIN_HEX).expect("the published address is 32 hex bytes")
    }

    #[test]
    fn an_account_goes_on_the_wire_as_the_base58_testnet_md_publishes() {
        assert_eq!(wire_account(&admin()), ADMIN_BASE58);
    }

    #[test]
    fn a_leading_zero_byte_is_a_leading_one_rather_than_dropped() {
        // The one place base58 is not a plain base conversion: each leading zero
        // byte is carried as a `1`. An encoder that dropped them would address a
        // different account, and the sequencer would answer about that one
        // rather than failing.
        let mut account = [0_u8; 32];
        account[31] = 1;
        assert_eq!(wire_account(&account), format!("{}2", "1".repeat(31)));
    }

    #[test]
    fn a_balance_too_large_for_a_u64_survives_the_parse() {
        // A LEZ balance is `u128`, and this is the boundary a `u64` field would
        // refuse outright. `u128::MAX` too, since `arbitrary_precision` changes
        // how `serde_json` reads a number and the widest value is where that
        // would show.
        let past_u64 = u128::from(u64::MAX) + 1;
        let body = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{past_u64}}}"#);
        assert_eq!(
            parse_answer(URL, &body).expect("a JSON number is a balance"),
            past_u64
        );
        let max = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{}}}"#, u128::MAX);
        assert_eq!(
            parse_answer(URL, &max).expect("the widest balance is a balance"),
            u128::MAX
        );
    }

    #[test]
    fn the_shape_the_live_testnet_answers_with_parses() {
        // Copied from a real `curl` against `https://testnet.lez.logos.co`,
        // character for character, so this pins the wire format rather than a
        // guess at it.
        let body = r#"{"jsonrpc":"2.0","id":1,"result":0}"#;
        assert_eq!(parse_answer(URL, body).expect("zero is a balance"), 0);
    }

    #[test]
    fn a_refusal_is_reported_as_one_rather_than_as_a_malformed_answer() {
        let body =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"invalid account"}}"#;
        let error = parse_answer(URL, body).expect_err("an error object is not a balance");
        assert_eq!(error.code(), "sequencer_refused_the_call");
        assert!(error.to_string().contains("invalid account"), "{error}");
        assert!(error.to_string().contains("-32602"), "{error}");
    }

    #[test]
    fn an_answer_with_neither_half_is_malformed_rather_than_zero() {
        // The one that matters: a balance defaulting to zero on a body the
        // sequencer never sent would page an operator about an empty wallet
        // whenever the endpoint was wrong.
        for body in [r#"{"jsonrpc":"2.0","id":1}"#, "{}"] {
            let error = parse_answer(URL, body).expect_err("{body} is not a balance");
            assert_eq!(error.code(), "sequencer_answer_malformed");
        }
    }

    #[test]
    fn a_body_that_is_not_json_is_malformed() {
        let error = parse_answer(URL, "<html>502</html>").expect_err("HTML is not a balance");
        assert_eq!(error.code(), "sequencer_answer_malformed");
    }
}
