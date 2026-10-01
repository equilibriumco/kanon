//! A chain in miniature holding two programs: this consumer and the aggregator
//! it reads.
//!
//! Shards are keyed by account *and* program, as LEZ v0.3 keys them, so the
//! price account a settlement reads is the aggregator's shard of it and nothing
//! this consumer could have written. A run is `try_plan`, LEZ's own
//! `validate_plan`, the timestamp window against the chain's clock, then each
//! effect's `try_apply` against its shard, committed only if all pass. A write
//! to another program's shard fails the run, as `validate_apply_output` would.
//!
//! The price account is written by running the aggregator's real `plan` and
//! `apply` over a captured payload, because it is the account's shard and
//! address, not its bytes, that carry the trust here.

#![allow(dead_code)]

use std::collections::BTreeMap;

use lee_core::account::AccountId;
use lee_core::program::{validate_plan, AccountMeta, Plan, PlanInput};
use reference_consumer_aggregator_read::{
    config_address, order_address, price_account_address, source_address, try_apply, try_plan,
    Effect, Instruction, OrderAccount, PriceSource,
};

/// This consumer's program account.
pub const PROGRAM: AccountId = AccountId::new([7; 32]);
/// The aggregator it reads.
pub const AGGREGATOR: AccountId = AccountId::new([11; 32]);
/// Another aggregator deployment, which is a different program account.
pub const OTHER_AGGREGATOR: AccountId = AccountId::new([12; 32]);
/// This consumer's genesis authority in every administered chain.
pub const GENESIS: [u8; 32] = [0x61; 32];
/// What a run answers when the clock is outside the plan's window.
pub const OUTSIDE_WINDOW: u32 = u32::MAX;

#[derive(Default, Clone)]
pub struct Chain {
    shards: BTreeMap<(AccountId, AccountId), Vec<u8>>,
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

    #[must_use]
    pub fn administered(now_ms: u64) -> Self {
        let mut chain = Self::at(now_ms);
        chain
            .authority(GENESIS, Instruction::EstablishAuthority)
            .expect("the genesis key establishes");
        chain
    }

    /// `program`'s shard of `account`.
    #[must_use]
    pub fn shard_of(&self, program: &AccountId, account: &AccountId) -> Vec<u8> {
        self.shards
            .get(&(*program, *account))
            .cloned()
            .unwrap_or_default()
    }

    /// This consumer's shard of `account`.
    #[must_use]
    pub fn shard(&self, account: &AccountId) -> Vec<u8> {
        self.shard_of(&PROGRAM, account)
    }

    pub fn set_of(&mut self, program: AccountId, account: AccountId, data: Vec<u8>) {
        self.shards.insert((program, account), data);
    }

    /// `program`'s shard of `account`, as metadata.
    #[must_use]
    pub fn meta_of(program: AccountId, account: AccountId) -> AccountMeta {
        AccountMeta {
            account_id: account,
            is_authorized: false,
            program_account_id: program,
        }
    }

    /// This consumer's shard of `account`, as metadata.
    #[must_use]
    pub fn meta(account: AccountId) -> AccountMeta {
        Self::meta_of(PROGRAM, account)
    }

    #[must_use]
    pub fn signer(key: [u8; 32]) -> AccountMeta {
        let account = AccountId::new(key);
        AccountMeta {
            account_id: account,
            is_authorized: true,
            program_account_id: account,
        }
    }

    fn execute(
        &mut self,
        program: AccountId,
        input: &PlanInput,
        plan: &Plan,
        apply: impl Fn(&[u8], &[u8]) -> Result<Option<Vec<u8>>, u32>,
    ) -> Result<(), u32> {
        let output = plan.output();
        validate_plan(input, output).expect("LEZ accepts every plan these programs make");
        assert!(
            output.chained_calls.is_empty(),
            "neither program calls another"
        );
        if !output.timestamp_validity_window.is_valid_for(self.now_ms) {
            return Err(OUTSIDE_WINDOW);
        }
        let mut writes = Vec::new();
        for effect in &output.effects {
            let key = (
                effect.selector.program_account_id,
                effect.selector.account_id,
            );
            let pre = self.shards.get(&key).cloned().unwrap_or_default();
            if let Some(data) = apply(&effect.data, &pre)? {
                assert_eq!(
                    key.0, program,
                    "a program wrote a shard that is not its own"
                );
                writes.push((key, data));
            }
        }
        for (key, data) in writes {
            self.shards.insert(key, data);
        }
        Ok(())
    }

    /// Runs a consumer instruction under a build whose genesis is `genesis`.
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
            instruction_data: borsh::to_vec(&instruction).expect("encodes"),
        };
        let plan = try_plan(&input, instruction, genesis).map_err(|r| r.code())?;
        self.execute(PROGRAM, &input, &plan, |effect, pre| {
            let effect: Effect = borsh::from_slice(effect).expect("an effect it wrote");
            try_apply(effect, pre).map_err(|r| r.code())
        })
    }

    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn run(&mut self, accounts: Vec<AccountMeta>, instruction: Instruction) -> Result<(), u32> {
        self.run_as(accounts, instruction, &GENESIS)
    }

    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn authority(&mut self, key: [u8; 32], instruction: Instruction) -> Result<(), u32> {
        self.run(
            vec![Self::meta(config_address(&PROGRAM)), Self::signer(key)],
            instruction,
        )
    }

    /// A source instruction on `feed_id`, `[source, key, config]`.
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
                Self::meta(source_address(&PROGRAM, feed_id)),
                Self::signer(key),
                Self::meta(config_address(&PROGRAM)),
            ],
            instruction,
        )
    }

    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn register(&mut self, source: &PriceSource) -> Result<(), u32> {
        self.manage(
            GENESIS,
            &source.feed_id,
            Instruction::RegisterPriceSource {
                source: source.clone(),
            },
        )
    }

    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn open(&mut self, order_id: [u8; 32], order: &OrderAccount) -> Result<(), u32> {
        self.run(
            vec![
                Self::meta(order_address(&PROGRAM, &order_id)),
                Self::signer(order.owner),
                Self::meta(source_address(&PROGRAM, &order.feed_id)),
            ],
            Instruction::OpenOrder {
                order_id,
                feed_id: order.feed_id,
                base_asset: order.base_asset,
                quote_asset: order.quote_asset,
                max_age_ms: order.max_age_ms,
                limit_price_q64: order.limit_price_q64,
            },
        )
    }

    /// The three accounts a settlement names: the order, its feed's source,
    /// and the source's aggregator's shard of the feed's price account.
    #[must_use]
    pub fn settle_accounts(
        order_id: &[u8; 32],
        order: &OrderAccount,
        source: &PriceSource,
    ) -> Vec<AccountMeta> {
        vec![
            Self::meta(order_address(&PROGRAM, order_id)),
            Self::meta(source_address(&PROGRAM, &order.feed_id)),
            Self::meta_of(
                source.aggregator,
                price_account_address(&source.aggregator, &order.feed_id),
            ),
        ]
    }

    /// # Errors
    ///
    /// As [`Chain::run_as`].
    pub fn settle(
        &mut self,
        order_id: [u8; 32],
        order: &OrderAccount,
        source: &PriceSource,
        observed_ms: u64,
    ) -> Result<(), u32> {
        self.run(
            Self::settle_accounts(&order_id, order, source),
            Instruction::Settle {
                order_id,
                order: order.clone(),
                source: source.clone(),
                observed_ms,
            },
        )
    }

    #[must_use]
    pub fn order(&self, order_id: &[u8; 32]) -> OrderAccount {
        borsh::from_slice(&self.shard(&order_address(&PROGRAM, order_id))).expect("an order")
    }

    #[must_use]
    pub fn source(&self, feed_id: &[u8; 32]) -> PriceSource {
        borsh::from_slice(&self.shard(&source_address(&PROGRAM, feed_id))).expect("a source")
    }

    /// Registers `feed` on the aggregator at `aggregator` and has it publish
    /// `payload`, through the aggregator's own `plan` and `apply`.
    ///
    /// # Errors
    ///
    /// The aggregator's refusal code, or [`OUTSIDE_WINDOW`].
    pub fn publish(
        &mut self,
        aggregator: AccountId,
        feed: &aggregator_program::FeedAccount,
        payload: &[u8],
    ) -> Result<(), u32> {
        use aggregator_program::{feed_account_id, price_account_id};
        let feed_at = feed_account_id(&aggregator, &feed.feed_id);
        self.set_of(aggregator, feed_at, borsh::to_vec(feed).expect("encodes"));
        let accounts = vec![
            Self::meta_of(aggregator, feed_at),
            Self::meta_of(aggregator, price_account_id(&aggregator, &feed_at)),
        ];
        let instruction = aggregator_program::Instruction::SubmitPrice {
            registration: feed.clone(),
            payload: payload.to_vec(),
        };
        let input = PlanInput {
            self_account_id: aggregator,
            caller_account_id: None,
            accounts,
            instruction_data: borsh::to_vec(&instruction).expect("encodes"),
        };
        let plan =
            aggregator_program::try_plan(&input, instruction, &[0; 32]).map_err(|r| r.code())?;
        self.execute(aggregator, &input, &plan, |effect, pre| {
            let effect: aggregator_program::Effect =
                borsh::from_slice(effect).expect("an aggregator effect");
            aggregator_program::try_apply(effect, pre).map_err(|r| r.code())
        })
    }
}
