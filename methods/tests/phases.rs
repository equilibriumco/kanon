//! What each product program costs on LEZ v0.3, phase by phase (M5-00).
//!
//! v0.3 runs a program as a `plan`, then one `apply` per account the plan
//! named, and bills gas as the cycles those runs take, one for one, up to the
//! transaction's declared limit (10M at most). So the figure that matters is
//! the sum over the phases, and this measures exactly that: each product guest
//! as `COSTS.md` publishes it, executed in the zkVM with the call frames LEZ
//! writes, fed the effects the program's own `plan` produced.
//!
//! What is not in these figures: the fee program's reserve and refund runs and
//! the per-block tail, which the chain runs unmetered, and storage gas, which is
//! priced per byte on its own market.
//!
//! Pinned exactly, as `cost.rs` pins the verification components: a changed
//! figure is either a change someone meant, in which case `COSTS.md` moves with
//! it, or one nobody meant, which is what this is here to catch. Measured with
//! `cargo test --release`; cycle counts do not depend on the host build mode.

use borsh::BorshSerialize;
use lee_core::account::AccountId;
use lee_core::program::{AccountMeta, ApplyInput, CallKind, Plan, PlanInput};
use lee_core::to_borsh_frame;
use risc0_zkvm::{default_executor, ExecutorEnv};
use verifier_core::decode::{EMPTY_ENVELOPE_BYTES, REDSTONE_MARKER};

#[path = "../../verifier-core/tests/support/vectors.rs"]
mod vectors;

#[path = "support/lez.rs"]
mod lez;

use lez::MAX_GAS;

use vectors::Vector;

const PROGRAM: AccountId = AccountId::new([7; 32]);
const AGGREGATOR: AccountId = AccountId::new([11; 32]);
const ADMIN: [u8; 32] = [0xAD; 32];

/// One guest run, in the frames LEZ writes: the call kind, then its input.
fn run(elf: &[u8], kind: CallKind, input: &impl BorshSerialize) -> u64 {
    let mut bytes = to_borsh_frame(&kind);
    bytes.extend(to_borsh_frame(input));
    let env = ExecutorEnv::builder()
        .write_slice(&bytes)
        .build()
        .expect("an executor environment");
    default_executor()
        .execute(env, elf)
        .expect("the guest runs to completion")
        .cycles()
}

/// What an operation costs: the plan, and each apply in the order the plan
/// named its accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Phases {
    plan: u64,
    applies: Vec<u64>,
}

impl Phases {
    fn total(&self) -> u64 {
        self.plan + self.applies.iter().sum::<u64>()
    }
}

/// Runs `instruction` through `elf` as the chain would, with each account's
/// shard taken from `shard`.
fn measure(
    elf: &[u8],
    input: &PlanInput,
    plan: &Plan,
    shard: impl Fn(&AccountMeta) -> Vec<u8>,
) -> Phases {
    let planned = run(elf, CallKind::Plan, input);
    let applies = plan
        .output()
        .effects
        .iter()
        .map(|effect| {
            let meta = input
                .accounts
                .iter()
                .find(|meta| {
                    lee_core::account::ProgramShardSelector::from(*meta) == effect.selector
                })
                .expect("an effect names an account the plan was given");
            run(
                elf,
                CallKind::Apply,
                &ApplyInput {
                    self_account_id: input.self_account_id,
                    selector: effect.selector,
                    pre_data: lee_core::account::ShardData::try_from(shard(meta))
                        .expect("a shard fits"),
                    effect_data: effect.data.clone(),
                },
            )
        })
        .collect();
    Phases {
        plan: planned,
        applies,
    }
}

fn meta(program: AccountId, account: AccountId) -> AccountMeta {
    AccountMeta {
        account_id: account,
        is_authorized: false,
        program_account_id: program,
    }
}

fn signer(key: [u8; 32]) -> AccountMeta {
    AccountMeta {
        account_id: AccountId::new(key),
        is_authorized: true,
        program_account_id: lee_core::native_token::NATIVE_TOKEN_PROGRAM_ID,
    }
}

fn plan_input(program: AccountId, accounts: Vec<AccountMeta>, data: Vec<u8>) -> PlanInput {
    PlanInput {
        self_account_id: program,
        caller_account_id: None,
        accounts,
        instruction_data: data,
    }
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

/// A submission of `payload`; `published` is what the price account held.
fn submission(v: &Vector, payload: Vec<u8>, published: Option<u64>) -> Phases {
    submission_against(&registration(v), payload, published)
}

/// A submission of `payload` to the feed `stored` registers.
fn submission_against(
    stored: &aggregator_program::FeedAccount,
    payload: Vec<u8>,
    published: Option<u64>,
) -> Phases {
    use aggregator_program::{feed_account_id, price_account_id, try_plan, Instruction};

    let feed = feed_account_id(&PROGRAM, &stored.feed_id);
    let price = price_account_id(&PROGRAM, &feed);
    let instruction = Instruction::SubmitPrice {
        registration: stored.clone(),
        payload,
    };
    let input = plan_input(
        PROGRAM,
        vec![meta(PROGRAM, feed), meta(PROGRAM, price)],
        borsh::to_vec(&instruction).expect("encodes"),
    );
    let plan = try_plan(&input, instruction.clone(), &[0; 32]).expect("the program plans it");
    let stored_bytes = borsh::to_vec(&stored).expect("encodes");
    let price_bytes = published.map(|timestamp| {
        borsh::to_vec(&aggregator_program::kanon_idl::OraclePriceAccount {
            base_asset: AccountId::new(stored.base_asset),
            quote_asset: AccountId::new(stored.quote_asset),
            price: 1,
            timestamp,
            source_id: aggregator_program::publish::REDSTONE_SOURCE_ID,
            confidence_interval: 0,
        })
        .expect("encodes")
    });
    measure(kanon_methods::AGGREGATOR_ELF, &input, &plan, |account| {
        if account.account_id == feed {
            stored_bytes.clone()
        } else {
            price_bytes.clone().unwrap_or_default()
        }
    })
}

fn registering(v: &Vector) -> Phases {
    use aggregator_program::{
        admin::AdminAccount, admin_config_id, feed_account_id, price_account_id, try_plan,
        Instruction,
    };

    let stored = registration(v);
    let feed = feed_account_id(&PROGRAM, &stored.feed_id);
    let instruction = Instruction::RegisterFeed {
        feed_id: stored.feed_id,
        base_asset: stored.base_asset,
        quote_asset: stored.quote_asset,
        decimals: stored.decimals,
        max_age_ms: stored.max_age_ms,
        signers: stored.signers.clone(),
        threshold: stored.threshold,
    };
    let config = admin_config_id(&PROGRAM);
    let input = plan_input(
        PROGRAM,
        vec![
            meta(PROGRAM, feed),
            meta(PROGRAM, price_account_id(&PROGRAM, &feed)),
            meta(PROGRAM, config),
            signer(ADMIN),
        ],
        borsh::to_vec(&instruction).expect("encodes"),
    );
    let plan = try_plan(&input, instruction.clone(), &[0; 32]).expect("the program plans it");
    let authority = borsh::to_vec(&AdminAccount {
        admin: Some(ADMIN),
        pending: None,
    })
    .expect("encodes");
    measure(kanon_methods::AGGREGATOR_ELF, &input, &plan, |account| {
        if account.account_id == config {
            authority.clone()
        } else {
            Vec::new()
        }
    })
}

// ---------------------------------------------------------------------------
// The two reference consumers.
// ---------------------------------------------------------------------------

fn pull_settlement(v: &Vector) -> Phases {
    use reference_consumer_pull::{
        order_address, trust_address, try_plan, FeedTrust, Instruction, OrderAccount,
    };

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
    let order_at = order_address(&PROGRAM, &order_id);
    let instruction = Instruction::Settle {
        order_id,
        order: order.clone(),
        trust: trust.clone(),
        payload: v.payload.clone(),
    };
    let input = plan_input(
        PROGRAM,
        vec![
            meta(PROGRAM, order_at),
            meta(PROGRAM, trust_address(&PROGRAM, &trust.feed_id)),
        ],
        borsh::to_vec(&instruction).expect("encodes"),
    );
    let plan = try_plan(&input, instruction.clone(), &[0; 32]).expect("the consumer plans it");
    let (order_bytes, trust_bytes) = (
        borsh::to_vec(&order).expect("encodes"),
        borsh::to_vec(&trust).expect("encodes"),
    );
    measure(kanon_methods::PULL_CONSUMER_ELF, &input, &plan, |account| {
        if account.account_id == order_at {
            order_bytes.clone()
        } else {
            trust_bytes.clone()
        }
    })
}

fn read_settlement(v: &Vector) -> Phases {
    use reference_consumer_aggregator_read::{
        order_address, price_account_address, source_address, try_plan, Instruction, OrderAccount,
        PriceSource,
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
    let order_at = order_address(&PROGRAM, &order_id);
    let source_at = source_address(&PROGRAM, &source.feed_id);
    let instruction = Instruction::Settle {
        order_id,
        order: order.clone(),
        source: source.clone(),
        observed_ms: v.timestamp_ms,
    };
    let input = plan_input(
        PROGRAM,
        vec![
            meta(PROGRAM, order_at),
            meta(PROGRAM, source_at),
            meta(
                AGGREGATOR,
                price_account_address(&AGGREGATOR, &source.feed_id),
            ),
        ],
        borsh::to_vec(&instruction).expect("encodes"),
    );
    let plan = try_plan(&input, instruction.clone(), &[0; 32]).expect("the consumer plans it");
    let published = borsh::to_vec(&aggregator_program::kanon_idl::OraclePriceAccount {
        base_asset: AccountId::new(source.base_asset),
        quote_asset: AccountId::new(source.quote_asset),
        price: 1 << 64,
        timestamp: v.timestamp_ms,
        source_id: aggregator_program::publish::REDSTONE_SOURCE_ID,
        confidence_interval: 0,
    })
    .expect("encodes");
    let (order_bytes, source_bytes) = (
        borsh::to_vec(&order).expect("encodes"),
        borsh::to_vec(&source).expect("encodes"),
    );
    measure(
        kanon_methods::AGGREGATOR_READ_CONSUMER_ELF,
        &input,
        &plan,
        |account| {
            if account.account_id == order_at {
                order_bytes.clone()
            } else if account.account_id == source_at {
                source_bytes.clone()
            } else {
                published.clone()
            }
        },
    )
}

// ---------------------------------------------------------------------------
// The figures.
// ---------------------------------------------------------------------------

/// Every operation `COSTS.md` publishes, measured now.
fn measured() -> Vec<(&'static str, Phases)> {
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

/// What `COSTS.md` publishes, per operation: the plan, then each apply.
const PUBLISHED: [(&str, u64, &[u64]); 6] = [
    (
        "submit, first write, 5 signers",
        3_063_439,
        &[15_652, 8_949],
    ),
    ("submit, update, 5 signers", 3_063_439, &[15_652, 12_076]),
    ("submit, update, 3 signers", 1_854_577, &[15_652, 12_076]),
    ("register a feed", 28_707, &[8_520, 11_699, 7_280]),
    ("pull settle, 5 signers", 3_071_344, &[14_224, 17_465]),
    ("aggregator-read settle", 32_858, &[14_200, 13_305, 10_439]),
];

#[test]
fn each_operation_costs_what_costs_md_publishes() {
    for ((name, phases), (published, plan, applies)) in measured().into_iter().zip(PUBLISHED) {
        assert_eq!(name, published);
        assert_eq!(
            (phases.plan, phases.applies.as_slice()),
            (plan, applies),
            "{name}: the phases moved; COSTS.md publishes plan {plan} and applies {applies:?}"
        );
    }
}

#[test]
fn every_operation_fits_one_transaction_with_room_to_spare() {
    for (name, phases) in measured() {
        assert!(
            phases.total() < MAX_GAS / 2,
            "{name} costs {}, more than half of what a transaction may declare",
            phases.total()
        );
    }
}

/// Prints `COSTS.md`'s table: `cargo test --release -p kanon-methods --test
/// phases -- --nocapture the_phase_table`.
#[test]
fn the_phase_table_is_reproducible() {
    println!("\n| operation | plan | applies | total |");
    println!("| --- | ---: | --- | ---: |");
    for (name, phases) in measured() {
        let applies: Vec<String> = phases.applies.iter().map(u64::to_string).collect();
        println!(
            "| {name} | {} | {} | {} |",
            phases.plan,
            applies.join(" + "),
            phases.total()
        );
    }
}

/// The gas the relayer and the CLI declare for a submission unless told
/// otherwise (`kanon-relayer`'s and `kanon-cli`'s `DEFAULT_GAS_LIMIT`).
const DEFAULT_GAS_LIMIT: u64 = 8_000_000;

/// A payload from the largest roster a feed may register, every signer
/// signing, against a feed registered with that roster.
fn a_full_roster_submission() -> Phases {
    a_full_roster_submission_padded_to(0)
}

/// The same, with unsigned metadata making the payload `len` bytes long, or
/// none when `len` is 0.
fn a_full_roster_submission_padded_to(len: usize) -> Phases {
    use verifier_core::feed::MAX_SIGNERS;
    use verifier_core::test_support::{address_of, signing_key, PayloadBuilder};

    let timestamp_ms = 1_750_000_000_000;
    let mut value = [0u8; 32];
    value[24..].copy_from_slice(&6_000_000_000_000_u64.to_be_bytes());
    let keys: Vec<_> = (1..=u8::try_from(MAX_SIGNERS).expect("fits"))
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
        threshold: 3,
        paused: false,
    };
    submission_against(&stored, payload, Some(timestamp_ms - 1))
}

#[test]
fn the_largest_roster_a_feed_may_register_fits_the_gas_a_submission_declares() {
    let phases = a_full_roster_submission();
    println!(
        "full roster ({} signers): plan {}, applies {:?}, total {}",
        verifier_core::feed::MAX_SIGNERS,
        phases.plan,
        phases.applies,
        phases.total()
    );
    assert!(
        phases.total() < DEFAULT_GAS_LIMIT,
        "a submission from every signer a feed may register costs {}, over the {} a \
         submission declares by default and the {} a transaction may declare at most",
        phases.total(),
        DEFAULT_GAS_LIMIT,
        MAX_GAS
    );
}

/// The same roster at the longest payload the decoder reads, the rest of it
/// unsigned metadata: the most a submission that verifies can cost.
#[test]
fn the_longest_payload_a_full_roster_may_send_fits_as_well() {
    let phases = a_full_roster_submission_padded_to(verifier_core::decode::MAX_PAYLOAD_BYTES);
    assert!(
        phases.total() < DEFAULT_GAS_LIMIT,
        "a full roster padded to MAX_PAYLOAD_BYTES costs {}, over the {} a submission \
         declares by default",
        phases.total(),
        DEFAULT_GAS_LIMIT
    );
}
