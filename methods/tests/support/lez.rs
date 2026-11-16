//! Figures more than one cost test needs, in one place.
//!
//! Included by path rather than shared through a crate, the way
//! `verifier-core/tests/support/vectors.rs` is: each file under `tests/` is its
//! own crate, so a constant two of them need is otherwise retyped, and a retyped
//! constant is one nothing notices going stale. `cost.rs` and `phases.rs` include
//! this.

#![allow(dead_code)] // Each consumer reads a different subset of the figures.

/// The most execution gas one transaction may declare on LEZ v0.3, and so the
/// most cycles it may run: gas is cycles, one for one.
///
/// `fee_core::market::MAX_GAS_EXEC` (`2 * TARGET_GAS_EXEC`, 10,000,000 at
/// v0.3.0), transcribed rather than imported because `fee_core` is not a
/// dependency of anything here. It is also a cap per block, on the gas already
/// charged plus the next transaction's declared limit. v0.2's figure was
/// `MAX_NUM_CYCLES_PUBLIC_EXECUTION`, 33,554,432 per transaction, and the
/// `COSTS.md` sections marked as the v0.2 record are measured against that.
///
/// P1 claims a transaction fits "the budget in force at delivery", so re-reading
/// this out of LEZ is part of moving the pin rather than something to do
/// afterwards. `m0/versions.md` records it in the steps for a pin move.
pub const MAX_GAS: u64 = 10_000_000;

/// The two rows a native ECDSA and keccak256 precompile would remove from a
/// five-signer verification.
///
/// `cost.rs` measures these as part of its component table and
/// `the_shared_figures_match_the_component_table` holds this copy against that
/// measurement, so the two cannot drift.
pub const FIVE_SIGNER_KECCAK: u64 = 87_365;
pub const FIVE_SIGNER_RECOVERY: u64 = 2_922_875;

/// What those two come to together.
pub const REMOVABLE: u64 = FIVE_SIGNER_KECCAK + FIVE_SIGNER_RECOVERY;
