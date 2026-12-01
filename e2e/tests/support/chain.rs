//! The chain plumbing both end-to-end suites need, and nothing about either
//! program.
//!
//! The transport is `kanon-chain`'s, reached through the relayer: the JSON-RPC,
//! the envelope and the fee-carrying message the product itself ships. What is
//! generic is here; what a program means by an instruction stays in its own test
//! file.
//!
//! The rule every helper is shaped by: **assert on state read back from the
//! chain, never on what `sendTransaction` returned.** `Ok` from that call means
//! the transaction was accepted into the mempool. On LEZ a transaction that
//! fails is still included -- it pays, and bumps its signers' nonces -- and
//! changes nothing else, so neither the send nor inclusion says it executed. The
//! reason it did not is in `target/lez-sequencer/sequencer.log`. That is why
//! [`shard_when`] exists. ("Shard" is v0.3's word for what 0.4 calls a
//! program's actor state on an account; the helpers keep the short name.)

#![allow(dead_code)] // Each suite drives a different subset of the chain.

use std::time::Duration;

use kanon_relayer::chain as rpc;
use kanon_relayer::submit;
use std::collections::BTreeMap;

use lee::public_transaction::{Message, WitnessSet};
use lee_core::account::{AccountId, Actor, Nonce};
use lee_core::program::PROGRAM_LOADER_ACCOUNT_ID;

/// Where the harness puts it. `KANON_SEQUENCER_PORT` overrides, as the script
/// does, and `KANON_SEQUENCER_URL` overrides both with a whole URL, so the suite
/// can address a sequencer that is not local.
pub fn sequencer_url() -> String {
    if let Ok(url) = std::env::var("KANON_SEQUENCER_URL") {
        return url;
    }
    let port = std::env::var("KANON_SEQUENCER_PORT").unwrap_or_else(|_| "3055".to_owned());
    format!("http://127.0.0.1:{port}")
}

/// How long one call may take.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// How long to wait for a transaction to show up in state: the harness makes a
/// block every ten to fifteen seconds, so this is several.
pub const SETTLE: Duration = Duration::from_secs(120);

/// The gas every transaction here declares: the most a transaction may.
pub const GAS_LIMIT: u64 = 10_000_000;

/// A genesis key of LEZ's debug configuration (`testnet_initial_state`'s
/// `PRIVATE_KEY_PUB_ACC_A`), funded at genesis. It pays for deployments and
/// funds the keys the suites sign with, so nothing here depends on a faucet.
pub const GENESIS_PAYER: [u8; 32] = [
    16, 162, 106, 154, 236, 125, 52, 184, 35, 100, 238, 174, 69, 197, 41, 77, 187, 10, 118, 75, 0,
    11, 148, 238, 185, 181, 133, 17, 220, 72, 124, 77,
];

pub fn http() -> reqwest::Client {
    rpc::client().expect("an HTTP client")
}

/// One JSON-RPC call the product's transport does not make.
pub async fn call(method: &str, params: serde_json::Value) -> serde_json::Value {
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let text = http()
        .post(sequencer_url())
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .timeout(TIMEOUT)
        .send()
        .await
        .unwrap_or_else(|error| panic!("{method}: the sequencer did not answer: {error}"))
        .text()
        .await
        .unwrap_or_else(|error| panic!("{method}: the answer did not arrive: {error}"));
    let answer: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{method}: the answer is not JSON ({error}): {text}"));
    assert!(
        answer.get("error").is_none(),
        "{method} was refused: {answer}"
    );
    answer["result"].clone()
}

/// The zone the chain under test binds signatures to.
pub async fn zone() -> [u8; 32] {
    rpc::zone_id(&http(), &sequencer_url(), TIMEOUT)
        .await
        .expect("the sequencer answers getZoneId")
}

/// The account a key signs as.
pub fn account_of(key: &[u8; 32]) -> AccountId {
    AccountId::new(submit::signing_account(key).expect("a valid key"))
}

/// `program`'s shard of `account`, as it stands.
pub async fn shard_now(program: AccountId, account: AccountId) -> Vec<u8> {
    rpc::account_data(
        &http(),
        &sequencer_url(),
        &Actor::new(account, program),
        TIMEOUT,
    )
    .await
    .expect("the sequencer answers getAccountView")
    .unwrap_or_default()
}

/// Polls `program`'s shard of `account` until `read` answers, and fails naming
/// the log if it never does.
pub async fn shard_when<T>(
    program: AccountId,
    account: AccountId,
    what: &str,
    read: impl Fn(&[u8]) -> Option<T>,
) -> T {
    let started = tokio::time::Instant::now();
    while started.elapsed() < SETTLE {
        if let Some(value) = read(&shard_now(program, account).await) {
            return value;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!(
        "{what}: state never moved within {SETTLE:?}. The transaction was accepted -- \
         `sendTransaction` returning a hash says only that -- so the reason it did not execute \
         is in target/lez-sequencer/sequencer.log"
    );
}

pub fn decode<T: borsh::BorshDeserialize>(data: &[u8]) -> Option<T> {
    borsh::from_slice(data).ok()
}

/// The next nonce of each account, in order.
pub async fn nonces(accounts: &[AccountId]) -> Vec<Nonce> {
    let raw: Vec<[u8; 32]> = accounts.iter().map(|id| *id.value()).collect();
    rpc::account_nonces(&http(), &sequencer_url(), &raw, TIMEOUT)
        .await
        .expect("the sequencer answers getAccountsNonces")
        .into_iter()
        .map(Nonce)
        .collect()
}

/// An account's native balance.
pub async fn balance(account: AccountId) -> u128 {
    rpc::account_balance(&http(), &sequencer_url(), account.value(), TIMEOUT)
        .await
        .expect("the sequencer answers getAccountBalance")
}

/// The execution base fee the chain charges per unit of gas now
/// (`getFeeState`). It moves by at most an eighth per block.
pub async fn base_fee_exec() -> u64 {
    let state = call("getFeeState", serde_json::json!([])).await;
    state["base_fee_exec"]
        .as_u64()
        .unwrap_or_else(|| panic!("getFeeState answered without a base_fee_exec: {state}"))
}

/// Signs and sends one transaction -- `message` to the actor `to`, declaring
/// `actors` as well -- and waits for it to be included.
///
/// `keys[0]` pays; every key signs, and each account carries its own nonce.
/// Inclusion is not execution -- see the module header -- so a caller still
/// reads the state it expected to change.
pub async fn send(to: Actor, message: Vec<u8>, actors: Vec<Actor>, keys: &[[u8; 32]]) {
    send_admitting(to, message, actors, keys, Vec::new()).await;
}

/// [`send`], with evidence that admits accounts the transaction reaches but
/// nobody has written yet: on LEZ 0.4 an account that does not exist takes part
/// only with evidence for it, such as its public key.
pub async fn send_admitting(
    to: Actor,
    message: Vec<u8>,
    actors: Vec<Actor>,
    keys: &[[u8; 32]],
    evidence: Vec<lee::PublicAccountEvidence>,
) {
    let signers: Vec<AccountId> = keys.iter().map(account_of).collect();
    let fees = submit::Fees::for_gas(GAS_LIMIT);
    let nonces: BTreeMap<AccountId, Nonce> = signers
        .iter()
        .copied()
        .zip(nonces(&signers).await)
        .collect();
    // One LEZ signer per key, at its account's nonce: since v0.4.1 a key file
    // holds the account's secret, and each nonce signs with its own key.
    let signing: Vec<lee::signature::Signer> = keys
        .iter()
        .zip(&signers)
        .map(|(key, account)| {
            lee::signature::Signer::new(
                &lee::signature::PublicAccountSecret::new(*key),
                nonces[account],
                lee::signature::INITIAL_KEY_TYPE,
                lee::signature::INITIAL_KEY_TYPE,
            )
        })
        .collect();
    // An actor on a signing account is marked a signer, as the product's own
    // transport marks it (`kanon_chain::submit::signed`).
    let actors = actors.into_iter().chain([to]).map(|actor| {
        let authority = if signers.contains(&actor.account_id) {
            lee::Authority::Signer
        } else {
            lee::Authority::None
        };
        (actor, authority)
    });
    let message = Message::new(
        to,
        message,
        actors,
        nonces,
        Some(lee::FeeDeclaration::new(
            signers[0],
            fees.gas_limit,
            fees.tip,
            fees.max_fee,
        )),
        evidence,
    );
    let witness = WitnessSet::sign(&message, &zone().await, &signing);
    let wire = submit::encode(&lee::PublicTransaction::new(message, witness))
        .expect("the transaction encodes");
    send_wire(&wire).await;
}

/// Signs and sends a [`kanon_sdk::Call`], `keys[0]` paying.
pub async fn send_call(call: &kanon_sdk::Call, keys: &[[u8; 32]]) {
    send(
        call.to,
        borsh::to_vec(&call.message).expect("encodes"),
        call.actors.clone(),
        keys,
    )
    .await;
}

/// Sends a transaction already on the wire, and waits for it to be included.
pub async fn send_wire(wire: &str) {
    let hash = rpc::send_transaction(&http(), &sequencer_url(), wire, TIMEOUT)
        .await
        .expect("the sequencer accepts the transaction");
    let started = tokio::time::Instant::now();
    while started.elapsed() < SETTLE {
        if !call("getTransaction", serde_json::json!([hash]))
            .await
            .is_null()
        {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("transaction {hash} was not included within {SETTLE:?}");
}

/// Moves `amount` of the native token from `from`'s key to the account `to`
/// signs as.
///
/// The recipient's key is what admits its account: on LEZ 0.4 the transfer
/// debits the sender and sends the credit to the recipient's balance, and a
/// recipient nobody has written yet takes the credit only with evidence for
/// it. Without it the credit is never delivered and the balance stays zero.
pub async fn fund(from: &[u8; 32], to: &[u8; 32], amount: u128) {
    let recipient = account_of(to);
    let before = balance(recipient).await;
    send_admitting(
        Actor::native_balance(account_of(from)),
        borsh::to_vec(&lee_core::native_token::Message::Transfer {
            to: recipient,
            amount,
        })
        .expect("encodes"),
        vec![Actor::native_balance(recipient)],
        &[*from],
        vec![lee::PublicAccountEvidence::Key(
            lee::signature::initial_key(&lee::signature::PublicAccountSecret::new(*to)),
        )],
    )
    .await;
    assert_eq!(
        balance(recipient).await,
        before + amount,
        "the transfer did not land"
    );
}

/// A key nobody has used, for an account that has to be fresh: a program
/// header, which becomes the program's id, and so a clean deployment per run.
pub fn fresh_key() -> [u8; 32] {
    use std::hash::{BuildHasher as _, Hasher as _};

    let mut key = [0u8; 32];
    for chunk in key.chunks_mut(8) {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after 1970")
                .as_nanos(),
        );
        chunk.copy_from_slice(&hasher.finish().to_le_bytes());
    }
    key
}

/// Deploys a guest binary through the program loader, and returns the header
/// account, which is the program's id.
///
/// The loader stores the binary's user ELF in write-once segments, uploaded
/// tail first so each one's successor exists, then a header over the chain.
/// On LEZ 0.4 a fresh account is admitted only with evidence for it, so each
/// segment's own key signs its write; the header's account signs, and
/// [`GENESIS_PAYER`] pays for all of it.
pub async fn deploy(binary: &[u8], header_key: &[u8; 32]) -> AccountId {
    use program_loader_core::{Message as Loader, MAX_SEGMENT_DATA_LEN};

    assert!(
        !binary.is_empty(),
        "the guest binary is empty, which means RISC0_SKIP_BUILD stubbed it out -- \
         this test needs a real build"
    );
    let decoded = risc0_binfmt::ProgramBinary::decode(binary).expect("a guest program binary");
    let chunks: Vec<&[u8]> = decoded.user_elf.chunks(MAX_SEGMENT_DATA_LEN).collect();
    let segment_keys: Vec<[u8; 32]> = (0..chunks.len()).map(|_| fresh_key()).collect();
    let segments: Vec<AccountId> = segment_keys.iter().map(account_of).collect();
    let loader = |account| Actor::new(account, PROGRAM_LOADER_ACCOUNT_ID);

    for index in (0..chunks.len()).rev() {
        let next_segment = segments.get(index + 1).copied();
        send(
            loader(segments[index]),
            borsh::to_vec(&Loader::WriteSegment {
                bytecode: chunks[index].to_vec(),
                next_segment,
            })
            .expect("encodes"),
            next_segment.map(loader).into_iter().collect(),
            &[GENESIS_PAYER, segment_keys[index]],
        )
        .await;
        // Not read back: a segment's shard is up to 96 KiB, past what the
        // product's transport buffers for an answer, and nothing it holds
        // needs checking here -- `CreateHeader` walks the chain and computes
        // the image id from it, so a missing segment fails the header.
    }

    let header = account_of(header_key);
    send(
        loader(header),
        borsh::to_vec(&Loader::CreateHeader {
            first_segment: segments[0],
            immutable: false,
        })
        .expect("encodes"),
        segments.iter().copied().map(loader).collect(),
        &[GENESIS_PAYER, *header_key],
    )
    .await;
    shard_when(
        PROGRAM_LOADER_ACCOUNT_ID,
        header,
        "the program header is written",
        |shard| (!shard.is_empty()).then_some(()),
    )
    .await;
    header
}

/// The chain's own time: the clock program's state on the clock account.
pub async fn chain_now_ms() -> u64 {
    let clock = kanon_sdk::clock_actor();
    let data = shard_now(clock.program_account_id, clock.account_id).await;
    kanon_clock::LezClock::from_account(clock.account_id.value(), &data)
        .expect("the clock decodes")
        .timestamp_ms()
}

/// The chain's clock, once it is strictly past `round`.
pub async fn chain_now_past(round: u64) -> u64 {
    let started = tokio::time::Instant::now();
    while started.elapsed() < SETTLE {
        let now = chain_now_ms().await;
        if now > round {
            return now;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("the chain clock never passed {round}, so no newer round was available");
}
