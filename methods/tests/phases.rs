//! What each product program costs on LEZ 0.4, delivery by delivery (M5-00).
//!
//! 0.4 runs a transaction as a chain of deliveries: the root message to one
//! actor, then every sync message a handler sends, depth first, each a run of
//! the receiving program's guest. Gas is the cycles those runs take, one for
//! one, up to the transaction's declared limit (10M at most). So the figure
//! that matters is the sum over the deliveries, and this measures exactly
//! that: each transaction runs through LEZ's own executor (`lee_core`'s
//! `WholeExecution`), and every delivery executes the product guest as
//! `COSTS.md` publishes it, in the zkVM, with the input frame LEZ writes and
//! the transition it commits read back from its journal.
//!
//! What is not in these figures: the fee program's reserve and refund runs and
//! the per-block tail, which the chain runs unmetered, and storage gas, which is
//! priced per byte on its own market.
//!
//! Pinned exactly, as `cost.rs` pins the verification components: a changed
//! figure is either a change someone meant, in which case `COSTS.md` moves with
//! it, or one nobody meant, which is what this is here to catch. Measured with
//! `cargo test --release`; cycle counts do not depend on the host build mode.

use std::collections::{BTreeMap, BTreeSet};

use lee_core::account::{AccountId, Actor, ActorState};
use lee_core::execution_state::{
    ExecutionEnvironment, ExecutionError, PublicExecutionContext, TransactionEntry, TransitionView,
    WholeExecution,
};
use lee_core::program::{ReceiveInput, Transition};
use lee_core::{from_frame, to_borsh_frame, RootCall};
use risc0_zkvm::{default_executor, ExecutorEnv, ExitCode};
use verifier_core::decode::{EMPTY_ENVELOPE_BYTES, REDSTONE_MARKER};

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

#[path = "support/lez.rs"]
mod lez;

use lez::MAX_GAS;

use vectors::Vector;

/// The aggregator's program account in every measurement.
const AGGREGATOR: AccountId = AccountId::new([11; 32]);
/// Either reference consumer's.
const CONSUMER: AccountId = AccountId::new([7; 32]);
const ADMIN: [u8; 32] = [0xAD; 32];

/// What one transaction cost: each delivery's cycles, in the order LEZ ran
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Deliveries(Vec<u64>);

impl Deliveries {
    fn total(&self) -> u64 {
        self.0.iter().sum()
    }
}

/// A delivery that did not complete: a refusal's non-zero exit, with the
/// cycles it ran, or the executor's own refusal.
#[derive(Debug)]
enum Failed {
    Exited {
        code: u32,
        cycles: u64,
    },
    #[expect(dead_code, reason = "read through `Debug`, when a measurement fails")]
    Executor(ExecutionError),
}

impl From<ExecutionError> for Failed {
    fn from(err: ExecutionError) -> Self {
        Self::Executor(err)
    }
}

/// The programs deployed, the state they hold, and what each delivery cost.
struct Runtime {
    programs: BTreeMap<AccountId, &'static [u8]>,
    states: BTreeMap<(AccountId, AccountId), Vec<u8>>,
    admitted: BTreeSet<AccountId>,
    deliveries: Vec<u64>,
}

impl ExecutionEnvironment for Runtime {
    type Error = Failed;

    fn handle_message(
        &mut self,
        input: &ReceiveInput,
        _view: &TransitionView<'_>,
    ) -> Result<Transition, Failed> {
        let elf = self.programs[&input.receiver.program_account_id];
        // The frame LEZ writes (`Program::write_receive_input`).
        let env = ExecutorEnv::builder()
            .write_slice(&to_borsh_frame(input))
            .build()
            .expect("an executor environment");
        let session = default_executor()
            .execute(env, elf)
            .expect("a refusal is an exit, not a panic the executor reports as an error");
        let cycles = session.cycles();
        match session.exit_code {
            ExitCode::Halted(0) => {}
            ExitCode::Halted(code) => return Err(Failed::Exited { code, cycles }),
            other => panic!("unexpected exit {other:?}"),
        }
        self.deliveries.push(cycles);
        let payload = from_frame(&session.journal.bytes).expect("a framed transition");
        Ok(borsh::from_slice(payload).expect("a transition"))
    }

    fn public_actor_state(&mut self, actor: Actor) -> Result<ActorState, Failed> {
        Ok(self
            .states
            .get(&(actor.program_account_id, actor.account_id))
            .cloned()
            .unwrap_or_default()
            .into())
    }

    fn admits(&mut self, account_id: AccountId) -> Result<bool, Failed> {
        Ok(self.admitted.contains(&account_id)
            || self
                .states
                .keys()
                .any(|(_, account)| *account == account_id))
    }
}

/// Runs `message` to `to`, signed by `signers`, declaring `actors` (and `to`),
/// with `states` as each program's state: what LEZ would charge for it.
fn transact(
    programs: &[(AccountId, &'static [u8])],
    states: Vec<((AccountId, AccountId), Vec<u8>)>,
    to: Actor,
    message: Vec<u8>,
    signers: &[AccountId],
    actors: &[Actor],
) -> Result<Deliveries, Failed> {
    let mut runtime = Runtime {
        programs: programs.iter().copied().collect(),
        states: states.into_iter().collect(),
        admitted: signers.iter().copied().collect(),
        deliveries: Vec::new(),
    };
    let context = PublicExecutionContext::new(
        actors.iter().copied().chain([to]).map(|actor| {
            // What a transaction may claim at most: every actor of an
            // account that signs is marked a signer (LEZ #1144).
            let authority = if signers.contains(&actor.account_id) {
                lee_core::execution_state::Authority::Signer
            } else {
                lee_core::execution_state::Authority::None
            };
            (actor, authority)
        }),
        signers.iter().copied(),
    );
    WholeExecution::new(
        context,
        TransactionEntry::Sync(RootCall { to, message }),
        // As LEZ's public path calls it: no claims, no fee transfer in the engine.
        Vec::new(),
        None,
        &[],
    )
    .expect("the executor starts")
    .execute(&mut runtime)?;
    Ok(Deliveries(runtime.deliveries))
}

/// The payload cut to its first `n` packages, the envelope rewritten to match.
fn payload_with(v: &Vector, n: usize) -> Vec<u8> {
    let stride = (v.payload.len() - EMPTY_ENVELOPE_BYTES) / v.signers.len();
    let mut out = v.payload[..n * stride].to_vec();
    out.extend_from_slice(&u16::try_from(n).expect("fits").to_be_bytes());
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&REDSTONE_MARKER);
    out
}

fn feed_id(v: &Vector) -> [u8; 32] {
    let mut id = [0u8; 32];
    id[..v.feed_id.len()].copy_from_slice(v.feed_id.as_bytes());
    id
}

fn encoded(value: &impl borsh::BorshSerialize) -> Vec<u8> {
    borsh::to_vec(value).expect("encodes")
}

// ---------------------------------------------------------------------------
// The aggregator.
// ---------------------------------------------------------------------------

fn registration(v: &Vector) -> aggregator_program::FeedAccount {
    aggregator_program::FeedAccount {
        feed_id: feed_id(v),
        base_asset: [0xB7; 32],
        quote_asset: [0x05; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: v.signers.iter().map(|s| s.0).collect(),
        threshold: 3,
        paused: false,
    }
}

fn a_price(stored: &aggregator_program::FeedAccount, timestamp: u64) -> Vec<u8> {
    encoded(&aggregator_program::kanon_idl::OraclePriceAccount {
        base_asset: AccountId::new(stored.base_asset),
        quote_asset: AccountId::new(stored.quote_asset),
        price: 1,
        timestamp,
        source_id: aggregator_program::publish::REDSTONE_SOURCE_ID,
        confidence_interval: 0,
    })
}

/// A submission of `payload`; `published` is when the price account's price
/// was observed, if it holds one.
fn submission(v: &Vector, payload: Vec<u8>, published: Option<u64>) -> Deliveries {
    submission_against(&registration(v), payload, published).expect("the submission publishes")
}

/// A submission of `payload` to the feed `stored` registers.
fn submission_against(
    stored: &aggregator_program::FeedAccount,
    payload: Vec<u8>,
    published: Option<u64>,
) -> Result<Deliveries, Failed> {
    use aggregator_program::{feed_account_id, price_account_id, Message};

    let feed = feed_account_id(&AGGREGATOR, &stored.feed_id);
    let price = price_account_id(&AGGREGATOR, &feed);
    let mut states = vec![((AGGREGATOR, feed), encoded(stored))];
    if let Some(timestamp) = published {
        states.push(((AGGREGATOR, price), a_price(stored, timestamp)));
    }
    transact(
        &[(AGGREGATOR, kanon_methods::AGGREGATOR_ELF)],
        states,
        Actor::new(feed, AGGREGATOR),
        encoded(&Message::SubmitPrice { payload }),
        &[],
        &[Actor::new(price, AGGREGATOR)],
    )
}

fn registering(v: &Vector) -> Deliveries {
    use aggregator_program::{
        admin::AdminAccount, admin_config_id, feed_account_id, price_account_id, AdminCall, Message,
    };

    let stored = registration(v);
    let feed = feed_account_id(&AGGREGATOR, &stored.feed_id);
    let config = admin_config_id(&AGGREGATOR);
    let admin = AccountId::new(ADMIN);
    transact(
        &[(AGGREGATOR, kanon_methods::AGGREGATOR_ELF)],
        vec![(
            (AGGREGATOR, config),
            encoded(&AdminAccount {
                admin: Some(ADMIN),
                pending: None,
            }),
        )],
        Actor::new(admin, AGGREGATOR),
        encoded(&Message::Admin(AdminCall::RegisterFeed {
            feed_id: stored.feed_id,
            base_asset: stored.base_asset,
            quote_asset: stored.quote_asset,
            decimals: stored.decimals,
            max_age_ms: stored.max_age_ms,
            signers: stored.signers.clone(),
            threshold: stored.threshold,
        })),
        &[admin],
        &[
            Actor::new(config, AGGREGATOR),
            Actor::new(feed, AGGREGATOR),
            Actor::new(price_account_id(&AGGREGATOR, &feed), AGGREGATOR),
        ],
    )
    .expect("the registration lands")
}

// ---------------------------------------------------------------------------
// The two reference consumers.
// ---------------------------------------------------------------------------

fn pull_settlement(v: &Vector) -> Deliveries {
    use reference_consumer_pull::{order_address, trust_address, FeedTrust, Message, OrderAccount};

    let order_id = [0x0D; 32];
    let trust = FeedTrust {
        data_service_id: "redstone-primary-prod".to_owned(),
        feed_id: feed_id(v),
        base_asset: [0xB7; 32],
        quote_asset: [0x05; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: v.signers.iter().map(|s| s.0).collect(),
        threshold: 3,
    };
    let order = OrderAccount {
        owner: [0xA0; 32],
        feed_id: trust.feed_id,
        base_asset: trust.base_asset,
        quote_asset: trust.quote_asset,
        decimals: trust.decimals,
        max_age_ms: trust.max_age_ms,
        limit_price_q64: 1,
        filled: false,
    };
    let order_at = order_address(&CONSUMER, &order_id);
    let trust_at = trust_address(&CONSUMER, &trust.feed_id);
    transact(
        &[(CONSUMER, kanon_methods::PULL_CONSUMER_ELF)],
        vec![
            ((CONSUMER, order_at), encoded(&order)),
            ((CONSUMER, trust_at), encoded(&trust)),
        ],
        Actor::new(order_at, CONSUMER),
        encoded(&Message::Settle {
            order_id,
            payload: v.payload.clone(),
        }),
        &[],
        &[Actor::new(trust_at, CONSUMER)],
    )
    .expect("the settlement fills")
}

fn read_settlement(v: &Vector) -> Deliveries {
    use reference_consumer_aggregator_read::{
        order_address, price_account_address, source_address, Message, OrderAccount, PriceSource,
    };

    let order_id = [0x0D; 32];
    let source = PriceSource {
        feed_id: feed_id(v),
        aggregator: AGGREGATOR,
        base_asset: [0xB7; 32],
        quote_asset: [0x05; 32],
        max_age_ms: 120_000,
    };
    let order = OrderAccount {
        owner: [0xA0; 32],
        feed_id: source.feed_id,
        base_asset: source.base_asset,
        quote_asset: source.quote_asset,
        max_age_ms: source.max_age_ms,
        limit_price_q64: 1,
        filled: false,
    };
    let order_at = order_address(&CONSUMER, &order_id);
    let source_at = source_address(&CONSUMER, &source.feed_id);
    let price_at = price_account_address(&AGGREGATOR, &source.feed_id);
    let published = encoded(&aggregator_program::kanon_idl::OraclePriceAccount {
        base_asset: AccountId::new(source.base_asset),
        quote_asset: AccountId::new(source.quote_asset),
        price: 1 << 64,
        timestamp: v.timestamp_ms,
        source_id: aggregator_program::publish::REDSTONE_SOURCE_ID,
        confidence_interval: 0,
    });
    transact(
        &[
            (CONSUMER, kanon_methods::AGGREGATOR_READ_CONSUMER_ELF),
            (AGGREGATOR, kanon_methods::AGGREGATOR_ELF),
        ],
        vec![
            ((CONSUMER, order_at), encoded(&order)),
            ((CONSUMER, source_at), encoded(&source)),
            ((AGGREGATOR, price_at), published),
        ],
        Actor::new(order_at, CONSUMER),
        encoded(&Message::Settle { order_id }),
        &[],
        &[
            Actor::new(source_at, CONSUMER),
            Actor::new(price_at, AGGREGATOR),
        ],
    )
    .expect("the settlement fills")
}

// ---------------------------------------------------------------------------
// The figures.
// ---------------------------------------------------------------------------

/// Every operation `COSTS.md` publishes, measured now.
fn measured() -> Vec<(&'static str, Deliveries)> {
    let v = vectors::named("BTC");
    vec![
        (
            "submit, first write, 5 signers",
            submission(&v, v.payload.clone(), None),
        ),
        (
            "submit, update, 5 signers",
            submission(&v, v.payload.clone(), Some(v.timestamp_ms - 1)),
        ),
        (
            "submit, update, 3 signers",
            submission(&v, payload_with(&v, 3), Some(v.timestamp_ms - 1)),
        ),
        ("register a feed", registering(&v)),
        ("pull settle, 5 signers", pull_settlement(&v)),
        ("aggregator-read settle", read_settlement(&v)),
    ]
}

/// What `COSTS.md` publishes, per operation: each delivery's cycles, in the
/// order LEZ runs them.
const PUBLISHED: [(&str, &[u64]); 6] = [
    ("submit, first write, 5 signers", &[3_058_761, 16_345]),
    ("submit, update, 5 signers", &[3_058_761, 19_916]),
    ("submit, update, 3 signers", &[1_849_131, 19_916]),
    ("register a feed", &[18_647, 24_375, 24_031, 12_665]),
    ("pull settle, 5 signers", &[23_853, 3_064_751, 14_312]),
    ("aggregator-read settle", &[16_237, 24_506, 12_429, 14_061]),
];

#[test]
fn each_operation_costs_what_costs_md_publishes() {
    for ((name, deliveries), (published, figures)) in measured().into_iter().zip(PUBLISHED) {
        assert_eq!(name, published);
        assert_eq!(
            deliveries.0.as_slice(),
            figures,
            "{name}: the deliveries moved; COSTS.md publishes {figures:?}"
        );
    }
}

#[test]
fn every_operation_fits_one_transaction_with_room_to_spare() {
    for (name, deliveries) in measured() {
        assert!(
            deliveries.total() < MAX_GAS / 2,
            "{name} costs {}, more than half of what a transaction may declare",
            deliveries.total()
        );
    }
}

/// Prints `COSTS.md`'s table: `cargo test --release -p kanon-methods --test
/// phases -- --nocapture the_delivery_table`.
#[test]
fn the_delivery_table_is_reproducible() {
    println!("\n| operation | deliveries | total |");
    println!("| --- | --- | ---: |");
    for (name, deliveries) in measured() {
        let each: Vec<String> = deliveries.0.iter().map(u64::to_string).collect();
        println!("| {name} | {} | {} |", each.join(" + "), deliveries.total());
    }
}

/// The gas the relayer and the CLI declare for a submission from the largest
/// roster a feed may register.
fn full_roster_gas() -> u64 {
    kanon_sdk::call::submission_gas(verifier_core::feed::MAX_SIGNERS)
}

/// A payload from the largest roster a feed may register, every signer
/// signing, against a feed registered with that roster.
fn a_full_roster_submission() -> Deliveries {
    a_full_roster_submission_padded_to(0)
}

/// The same, with unsigned metadata making the payload `len` bytes long, or
/// none when `len` is 0.
fn a_full_roster_submission_padded_to(len: usize) -> Deliveries {
    a_roster_submission(verifier_core::feed::MAX_SIGNERS, len)
}

/// A submission from a roster of `signers`, every one of them signing, with
/// unsigned metadata making the payload `len` bytes long, or none when `len`
/// is 0.
fn a_roster_submission(signers: usize, len: usize) -> Deliveries {
    use verifier_core::test_support::{address_of, signing_key, PayloadBuilder};

    let timestamp_ms = 1_750_000_000_000;
    let mut value = [0u8; 32];
    value[24..].copy_from_slice(&6_000_000_000_000_u64.to_be_bytes());
    let keys: Vec<_> = (1..=u8::try_from(signers).expect("fits"))
        .map(signing_key)
        .collect();
    let signed = || {
        keys.iter().fold(PayloadBuilder::default(), |builder, key| {
            builder.signed_package(key, &[(b"BTC", &value)], timestamp_ms)
        })
    };
    let bare = signed().build().len();
    let payload = if len == 0 {
        signed().build()
    } else {
        signed().metadata(&vec![0xAA; len - bare]).build()
    };
    assert!(
        len == 0 || payload.len() == len,
        "padded to {}",
        payload.len()
    );
    let mut feed_id = [0u8; 32];
    feed_id[..3].copy_from_slice(b"BTC");
    let stored = aggregator_program::FeedAccount {
        feed_id,
        base_asset: [0xB7; 32],
        quote_asset: [0x05; 32],
        decimals: 8,
        max_age_ms: 60_000,
        signers: keys.iter().map(|key| address_of(key).0).collect(),
        threshold: u8::try_from(signers.min(3)).expect("fits"),
        paused: false,
    };
    submission_against(&stored, payload, Some(timestamp_ms - 1)).expect("the submission publishes")
}

#[test]
fn the_largest_roster_a_feed_may_register_fits_the_gas_a_submission_declares() {
    let deliveries = a_full_roster_submission();
    println!(
        "full roster ({} signers): deliveries {:?}, total {}",
        verifier_core::feed::MAX_SIGNERS,
        deliveries.0,
        deliveries.total()
    );
    assert!(
        deliveries.total() < full_roster_gas() && full_roster_gas() <= MAX_GAS,
        "a submission from every signer a feed may register costs {}, against the {} it \
         declares and the {} a transaction may declare at most",
        deliveries.total(),
        full_roster_gas(),
        MAX_GAS
    );
}

/// The same roster at the longest payload the decoder reads, the rest of it
/// unsigned metadata: the most a submission that verifies can cost.
#[test]
fn the_longest_payload_a_full_roster_may_send_fits_as_well() {
    let deliveries = a_full_roster_submission_padded_to(verifier_core::decode::MAX_PAYLOAD_BYTES);
    println!(
        "full roster padded to MAX_PAYLOAD_BYTES: deliveries {:?}, total {}",
        deliveries.0,
        deliveries.total()
    );
    assert!(
        deliveries.total() < full_roster_gas(),
        "a full roster padded to MAX_PAYLOAD_BYTES costs {}, over the {} it declares",
        deliveries.total(),
        full_roster_gas()
    );
}

/// A refusal halts the guest with a non-zero exit rather than panicking, so
/// LEZ charges it the cycles it ran and not the whole declared limit.
///
/// A roster that leaves out one of the payload's five signers: the feed's
/// actor recovers packages until it meets the stranger and refuses with
/// `UnauthorisedSigner`. Executed on the product ELF, the run must end in
/// `Halted(exit_code(601))` -- a panic is an `Err` from the executor, which is
/// what LEZ charges in full.
#[test]
fn a_refused_submission_exits_with_its_code_and_pays_for_what_it_ran() {
    let v = vectors::named("BTC");
    let mut stored = registration(&v);
    stored.signers.pop();
    let Err(Failed::Exited { code, cycles }) = submission_against(&stored, v.payload.clone(), None)
    else {
        panic!("a roster missing one of the payload's signers is refused with an exit");
    };
    assert_eq!(
        code,
        u32::from(aggregator_program::exit_code(601)),
        "refused with UnauthorisedSigner"
    );
    println!("refused with exit {code} after {cycles} cycles");
    assert!(
        cycles < kanon_sdk::call::submission_gas(5) / 4,
        "the refusal ran {cycles} cycles"
    );
}

/// What the relayer and the CLI declare for a submission, against what one
/// costs, for every roster size a feed may register.
///
/// The declared gas has to cover the submission, or it runs out and is charged
/// the whole limit; and it should not be much more, because the limit is also
/// what a block reserves for it. Over and under, both asserted.
#[test]
fn the_submission_gas_covers_every_roster_a_feed_may_register() {
    use kanon_sdk::call::{submission_gas, ADMIN_GAS};

    assert_eq!(kanon_sdk::call::MAX_GAS, MAX_GAS, "two copies of LEZ's cap");
    // Padded at every size, not only at twelve: the read of a long payload is
    // a constant the roster does not pay for, so it bites hardest where the
    // per-signer slack is smallest, at one signer. @diogofriggo on #99.
    for signers in 1..=verifier_core::feed::MAX_SIGNERS {
        let cost = a_roster_submission(signers, verifier_core::decode::MAX_PAYLOAD_BYTES).total();
        let declared = submission_gas(signers);
        println!("{signers:>2} signers: costs {cost:>9}, declares {declared:>9}");
        assert!(
            cost < declared,
            "{signers} signers cost {cost}, more than the {declared} declared"
        );
        assert!(
            declared <= MAX_GAS,
            "{signers} signers declare {declared}, past what a transaction may"
        );
        assert!(
            declared - cost < declared / 4,
            "{signers} signers declare {declared} for {cost}: more than a quarter spare"
        );
    }
    let v = vectors::named("BTC");
    let registering = registering(&v).total();
    assert!(
        registering < ADMIN_GAS,
        "a registration costs {registering}, more than the {ADMIN_GAS} an admin call declares"
    );
}

/// The base fee per unit of gas, execution and storage alike, at a fresh
/// chain: `fee_core::market::BASE_FEE_EXEC_MIN`. It moves by up to an eighth a
/// block with demand and never falls below this, so a figure at this fee is a
/// floor, not an estimate.
const BASE_FEE: u64 = 8;

/// The heartbeat the example relayer configuration ships, fourteen minutes:
/// inside the fifteen-minute window the deploy script registers each feed
/// with, less time for a submission to land (`relayer.example.toml`).
const HEARTBEAT_MS: u64 = 840_000;

/// A three-minute window's heartbeat, the shortest anyone has registered
/// here, for comparison.
const SHORT_HEARTBEAT_MS: u64 = 150_000;

/// F7's five feeds' submissions a day at `heartbeat_ms`, before any
/// deviation-triggered one.
const fn submissions_per_day(heartbeat_ms: u64) -> u64 {
    5 * 86_400_000 / heartbeat_ms
}

const SUBMISSIONS_PER_DAY: u64 = submissions_per_day(HEARTBEAT_MS);

/// A precompile's cost per call, at zero and at both ends of M0's band
/// (`[M3-09:01]`). Ten calls a five-package verification: a hash and a
/// recovery each.
const PRECOMPILE_CALL_COSTS: [u64; 3] = [0, 1_000, 10_000];

/// `COSTS.md`'s summary, computed here from the measured delivery table and
/// printed, so no figure in it is typed by hand: `cargo test --release -p
/// kanon-methods --test phases -- --nocapture the_cost_summary`. Pinned, so a
/// figure that moves fails here as well as in the table it comes from.
#[test]
fn the_cost_summary_is_reproducible() {
    let v = vectors::named("BTC");
    let total = |name: &str| {
        measured()
            .into_iter()
            .find(|(n, _)| *n == name)
            .expect("measured")
            .1
            .total()
    };
    let update = total("submit, update, 5 signers");
    let pull = total("pull settle, 5 signers");
    let read = total("aggregator-read settle");

    // Storage gas is the transaction's bytes; the message is most of them and
    // the whole of what grows, so it is the floor stated.
    let calldata = u64::try_from(
        borsh::to_vec(&aggregator_program::Message::SubmitPrice {
            payload: v.payload.clone(),
        })
        .expect("encodes")
        .len(),
    )
    .expect("fits");
    let per_submission = BASE_FEE * (update + calldata);
    let per_day = per_submission * SUBMISSIONS_PER_DAY;

    println!("\n| per submission, 5 signers | gas | fee at base fee {BASE_FEE} |");
    println!("| --- | ---: | ---: |");
    println!("| execution | {update} | {} |", BASE_FEE * update);
    println!(
        "| storage, at least the instruction | {calldata} | {} |",
        BASE_FEE * calldata
    );
    println!("| **total** | | **{per_submission}** |");
    println!("\n{SUBMISSIONS_PER_DAY} submissions a day: {per_day} base units");
    let short_per_day = per_submission * submissions_per_day(SHORT_HEARTBEAT_MS);
    let times_tenths = short_per_day * 10 / per_day;
    println!(
        "at a three-minute window, {} submissions a day: {short_per_day} base units, {}.{}x",
        submissions_per_day(SHORT_HEARTBEAT_MS),
        times_tenths / 10,
        times_tenths % 10
    );

    println!("\n| operation | today | precompile, c = 0 | c = 1,000 | c = 10,000 |");
    println!("| --- | ---: | ---: | ---: | ---: |");
    let mut ratios = Vec::new();
    for (name, today) in [("push update", update), ("pull settlement", pull)] {
        let after: Vec<u64> = PRECOMPILE_CALL_COSTS
            .iter()
            .map(|c| today - lez::REMOVABLE + 10 * c)
            .collect();
        let cells: Vec<String> = after
            .iter()
            .map(|a| {
                // Tenths, in integers, so the figure is the same everywhere.
                let tenths = today * 10 / a;
                ratios.push(tenths);
                format!("{a} ({}.{}x)", tenths / 10, tenths % 10)
            })
            .collect();
        println!("| {name} | {today} | {} |", cells.join(" | "));
    }
    println!("| push read | {read} | {read} (1.0x: it verifies nothing) | | |");

    // The two primitives' share of a submission, in basis points, rounded down.
    let share_bps = lez::REMOVABLE * 10_000 / update;
    println!(
        "\nrecovery and keccak256: {}.{:02}% of a five-signer submission",
        share_bps / 100,
        share_bps % 100
    );

    assert_eq!(share_bps, 9_777);
    assert_eq!(calldata, 729);
    assert_eq!(per_submission, 24_635_248);
    assert_eq!(SUBMISSIONS_PER_DAY, 514);
    assert_eq!(per_day, 12_662_517_472);
    assert_eq!(short_per_day, 70_949_514_240);
    assert_eq!(times_tenths, 56);
    assert_eq!(ratios, [449, 392, 182, 334, 302, 161]);
}
