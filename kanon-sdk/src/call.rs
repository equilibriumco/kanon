//! A call to the aggregator: what to send, and which accounts to send with it.
//!
//! LEZ v0.3 hands a program its accounts as a positional list of shard
//! selectors — an account, and the program whose shard of it is meant — and the
//! aggregator's `plan` refuses a list that is not the one its instruction
//! derives (codes 108-111). So the order is part of the program's contract, and
//! `aggregator_program::Instruction`'s variant docs are where it is written.
//!
//! Getting it wrong is not always loud. Two accounts of the same shape swapped
//! between positions can satisfy both constraints and mean something else, which
//! is the same class of defect `[M3-06:02]` records for the pull consumer's
//! `settle`: an account identified by what it decodes as rather than by where it
//! lives. Publishing the order once is how a caller stops guessing.
//!
//! # What is here
//!
//! All ten instructions the program declares: the submission, the five
//! feed-scoped admin ones, and the four that move the admin authority itself.
//! `tests/call_accounts.rs` runs every one through the aggregator's own `plan`,
//! so a call this module builds wrong is a failing test rather than a
//! transaction the chain refuses.
//!
//! An account that only signs is named by its native-balance shard, the one
//! the LEZ wallet selects for a signer. The aggregator reads only whether it
//! signed and its id.
//!
//! # What this is not
//!
//! It is not a transport. Nothing here signs, sends, or waits, and `kanon-sdk`
//! takes no dependency on the sequencer's RPC client — that pulls the whole
//! Bedrock node and git sources the licence gate does not allow a deliverable
//! (`[M2-19:01]`). Nor does it pay: v0.3 requires every transaction to carry a
//! fee declaration, and who pays is the submitter's. A [`Call`] is the two things this
//! program defines; carrying it to a chain is the caller's, and the caller's
//! choice of client is not ours to make.
//!
//! What a call costs to run is the program's, though, so the gas to declare for
//! it is here: [`submission_gas`] for a submission, sized to the feed's roster,
//! and [`ADMIN_GAS`] for everything else.

use crate::feed::Feed;
use aggregator_program::{
    admin_config_id, feed_account_id, price_account_id, FeedAccount, Instruction,
};
use lee_core::account::{AccountId, ProgramShardSelector};
use verifier_core::SignerAddress;

/// An instruction and the accounts it must be given, in the program's order.
///
/// `accounts` is positional and complete: pass it as the message's shard
/// selectors as it stands. The signer, where one is required, is named in each
/// constructor's documentation; the fee payer is the caller's to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The instruction to encode into the transaction's instruction data.
    pub instruction: Instruction,
    /// The accounts, in the order the instruction declares them.
    pub accounts: Vec<ProgramShardSelector>,
}

/// The aggregator's own shard of `account`.
fn ours(program: &AccountId, account: AccountId) -> ProgramShardSelector {
    ProgramShardSelector::new(account, *program)
}

/// An account that signs and is otherwise not the aggregator's business.
fn signer(account: AccountId) -> ProgramShardSelector {
    ProgramShardSelector::native_balance(account)
}

/// Submit a signed RedStone payload against `registration`.
///
/// Accounts: the feed, its price account. Permissionless — the sender attests
/// to nothing, so nobody signs for the program; authenticity comes from the
/// signatures inside `payload`. The fee payer signs the transaction without
/// joining the accounts.
///
/// `registration` is the feed as stored, which the caller reads first
/// ([`crate::push::registration`]). The program verifies against it and refuses
/// the submission (107) if it is not what is stored.
#[must_use]
pub fn submit_price(program: &AccountId, registration: &FeedAccount, payload: Vec<u8>) -> Call {
    let feed = feed_account_id(program, &registration.feed_id);
    Call {
        instruction: Instruction::SubmitPrice {
            registration: registration.clone(),
            payload,
        },
        accounts: vec![
            ours(program, feed),
            ours(program, price_account_id(program, &feed)),
        ],
    }
}

/// Register a feed.
///
/// Accounts: the feed, its price account, the admin config, the admin. **The
/// admin must sign**, and is the account `config` names.
///
/// Takes the [`Feed`] this crate already centres on rather than its seven fields
/// spread out, which is the same configuration a caller later reads and verifies
/// with. Spread out, `feed_id`, `base_asset` and `quote_asset` sat adjacent and
/// identically typed, and swapping the last two compiles.
#[must_use]
pub fn register_feed(program: &AccountId, admin: AccountId, feed: &Feed<'_>) -> Call {
    let account = feed_account_id(program, feed.feed_id);
    Call {
        instruction: Instruction::RegisterFeed {
            feed_id: *feed.feed_id,
            base_asset: feed.assets.base,
            quote_asset: feed.assets.quote,
            decimals: feed.decimals,
            max_age_ms: feed.max_age_ms,
            signers: feed.signers.iter().map(|signer| signer.0).collect(),
            threshold: feed.threshold,
        },
        accounts: vec![
            ours(program, account),
            ours(program, price_account_id(program, &account)),
            ours(program, admin_config_id(program)),
            signer(admin),
        ],
    }
}

/// Replace a feed's signer set and threshold.
///
/// Accounts: the feed, the admin config, the admin. **The admin must sign.**
#[must_use]
pub fn update_signer_set(
    program: &AccountId,
    admin: AccountId,
    feed_id: [u8; 32],
    signers: Vec<[u8; SignerAddress::LEN]>,
    threshold: u8,
) -> Call {
    Call {
        instruction: Instruction::UpdateSignerSet {
            feed_id,
            signers,
            threshold,
        },
        accounts: admin_accounts(program, admin, &feed_id),
    }
}

/// Retire a feed.
///
/// Accounts: the feed, the admin config, the admin. **The admin must sign.**
#[must_use]
pub fn deregister_feed(program: &AccountId, admin: AccountId, feed_id: [u8; 32]) -> Call {
    Call {
        instruction: Instruction::DeregisterFeed { feed_id },
        accounts: admin_accounts(program, admin, &feed_id),
    }
}

/// Stop a feed accepting submissions, reversibly.
///
/// Accounts: the feed, the admin config, the admin. **The admin must sign.**
#[must_use]
pub fn pause_feed(program: &AccountId, admin: AccountId, feed_id: [u8; 32]) -> Call {
    Call {
        instruction: Instruction::PauseFeed { feed_id },
        accounts: admin_accounts(program, admin, &feed_id),
    }
}

/// Let a paused feed accept submissions again.
///
/// Accounts: the feed, the admin config, the admin. **The admin must sign.**
#[must_use]
pub fn unpause_feed(program: &AccountId, admin: AccountId, feed_id: [u8; 32]) -> Call {
    Call {
        instruction: Instruction::UnpauseFeed { feed_id },
        accounts: admin_accounts(program, admin, &feed_id),
    }
}

/// Establish this deployment's admin authority, once.
///
/// Accounts: the config, the admin. **The admin must sign**, and must be the
/// genesis authority compiled into the guest — `[M2-06:01]` records why that is a
/// build input rather than a stored key, and what an unconfigured build refuses.
#[must_use]
pub fn initialise_admin(program: &AccountId, admin: AccountId) -> Call {
    Call {
        instruction: Instruction::InitialiseAdmin,
        accounts: config_accounts(program, admin),
    }
}

/// Nominate a successor. The nomination takes effect when they accept.
///
/// Accounts: the config, the admin. **The current admin must sign.**
#[must_use]
pub fn nominate_admin(program: &AccountId, admin: AccountId, new_admin: [u8; 32]) -> Call {
    Call {
        instruction: Instruction::NominateAdmin { new_admin },
        accounts: config_accounts(program, admin),
    }
}

/// Accept a nomination.
///
/// Accounts: the config, the nominee. **The nominee must sign**, which is what
/// makes the handover two-sided: a key nobody holds cannot accept.
#[must_use]
pub fn accept_admin(program: &AccountId, nominee: AccountId) -> Call {
    Call {
        instruction: Instruction::AcceptAdmin,
        accounts: config_accounts(program, nominee),
    }
}

/// Give the authority up for good.
///
/// Accounts: the config, the admin. **The current admin must sign.**
#[must_use]
pub fn revoke_admin(program: &AccountId, admin: AccountId) -> Call {
    Call {
        instruction: Instruction::RevokeAdmin,
        accounts: config_accounts(program, admin),
    }
}

/// The two accounts every admin-lifecycle instruction takes, in order.
fn config_accounts(program: &AccountId, admin: AccountId) -> Vec<ProgramShardSelector> {
    vec![ours(program, admin_config_id(program)), signer(admin)]
}

/// The three accounts every feed-scoped admin instruction takes, in order.
fn admin_accounts(
    program: &AccountId,
    admin: AccountId,
    feed_id: &[u8; 32],
) -> Vec<ProgramShardSelector> {
    vec![
        ours(program, feed_account_id(program, feed_id)),
        ours(program, admin_config_id(program)),
        signer(admin),
    ]
}

/// The most execution gas one LEZ v0.3 transaction may declare
/// (`fee_core::market::MAX_GAS_EXEC`).
pub const MAX_GAS: u64 = 10_000_000;

/// Gas a submission declares for what does not grow with the roster: the
/// zkVM's floor, the decode, the median, both applies, and reading a payload as
/// long as the decoder accepts.
///
/// The last is the payload's to choose, not the roster's. Unsigned metadata
/// pads a payload to `MAX_PAYLOAD_BYTES` without a key, and that read costs
/// about 152,000 at every roster size, so it belongs in the base: without it a
/// one-signer feed sent a long payload ran out of gas. @diogofriggo on #99.
pub const SUBMISSION_GAS_BASE: u64 = 320_000;

/// Gas a submission declares per registered signer: a package's hash and
/// signature recovery, about 605,000 cycles, with headroom.
pub const SUBMISSION_GAS_PER_SIGNER: u64 = 650_000;

/// The gas a submission declares against a feed registered with `signers`
/// signers.
///
/// Sized to the roster rather than fixed, because on LEZ v0.3 the declared
/// limit is spent twice over. It is a cap per block -- a block admits a
/// transaction only while the gas it has already charged plus that
/// transaction's limit fits [`MAX_GAS`] -- so declaring more than a submission
/// needs keeps others out of the block. And running out of gas, like a panic,
/// is charged the whole limit. A roster bounds the packages a payload that
/// verifies can carry, one per signer, so it bounds what the submission runs.
///
/// `methods/tests/phases.rs` holds this above the measured cost of a
/// submission from every roster size a feed may register, with its payload
/// padded to the longest the decoder reads, and under [`MAX_GAS`].
///
/// Not clamped to [`MAX_GAS`]. Past it a transaction is one no block admits,
/// which the sequencer refuses at the door; clamped, it would be admitted
/// under-declared, run out, and be charged the whole limit.
#[must_use]
pub fn submission_gas(signers: usize) -> u64 {
    let signers = u64::try_from(signers).unwrap_or(u64::MAX);
    SUBMISSION_GAS_BASE.saturating_add(SUBMISSION_GAS_PER_SIGNER.saturating_mul(signers))
}

/// The gas every other call declares: registering, rotating, pausing or
/// retiring a feed, and moving the admin authority. None of them verifies a
/// signature; a registration measures about 56,000.
pub const ADMIN_GAS: u64 = 1_000_000;
