//! A call to the aggregator: which actor to send it to, the message, and the
//! public actors the transaction must declare.
//!
//! On LEZ 0.4 a transaction delivers one message to one actor, and names every
//! public actor its execution touches. The aggregator then reaches its other
//! accounts by messages to its own actors there (`aggregator_program::program`
//! draws the chains), so a transaction that leaves one of them out is refused
//! by the chain before anything is written. Which actors each call touches is
//! the program's contract, and this module is where a caller reads it.
//!
//! # What is here
//!
//! All ten operations the program accepts: the submission, the five
//! feed-scoped admin calls, and the four that move the admin authority itself.
//! `tests/call_accounts.rs` runs every one through LEZ's own executor with the
//! aggregator's handler, declaring exactly the actors built here, so a call
//! this module builds wrong is a failing test rather than a transaction the
//! chain refuses.
//!
//! An admin call is addressed to the aggregator's actor on the signer's own
//! account: that delivery is authorised because the signer signed, and it is
//! what the program reads the signer's identity from.
//!
//! # What this is not
//!
//! It is not a transport. Nothing here signs, sends, or waits, and `kanon-sdk`
//! takes no dependency on the sequencer's RPC client — that pulls the whole
//! Bedrock node and git sources the licence gate does not allow a deliverable
//! (`[M2-19:01]`). Nor does it pay: every user transaction carries a fee
//! declaration, and who pays is the submitter's. A [`Call`] is the three things
//! this program defines; carrying it to a chain is the caller's, and the
//! caller's choice of client is not ours to make.
//!
//! What a call costs to run is the program's, though, so the gas to declare for
//! it is here: [`submission_gas`] for a submission, sized to the feed's roster,
//! and [`ADMIN_GAS`] for everything else.

use crate::feed::Feed;
use aggregator_program::{admin_config_id, feed_account_id, price_account_id, AdminCall, Message};
use lee_core::account::{AccountId, Actor};
use verifier_core::SignerAddress;

/// A message, the actor it is sent to, and every public actor it touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The actor the transaction delivers [`Call::message`] to.
    pub to: Actor,
    /// The message, to borsh-encode as the transaction's root message.
    pub message: Message,
    /// Every public actor the execution touches, [`Call::to`] included: declare
    /// them all. The signer, where one is required, is named in each
    /// constructor's documentation; the fee payer is the caller's to add.
    pub actors: Vec<Actor>,
}

/// The aggregator's actor on `account`.
fn ours(program: &AccountId, account: AccountId) -> Actor {
    Actor::new(account, *program)
}

/// Submit a signed RedStone payload to `feed_id`'s feed.
///
/// Sent to the feed's actor, which verifies the payload against the
/// registration it holds and writes the feed's price account. Permissionless —
/// the sender attests to nothing, so nobody signs for the program;
/// authenticity comes from the signatures inside `payload`. The fee payer
/// signs the transaction.
#[must_use]
pub fn submit_price(program: &AccountId, feed_id: &[u8; 32], payload: Vec<u8>) -> Call {
    let feed = ours(program, feed_account_id(program, feed_id));
    Call {
        to: feed,
        message: Message::SubmitPrice { payload },
        actors: vec![
            feed,
            ours(program, price_account_id(program, &feed.account_id)),
        ],
    }
}

/// Register a feed. **The admin must sign.**
///
/// Takes the [`Feed`] this crate already centres on rather than its seven fields
/// spread out, which is the same configuration a caller later reads and verifies
/// with. Spread out, `feed_id`, `base_asset` and `quote_asset` sat adjacent and
/// identically typed, and swapping the last two compiles.
#[must_use]
pub fn register_feed(program: &AccountId, admin: AccountId, feed: &Feed<'_>) -> Call {
    admin_call(
        program,
        admin,
        AdminCall::RegisterFeed {
            feed_id: *feed.feed_id,
            base_asset: feed.assets.base,
            quote_asset: feed.assets.quote,
            decimals: feed.decimals,
            max_age_ms: feed.max_age_ms,
            signers: feed.signers.iter().map(|signer| signer.0).collect(),
            threshold: feed.threshold,
        },
    )
}

/// Replace a feed's signer set and threshold. **The admin must sign.**
#[must_use]
pub fn update_signer_set(
    program: &AccountId,
    admin: AccountId,
    feed_id: [u8; 32],
    signers: Vec<[u8; SignerAddress::LEN]>,
    threshold: u8,
) -> Call {
    admin_call(
        program,
        admin,
        AdminCall::UpdateSignerSet {
            feed_id,
            signers,
            threshold,
        },
    )
}

/// Retire a feed. **The admin must sign.**
#[must_use]
pub fn deregister_feed(program: &AccountId, admin: AccountId, feed_id: [u8; 32]) -> Call {
    admin_call(program, admin, AdminCall::DeregisterFeed { feed_id })
}

/// Stop a feed accepting submissions, reversibly. **The admin must sign.**
#[must_use]
pub fn pause_feed(program: &AccountId, admin: AccountId, feed_id: [u8; 32]) -> Call {
    admin_call(program, admin, AdminCall::PauseFeed { feed_id })
}

/// Let a paused feed accept submissions again. **The admin must sign.**
#[must_use]
pub fn unpause_feed(program: &AccountId, admin: AccountId, feed_id: [u8; 32]) -> Call {
    admin_call(program, admin, AdminCall::UnpauseFeed { feed_id })
}

/// Establish this deployment's admin authority, once.
///
/// **The admin must sign**, and must be the genesis authority compiled into
/// the guest — `[M2-06:01]` records why that is a build input rather than a
/// stored key, and what an unconfigured build refuses.
#[must_use]
pub fn initialise_admin(program: &AccountId, admin: AccountId) -> Call {
    admin_call(program, admin, AdminCall::InitialiseAdmin)
}

/// Nominate a successor. The nomination takes effect when they accept.
/// **The current admin must sign.**
#[must_use]
pub fn nominate_admin(program: &AccountId, admin: AccountId, new_admin: [u8; 32]) -> Call {
    admin_call(program, admin, AdminCall::NominateAdmin { new_admin })
}

/// Accept a nomination. **The nominee must sign**, which is what makes the
/// handover two-sided: a key nobody holds cannot accept.
#[must_use]
pub fn accept_admin(program: &AccountId, nominee: AccountId) -> Call {
    admin_call(program, nominee, AdminCall::AcceptAdmin)
}

/// Give the authority up for good. **The current admin must sign.**
#[must_use]
pub fn revoke_admin(program: &AccountId, admin: AccountId) -> Call {
    admin_call(program, admin, AdminCall::RevokeAdmin)
}

/// `call`, sent to the aggregator's actor on `signer`'s account, declaring
/// the admin config, the feed a feed-scoped call changes, and -- for a
/// registration, which checks the pair a re-registered feed published -- its
/// price account.
fn admin_call(program: &AccountId, signer: AccountId, call: AdminCall) -> Call {
    let to = ours(program, signer);
    let mut actors = vec![to, ours(program, admin_config_id(program))];
    if let Some(feed_id) = call.feed_id() {
        let feed = feed_account_id(program, feed_id);
        actors.push(ours(program, feed));
        if matches!(call, AdminCall::RegisterFeed { .. }) {
            actors.push(ours(program, price_account_id(program, &feed)));
        }
    }
    Call {
        to,
        message: Message::Admin(call),
        actors,
    }
}

/// The most execution gas one LEZ transaction may declare
/// (`fee_core::market::MAX_GAS_EXEC`).
pub const MAX_GAS: u64 = 10_000_000;

/// Gas a submission declares for what does not grow with the roster: the
/// zkVM's floor for both deliveries, the decode, the median, the price write,
/// and reading a payload as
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
/// Sized to the roster rather than fixed, because on LEZ the declared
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
/// signature; a registration measures 79,718 on LEZ 0.4 (`COSTS.md`).
pub const ADMIN_GAS: u64 = 1_000_000;
