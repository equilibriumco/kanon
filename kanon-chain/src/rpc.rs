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
//! Nothing spends it. See `kanon-relayer`'s `wallet` module for the whole of that
//! argument; the
//! short version is that no released LEZ has fees, so the number this reads does
//! not move because of anything the relayer does. It is read anyway, because a
//! relayer that learns its wallet is empty by having submissions rejected has
//! learned it in the one window where prices stop updating.

use std::time::Duration;

use lee_core::account::{Account, Actor};

use serde::Deserialize;

/// Why a call to the sequencer did not produce an answer.
///
/// Named for the calls it covers rather than for the first one that needed it.
/// It was `RpcError` while this module read balances and nothing else; it is
/// now the public error of a crate whose first consumer, `kanon query`, never
/// reads a balance at all. @diogofriggo on #85.
///
/// Every variant that has a sequencer names it, for the reason the relayer's
/// `FetchError` names the gateway: an operator reading this at 3am is about to
/// ask which endpoint, and a message that does not say is unactionable. The one
/// variant with no endpoint to name is [`RpcError::ClientUnbuildable`], and it
/// is a separate variant precisely so it does not have to pretend.
#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    /// The TLS stack would not build. No call was made, so there is no URL.
    ///
    /// Carries the message rather than the `reqwest::Error` behind `#[source]`,
    /// and the reason is that this variant exists because of a rendering bug: a
    /// `reqwest::Error` cannot be constructed outside `reqwest`, so a variant
    /// holding one is a variant no test can build and no test can check the
    /// rendering of. Nothing walks the source chain here -- this ends the
    /// process with a message and the message is the whole value.
    #[error("the HTTPS client could not be built: {0}")]
    ClientUnbuildable(String),

    #[error("{url}: {source}")]
    Transport {
        url: String,
        #[source]
        source: reqwest::Error,
    },

    #[error("{url}: answered {status}")]
    Status { url: String, status: u16 },

    #[error("{url}: the answer was not a JSON-RPC result this call can use: {detail}")]
    Malformed { url: String, detail: String },

    #[error("{url}: the sequencer refused the call: {message} (code {code})")]
    Refused {
        url: String,
        code: i64,
        message: String,
    },
}

impl RpcError {
    /// The stable code, emitted as the `reason` field.
    ///
    /// Pinned by a test for the reason the relayer's reject codes are: an
    /// alert built on one of these strings breaks silently if it is renamed.
    ///
    /// Not `const`, because the transport arm has to ask `reqwest` which kind of
    /// failure it was.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            // `reqwest` folds every transport failure into one type, and this
            // splits it the way `reject::Reason` splits the gateway's. The order
            // is load-bearing and is the same order for the same reason: the
            // timeout spans the connect phase, so a connection that never
            // completed would otherwise read as a sequencer that answered and
            // then went quiet -- and the whole point of a finite timeout here is
            // that the second case exists. Copilot on #81.
            // Connect is tested first and wins, because the timeout spans the
            // connect phase: a connection that never completed would otherwise
            // read as a sequencer that answered and then went quiet.
            //
            // The third arm is its own code rather than a second `unreachable`. A
            // TLS handshake that failed and a body that would not decode are
            // neither of the two above, and calling them "unreachable" is the
            // overclaiming this split was made to stop -- @diogofriggo on #81.
            //
            // A `match` rather than an `if` chain so that every code in this
            // crate is reachable by one pattern, `=> "..."`, which is what
            // `tests/operator_doc.rs` scans for to keep `RELAYER.md` honest.
            Self::ClientUnbuildable(_) => "https_client_unbuildable",
            Self::Transport { source, .. } => match (source.is_connect(), source.is_timeout()) {
                (true, _) => "sequencer_unreachable",
                (false, true) => "sequencer_timeout",
                (false, false) => "sequencer_transport_failed",
            },
            Self::Status { .. } => "sequencer_status",
            Self::Malformed { .. } => "sequencer_answer_malformed",
            Self::Refused { .. } => "sequencer_refused_the_call",
        }
    }
}

/// The method that answers with an account's balance.
///
/// A method of its own on the sequencer -- `getAccountBalance(AccountId) -> u128`
/// -- rather than a field picked out of an account view. Both work; this one is a
/// number rather than a whole account, so nothing here has to agree with LEZ's
/// account encoding to read it.
const BALANCE: &str = "getAccountBalance";
/// The method that answers with an account's nonce and one program's actor
/// state on it, or `null` for an account that does not exist.
const ACCOUNT_VIEW: &str = "getAccountView";
/// The method that answers with a signer's next nonce.
const NONCES: &str = "getAccountsNonces";
/// The method that accepts a transaction into the mempool.
const SEND: &str = "sendTransaction";
/// The method that answers with the zone every signature on this chain binds to.
const ZONE: &str = "getZoneId";

/// The id every request carries, and the one every answer must carry back.
///
/// A constant because nothing here pipelines: one call, one answer, and the id is
/// checked rather than ignored. See [`parse_answer`] for what that check is for.
const REQUEST_ID: u64 = 1;

/// What the sequencer answers.
///
/// Every field is optional so that a body which is *not* this shape becomes a
/// reportable error rather than a deserialisation failure with no explanation.
/// The checks are in [`parse_answer`].
///
/// Deserialised into this rather than into `serde_json::Value`:
/// `arbitrary_precision` is on for the gateway's sake, and under it a `Value`
/// number is a string, so a balance read through `Value` would need converting
/// back. Straight into `u128` avoids the question.
#[derive(Debug, Deserialize)]
struct Answer {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<u64>,
    // `default` alone reads `"result": null` as no result at all, and null is
    // an answer: `getAccountView`'s for an account that does not exist. So an
    // absent key is `None`, and a present one, null included, is `Some`.
    #[serde(default, deserialize_with = "present")]
    result: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<Refusal>,
}

/// A key that is there, whatever its value; `default` covers the one that is
/// not.
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(deserializer).map(Some)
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
/// [`crate::account_bytes`] is the one place the two meet.
///
/// `timeout` is a parameter rather than a property of the client for the reason
/// the relayer's gateway fetch is: `reqwest` applies none, and a sequencer
/// that accepts the connection and goes quiet would otherwise hold a tick open
/// for as long as the socket stays up.
///
/// # Errors
///
/// [`RpcError`], which the caller logs rather than fails a round over. A
/// balance that cannot be read is not a round that produced no price.
pub async fn account_balance(
    client: &reqwest::Client,
    sequencer_url: &str,
    account: &[u8; 32],
    timeout: Duration,
) -> Result<u128, RpcError> {
    let result = call(
        client,
        sequencer_url,
        BALANCE,
        serde_json::json!([wire_account(account)]),
        timeout,
    )
    .await?;

    balance_from(sequencer_url, &result)
}

/// A balance out of a JSON-RPC result.
///
/// Its own function so the widening is testable without a sequencer, and because
/// `arbitrary_precision` makes this less obvious than it looks: it is on for the
/// gateway's sake, so a `Value` number holds its digits as text rather than as an
/// integer, and the conversion has to go through `serde_json` rather than through
/// `as_u64`, which answers `None` under it.
fn balance_from(url: &str, result: &serde_json::Value) -> Result<u128, RpcError> {
    serde_json::from_value(result.clone()).map_err(|error| RpcError::Malformed {
        url: url.to_owned(),
        detail: format!("the result is not a balance a u128 holds: {error}"),
    })
}

/// The next nonce for each account, in the order asked.
///
/// `u128` because that is what `lee_core::account::Nonce` wraps, not because a
/// nonce needs the width.
///
/// Asked for the accounts that sign: on LEZ 0.4 a transaction names the nonce
/// it consumes for each signing account (`Message`'s `nonces`, a map keyed by
/// account), and a stale one is dropped by the block builder, invisibly at the
/// send. v0.3 counted nonces against signatures instead; that rule is gone.
///
/// # Errors
///
/// [`RpcError`], named for the first call that needed it.
pub async fn account_nonces(
    client: &reqwest::Client,
    sequencer_url: &str,
    accounts: &[[u8; 32]],
    timeout: Duration,
) -> Result<Vec<u128>, RpcError> {
    let wire: Vec<String> = accounts.iter().map(wire_account).collect();
    let result = call(
        client,
        sequencer_url,
        NONCES,
        serde_json::json!([wire]),
        timeout,
    )
    .await?;

    serde_json::from_value(result).map_err(|error| RpcError::Malformed {
        url: sequencer_url.to_owned(),
        detail: format!("the result is not a list of nonces: {error}"),
    })
}

/// One program's actor state on an account, or `None` when nothing has
/// written it.
///
/// On LEZ 0.4 an account holds one actor state per program, and `actor` names
/// both: the account, and the program whose state is wanted. A price account
/// that has never published is the first-publication case rather than an
/// error, which is why this answers `Option`: an account that does not exist,
/// and a state nothing has written, are both empty.
///
/// # Errors
///
/// [`RpcError`] when the sequencer could not be reached or did not answer the
/// documented shape.
pub async fn account_data(
    client: &reqwest::Client,
    sequencer_url: &str,
    actor: &Actor,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, RpcError> {
    let Some(account) = account_view(client, sequencer_url, actor, timeout).await? else {
        return Ok(None);
    };
    let data: Vec<u8> = account
        .data
        .actor_state(actor.program_account_id)
        .clone()
        .into_inner();
    Ok((!data.is_empty()).then_some(data))
}

/// An account as `actor` views it: its nonce, and the selected actor state.
/// `None` for an account that does not exist.
///
/// # Errors
///
/// [`RpcError`] when the sequencer could not be reached or did not answer an
/// account or `null`.
pub async fn account_view(
    client: &reqwest::Client,
    sequencer_url: &str,
    actor: &Actor,
    timeout: Duration,
) -> Result<Option<Account>, RpcError> {
    let wire = serde_json::to_value(actor).map_err(|error| RpcError::Malformed {
        url: sequencer_url.to_owned(),
        detail: format!("the actor does not serialise: {error}"),
    })?;
    let result = call(
        client,
        sequencer_url,
        ACCOUNT_VIEW,
        serde_json::json!([wire]),
        timeout,
    )
    .await?;
    if result.is_null() {
        return Ok(None);
    }
    account_from(sequencer_url, &result).map(Some)
}

/// An account out of a JSON-RPC result.
///
/// Decoded as LEZ's own `Account`: the sequencer answers with that type's
/// derived serialisation, at the revision this crate pins, so there is no
/// second description of the shape to drift. `AccountData` denies unknown
/// fields, so a result that is not an account fails here rather than reading as
/// an empty one. Through `serde_json` rather than field by field, because
/// `arbitrary_precision` holds numbers as text.
fn account_from(url: &str, result: &serde_json::Value) -> Result<Account, RpcError> {
    serde_json::from_value(result.clone()).map_err(|error| RpcError::Malformed {
        url: url.to_owned(),
        detail: format!("the result is not an account: {error}"),
    })
}

/// Puts a signed transaction into the mempool.
///
/// **`Ok` means accepted, not executed.** A transaction that fails still returns
/// a hash, leaves every account untouched, and reports its reason only in the
/// sequencer's own log. Nothing may be concluded from this return but that the
/// bytes were well-formed enough to queue; what a submission did is a read of
/// state afterwards. That rule is `e2e/tests/support/chain.rs`'s and it is the
/// single most expensive thing to forget here.
///
/// # Errors
///
/// [`RpcError`] when the sequencer could not be reached, or refused the
/// transaction outright.
pub async fn send_transaction(
    client: &reqwest::Client,
    sequencer_url: &str,
    transaction: &str,
    timeout: Duration,
) -> Result<String, RpcError> {
    let result = call(
        client,
        sequencer_url,
        SEND,
        serde_json::json!([transaction]),
        timeout,
    )
    .await?;

    // A non-string result is a failure, not an empty hash. `unwrap_or_default`
    // here logged `hash=""` and returned `Ok`, which the round reads as accepted
    // -- so a sequencer answering `{"result": null}`, or a future version
    // answering with an object, would consume a nonce, clear the deviation and
    // report a publication that no chain has. The one thing a caller does with
    // this value is quote it to an operator looking for the transaction.
    // @diogofriggo on #84.
    result
        .as_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| RpcError::Malformed {
            url: sequencer_url.to_owned(),
            detail: format!("{SEND} returned {result}, not a transaction hash"),
        })
}

/// The zone every signature on this chain is bound to.
///
/// Since LEZ v0.4.1 (#1168) each signature covers the zone it is made for, so a
/// transaction signed for one chain is refused by another that shares its
/// accounts. The zone is `sha256(channel id ‖ genesis hash)`: a chain recreated
/// on the same channel is a new zone, and a signature made for the old one is
/// refused. So it is asked for rather than configured -- a pinned value would
/// go stale exactly when a devnet is reset, and fail as a refusal with no reason.
///
/// # Errors
///
/// [`RpcError`] when the sequencer could not be reached, or answered with
/// something other than 32 bytes of hex.
pub async fn zone_id(
    client: &reqwest::Client,
    sequencer_url: &str,
    timeout: Duration,
) -> Result<[u8; 32], RpcError> {
    let result = call(client, sequencer_url, ZONE, serde_json::json!([]), timeout).await?;
    zone_from(sequencer_url, &result)
}

/// A zone id out of a JSON-RPC result: 32 bytes as 64 hex digits.
fn zone_from(url: &str, result: &serde_json::Value) -> Result<[u8; 32], RpcError> {
    result
        .as_str()
        .and_then(crate::account_bytes)
        .ok_or_else(|| RpcError::Malformed {
            url: url.to_owned(),
            detail: format!("{ZONE} returned {result}, not 32 bytes of hex"),
        })
}

/// One JSON-RPC round trip, returning the `result` value.
///
/// Every call this module makes goes through here so the envelope is validated
/// once: the version, the id, and exactly one of `result` and `error`. See
/// [`parse_answer`] for why that matters more than it looks.
async fn call(
    client: &reqwest::Client,
    sequencer_url: &str,
    method: &str,
    params: serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, RpcError> {
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": REQUEST_ID,
        "method": method,
        "params": params,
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
        .map_err(|source| RpcError::Transport {
            url: sequencer_url.to_owned(),
            source,
        })?;

    let status = response.status();
    if !status.is_success() {
        return Err(RpcError::Status {
            url: sequencer_url.to_owned(),
            status: status.as_u16(),
        });
    }

    let body = read_bounded(sequencer_url, response).await?;
    parse_answer(sequencer_url, &body)
}

/// An HTTPS client for a sequencer.
///
/// Here rather than in each caller so that neither the relayer nor the CLI has
/// to name `reqwest` at all: they pass what this returns and the type is
/// inferred. One fewer direct dependency each, and one place to change if the
/// TLS stack ever moves.
///
/// No timeout is set on the client on purpose. `reqwest` applies none by
/// default, and every call here takes one as a parameter instead -- a caller
/// cannot forget it, which is the property `fetch_latest` in the relayer also
/// relies on.
///
/// # Errors
///
/// [`RpcError::ClientUnbuildable`] when the TLS stack will not build, which is a
/// reason to stop with a message rather than to panic.
///
/// Its own variant rather than a `Transport` with an empty `url`. `Transport`
/// renders as `"{url}: {source}"`, so the empty string produced a leading colon
/// and no endpoint -- `kanon: cannot build an HTTPS client: : <error>` -- in the
/// one field this type's doc comment says exists never to be empty.
/// @diogofriggo on #85.
pub fn client() -> Result<reqwest::Client, RpcError> {
    // Redirects are not followed. `reqwest` strips `Authorization` and cookies
    // on a hop to another host, not `x-api-key`, and the transport rule is
    // checked on the configured URL and no later hop: a gateway's 302 sent the
    // key to a host nobody named, in plaintext if the hop was `http://`, and
    // took every read to an address nobody configured. A 3xx is a status like
    // any other, which the relayer already classifies as a refusal.
    // logos-co/audit-reports#432, K-04.
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|source| RpcError::ClientUnbuildable(source.to_string()))
}

/// Why [`read_limited`] gave up.
#[derive(Debug)]
pub enum LimitedRead {
    /// The connection failed part-way.
    Transport(reqwest::Error),
    /// The body passed this many bytes.
    TooLarge(usize),
}

/// A response's body, refused once it passes `limit` bytes.
///
/// Bounded as it streams rather than after the fact, because after the fact is
/// too late to be a bound: `Response::text()` buffers whatever arrives, and
/// every endpoint this reads from is an operator's -- or, through the Logos
/// Core module, a caller's -- choice. One reader for the sequencer's answers,
/// the CLI's gateway fetch and the relayer's, which read unbounded until
/// logos-co/audit-reports#432 (K-05).
///
/// # Errors
///
/// [`LimitedRead`]: the transport's error, or the limit passed.
pub async fn read_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, LimitedRead> {
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(LimitedRead::Transport)? {
        if body.len() + chunk.len() > limit {
            return Err(LimitedRead::TooLarge(limit));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The most a gateway's `latest` answer may weigh.
///
/// The live service serves about 1.8 MB for every feed it has. Eight megabytes
/// is four times that and still nothing a daemon has to think about holding.
pub const GATEWAY_BODY_BYTES: usize = 8 * 1024 * 1024;

/// The most an answer to this call may weigh.
///
/// A balance is `{"jsonrpc":"2.0","id":1,"result":<=39 digits>}` -- under a
/// hundred bytes. Sixty-four kilobytes is four orders of magnitude of slack and
/// still nothing a daemon has to think about holding.
const MAX_ANSWER_BYTES: usize = 64 * 1024;

/// Reads the body, refusing one too large to be an answer to this call.
///
/// `Response::text()` buffers whatever arrives, and the sequencer is an
/// operator-configured endpoint: a misconfigured or hostile one can answer with
/// an arbitrarily large -- or chunked and endless -- body, once per tick, for as
/// long as the daemon runs. The read is bounded as it streams rather than after
/// the fact, because after the fact is too late to be a bound. Copilot on #81.
async fn read_bounded(url: &str, response: reqwest::Response) -> Result<String, RpcError> {
    let body = read_limited(response, MAX_ANSWER_BYTES)
        .await
        .map_err(|error| match error {
            LimitedRead::Transport(source) => RpcError::Transport {
                url: url.to_owned(),
                source,
            },
            LimitedRead::TooLarge(limit) => RpcError::Malformed {
                url: url.to_owned(),
                detail: format!(
                    "the answer passed {limit} bytes, which no answer on this path needs; it \
                     was abandoned rather than buffered"
                ),
            },
        })?;

    String::from_utf8(body).map_err(|error| RpcError::Malformed {
        url: url.to_owned(),
        detail: format!("the answer was not UTF-8: {error}"),
    })
}

/// An account id as the wire spells it.
///
/// Base58, which is what `AccountId`'s `SerializeDisplay` produces and what
/// `TESTNET.md` tells an operator to paste into `curl`. Its own function so the
/// encoding is pinned by a test against an address that document publishes.
#[must_use]
pub fn wire_account(account: &[u8; 32]) -> String {
    bs58::encode(account).into_string()
}

/// Turns one answer into a balance, so the wire format is testable without one.
///
/// The envelope is checked, not just the payload, and the reason is what a wrong
/// answer would do here. A balance is read to decide whether to page an operator,
/// so a body that is *some* JSON object carrying a `result` -- a proxy's own
/// error page, a cached answer to a different call, a reply to somebody else's
/// request -- would be reported as this wallet's balance. A large enough one
/// suppresses the empty-wallet alert entirely, which is the failure this module
/// exists to prevent. Copilot on #81.
///
/// So: the version must be `2.0`, the id must be the one that was sent, and
/// exactly one of `result` and `error` must be present. A body carrying both is
/// refused rather than resolved in either direction -- it is not an answer this
/// call can have produced, and guessing which half to believe is how a confused
/// proxy gets believed.
fn parse_answer(url: &str, body: &str) -> Result<serde_json::Value, RpcError> {
    let malformed = |detail: String| RpcError::Malformed {
        url: url.to_owned(),
        detail,
    };

    let answer: Answer =
        serde_json::from_str(body).map_err(|error| malformed(error.to_string()))?;

    match answer.jsonrpc.as_deref() {
        Some("2.0") => {}
        other => {
            return Err(malformed(format!(
                "jsonrpc is {other:?}, not \"2.0\", so this is not a JSON-RPC 2.0 answer"
            )))
        }
    }
    if answer.id != Some(REQUEST_ID) {
        return Err(malformed(format!(
            "id is {:?}, not {REQUEST_ID}, so this answers some other request",
            answer.id
        )));
    }

    // A null result beside an error is a refusal: some JSON-RPC servers send
    // both, and since `present` reads a null result as one, reporting that as
    // malformed would drop the refusal's code and message, the operator's only
    // diagnostic. @diogofriggo on #127.
    let result = answer
        .result
        .filter(|result| !(result.is_null() && answer.error.is_some()));
    match (result, answer.error) {
        (Some(result), None) => Ok(result),
        (None, Some(refusal)) => Err(RpcError::Refused {
            url: url.to_owned(),
            code: refusal.code,
            message: refusal.message,
        }),
        (Some(_), Some(_)) => Err(malformed(
            "both a result and an error, which is not an answer this call can \
             have produced"
                .to_owned(),
        )),
        (None, None) => Err(malformed("neither a result nor an error".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::{account_from, balance_from, parse_answer, wire_account, zone_from, RpcError};

    const URL: &str = "https://testnet.lez.logos.co";

    /// The admin account `TESTNET.md` publishes, as hex and as base58.
    ///
    /// The base58 is not derived here: it is the string that `getAccount`
    /// answers for on the live testnet, which is what makes it a vector rather
    /// than a second implementation of the same encoder.
    const ADMIN_HEX: &str = "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392";
    const ADMIN_BASE58: &str = "78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG5";

    fn admin() -> [u8; 32] {
        crate::account_bytes(ADMIN_HEX).expect("the published address is 32 hex bytes")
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
            balance_from(URL, &parse_answer(URL, &body).expect("an envelope"))
                .expect("a JSON number is a balance"),
            past_u64
        );
        let max = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{}}}"#, u128::MAX);
        assert_eq!(
            balance_from(URL, &parse_answer(URL, &max).expect("an envelope"))
                .expect("the widest balance is a balance"),
            u128::MAX
        );
    }

    #[test]
    fn the_shape_the_live_testnet_answers_with_parses() {
        // Copied from a real `curl` against `https://testnet.lez.logos.co`,
        // character for character, so this pins the wire format rather than a
        // guess at it.
        let body = r#"{"jsonrpc":"2.0","id":1,"result":0}"#;
        assert_eq!(
            balance_from(URL, &parse_answer(URL, body).expect("an envelope"))
                .expect("zero is a balance"),
            0
        );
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
    fn a_null_result_beside_an_error_is_the_refusal() {
        let error = parse_answer(
            URL,
            r#"{"jsonrpc":"2.0","id":1,"result":null,"error":{"code":-32602,"message":"invalid account"}}"#,
        )
        .expect_err("a refusal");
        assert!(
            matches!(&error, RpcError::Refused { code: -32602, .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("invalid account"), "{error}");
    }

    #[test]
    fn a_null_result_is_an_answer() {
        // `getAccountView` answers null for an account that does not exist; it
        // read as "neither a result nor an error" until the e2e push suite
        // asked about a feed before registering it.
        let result = parse_answer(URL, r#"{"jsonrpc":"2.0","id":1,"result":null}"#)
            .expect("null is a result");
        assert!(result.is_null());
    }

    #[test]
    fn an_answer_to_some_other_request_is_not_this_wallets_balance() {
        // The envelope is what distinguishes this call's answer from a proxy's
        // own page, a cached reply to a different call, or somebody else's
        // request. Each of these carries a perfectly readable number, and
        // accepting any of them would report it as the balance -- a large one
        // silently suppressing the empty-wallet alert. Copilot on #81.
        for body in [
            // No version at all.
            r#"{"id":1,"result":9999}"#,
            // JSON-RPC 1.0, or something claiming to be.
            r#"{"jsonrpc":"1.0","id":1,"result":9999}"#,
            // The right shape, answering a request this client never sent.
            r#"{"jsonrpc":"2.0","id":2,"result":9999}"#,
            // No id to match against.
            r#"{"jsonrpc":"2.0","result":9999}"#,
            // Both halves, which no single call can have produced.
            r#"{"jsonrpc":"2.0","id":1,"result":9999,"error":{"code":-1,"message":"no"}}"#,
        ] {
            let error = parse_answer(URL, body).expect_err("{body} is not this call's answer");
            assert_eq!(error.code(), "sequencer_answer_malformed", "{body}");
        }
    }

    #[test]
    fn a_body_that_is_not_json_is_malformed() {
        let error = parse_answer(URL, "<html>502</html>").expect_err("HTML is not a balance");
        assert_eq!(error.code(), "sequencer_answer_malformed");
    }

    #[test]
    fn the_client_failure_names_no_endpoint_rather_than_an_empty_one() {
        // It was a `Transport` with `url: String::new()`, and `Transport`
        // renders as `"{url}: {source}"` -- so the CLI printed
        // `kanon: cannot build an HTTPS client: : <error>`, an empty value in
        // the one field this type's doc comment says exists never to be empty.
        // @diogofriggo on #85.
        let error = RpcError::ClientUnbuildable("no root certificates found".to_owned());
        let rendered = error.to_string();

        assert_eq!(error.code(), "https_client_unbuildable");
        assert_eq!(
            rendered,
            "the HTTPS client could not be built: no root certificates found"
        );
        assert!(
            !rendered.starts_with(": "),
            "an empty endpoint is still being claimed: {rendered:?}"
        );

        // For contrast, and to keep the invariant legible: a variant that does
        // have an endpoint still leads with it.
        let refused = RpcError::Refused {
            url: URL.to_owned(),
            code: -32000,
            message: "no such account".to_owned(),
        };
        assert!(refused.to_string().starts_with(URL), "{refused}");
    }

    #[test]
    fn an_account_decodes_as_lez_serialises_it() {
        // This pins the round trip through LEZ's own serialisation, which is
        // what the sequencer answers with, and `e2e/` reads a live one.
        use lee_core::account::{Account, AccountId, ActorState, Nonce};

        let program = AccountId::new([7; 32]);
        let account = Account {
            nonce: Nonce(3),
            ..Account::default()
        }
        .with_actor_state(program, ActorState::from(b"BTC\0".to_vec()));
        let wire = serde_json::to_value(&account).expect("serialises");
        let read = account_from(URL, &wire).expect("decodes");
        assert_eq!(read, account);
        assert_eq!(read.data.actor_state(program).as_ref(), b"BTC\0");
        assert!(read.data.actor_state(AccountId::new([8; 32])).is_empty());
    }

    #[test]
    fn a_result_that_is_not_an_account_is_malformed() {
        // A proxy's page, or another version's account, must not read as an
        // empty account, which a caller treats as "nothing here" rather than as
        // an error. (`null` is the sequencer's own answer for an account that
        // does not exist, and `account_view` turns it into `None` before this.)
        for result in [
            serde_json::json!({"data": []}),
            serde_json::json!({"nonce": 0, "data": {"actor_states": {}, "owner": 1}}),
            serde_json::json!({"nonce": 0, "data": {"shards": {}}}),
        ] {
            assert!(
                matches!(account_from(URL, &result), Err(RpcError::Malformed { .. })),
                "{result}"
            );
        }
    }

    #[test]
    fn a_zone_is_32_bytes_of_hex_and_nothing_else() {
        // Bytes 0 to 31 in order: an arbitrary zone, chosen so that each byte's
        // place is checkable and nothing else is implied.
        let hex = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        let zone = zone_from("u", &serde_json::json!(hex)).expect("a zone");
        assert_eq!(
            zone,
            std::array::from_fn(|i| u8::try_from(i).expect("below 32"))
        );
        for wrong in [
            serde_json::json!(&hex[2..]),
            serde_json::json!(format!("{hex}00")),
            serde_json::json!(null),
            serde_json::json!(vec![0_u8; 32]),
        ] {
            assert!(zone_from("u", &wrong).is_err(), "{wrong} is not a zone");
        }
    }
}
