//! A chain in miniature holding two programs: this consumer and the aggregator
//! it reads.
//!
//! Each transaction runs through LEZ's own executor (`lee_core`'s
//! `WholeExecution`), which delivers the root message, computes each
//! delivery's sender and authorisation, admits public accounts, and delivers
//! the sync messages a handler sends, depth first -- including this
//! consumer's assertion to the aggregator. Where the sequencer would load a
//! guest, this calls the program's handler natively, by program account.
//!
//! State is keyed by account *and* program, as LEZ 0.4 keys it, so the price
//! account a settlement asks about is the aggregator's actor on it and nothing
//! this consumer could have written. The price is published by the
//! aggregator's real handler over a captured payload.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use lee_core::account::{AccountId, Actor, ActorState};
use lee_core::execution_state::{
    ExecutionEnvironment, ExecutionError, PublicExecutionContext, TransactionEntry, TransitionView,
    WholeExecution,
};
use lee_core::program::{ReceiveInput, Transition};
use lee_core::RootCall;
use reference_consumer_aggregator_read::{
    config_address, handle, order_address, price_account_address, source_address, AuthorityCall,
    Message, OrderAccount, PriceSource,
};

/// This consumer's program account.
pub const PROGRAM: AccountId = AccountId::new([7; 32]);
/// The aggregator it reads.
pub const AGGREGATOR: AccountId = AccountId::new([11; 32]);
/// Another aggregator deployment, which is a different program account.
pub const OTHER_AGGREGATOR: AccountId = AccountId::new([12; 32]);
/// This consumer's genesis authority in every administered chain.
pub const GENESIS: [u8; 32] = [0x61; 32];
/// What a run answers when the clock is outside the transaction's window.
pub const OUTSIDE_WINDOW: u32 = u32::MAX;
/// What a run answers when LEZ's executor refuses the transaction for a
/// reason of its own, such as an account nobody admitted.
pub const EXECUTOR: u32 = u32::MAX - 1;

#[derive(Default, Clone)]
pub struct Chain {
    states: BTreeMap<(AccountId, AccountId), Vec<u8>>,
    /// Accounts that exist without any program's state: every account that
    /// has signed a transaction, since signing bumps its nonce.
    existing: BTreeSet<AccountId>,
    pub now_ms: u64,
    /// The genesis key of the consumer build this chain runs.
    pub genesis: [u8; 32],
}

#[derive(Debug)]
enum Failed {
    Refused(u32),
    Executor(ExecutionError),
}

impl From<ExecutionError> for Failed {
    fn from(err: ExecutionError) -> Self {
        Self::Executor(err)
    }
}

struct Runtime<'chain> {
    chain: &'chain Chain,
    signers: BTreeSet<AccountId>,
}

impl ExecutionEnvironment for Runtime<'_> {
    type Error = Failed;

    fn handle_message(
        &mut self,
        input: &ReceiveInput,
        _view: &TransitionView<'_>,
    ) -> Result<Transition, Failed> {
        let program = input.receiver.program_account_id;
        let answer = if program == PROGRAM {
            handle(input, &self.chain.genesis).map_err(|refusal| refusal.code())
        } else if program == AGGREGATOR || program == OTHER_AGGREGATOR {
            aggregator_program::handle(input, &[0; 32]).map_err(|refusal| refusal.code())
        } else {
            panic!("no program is deployed at {program:?}")
        };
        answer
            .map(|response| response.into_transition(input.clone()))
            .map_err(Failed::Refused)
    }

    fn public_actor_state(&mut self, actor: Actor) -> Result<ActorState, Failed> {
        Ok(self
            .chain
            .state_of(&actor.program_account_id, &actor.account_id)
            .into())
    }

    fn admits(&mut self, account_id: AccountId) -> Result<bool, Failed> {
        Ok(self
            .chain
            .states
            .keys()
            .any(|(_, account)| *account == account_id)
            || self.chain.existing.contains(&account_id)
            || self.signers.contains(&account_id))
    }
}

impl Chain {
    #[must_use]
    pub fn at(now_ms: u64) -> Self {
        Self {
            states: BTreeMap::new(),
            existing: BTreeSet::new(),
            now_ms,
            genesis: GENESIS,
        }
    }

    #[must_use]
    pub fn administered(now_ms: u64) -> Self {
        let mut chain = Self::at(now_ms);
        chain
            .authority(GENESIS, AuthorityCall::EstablishAuthority)
            .expect("the genesis key establishes");
        chain
    }

    /// `program`'s state on `account`: empty if nothing was written.
    #[must_use]
    pub fn state_of(&self, program: &AccountId, account: &AccountId) -> Vec<u8> {
        self.states
            .get(&(*program, *account))
            .cloned()
            .unwrap_or_default()
    }

    /// This consumer's state on `account`.
    #[must_use]
    pub fn state(&self, account: &AccountId) -> Vec<u8> {
        self.state_of(&PROGRAM, account)
    }

    /// Puts `data` in `program`'s state on `account`, as an earlier
    /// transaction would have.
    pub fn set_of(&mut self, program: AccountId, account: AccountId, data: Vec<u8>) {
        self.states.insert((program, account), data);
    }

    /// Sends `message` to `to`, signed by `signers`, declaring exactly
    /// `actors` -- `to` included -- as the public actors it touches.
    ///
    /// # Errors
    ///
    /// The refusal's code, [`OUTSIDE_WINDOW`] or [`EXECUTOR`]; nothing is
    /// written.
    pub fn deliver(
        &mut self,
        to: Actor,
        message: &[u8],
        signers: &[AccountId],
        actors: &[Actor],
    ) -> Result<(), u32> {
        let context = PublicExecutionContext::new(
            actors.iter().copied().map(|actor| {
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
        let root = RootCall {
            to,
            message: message.to_vec(),
        };
        let mut runtime = Runtime {
            chain: self,
            signers: signers.iter().copied().collect(),
        };
        let outcome = WholeExecution::new(
            context,
            TransactionEntry::Sync(root),
            // What LEZ's own public path passes: no claims, and no fee
            // transfer inside the engine (the sequencer settles fees outside).
            Vec::new(),
            None,
            &[],
        )
        .expect("the executor starts")
        .execute(&mut runtime);
        self.existing.extend(signers.iter().copied());
        let outcome = outcome.map_err(|failed| match failed {
            Failed::Refused(code) => code,
            Failed::Executor(err) => {
                eprintln!("executor refused: {err}");
                EXECUTOR
            }
        })?;
        if !outcome.public.validity.timestamps.is_valid_for(self.now_ms) {
            return Err(OUTSIDE_WINDOW);
        }
        for (account, data) in outcome.public.accounts {
            for (program, state) in data.actor_states {
                self.states.insert((program, account), state.into_inner());
            }
        }
        Ok(())
    }

    /// Sends `message` to this consumer's actor on `to`, declaring this
    /// consumer's actors on `ours` and `others` as given.
    ///
    /// # Errors
    ///
    /// As [`Chain::deliver`].
    pub fn send(
        &mut self,
        to: AccountId,
        message: &Message,
        signers: &[AccountId],
        ours: &[AccountId],
        others: &[Actor],
    ) -> Result<(), u32> {
        let mut actors: Vec<Actor> = ours
            .iter()
            .copied()
            .chain([to])
            .map(|account| Actor::new(account, PROGRAM))
            .collect();
        actors.extend_from_slice(others);
        self.deliver(
            Actor::new(to, PROGRAM),
            &borsh::to_vec(message).expect("a message encodes"),
            signers,
            &actors,
        )
    }

    /// An authority call, as `key`, through `key`'s own actor, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::deliver`].
    pub fn authority(&mut self, key: [u8; 32], call: AuthorityCall) -> Result<(), u32> {
        let signer = AccountId::new(key);
        let mut ours = vec![config_address(&PROGRAM)];
        if let Some(feed_id) = call.feed_id() {
            ours.push(source_address(&PROGRAM, feed_id));
        }
        self.send(signer, &Message::Authority(call), &[signer], &ours, &[])
    }

    /// # Errors
    ///
    /// As [`Chain::deliver`].
    pub fn register(&mut self, source: &PriceSource) -> Result<(), u32> {
        self.authority(
            GENESIS,
            AuthorityCall::RegisterPriceSource {
                source: source.clone(),
            },
        )
    }

    /// # Errors
    ///
    /// As [`Chain::deliver`].
    pub fn open(&mut self, order_id: [u8; 32], order: &OrderAccount) -> Result<(), u32> {
        let owner = AccountId::new(order.owner);
        self.send(
            owner,
            &Message::OpenOrder {
                order_id,
                feed_id: order.feed_id,
                base_asset: order.base_asset,
                quote_asset: order.quote_asset,
                max_age_ms: order.max_age_ms,
                limit_price_q64: order.limit_price_q64,
            },
            &[owner],
            &[
                source_address(&PROGRAM, &order.feed_id),
                order_address(&PROGRAM, &order_id),
            ],
            &[],
        )
    }

    /// The actors a settlement of `order_id` touches, as a client reads them
    /// from the chain: the order, its feed's source, and the source's
    /// aggregator's actor on the feed's price account.
    #[must_use]
    pub fn settle_actors(&self, order_id: &[u8; 32]) -> Vec<Actor> {
        let at = order_address(&PROGRAM, order_id);
        let mut actors = vec![Actor::new(at, PROGRAM)];
        if let Ok(order) = borsh::from_slice::<OrderAccount>(&self.state(&at)) {
            let source_at = source_address(&PROGRAM, &order.feed_id);
            actors.push(Actor::new(source_at, PROGRAM));
            if let Ok(source) = borsh::from_slice::<PriceSource>(&self.state(&source_at)) {
                actors.push(Actor::new(
                    price_account_address(&source.aggregator, &order.feed_id),
                    source.aggregator,
                ));
            }
        }
        actors
    }

    /// Settles `order_id`, as anyone may.
    ///
    /// # Errors
    ///
    /// As [`Chain::deliver`].
    pub fn settle(&mut self, order_id: [u8; 32]) -> Result<(), u32> {
        let actors = self.settle_actors(&order_id);
        self.deliver(
            Actor::new(order_address(&PROGRAM, &order_id), PROGRAM),
            &borsh::to_vec(&Message::Settle { order_id }).expect("encodes"),
            &[],
            &actors,
        )
    }

    #[must_use]
    pub fn order(&self, order_id: &[u8; 32]) -> OrderAccount {
        borsh::from_slice(&self.state(&order_address(&PROGRAM, order_id))).expect("an order")
    }

    #[must_use]
    pub fn source(&self, feed_id: &[u8; 32]) -> PriceSource {
        borsh::from_slice(&self.state(&source_address(&PROGRAM, feed_id))).expect("a source")
    }

    /// Registers `feed` on the aggregator at `aggregator` and has it publish
    /// `payload`, through the aggregator's own handler.
    ///
    /// # Errors
    ///
    /// The aggregator's refusal code, or as [`Chain::deliver`].
    pub fn publish(
        &mut self,
        aggregator: AccountId,
        feed: &aggregator_program::FeedAccount,
        payload: &[u8],
    ) -> Result<(), u32> {
        use aggregator_program::{feed_account_id, price_account_id};
        let feed_at = feed_account_id(&aggregator, &feed.feed_id);
        self.set_of(aggregator, feed_at, borsh::to_vec(feed).expect("encodes"));
        let to = Actor::new(feed_at, aggregator);
        self.deliver(
            to,
            &borsh::to_vec(&aggregator_program::Message::SubmitPrice {
                payload: payload.to_vec(),
            })
            .expect("encodes"),
            &[],
            &[
                to,
                Actor::new(price_account_id(&aggregator, &feed_at), aggregator),
            ],
        )
    }
}
