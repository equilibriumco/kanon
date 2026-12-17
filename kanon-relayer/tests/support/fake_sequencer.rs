//! A sequencer that answers the calls a round makes.
//!
//! The round reads the chain now: the clock for the time a heartbeat is
//! measured against, the price account for what is published, the feed account
//! for the registration that says whether a feed takes submissions, the
//! signer's nonce, and `sendTransaction` to submit. Every read is a
//! `getAccountView` of one program's actor state, and the fake answers in LEZ's
//! own serialisation. Pointing a test fixture at the public testnet
//! would make every round cost a network trip and every cadence assertion a
//! measurement of somebody else's latency -- which is exactly what happened the
//! first time this was wired.
//!
//! Answers are canned and the transactions are collected rather than executed:
//! what these suites assert is what the daemon *sent* and when, which is the half
//! that lives here. Whether the chain accepts it is `e2e/`'s, against a real
//! sequencer.

#![allow(dead_code)] // Each suite drives a different subset.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// What the fake was asked to do.
#[derive(Debug, Default)]
pub struct Seen {
    /// Every `sendTransaction` parameter, base64 as it went on the wire.
    pub submissions: Vec<String>,
    /// Every method name, in order.
    pub methods: Vec<String>,
}

pub struct FakeSequencer {
    pub url: String,
    seen: Arc<Mutex<Seen>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeSequencer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeSequencer {
    pub fn submissions(&self) -> Vec<String> {
        self.seen
            .lock()
            .expect("no test panicked")
            .submissions
            .clone()
    }

    pub fn methods(&self) -> Vec<String> {
        self.seen.lock().expect("no test panicked").methods.clone()
    }
}

/// The clock account's data, as `kanon_clock::LezClock` decodes it.
///
/// Borsh: a `u64` block id then a `u64` millisecond timestamp, which is what
/// `from_account` reads. Built by hand rather than through the crate so the
/// fixture states the bytes it is serving.
fn clock_data(now_ms: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&1_u64.to_le_bytes());
    out.extend_from_slice(&now_ms.to_le_bytes());
    out
}

/// How the fixture answers, beyond the clock it is built with.
///
/// A struct rather than a fourth positional argument to `spawn`: three booleans
/// and a duration in a row is a call site nobody can read, and each variant below
/// changes exactly one field.
#[derive(Debug, Clone)]
struct Behaviour {
    /// `getAccountBalance` alone takes this long to answer.
    balance_stall: std::time::Duration,
    /// Every account read but the clock's comes back as a JSON-RPC error.
    refuse_price_reads: bool,
    /// `getZoneId` comes back as a JSON-RPC error: a sequencer older than
    /// LEZ v0.4.1, which has no such method.
    refuse_zone: bool,
    /// The `result` value `sendTransaction` answers with, verbatim JSON.
    send_result: &'static str,
    /// What every account read but the clock's answers with, as `data` bytes.
    ///
    /// Empty is the unwritten account -- the first-publication case, which is
    /// what most of these suites want. Populated makes the feed already
    /// published, so a trigger has something to hold against.
    price_data: Vec<u8>,
    /// Whether the feeds the fixture registers are paused.
    paused: bool,
    /// Feeds paused on their own, by name, beside `paused`.
    paused_feeds: &'static [&'static str],
    /// The window the feeds the fixture registers are registered with.
    max_age_ms: u64,
    /// How many of the capture's signers each feed registers, first first;
    /// `None` is all of them. Fewer makes the rest strangers to the roster.
    roster: Option<usize>,
    /// The threshold each feed registers.
    threshold: u8,
}

impl Default for Behaviour {
    fn default() -> Self {
        Self {
            balance_stall: std::time::Duration::ZERO,
            refuse_price_reads: false,
            refuse_zone: false,
            send_result: "\"0xaccepted\"",
            price_data: Vec::new(),
            paused: false,
            paused_feeds: &[],
            max_age_ms: 900_000,
            roster: None,
            threshold: 3,
        }
    }
}

/// A sequencer whose price accounts already hold `price` whole units, observed
/// at `now_ms` -- so nothing is due.
///
/// The fixture's BTC data points span 77769.94 to 77774.39, so a published
/// 77770 is at most 0.57 bps from whichever of them the round settles on,
/// against a 50 bps threshold. The heartbeat cannot fire either, because the
/// observation carries the clock's own time. Both legs of `decide` therefore
/// hold, for any aggregation of those five values.
pub async fn serving_price_bytes(now_ms: u64, price_data: Vec<u8>) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            price_data,
            ..Behaviour::default()
        },
    )
    .await
}

/// Price accounts that exist, carry data, and are not price accounts.
///
/// Distinct from [`refusing_price_reads`], which is a sequencer that will not
/// answer, and from [`at`], whose accounts are empty. This one answers, with
/// bytes borsh cannot read -- padding, a schema change, or corruption.
pub async fn serving_undecodable_price_accounts(now_ms: u64) -> FakeSequencer {
    // Three bytes, which is shorter than the first `AccountId` alone.
    serving_price_bytes(now_ms, vec![1, 2, 3]).await
}

pub async fn holding(now_ms: u64, price: u128) -> FakeSequencer {
    published_at(now_ms, now_ms, price).await
}

/// A sequencer whose clock reads `now_ms` and whose price accounts hold
/// `price`, published from the round stamped `published_ms`.
pub async fn published_at(now_ms: u64, published_ms: u64, price: u128) -> FakeSequencer {
    use aggregator_program::kanon_idl::{AccountId, OraclePriceAccount};
    use borsh::BorshSerialize as _;

    // The three identifiers are not read by `Relayer::published`, which takes
    // the price and the timestamp and nothing else. Zeros rather than plausible
    // values, so nothing here looks like it is being asserted against.
    let account = OraclePriceAccount {
        base_asset: AccountId::new([0; 32]),
        quote_asset: AccountId::new([0; 32]),
        price: price << 64,
        timestamp: published_ms,
        source_id: AccountId::new([0; 32]),
        confidence_interval: 0,
    };
    let mut price_data = Vec::new();
    account
        .serialize(&mut price_data)
        .expect("a price account borshes");

    serving_price_bytes(now_ms, price_data).await
}

/// A sequencer whose clock reads `now_ms` and whose price accounts are empty.
///
/// An empty price account is the first-publication case, so every configured feed
/// is due on every round -- which is what a suite about *cadence* wants, since it
/// removes the trigger as a variable.
pub async fn at(now_ms: u64) -> FakeSequencer {
    spawn(now_ms, Behaviour::default()).await
}

/// `sendTransaction` answers with an object instead of a transaction hash.
///
/// A JSON-RPC `result` that is present, well-formed, and not a string -- which
/// is the case the envelope checks cannot catch. A later sequencer returning
/// `{"hash": ...}` rather than a bare string is exactly this shape, and the
/// caller used to read it as an accepted submission with an empty hash.
/// @diogofriggo on #84.
///
/// Not `null`, which was the first attempt and proved nothing: `Answer::result`
/// is `Option<Value>`, so a JSON `null` deserialises to `None` and
/// `parse_answer` already refuses it for carrying neither a result nor an error.
/// The test passed with the fix reverted.
pub async fn answering_sends_without_a_hash(now_ms: u64) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            send_result: r#"{"hash":"0xaccepted"}"#,
            ..Behaviour::default()
        },
    )
    .await
}

/// Everything answers but `getZoneId`, as a sequencer older than LEZ v0.4.1.
pub async fn without_a_zone(now_ms: u64) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            refuse_zone: true,
            ..Behaviour::default()
        },
    )
    .await
}

/// The clock reads; every other account refuses.
///
/// A sequencer having a bad minute rather than one that is gone: the round can
/// establish the time and then cannot learn what is published. That distinction
/// is the whole of the price-read finding -- an unreadable account must not be
/// mistaken for an unwritten one.
pub async fn refusing_price_reads(now_ms: u64) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            refuse_price_reads: true,
            ..Behaviour::default()
        },
    )
    .await
}

/// The same, but `getAccountBalance` alone takes `stall` to answer.
///
/// One call slow and the rest prompt, which is what separates the wallet read
/// from the round it runs beside. Stalling the whole sequencer cannot: the round
/// reads the clock and the price account from it too, so both halves would slow
/// together and the measurement would show nothing.
pub async fn stalling_the_balance(now_ms: u64, stall: std::time::Duration) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            balance_stall: stall,
            ..Behaviour::default()
        },
    )
    .await
}

/// Every feed registered, and paused: a submission is due and must not be sent.
pub async fn serving_paused_feeds(now_ms: u64) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            paused: true,
            ..Behaviour::default()
        },
    )
    .await
}

/// Every feed registered, and `feeds` alone paused: the rest are due as usual.
pub async fn pausing(now_ms: u64, feeds: &'static [&'static str]) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            paused_feeds: feeds,
            ..Behaviour::default()
        },
    )
    .await
}

/// Every feed registered with a `max_age_ms` window: shorter than a heartbeat
/// plus the time a submission takes to land is a price that ages out between
/// publications.
pub async fn serving_feeds_with_window(now_ms: u64, max_age_ms: u64) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            max_age_ms,
            ..Behaviour::default()
        },
    )
    .await
}

/// A sequencer whose feeds register only the capture's first `roster` signers,
/// at `threshold`: the gateway serves packages from signers the roster lacks.
pub async fn serving_a_narrower_roster(now_ms: u64, roster: usize, threshold: u8) -> FakeSequencer {
    spawn(
        now_ms,
        Behaviour {
            roster: Some(roster),
            threshold,
            ..Behaviour::default()
        },
    )
    .await
}

/// The zone this fake chain answers `getZoneId` with: what every signature
/// sent to it must be bound to.
pub const ZONE: [u8; 32] = [0x2C; 32];

/// The program every suite configures.
const PROGRAM: [u8; 32] = [
    0x91, 0x66, 0xc6, 0xf3, 0xf0, 0x31, 0x93, 0x4e, 0x58, 0x15, 0x69, 0xc5, 0x44, 0xdf, 0xf7, 0x13,
    0x6c, 0x67, 0xfd, 0xb8, 0x37, 0x0b, 0x80, 0xc1, 0x66, 0x82, 0x3e, 0x8a, 0xe1, 0x13, 0xc1, 0xf7,
];

/// The first `roster` signers the capture carries for `feed`: the roster a
/// [`serving_a_narrower_roster`] fixture registers for it.
#[must_use]
pub fn roster_of(feed: &str, roster: usize) -> Vec<[u8; 20]> {
    let served: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/gateway-latest.json")).expect("the capture");
    signers_of(&served[feed], roster).expect("the feed is in the capture")
}

/// The first `take` signers of one feed's packages in the capture. The one
/// extraction both the served registration and [`roster_of`] use, so a test's
/// roster cannot drift from what the fake registers. @diogofriggo on #127.
fn signers_of(packages: &serde_json::Value, take: usize) -> Option<Vec<[u8; 20]>> {
    Some(
        packages
            .as_array()?
            .iter()
            .filter_map(|package| {
                let hex = package["signerAddress"].as_str()?.strip_prefix("0x")?;
                let bytes: Vec<u8> = (0..20)
                    .map(|at| u8::from_str_radix(hex.get(at * 2..at * 2 + 2)?, 16).ok())
                    .collect::<Option<_>>()?;
                <[u8; 20]>::try_from(bytes).ok()
            })
            .take(take)
            .collect(),
    )
}

/// The registration the fixture serves for a feed account, if `account` is
/// one: every feed the gateway capture carries, at `PROGRAM`, registered with
/// the capture's own signers.
fn registration(account: &str, behaviour: &Behaviour) -> Option<Vec<u8>> {
    let served: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/gateway-latest.json")).ok()?;
    let program = lee_core::account::AccountId::new(PROGRAM);
    served.as_object()?.iter().find_map(|(name, packages)| {
        let feed_id = kanon_chain::padded_feed_id(name)?;
        if base58(kanon_sdk::feed_account_id(&program, &feed_id).value()) != account {
            return None;
        }
        let signers = signers_of(packages, behaviour.roster.unwrap_or(usize::MAX))?;
        borsh::to_vec(&aggregator_program::FeedAccount {
            feed_id,
            base_asset: [1; 32],
            quote_asset: [2; 32],
            decimals: 8,
            max_age_ms: behaviour.max_age_ms,
            signers,
            threshold: behaviour.threshold,
            paused: behaviour.paused || behaviour.paused_feeds.contains(&name.as_str()),
        })
        .ok()
    })
}

/// An account whose actor state for `program` (base58) holds `data`, as LEZ
/// serialises one.
fn account_json(program: &str, data: &[u8]) -> String {
    use lee_core::account::{Account, AccountId, ActorState};

    let mut account = Account::default();
    if let Some(id) = bs58::decode(program)
        .into_vec()
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
    {
        account = account.with_actor_state(AccountId::new(id), ActorState::from(data.to_vec()));
    }
    serde_json::to_string(&account).expect("an account serialises")
}

async fn spawn(now_ms: u64, behaviour: Behaviour) -> FakeSequencer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    let seen = Arc::new(Mutex::new(Seen::default()));
    let record = Arc::clone(&seen);

    let task = tokio::spawn(async move {
        // Each connection on its own task. Serving them one at a time made
        // `stalling_the_balance` a lie: the 400 ms sleep blocked the round's
        // clock and price reads from the same fixture, so both halves slowed
        // together and the concurrency test it exists for measured nothing.
        // @diogofriggo on #84.
        //
        // The handles are held rather than detached, so aborting the listener
        // task takes the responders with it -- the same reason `fake_gateway`
        // serves serially, achieved without serialising.
        let mut connections = Vec::new();
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let record = Arc::clone(&record);
            let behaviour = behaviour.clone();
            connections.push(tokio::spawn(async move {
            let mut scratch = vec![0_u8; 8192];
            let read = socket.read(&mut scratch).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&scratch[..read]).into_owned();

            let method = between(&request, "\"method\":\"", "\"").unwrap_or_default();
            {
                let mut seen = record.lock().expect("no test panicked");
                seen.methods.push(method.clone());
                if method == "sendTransaction" {
                    if let Some(tx) = between(&request, "\"params\":[\"", "\"") {
                        seen.submissions.push(tx);
                    }
                }
            }

            let result = match method.as_str() {
                "getAccountView" => {
                    // An actor: `{"account_id":..,"program_account_id":..}`.
                    let account =
                        between(&request, "\"account_id\":\"", "\"").unwrap_or_default();
                    let program =
                        between(&request, "\"program_account_id\":\"", "\"").unwrap_or_default();
                    if account == base58(&kanon_clock::CLOCK_ACCOUNT_ID) {
                        account_json(&program, &clock_data(now_ms))
                    } else if behaviour.refuse_price_reads {
                        String::new()
                    } else if let Some(feed) = registration(&account, &behaviour) {
                        account_json(&program, &feed)
                    } else {
                        // Everything else is a price account: empty is the
                        // unwritten one, the first-publication case.
                        account_json(&program, &behaviour.price_data)
                    }
                }
                "getAccountsNonces" => "[0]".to_owned(),
                "getZoneId" if behaviour.refuse_zone => String::new(),
                "getZoneId" => format!(
                    "\"{}\"",
                    ZONE.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
                ),
                "getAccountBalance" => {
                    tokio::time::sleep(behaviour.balance_stall).await;
                    "0".to_owned()
                }
                "sendTransaction" => behaviour.send_result.to_owned(),
                _ => "null".to_owned(),
            };

            // An empty result stands for a refusal, which goes back as the
            // JSON-RPC error a sequencer would send rather than as a result the
            // caller has to interpret.
            let body = if result.is_empty() {
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no such account"}}"#
                    .to_owned()
            } else {
                format!(r#"{{"jsonrpc":"2.0","id":1,"result":{result}}}"#)
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
            }));
        }
    });

    FakeSequencer { url, seen, task }
}

fn between(haystack: &str, open: &str, close: &str) -> Option<String> {
    let start = haystack.find(open)? + open.len();
    let rest = haystack.get(start..)?;
    let end = rest.find(close)?;
    Some(rest.get(..end)?.to_owned())
}

/// The base58 an account id goes on the wire as, so the fixture can tell which
/// account is being asked for.
fn base58(bytes: &[u8; 32]) -> String {
    bs58::encode(bytes).into_string()
}
