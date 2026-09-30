//! A chain in miniature, for driving the aggregator the way LEZ v0.3 does.
//!
//! It holds the aggregator's shard of each account, and runs an instruction as
//! the sequencer would: [`try_plan`], checked with LEZ's own `validate_plan`,
//! then the plan's timestamp window against the chain's clock, then each
//! effect's [`try_apply`] against that account's shard. The writes land only if
//! every step passes, since a failed transaction changes nothing.
//!
//! What it does not model is the zkVM, fees, and every other program's shard:
//! the aggregator only ever reads and writes its own.

#![allow(dead_code)]

use std::collections::BTreeMap;

use aggregator_program::address::{admin_config_id, feed_account_id, price_account_id};
use aggregator_program::{try_apply, try_plan, Effect, FeedAccount, Instruction};
use lee_core::account::AccountId;
use lee_core::program::{validate_plan, AccountMeta, PlanInput};

/// This program's account, in every test.
pub const PROGRAM: AccountId = AccountId::new([7; 32]);

/// The code a run answers when the chain's clock is outside the plan's
/// timestamp window. Not one of the aggregator's: the chain refuses the
/// transaction before any account's `apply` runs.
pub const OUTSIDE_WINDOW: u32 = u32::MAX;

/// The genesis admin key of the build every administered chain runs.
pub const GENESIS: [u8; 32] = [0xAD; 32];

/// The aggregator's shards, and the chain's clock.
#[derive(Default, Clone)]
pub struct Chain {
    shards: BTreeMap<AccountId, Vec<u8>>,
    pub now_ms: u64,
}

impl Chain {
    #[must_use]
    pub fn at(now_ms: u64) -> Self {
        Self {
            shards: BTreeMap::new(),
            now_ms,
        }
    }

    /// The aggregator's shard of `account`: empty if nothing was written.
    #[must_use]
    pub fn shard(&self, account: &AccountId) -> Vec<u8> {
        self.shards.get(account).cloned().unwrap_or_default()
    }

    /// Puts `data` in the aggregator's shard of `account`, as an earlier
    /// transaction would have.
    pub fn set(&mut self, account: AccountId, data: Vec<u8>) {
        self.shards.insert(account, data);
    }

    /// The aggregator's shard of `account`, as metadata.
    #[must_use]
    pub fn meta(account: AccountId) -> AccountMeta {
        AccountMeta {
            account_id: account,
            is_authorized: false,
            program_account_id: PROGRAM,
        }
    }

    /// A signing account. Its shard is not the aggregator's to write.
    #[must_use]
    pub fn signer(account: AccountId) -> AccountMeta {
        AccountMeta {
            account_id: account,
            is_authorized: true,
            program_account_id: account,
        }
    }

    /// Runs `instruction` with `accounts`, under a build whose genesis admin is
    /// `genesis`.
    ///
    /// # Errors
    ///
    /// The refusal's code, or [`OUTSIDE_WINDOW`]; nothing is written.
    pub fn run(
        &mut self,
        accounts: Vec<AccountMeta>,
        instruction: Instruction,
        genesis: &[u8; 32],
    ) -> Result<(), u32> {
        let input = PlanInput {
            self_account_id: PROGRAM,
            caller_account_id: None,
            accounts,
            instruction_data: borsh::to_vec(&instruction).expect("an instruction encodes"),
        };
        let plan = try_plan(&input, instruction, genesis).map_err(|r| r.code())?;
        let output = plan.output();
        validate_plan(&input, output).expect("LEZ accepts every plan the aggregator makes");
        assert!(
            output.chained_calls.is_empty(),
            "the aggregator calls no other program"
        );
        if !output.timestamp_validity_window.is_valid_for(self.now_ms) {
            return Err(OUTSIDE_WINDOW);
        }

        let mut writes = Vec::new();
        for effect in &output.effects {
            let account = effect.selector.account_id;
            let decoded: Effect = borsh::from_slice(&effect.data).expect("an effect it wrote");
            if let Some(data) = try_apply(decoded, &self.shard(&account)).map_err(|r| r.code())? {
                writes.push((account, data));
            }
        }
        for (account, data) in writes {
            self.shards.insert(account, data);
        }
        Ok(())
    }

    /// A chain at `now_ms` whose authority [`GENESIS`] established.
    #[must_use]
    pub fn administered(now_ms: u64) -> Self {
        let mut chain = Self::at(now_ms);
        chain
            .admin(GENESIS, Instruction::InitialiseAdmin)
            .expect("the genesis key initialises");
        chain
    }

    /// Runs an admin-config instruction, `[admin config, key]`, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::run`].
    pub fn admin(&mut self, key: [u8; 32], instruction: Instruction) -> Result<(), u32> {
        self.run(
            vec![
                Self::meta(admin_config_id(&PROGRAM)),
                Self::signer(AccountId::new(key)),
            ],
            instruction,
            &GENESIS,
        )
    }

    /// Registers `feed`, `[feed, price, admin config, key]`, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::run`].
    pub fn register(&mut self, key: [u8; 32], feed: &FeedAccount) -> Result<(), u32> {
        let at = feed_account_id(&PROGRAM, &feed.feed_id);
        self.run(
            vec![
                Self::meta(at),
                Self::meta(price_account_id(&PROGRAM, &at)),
                Self::meta(admin_config_id(&PROGRAM)),
                Self::signer(AccountId::new(key)),
            ],
            Instruction::RegisterFeed {
                feed_id: feed.feed_id,
                base_asset: feed.base_asset,
                quote_asset: feed.quote_asset,
                decimals: feed.decimals,
                max_age_ms: feed.max_age_ms,
                signers: feed.signers.clone(),
                threshold: feed.threshold,
            },
            &GENESIS,
        )
    }

    /// Runs a feed-management instruction on `feed_id`'s account, `[feed,
    /// admin config, key]`, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::run`].
    pub fn manage(
        &mut self,
        key: [u8; 32],
        feed_id: &[u8; 32],
        instruction: Instruction,
    ) -> Result<(), u32> {
        self.run(
            vec![
                Self::meta(feed_account_id(&PROGRAM, feed_id)),
                Self::meta(admin_config_id(&PROGRAM)),
                Self::signer(AccountId::new(key)),
            ],
            instruction,
            &GENESIS,
        )
    }

    /// The feed stored at `feed_id`'s account.
    #[must_use]
    pub fn feed(&self, feed_id: &[u8; 32]) -> FeedAccount {
        borsh::from_slice(&self.shard(&feed_account_id(&PROGRAM, feed_id))).expect("a live feed")
    }
}
