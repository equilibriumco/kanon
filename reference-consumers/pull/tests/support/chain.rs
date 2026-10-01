//! A chain in miniature, for driving the consumer the way LEZ v0.3 does.
//!
//! It holds this program's shard of each account and runs an instruction as the
//! sequencer would: [`try_plan`], checked with LEZ's own `validate_plan`, then
//! the plan's timestamp window against the chain's clock, then each effect's
//! [`try_apply`] against that account's shard. The writes land only if every
//! step passes, since a failed transaction changes nothing.

#![allow(dead_code)]

use std::collections::BTreeMap;

use lee_core::account::AccountId;
use lee_core::program::{validate_plan, AccountMeta, PlanInput};
use reference_consumer_pull::{
    config_address, order_address, trust_address, try_apply, try_plan, Effect, FeedTrust,
    Instruction, OrderAccount,
};

/// This program's account, in every test.
pub const PROGRAM: AccountId = AccountId::new([7; 32]);
/// The genesis authority of the build every administered chain runs.
pub const GENESIS: [u8; 32] = [0x61; 32];
/// The code a run answers when the chain's clock is outside the plan's window.
/// Not one of the consumer's: the chain refuses before any `apply` runs.
pub const OUTSIDE_WINDOW: u32 = u32::MAX;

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

    /// A chain at `now_ms` whose authority [`GENESIS`] established.
    #[must_use]
    pub fn administered(now_ms: u64) -> Self {
        let mut chain = Self::at(now_ms);
        chain
            .authority(GENESIS, Instruction::EstablishAuthority)
            .expect("the genesis key establishes");
        chain
    }

    #[must_use]
    pub fn shard(&self, account: &AccountId) -> Vec<u8> {
        self.shards.get(account).cloned().unwrap_or_default()
    }

    pub fn set(&mut self, account: AccountId, data: Vec<u8>) {
        self.shards.insert(account, data);
    }

    /// This program's shard of `account`, as metadata.
    #[must_use]
    pub fn meta(account: AccountId) -> AccountMeta {
        AccountMeta {
            account_id: account,
            is_authorized: false,
            program_account_id: PROGRAM,
        }
    }

    /// A signing account.
    #[must_use]
    pub fn signer(key: [u8; 32]) -> AccountMeta {
        let account = AccountId::new(key);
        AccountMeta {
            account_id: account,
            is_authorized: true,
            program_account_id: account,
        }
    }

    /// Runs `instruction` with `accounts`, under a build whose genesis
    /// authority is `genesis`.
    ///
    /// # Errors
    ///
    /// The refusal's code, or [`OUTSIDE_WINDOW`]; nothing is written.
    pub fn run_as(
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
        validate_plan(&input, output).expect("LEZ accepts every plan the consumer makes");
        assert!(
            output.chained_calls.is_empty(),
            "the consumer calls no other program"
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

    /// [`Chain::run_as`] under [`GENESIS`].
    ///
    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn run(&mut self, accounts: Vec<AccountMeta>, instruction: Instruction) -> Result<(), u32> {
        self.run_as(accounts, instruction, &GENESIS)
    }

    /// An authority instruction, `[config, key]`, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn authority(&mut self, key: [u8; 32], instruction: Instruction) -> Result<(), u32> {
        self.run(
            vec![Self::meta(config_address(&PROGRAM)), Self::signer(key)],
            instruction,
        )
    }

    /// A trust instruction on `feed_id`, `[trust, key, config]`, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn manage(
        &mut self,
        key: [u8; 32],
        feed_id: &[u8; 32],
        instruction: Instruction,
    ) -> Result<(), u32> {
        self.run(
            vec![
                Self::meta(trust_address(&PROGRAM, feed_id)),
                Self::signer(key),
                Self::meta(config_address(&PROGRAM)),
            ],
            instruction,
        )
    }

    /// Registers `trust` as [`GENESIS`].
    ///
    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn register(&mut self, trust: &FeedTrust) -> Result<(), u32> {
        self.manage(
            GENESIS,
            &trust.feed_id,
            Instruction::RegisterFeedTrust {
                trust: trust.clone(),
            },
        )
    }

    /// Opens `order` under `order_id`, its owner signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn open(&mut self, order_id: [u8; 32], order: &OrderAccount) -> Result<(), u32> {
        self.run(
            vec![
                Self::meta(order_address(&PROGRAM, &order_id)),
                Self::signer(order.owner),
                Self::meta(trust_address(&PROGRAM, &order.feed_id)),
            ],
            Instruction::OpenOrder {
                order_id,
                feed_id: order.feed_id,
                base_asset: order.base_asset,
                quote_asset: order.quote_asset,
                decimals: order.decimals,
                max_age_ms: order.max_age_ms,
                limit_price_q64: order.limit_price_q64,
            },
        )
    }

    /// Settles `order_id` with `payload`, carrying `order` and `trust` as the
    /// caller read them, to the order's and the order's feed's accounts.
    ///
    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn settle(
        &mut self,
        order_id: [u8; 32],
        order: &OrderAccount,
        trust: &FeedTrust,
        payload: &[u8],
    ) -> Result<(), u32> {
        self.run(
            vec![
                Self::meta(order_address(&PROGRAM, &order_id)),
                Self::meta(trust_address(&PROGRAM, &order.feed_id)),
            ],
            Instruction::Settle {
                order_id,
                order: order.clone(),
                trust: trust.clone(),
                payload: payload.to_vec(),
            },
        )
    }

    /// The trust stored for `feed_id`.
    #[must_use]
    pub fn trust(&self, feed_id: &[u8; 32]) -> FeedTrust {
        borsh::from_slice(&self.shard(&trust_address(&PROGRAM, feed_id))).expect("a live trust")
    }

    /// The order stored under `order_id`.
    #[must_use]
    pub fn order(&self, order_id: &[u8; 32]) -> OrderAccount {
        borsh::from_slice(&self.shard(&order_address(&PROGRAM, order_id))).expect("an order")
    }
}
