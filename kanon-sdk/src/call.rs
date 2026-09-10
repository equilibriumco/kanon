//! A call to the aggregator: what to send, and which accounts to send with it.
//!
//! LEZ hands a program its accounts as a positional list, and SPEL's generated
//! validator matches them against the constraints each handler declares. So the
//! order is part of the program's contract, and it is a part that exists only in
//! the guest's parameter list — a caller that gets it right is a caller that
//! read `aggregator.rs`.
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
//! The IDL is the list, and `tests/call_accounts.rs` walks it — so an
//! instruction added to the guest and not to this module is a failing test
//! rather than a silent gap.
//!
//! # What this is not
//!
//! It is not a transport. Nothing here signs, sends, or waits, and `kanon-sdk`
//! takes no dependency on the sequencer's RPC client — that pulls the whole
//! Bedrock node, 384 packages to 798 and seven git sources the licence gate does
//! not allow a deliverable (`[M2-19:01]`). A [`Call`] is the two things this
//! program defines; carrying it to a chain is the caller's, and the caller's
//! choice of client is not ours to make.

use crate::feed::Feed;
use aggregator_program::{admin_config_id, feed_account_id, price_account_id, Instruction};
use kanon_clock::CLOCK_ACCOUNT_ID;
use lee_core::account::AccountId;
use lee_core::program::ProgramId;
use verifier_core::SignerAddress;

/// An instruction and the accounts it must be given, in the program's order.
///
/// `accounts` is positional and complete: pass it as it stands. The signer, where
/// one is required, is named in each constructor's documentation rather than
/// carried here, because who signs is the caller's to decide and the transaction
/// is where it is declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The instruction to encode into the transaction's instruction data.
    pub instruction: Instruction,
    /// The accounts, in the order the handler declares them.
    pub accounts: Vec<AccountId>,
}

/// The clock account every submission reads, as an [`AccountId`].
///
/// Re-exported as the type a call uses so a caller needs one import rather than
/// reaching into `kanon-clock` for a `[u8; 32]` and wrapping it.
#[must_use]
pub fn clock_account_id() -> AccountId {
    AccountId::new(CLOCK_ACCOUNT_ID)
}

/// Submit a signed RedStone payload for `feed_id`.
///
/// Accounts: the feed, its price account, the clock. Permissionless — the sender
/// attests to nothing, so any account may sign the transaction; authenticity
/// comes from the signatures inside `payload`.
#[must_use]
pub fn submit_price(program: &ProgramId, feed_id: &[u8; 32], payload: Vec<u8>) -> Call {
    let feed = feed_account_id(program, feed_id);
    Call {
        instruction: Instruction::SubmitPrice { payload },
        accounts: vec![feed, price_account_id(program, &feed), clock_account_id()],
    }
}

/// Register a feed.
///
/// Accounts: the feed, the admin, the admin config, the price account. **The
/// admin must sign**, and is the account `config` names.
///
/// Takes the [`Feed`] this crate already centres on rather than its seven fields
/// spread out, which is the same configuration a caller later reads and verifies
/// with. That is worth more than the brevity: spread out, `feed_id`,
/// `base_asset` and `quote_asset` sat adjacent and identically typed, and
/// swapping the last two compiles. Registering a pair backwards does not fail
/// here either — the aggregator stores what it is told — it fails later in a
/// consumer as `AssetMismatch`, which sends an operator looking at the consumer.
///
/// The order inside a pair is still `AssetPair::new`'s to get right, and that is
/// one constructor in `verifier-core` rather than a hazard repeated per call.
#[must_use]
pub fn register_feed(program: &ProgramId, admin: AccountId, feed: &Feed<'_>) -> Call {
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
            account,
            admin,
            admin_config_id(program),
            price_account_id(program, &account),
        ],
    }
}

/// Replace a feed's signer set and threshold.
///
/// Accounts: the feed, the admin, the admin config. **The admin must sign.**
#[must_use]
pub fn update_signer_set(
    program: &ProgramId,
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
/// Accounts: the feed, the admin, the admin config. **The admin must sign.**
#[must_use]
pub fn deregister_feed(program: &ProgramId, admin: AccountId, feed_id: [u8; 32]) -> Call {
    Call {
        instruction: Instruction::DeregisterFeed { feed_id },
        accounts: admin_accounts(program, admin, &feed_id),
    }
}

/// Stop a feed accepting submissions, reversibly.
///
/// Accounts: the feed, the admin, the admin config. **The admin must sign.**
#[must_use]
pub fn pause_feed(program: &ProgramId, admin: AccountId, feed_id: [u8; 32]) -> Call {
    Call {
        instruction: Instruction::PauseFeed { feed_id },
        accounts: admin_accounts(program, admin, &feed_id),
    }
}

/// Let a paused feed accept submissions again.
///
/// Accounts: the feed, the admin, the admin config. **The admin must sign.**
#[must_use]
pub fn unpause_feed(program: &ProgramId, admin: AccountId, feed_id: [u8; 32]) -> Call {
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
pub fn initialise_admin(program: &ProgramId, admin: AccountId) -> Call {
    Call {
        instruction: Instruction::InitialiseAdmin,
        accounts: config_accounts(program, admin),
    }
}

/// Nominate a successor. The nomination takes effect when they accept.
///
/// Accounts: the config, the admin. **The current admin must sign.**
#[must_use]
pub fn nominate_admin(program: &ProgramId, admin: AccountId, new_admin: [u8; 32]) -> Call {
    Call {
        instruction: Instruction::NominateAdmin { new_admin },
        accounts: config_accounts(program, admin),
    }
}

/// Accept a nomination.
///
/// Accounts: the config, the admin. **The nominee must sign**, which is what makes
/// the handover two-sided: a key nobody holds cannot accept.
#[must_use]
pub fn accept_admin(program: &ProgramId, nominee: AccountId) -> Call {
    Call {
        instruction: Instruction::AcceptAdmin,
        accounts: config_accounts(program, nominee),
    }
}

/// Withdraw an outstanding nomination.
///
/// Accounts: the config, the admin. **The current admin must sign.**
#[must_use]
pub fn revoke_admin(program: &ProgramId, admin: AccountId) -> Call {
    Call {
        instruction: Instruction::RevokeAdmin,
        accounts: config_accounts(program, admin),
    }
}

/// The two accounts every admin-lifecycle instruction takes, in order.
///
/// Note the order is the *opposite* way round from the feed-scoped four: the
/// config comes first here and the subject account first there. That is the
/// program's, not a tidiness choice, and it is exactly the kind of thing this
/// module exists to stop a caller having to remember.
fn config_accounts(program: &ProgramId, admin: AccountId) -> Vec<AccountId> {
    vec![admin_config_id(program), admin]
}

/// The three accounts every feed-scoped admin instruction takes, in order.
///
/// One place, because four instructions share the list and a fifth added later
/// should not have to rediscover it.
fn admin_accounts(program: &ProgramId, admin: AccountId, feed_id: &[u8; 32]) -> Vec<AccountId> {
    vec![
        feed_account_id(program, feed_id),
        admin,
        admin_config_id(program),
    ]
}
