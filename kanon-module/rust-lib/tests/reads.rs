//! The dashboard's reads, through the C ABI a host drives, against a chain and a
//! gateway on loopback.
//!
//! What is served is built the way the real ones build it. Accounts are LEZ's own
//! `Account`, one actor state per program, serialised as the sequencer serialises it;
//! the price account's state is whatever the aggregator's own handler writes for
//! the payload; and the
//! gateway body is signed through `verifier-core`'s payload builder and rendered
//! as a gateway renders it, by the fixture `e2e/` drives `kanon submit` with. So
//! a test here that passes is the module reading what a chain would hold, not a
//! shape this file invented.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::sync::{Arc, Mutex};

use aggregator_program::FeedAccount;
use k256::ecdsa::SigningKey;
use kanon_relayer_module::logos_module_dispatch;

#[path = "support/operator_config.rs"]
mod operator_config;
use lee_core::account::{Account, AccountId, ActorState};
use verifier_core::test_support::address_of;

#[path = "../../../e2e/tests/support/gateway.rs"]
mod gateway;

/// The aggregator these reads address: its program account.
const AGG: AccountId = AccountId::new([11; 32]);
const FEED: &str = "BTC";
const DECIMALS: u8 = 8;
const MAX_AGE_MS: u64 = 60_000;
/// When the served packages were signed.
const SIGNED_AT: u64 = 1_800_000_000_000;
/// BTC's median in the committed RedStone capture, at eight decimals. Real, and
/// chosen because it has no exact binary form: stored as Q64.64 it reads
/// `62818.956373469999999999`, so a dashboard that rendered the stored value
/// rather than the feed's precision would fail here.
const VALUE: u128 = 6_281_895_637_347;
const PRICE: &str = "62818.95637347";

/// Lowercase hex, as the module renders account bytes.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn program_hex() -> String {
    hex(AGG.value())
}

fn feed_id() -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..FEED.len()].copy_from_slice(FEED.as_bytes());
    id
}

fn keys() -> Vec<SigningKey> {
    (1..=3u8)
        .map(|i| SigningKey::from_bytes(&[i; 32].into()).expect("a valid scalar"))
        .collect()
}

/// Calls `method` with JSON `args` through the host-facing dispatch.
fn call(method: &str, args: &serde_json::Value) -> serde_json::Value {
    let method = CString::new(method).expect("no interior NUL");
    let args = CString::new(args.to_string()).expect("no interior NUL");
    let raw = logos_module_dispatch(method.as_ptr(), args.as_ptr());
    assert!(!raw.is_null(), "dispatch answered nothing");
    let text = unsafe { CString::from_raw(raw) };
    serde_json::from_str(text.to_str().expect("UTF-8")).expect("JSON")
}

// ---------------------------------------------------------------------------
// A sequencer on loopback that answers `getAccountView` from a table.
// ---------------------------------------------------------------------------

struct Sequencer {
    url: String,
    _thread: std::thread::JoinHandle<()>,
}

/// Serves `accounts`, by base58 id, until the process ends. An id not in the
/// table answers LEZ's default account, as the sequencer does for an address
/// nothing has written. The whole account comes back, every actor state in it,
/// and the reader takes the one it asked for.
fn sequencer(accounts: BTreeMap<[u8; 32], Account>) -> Sequencer {
    sequencer_after(accounts, std::time::Duration::ZERO)
}

/// As [`sequencer`], answering each request only after `delay`.
fn sequencer_after(accounts: BTreeMap<[u8; 32], Account>, delay: std::time::Duration) -> Sequencer {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let table: Arc<Mutex<BTreeMap<String, serde_json::Value>>> = Arc::new(Mutex::new(
        accounts
            .into_iter()
            .map(|(id, account)| {
                (
                    bs58::encode(id).into_string(),
                    serde_json::to_value(&account).expect("an account serialises"),
                )
            })
            .collect(),
    ));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
            ready_tx
                .send(format!("http://{}", listener.local_addr().expect("an address")))
                .expect("the test is waiting");
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { continue };
                let table = Arc::clone(&table);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    // Headers, then as much body as Content-Length says.
                    let body = loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some(split) = text.find("\r\n\r\n") {
                            let length = text[..split]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if buf.len() >= split + 4 + length {
                                break buf[split + 4..split + 4 + length].to_vec();
                            }
                        }
                    };
                    let request: serde_json::Value =
                        serde_json::from_slice(&body).expect("a JSON-RPC request");
                    assert_eq!(request["method"], "getAccountView", "{request}");
                    let id = request["params"][0]["account_id"]
                        .as_str()
                        .expect("an actor names a base58 account")
                        .to_owned();
                    let account = table.lock().expect("no test panicked").get(&id).cloned();
                    let result = account.unwrap_or_else(|| {
                        serde_json::to_value(Account::default()).expect("serialises")
                    });
                    let answer = serde_json::json!({
                        "jsonrpc": "2.0", "id": request["id"], "result": result
                    })
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    tokio::time::sleep(delay).await;
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
    });
    Sequencer {
        url: ready_rx.recv().expect("the sequencer starts"),
        _thread: thread,
    }
}

// ---------------------------------------------------------------------------
// What the chain holds.
// ---------------------------------------------------------------------------

fn clock_account(now_ms: u64) -> Account {
    let mut data = [0u8; 16];
    data[8..].copy_from_slice(&now_ms.to_le_bytes());
    Account::default().with_actor_state(
        AccountId::new(kanon_clock_program()),
        ActorState::from(data.to_vec()),
    )
}

fn kanon_clock_program() -> [u8; 32] {
    *kanon_sdk::clock_actor().program_account_id.value()
}

fn clock_id() -> [u8; 32] {
    *kanon_sdk::clock_actor().account_id.value()
}

fn registration(roster: &[SigningKey], threshold: u8) -> FeedAccount {
    FeedAccount {
        feed_id: feed_id(),
        base_asset: [1u8; 32],
        quote_asset: [2u8; 32],
        decimals: DECIMALS,
        max_age_ms: MAX_AGE_MS,
        signers: roster
            .iter()
            .map(|key| *address_of(key).as_bytes())
            .collect(),
        threshold,
        paused: false,
    }
}

/// An account whose actor state at the aggregator holds `data`.
fn aggregators(data: Vec<u8>) -> Account {
    Account::default().with_actor_state(AGG, ActorState::from(data))
}

/// What the aggregator writes into the price account for `payload` against
/// `stored`: its own handler at the feed's actor, then at the price account's
/// with the message the feed sent it, as LEZ 0.4 delivers the two.
fn published_price(stored: &FeedAccount, payload: &[u8]) -> Vec<u8> {
    use aggregator_program::{feed_account_id, handle, price_account_id, Message};
    use lee_core::account::Actor;
    use lee_core::program::ReceiveInput;

    let feed = Actor::new(feed_account_id(&AGG, &stored.feed_id), AGG);
    let price = Actor::new(price_account_id(&AGG, &feed.account_id), AGG);
    let submitted = handle(
        &ReceiveInput {
            receiver: feed,
            from: None,
            grants: std::collections::BTreeSet::new(),
            pre_state: borsh::to_vec(stored).expect("encodes").into(),
            message: borsh::to_vec(&Message::SubmitPrice {
                payload: payload.to_vec(),
            })
            .expect("encodes"),
        },
        &[0; 32],
    )
    .expect("the aggregator verifies the served payload");
    let publication = submitted
        .sync_messages
        .into_iter()
        .find(|message| message.to == price)
        .expect("a publication");
    handle(
        &ReceiveInput {
            receiver: price,
            from: Some(feed),
            grants: std::collections::BTreeSet::new(),
            pre_state: Vec::new().into(),
            message: publication.message,
        },
        &[0; 32],
    )
    .expect("the aggregator publishes")
    .post_state
    .expect("a first publication writes")
    .into_inner()
}

/// The gateway body for `FEED`, signed by `signers` at `VALUE`.
fn signed_body(signers: &[SigningKey]) -> String {
    let packages: Vec<gateway::Package<'_>> = signers
        .iter()
        .map(|key| gateway::Package { key, value: VALUE })
        .collect();
    gateway::body(FEED, &packages, DECIMALS, SIGNED_AT)
}

/// The chain after the aggregator has published `VALUE`, with its clock at
/// `now_ms`: the feed account, the price account `submit_price` wrote, the clock.
fn published_chain(now_ms: u64) -> BTreeMap<[u8; 32], Account> {
    let roster = keys();
    let stored = registration(&roster, 3);
    let feed_id = feed_id();
    let feed_at = aggregator_program::feed_account_id(&AGG, &feed_id);
    let price_at = aggregator_program::price_account_id_for_feed(&AGG, &feed_id);

    let reconstructed =
        kanon_sdk::payload::parse_latest(&signed_body(&roster), |id| id == FEED, |_| DECIMALS)
            .expect("the body parses");
    let payload = kanon_sdk::payload::payload(&reconstructed.kept[FEED]);
    let price = published_price(&stored, &payload);

    BTreeMap::from([
        (
            *feed_at.value(),
            aggregators(borsh::to_vec(&stored).expect("serialises")),
        ),
        (*price_at.value(), aggregators(price)),
        (clock_id(), clock_account(now_ms)),
    ])
}

/// A configuration naming `sequencer` and `gateways`, as an operator would
/// write one. The reads go only to the endpoints it names
/// (logos-co/audit-reports#432, K-06).
fn operator(sequencer: &str, gateways: &[&str]) -> String {
    let gateways = if gateways.is_empty() {
        vec!["\"https://gateway.example\"".to_owned()]
    } else {
        gateways.iter().map(|g| format!("\"{g}\"")).collect()
    };
    format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = [{}]

[chain]
sequencer_url = "{sequencer}"
program_id = "{}"

[triggers]
heartbeat_ms = 60000
deviation_bps = 50

[[feed]]
id = "{FEED}"
"#,
        gateways.join(", "),
        program_hex(),
    )
}

/// Runs `read` with `sequencer` and `gateways` as the operator's
/// configuration, holding the module's one configuration file for it.
fn as_operator<T>(sequencer: &str, gateways: &[&str], read: impl FnOnce() -> T) -> T {
    let _one = one_start_at_a_time();
    operator_config::write(&operator(sequencer, gateways));
    read()
}

fn status(sequencer: &str) -> serde_json::Value {
    as_operator(sequencer, &[], || {
        call(
            "feed_status",
            &serde_json::json!([sequencer, program_hex(), FEED]),
        )
    })
}

// ---------------------------------------------------------------------------
// feed_status
// ---------------------------------------------------------------------------

#[test]
fn a_published_feed_reads_as_its_registration_and_its_price() {
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let s = status(&chain.url);

    assert_eq!(s["registered"], true, "{s}");
    assert_eq!(s["threshold"], 3, "{s}");
    assert_eq!(s["decimals"], i64::from(DECIMALS), "{s}");
    let roster: Vec<String> = keys()
        .iter()
        .map(|key| hex(address_of(key).as_bytes()))
        .collect();
    assert_eq!(s["signers"], serde_json::json!(roster), "{s}");

    // The price at the feed's eight decimals, the number that was signed.
    assert_eq!(s["price"], PRICE, "{s}");
    assert_eq!(s["timestamp_ms"], SIGNED_AT, "{s}");
    assert_eq!(s["now_ms"], SIGNED_AT + 5_000, "{s}");
    assert_eq!(s["age_ms"], 5_000, "{s}");
    assert_eq!(s["verdict"], "fresh", "{s}");
    assert!(s.get("error").is_none(), "{s}");
}

#[test]
fn a_feeds_three_accounts_are_read_at_once() {
    // Each answer takes two seconds. Read one after another, the feed account,
    // the clock and the price account take six; read at once, about two. The
    // bound sits between, so the test fails if the reads are serialised again.
    let delay = std::time::Duration::from_secs(2);
    let chain = sequencer_after(published_chain(SIGNED_AT + 5_000), delay);
    let started = std::time::Instant::now();
    let s = status(&chain.url);
    let took = started.elapsed();
    assert_eq!(s["verdict"], "fresh", "{s}");
    assert!(
        took < delay * 2,
        "three reads took {took:?}, so they ran one after another"
    );
}

#[test]
fn a_stale_price_is_still_shown_and_called_stale() {
    // Past the registered `max_age_ms`. A consumer's read would refuse it; the
    // dashboard still shows it, because a stale price is what an operator opens
    // the dashboard to find.
    let chain = sequencer(published_chain(SIGNED_AT + MAX_AGE_MS + 1_000));
    let s = status(&chain.url);
    assert_eq!(s["verdict"], "stale", "{s}");
    assert_eq!(s["price"], PRICE, "{s}");
    assert_eq!(s["age_ms"], MAX_AGE_MS + 1_000, "{s}");
}

#[test]
fn a_registered_feed_that_never_published_reads_as_unpublished() {
    let mut accounts = published_chain(SIGNED_AT);
    let price_at = aggregator_program::price_account_id_for_feed(&AGG, &feed_id());
    accounts.remove(price_at.value());
    let chain = sequencer(accounts);
    let s = status(&chain.url);
    assert_eq!(s["registered"], true, "{s}");
    assert_eq!(s["verdict"], "unpublished", "{s}");
    assert!(s.get("price").is_none(), "{s}");
}

#[test]
fn a_feed_nobody_registered_reads_as_unregistered() {
    let chain = sequencer(BTreeMap::new());
    let s = status(&chain.url);
    assert_eq!(s["registered"], false, "{s}");
    assert_eq!(s["verdict"], "unregistered", "{s}");
    assert_eq!(s["signers"], serde_json::json!([]), "{s}");
}

#[test]
fn a_retired_feed_reads_as_retired_rather_than_as_never_registered() {
    let mut accounts = published_chain(SIGNED_AT);
    let feed_at = aggregator_program::feed_account_id(&AGG, &feed_id());
    accounts.insert(
        *feed_at.value(),
        aggregators(aggregator_program::RETIRED.to_vec()),
    );
    let chain = sequencer(accounts);
    let s = status(&chain.url);
    assert_eq!(s["registered"], false, "{s}");
    assert_eq!(s["verdict"], "retired", "{s}");
}

#[test]
fn a_sequencer_the_operator_did_not_configure_is_not_read() {
    // Any module the host has loaded can call this one, so a read that went
    // wherever it was told was a request to any host, with the answer back
    // (logos-co/audit-reports#432, K-06). This chain would answer `fresh`.
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let configured = sequencer(published_chain(SIGNED_AT + 5_000));
    let s = as_operator(&configured.url, &[], || {
        call(
            "feed_status",
            &serde_json::json!([chain.url, program_hex(), FEED]),
        )
    });
    assert_eq!(s["verdict"], "unavailable", "{s}");
    assert_eq!(s["registered"], false, "{s}");
    assert!(
        s["error"]
            .as_str()
            .is_some_and(|e| e.contains("is not the sequencer")),
        "{s}"
    );
}

#[test]
fn a_registration_with_more_signers_than_any_feed_holds_is_not_echoed() {
    // The roster comes back to the caller as hex. A sequencer serving a
    // registration no aggregator could hold is serving bytes of its own
    // choosing, so it is refused rather than rendered (logos-co/audit-reports#432,
    // K-06).
    let crowd: Vec<SigningKey> = (1..=13u8)
        .map(|i| SigningKey::from_bytes(&[i; 32].into()).expect("a valid scalar"))
        .collect();
    let feed_at = aggregator_program::feed_account_id(&AGG, &feed_id());
    let chain = sequencer(BTreeMap::from([
        (
            *feed_at.value(),
            aggregators(borsh::to_vec(&registration(&crowd, 3)).expect("serialises")),
        ),
        (clock_id(), clock_account(SIGNED_AT)),
    ]));
    let s = status(&chain.url);
    assert_eq!(s["verdict"], "unavailable", "{s}");
    assert_eq!(s["signers"], serde_json::json!([]), "{s}");
    assert!(
        s["error"]
            .as_str()
            .is_some_and(|e| e.contains("13 signers")),
        "{s}"
    );
}

#[test]
fn a_dry_run_refuses_a_registration_with_more_signers_than_any_feed_holds() {
    // As `feed_status` does, so the two reads agree on what a registration
    // is. @diogofriggo on #148. The gateway is never asked: the registration
    // is read first.
    let crowd: Vec<SigningKey> = (1..=13u8)
        .map(|i| SigningKey::from_bytes(&[i; 32].into()).expect("a valid scalar"))
        .collect();
    let feed_at = aggregator_program::feed_account_id(&AGG, &feed_id());
    let chain = sequencer(BTreeMap::from([
        (
            *feed_at.value(),
            aggregators(borsh::to_vec(&registration(&crowd, 3)).expect("serialises")),
        ),
        (clock_id(), clock_account(SIGNED_AT)),
    ]));
    let served = gateway::serving(signed_body(&keys()));
    let d = dry(&chain.url, &served.url);
    assert_eq!(d["verified"], false, "{d}");
    assert!(
        d["error"]
            .as_str()
            .is_some_and(|e| e.contains("13 signers")),
        "{d}"
    );
    assert!(served.paths().is_empty(), "{:?}", served.paths());
}

#[test]
fn a_plaintext_sequencer_that_is_not_loopback_is_refused_before_anything_is_sent() {
    // The reads read only the endpoints from the operator's file, not its
    // other rules, so a plaintext sequencer written there reaches the read's
    // own transport rule, which refuses it. @diogofriggo on #148.
    let s = status("http://sequencer.example:3040");
    assert_eq!(s["verdict"], "unavailable", "{s}");
    assert!(
        s["error"].as_str().is_some_and(|e| e.contains("plaintext")),
        "{s}"
    );
}

#[test]
fn a_plaintext_gateway_that_is_not_loopback_is_refused() {
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let d = dry(&chain.url, "http://gateway.example");
    assert_eq!(d["verified"], false, "{d}");
    assert!(
        d["error"].as_str().is_some_and(|e| e.contains("plaintext")),
        "{d}"
    );
}

#[test]
fn the_reads_need_only_the_endpoints_and_never_open_a_key() {
    // Every read validated the whole configuration, signing key included:
    // the key was read off disk on each poll, and a key mid-rotation or a
    // trigger the daemon would refuse took the dashboard down with it.
    // @diogofriggo on #148. Here the signing key's file does not exist and
    // there is nothing else in the file, and the read still answers.
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let s = {
        let _one = one_start_at_a_time();
        operator_config::write(&format!(
            "[data_service]\ngateways = [\"https://gateway.example\"]\n\n[chain]\n\
             sequencer_url = \"{}\"\n\n[signer]\nkey_file = \"/nonexistent/signing.key\"\n",
            chain.url
        ));
        call(
            "feed_status",
            &serde_json::json!([chain.url, program_hex(), FEED]),
        )
    };
    assert_eq!(s["verdict"], "fresh", "{s}");
}

#[test]
fn a_configuration_that_cannot_be_read_tells_the_caller_where_but_not_why() {
    // Any module may call the reads, and why a configuration is unhappy can
    // name files. The caller is told it could not be read and where it is;
    // the reason goes to the log. @diogofriggo on #148.
    let s = {
        let _one = one_start_at_a_time();
        operator_config::write("[chain]\nsequencer_url = 7 # /secret/signing.key\n");
        call(
            "feed_status",
            &serde_json::json!(["https://sequencer.example", program_hex(), FEED]),
        )
    };
    let error = s["error"].as_str().expect("a reason");
    assert!(error.contains("could not be read"), "{error}");
    assert!(
        error.contains(&operator_config::path().display().to_string()),
        "{error}"
    );
    assert!(!error.contains("secret"), "{error}");
    assert!(!error.contains("invalid type"), "{error}");
}

#[test]
fn a_sequencer_that_does_not_answer_reads_as_unavailable_with_the_reason() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("an address")
        .port();
    let s = status(&format!("http://127.0.0.1:{port}"));
    assert_eq!(s["verdict"], "unavailable", "{s}");
    assert!(s["error"].as_str().is_some_and(|e| !e.is_empty()), "{s}");
}

#[test]
fn the_feed_account_is_the_one_the_aggregator_derives() {
    // Pinned, not derived here: BTC's feed account under program `[7; 32]`,
    // computed outside this repository from LEZ v0.3's PDA formula, the same
    // vector `aggregator-program`'s own tests hold. The chain is unreachable,
    // because the address follows from the arguments alone and must be there
    // whatever the chain says.
    const BTC_UNDER_7: &str = "60ee1fa4bf8f26612fbaadae24ddbb1a2d2f12d3aad2c890f8e2afd3eb506695";
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("an address")
        .port();
    let closed = format!("http://127.0.0.1:{port}");
    let s = as_operator(&closed, &[], || {
        call(
            "feed_status",
            &serde_json::json!([closed, hex(&[7; 32]), "BTC"]),
        )
    });
    let pinned = bs58::encode(hex::decode(BTC_UNDER_7).expect("hex")).into_string();
    assert_eq!(s["verdict"], "unavailable", "{s}");
    assert_eq!(s["feed_account"], pinned, "{s}");
}

// ---------------------------------------------------------------------------
// dry_run
// ---------------------------------------------------------------------------

fn dry(sequencer: &str, gateway: &str) -> serde_json::Value {
    as_operator(sequencer, &[gateway], || {
        call(
            "dry_run",
            &serde_json::json!([
                sequencer,
                program_hex(),
                FEED,
                gateway,
                "redstone-primary-prod"
            ]),
        )
    })
}

#[test]
fn a_payload_the_registered_roster_signed_verifies_to_its_price() {
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let served = gateway::serving(signed_body(&keys()));
    let d = dry(&chain.url, &served.url);
    assert_eq!(d["verified"], true, "{d}");
    assert_eq!(d["price"], PRICE, "{d}");
    assert_eq!(d["signers"], 3, "{d}");
    assert!(d.get("code").is_none(), "{d}");
}

#[test]
fn a_payload_signed_by_strangers_is_refused_with_the_aggregators_code() {
    // Three keys the registration has never heard of. The dry run must refuse it
    // with the number the aggregator itself answers for the same cause, so a
    // dashboard and a failed submission say the same thing.
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let strangers: Vec<SigningKey> = (7..=9u8)
        .map(|i| SigningKey::from_bytes(&[i; 32].into()).expect("a valid scalar"))
        .collect();
    let served = gateway::serving(signed_body(&strangers));
    let d = dry(&chain.url, &served.url);
    assert_eq!(d["verified"], false, "{d}");
    // The first package from a signer outside the roster ends verification, so
    // this is `UnauthorisedSigner` and nothing else.
    let expected = aggregator_program::SubmitError::Verify(
        aggregator_program::verifier_core::error::VerifyError::UnauthorisedSigner,
    )
    .code();
    assert_eq!(d["code"], i64::from(expected), "{d}");
}

#[test]
fn a_data_service_that_is_not_an_id_is_refused_before_anything_is_sent() {
    // A gateway that records what it is asked: nothing may reach it.
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let served = gateway::serving(signed_body(&keys()));
    let d = as_operator(&chain.url, &[&served.url], || {
        call(
            "dry_run",
            &serde_json::json!([
                chain.url,
                program_hex(),
                FEED,
                served.url,
                "prod/../other?x=1"
            ]),
        )
    });
    assert_eq!(d["verified"], false, "{d}");
    assert!(
        d.get("code").is_none(),
        "nothing was checked, so there is no code: {d}"
    );
    assert!(
        d["error"]
            .as_str()
            .is_some_and(|e| e.contains("not a data service id")),
        "{d}"
    );
    assert!(
        served.paths().is_empty(),
        "the gateway was asked {:?}",
        served.paths()
    );
}

#[test]
fn a_gateway_the_operator_did_not_configure_is_not_asked() {
    // As for the sequencer: a gateway the caller names and the operator did
    // not is never sent a request (logos-co/audit-reports#432, K-06). This one
    // would serve a payload that verifies.
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let served = gateway::serving(signed_body(&keys()));
    let configured = gateway::serving(signed_body(&keys()));
    let d = as_operator(&chain.url, &[&configured.url], || {
        call(
            "dry_run",
            &serde_json::json!([
                chain.url,
                program_hex(),
                FEED,
                served.url,
                "redstone-primary-prod"
            ]),
        )
    });
    assert_eq!(d["verified"], false, "{d}");
    assert!(
        d["error"]
            .as_str()
            .is_some_and(|e| e.contains("is not a gateway")),
        "{d}"
    );
    assert!(
        served.paths().is_empty(),
        "the gateway was asked {:?}",
        served.paths()
    );
}

#[test]
fn a_dry_run_on_the_configured_sequencer_with_an_unconfigured_one_named_is_refused() {
    // The gateway is the operator's; the sequencer is not. Nothing is read.
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let configured = sequencer(published_chain(SIGNED_AT + 5_000));
    let served = gateway::serving(signed_body(&keys()));
    let d = as_operator(&configured.url, &[&served.url], || {
        call(
            "dry_run",
            &serde_json::json!([
                chain.url,
                program_hex(),
                FEED,
                served.url,
                "redstone-primary-prod"
            ]),
        )
    });
    assert_eq!(d["verified"], false, "{d}");
    assert!(
        d["error"]
            .as_str()
            .is_some_and(|e| e.contains("is not the sequencer")),
        "{d}"
    );
    assert!(served.paths().is_empty(), "{:?}", served.paths());
}

// ---------------------------------------------------------------------------
// The dashboard's fixtures
// ---------------------------------------------------------------------------

/// The chain the dashboard's UI test reads, with its clock at `now_ms`: the five
/// F7 feeds in the states an operator has to tell apart. BTC published five
/// seconds ago, ETH two minutes ago (past its minute), SOL registered and never
/// published, XMR and ZEC not registered at all.
fn dashboard_chain(now_ms: u64) -> BTreeMap<[u8; 32], Account> {
    let roster = keys();
    let mut chain = BTreeMap::from([(clock_id(), clock_account(now_ms))]);
    let published: [(&str, Option<(u64, u128)>); 3] = [
        ("BTC", Some((now_ms - 5_000, VALUE))),
        ("ETH", Some((now_ms - 120_000, 187_637_685_800))),
        ("SOL", None),
    ];
    for (feed, price) in published {
        let mut id = [0u8; 32];
        id[..feed.len()].copy_from_slice(feed.as_bytes());
        let stored = FeedAccount {
            feed_id: id,
            ..registration(&roster, 3)
        };
        let feed_at = aggregator_program::feed_account_id(&AGG, &id);
        chain.insert(
            *feed_at.value(),
            aggregators(borsh::to_vec(&stored).expect("serialises")),
        );
        let Some((signed_at, value)) = price else {
            continue;
        };
        let packages: Vec<gateway::Package<'_>> = roster
            .iter()
            .map(|key| gateway::Package { key, value })
            .collect();
        let body = gateway::body(feed, &packages, DECIMALS, signed_at);
        let reconstructed = kanon_sdk::payload::parse_latest(&body, |f| f == feed, |_| DECIMALS)
            .expect("the body parses");
        let payload = kanon_sdk::payload::payload(&reconstructed.kept[feed]);
        let price_at = aggregator_program::price_account_id_for_feed(&AGG, &id);
        chain.insert(
            *price_at.value(),
            aggregators(published_price(&stored, &payload)),
        );
    }
    chain
}

/// Compares `value` with the committed fixture at `name`, or writes it when
/// `KANON_BLESS` is set. The dashboard's tests read these files instead of
/// hand-written JSON, so a change to what the module answers fails here, next to
/// the change, rather than as a blank panel in the app.
fn fixture(name: &str, value: &serde_json::Value) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../kanon-app/tests/fixtures")
        .join(name);
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(value).expect("serialises")
    );
    if std::env::var_os("KANON_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().expect("a directory")).expect("mkdir");
        std::fs::write(&path, text).expect("the fixture is written");
        return;
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; regenerate with KANON_BLESS=1", path.display()));
    assert_eq!(
        committed,
        text,
        "{} is not what the module answers now; regenerate with KANON_BLESS=1",
        path.display()
    );
}

/// As [`fixture`], for the block between `// BEGIN generated` and
/// `// END generated` in the UI test `name`.
fn embedded(name: &str, block: &str) {
    const BEGIN: &str = "// BEGIN generated\n";
    const END: &str = "// END generated\n";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../kanon-app/tests")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let start = text.find(BEGIN).expect("the test has a generated block") + BEGIN.len();
    let end = start + text[start..].find(END).expect("the generated block ends");
    if std::env::var_os("KANON_BLESS").is_some() {
        let updated = format!("{}{block}{}", &text[..start], &text[end..]);
        std::fs::write(&path, updated).expect("the test is written");
        return;
    }
    assert_eq!(
        &text[start..end],
        block,
        "{}'s generated block is not what the module reads; regenerate with KANON_BLESS=1",
        path.display()
    );
}

/// Replaces `from` with `to` in an answer's `error`.
fn replace_in_error(answer: &mut serde_json::Value, from: &str, to: &str) {
    let error = answer["error"]
        .as_str()
        .expect("a reason")
        .replace(from, to);
    answer["error"] = serde_json::Value::String(error);
}

/// The clock the UI fixture's chain stands at: the committed RedStone capture's
/// moment, 2026-08-14 12:29:55 UTC.
const DASHBOARD_NOW: u64 = 1_786_710_595_000;

/// BTC at `VALUE`, signed by the registered roster at `signed_at`.
fn btc_body(signed_at: u64) -> String {
    let roster = keys();
    let packages: Vec<gateway::Package<'_>> = roster
        .iter()
        .map(|key| gateway::Package { key, value: VALUE })
        .collect();
    gateway::body(FEED, &packages, DECIMALS, signed_at)
}

#[test]
fn the_dashboards_fixtures_are_what_the_module_answers() {
    // What each read answers, for tests/unit: every verdict the overview shows,
    // and the dry run's three outcomes.
    let chain = sequencer(dashboard_chain(DASHBOARD_NOW));
    let read = |feed: &str| {
        call(
            "feed_status",
            &serde_json::json!([chain.url, program_hex(), feed]),
        )
    };
    let _one = one_start_at_a_time();
    let fresh_gateway = gateway::serving(btc_body(DASHBOARD_NOW - 2_000));
    // Ten maxAges old against the chain's clock: refused as stale.
    let stale_gateway = gateway::serving(btc_body(DASHBOARD_NOW - 10 * MAX_AGE_MS));
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("an address")
        .port();
    let run = |gateway: &str| {
        call(
            "dry_run",
            &serde_json::json!([
                chain.url,
                program_hex(),
                FEED,
                gateway,
                "redstone-primary-prod"
            ]),
        )
    };
    let closed_url = format!("http://127.0.0.1:{closed}");
    operator_config::write(&operator(
        &chain.url,
        &[&fresh_gateway.url, &stale_gateway.url, &closed_url],
    ));
    let answers = serde_json::json!({
        "fresh": read("BTC"),
        "stale": read("ETH"),
        "unpublished": read("SOL"),
        "unregistered": read("XMR"),
        // A sequencer the operator did not configure, which is how a
        // dashboard pointed at the wrong chain reads.
        "unavailable": call(
            "feed_status",
            &serde_json::json!(["https://sequencer.example:3040", program_hex(), FEED]),
        ),
        "dry_run_verified": run(&fresh_gateway.url),
        "dry_run_refused": run(&stale_gateway.url),
        "dry_run_unchecked": run(&closed_url),
    });
    // The states are the point, so check them before trusting the file.
    assert_eq!(answers["fresh"]["verdict"], "fresh", "{answers}");
    assert_eq!(answers["stale"]["verdict"], "stale", "{answers}");
    assert_eq!(
        answers["unpublished"]["verdict"], "unpublished",
        "{answers}"
    );
    assert_eq!(
        answers["unregistered"]["verdict"], "unregistered",
        "{answers}"
    );
    assert_eq!(
        answers["unavailable"]["verdict"], "unavailable",
        "{answers}"
    );
    assert_eq!(answers["dry_run_verified"]["verified"], true, "{answers}");
    assert_eq!(answers["dry_run_refused"]["code"], 605, "{answers}");
    assert!(
        answers["dry_run_unchecked"].get("code").is_none(),
        "{answers}"
    );
    let mut answers = answers;
    // The loopback ports differ run to run; the fixture must not.
    replace_in_error(
        &mut answers["dry_run_unchecked"],
        &closed.to_string(),
        "PORT",
    );
    // So does the configuration file's name, which holds the process id.
    replace_in_error(
        &mut answers["unavailable"],
        &operator_config::path().display().to_string(),
        "relayer.toml",
    );
    fixture("module-answers.json", &answers);

    // The chain itself, for the UI test's sequencer: what `getAccountView`
    // answers, by base58 id, as this file's own sequencer serves it, and the
    // default account it answers for an id nothing wrote, and a gateway body
    // for BTC the roster signed two seconds before the clock. Embedded in the
    // test file, because the host's test runner copies each test file alone.
    let accounts: serde_json::Map<String, serde_json::Value> = dashboard_chain(DASHBOARD_NOW)
        .into_iter()
        .map(|(id, account)| {
            (
                bs58::encode(id).into_string(),
                serde_json::to_value(&account).expect("serialises"),
            )
        })
        .collect();
    let chain = serde_json::json!({
        "program_id": program_hex(),
        "accounts": accounts,
        "empty": serde_json::to_value(Account::default()).expect("serialises"),
        "gateway_body": serde_json::from_str::<serde_json::Value>(&btc_body(DASHBOARD_NOW - 2_000))
            .expect("the body is JSON"),
    });
    embedded(
        "dashboard.mjs",
        &format!(
            "const chain = {};\n",
            serde_json::to_string(&chain).expect("serialises")
        ),
    );
}

/// Each request a recording gateway was sent: its path, and its `x-api-key`.
type Asked = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// A gateway that records each request's path and `x-api-key`, and answers
/// 403 to all of them: what is asked is the observation, not the answer.
fn recording_gateway() -> (String, Asked) {
    recording_gateway_serving(None)
}

/// As [`recording_gateway`], answering `serves`'s body to its key.
fn recording_gateway_serving(serves: Option<(&'static str, String)>) -> (String, Asked) {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut scratch = [0_u8; 4096];
            let read = stream.read(&mut scratch).unwrap_or(0);
            let head = String::from_utf8_lossy(&scratch[..read]).into_owned();
            let path = head
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let key = head.lines().find_map(|line| {
                line.split_once(':')
                    .filter(|(name, _)| name.eq_ignore_ascii_case("x-api-key"))
                    .map(|(_, value)| value.trim().to_owned())
            });
            let body = serves
                .as_ref()
                .filter(|(served, _)| key.as_deref() == Some(*served))
                .map(|(_, body)| body.clone());
            log.lock().unwrap().push((path, key));
            let _ = match body {
                Some(body) => write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
                None => write!(
                    stream,
                    "HTTP/1.1 403 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
            };
        }
    });
    (url, seen)
}

/// Held by each test that calls `start`: the module is one instance per
/// process, so two such tests at once would refuse each other's `start`.
static STARTS: Mutex<()> = Mutex::new(());

/// The turn to start the module, which stops it when dropped.
///
/// The stop is what isolates the tests: one that panicked between `start` and
/// `stop` left the relayer running, so the next one failed with "already
/// running" and hid the real failure. @diogofriggo on #146. Its answer is
/// ignored, since a test that got as far as its own `stop` already checked it.
struct OneStart(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl Drop for OneStart {
    fn drop(&mut self) {
        let _ = call("stop", &serde_json::json!([]));
    }
}

fn one_start_at_a_time() -> OneStart {
    OneStart(
        STARTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// A gateway key file, its owner's alone.
fn gateway_key_file(name: &str, key: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("kanon-module-reads-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let path = dir.join(name);
    std::fs::write(&path, key).expect("the key file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("its mode");
    path
}

#[test]
fn a_dry_run_sends_the_configured_key_whatever_another_entrys_key_file_does() {
    let _one = one_start_at_a_time();
    // Two things @diogofriggo found on #144. The form's URL has no trailing
    // `/` where the configuration's does, and the key was not found, so the
    // request went out without one. And every key file was read for every dry
    // run, so one removed after `start` refused dry runs against any gateway.
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let (gateway, seen) = recording_gateway();
    let used = gateway_key_file("dry-run-used.key", "the-configured-key");
    let other = gateway_key_file("dry-run-other.key", "another-key");
    // The relayer `start` runs asks the recording gateway too, but for
    // `redstone-primary-prod`: only requests for the dry run's own data
    // service are counted below.
    let config = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = [{{ url = "{gateway}/", api_key_file = "{}" }}, {{ url = "https://other.example", api_key_file = "{}" }}]

[chain]
sequencer_url = "{}"
program_id = "{}"

[triggers]
heartbeat_ms = 60000
deviation_bps = 50

[[feed]]
id = "ETH"
"#,
        used.display(),
        other.display(),
        chain.url,
        program_hex(),
    );
    let started = {
        operator_config::write(&config);
        call("start", &serde_json::json!([]))
    };
    assert_eq!(started["success"], true, "{started}");
    std::fs::remove_file(&other).expect("the other key file is removed");

    let answer = call(
        "dry_run",
        &serde_json::json!([chain.url, program_hex(), FEED, gateway, "kanon-dry-run-svc"]),
    );
    let stopped = call("stop", &serde_json::json!([]));
    assert_eq!(stopped["success"], true, "{stopped}");

    let asked: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| path.contains("kanon-dry-run-svc"))
        .cloned()
        .collect();
    assert_eq!(
        asked,
        vec![(
            "/data-packages/latest/kanon-dry-run-svc".to_owned(),
            Some("the-configured-key".to_owned())
        )],
        "the dry run's request and the key it carried; it answered {answer}"
    );
}

#[test]
fn a_dry_run_tries_each_key_for_its_gateway_as_the_relayer_does() {
    let _one = one_start_at_a_time();
    // The relayer's round tries every entry for a URL, and the dry run used
    // only the first whose key file read: with a revoked key listed before a
    // valid one, live rounds succeeded and the dry run reported a refusal.
    // @diogofriggo on #144.
    let chain = sequencer(published_chain(SIGNED_AT + 5_000));
    let (gateway, seen) = recording_gateway_serving(Some(("the-valid-key", signed_body(&keys()))));
    let revoked = gateway_key_file("dry-run-revoked.key", "a-revoked-key");
    let valid = gateway_key_file("dry-run-valid.key", "the-valid-key");
    let config = format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = [{{ url = "{gateway}", api_key_file = "{}" }}, {{ url = "{gateway}", api_key_file = "{}" }}]

[chain]
sequencer_url = "{}"
program_id = "{}"

[triggers]
heartbeat_ms = 60000
deviation_bps = 50

[[feed]]
id = "ETH"
"#,
        revoked.display(),
        valid.display(),
        chain.url,
        program_hex(),
    );
    let started = {
        operator_config::write(&config);
        call("start", &serde_json::json!([]))
    };
    assert_eq!(started["success"], true, "{started}");

    let answer = call(
        "dry_run",
        &serde_json::json!([
            chain.url,
            program_hex(),
            FEED,
            gateway,
            "kanon-dry-run-keys"
        ]),
    );
    let stopped = call("stop", &serde_json::json!([]));
    assert_eq!(stopped["success"], true, "{stopped}");

    assert_eq!(answer["verified"], true, "{answer}");
    let keys_sent: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| path.contains("kanon-dry-run-keys"))
        .map(|(_, key)| key.clone())
        .collect();
    assert_eq!(
        keys_sent,
        vec![
            Some("a-revoked-key".to_owned()),
            Some("the-valid-key".to_owned())
        ],
        "each key in order, the revoked one first"
    );
}
