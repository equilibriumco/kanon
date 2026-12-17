//! A chain in miniature holding two programs: the sample and the aggregator
//! its push half reads.
//!
//! Each transaction runs through LEZ's own executor (`lee_core`'s
//! `WholeExecution`), which delivers the root message, computes each
//! delivery's sender and authorisation, admits public accounts, and delivers
//! the sync messages a handler sends, depth first. Where the sequencer would
//! load a guest, this calls the program's handler natively. State is keyed by
//! account and program, as LEZ 0.4 keys it. As the reference consumers'
//! harnesses, of which this is a copy for a program of its own.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use lee_core::account::{AccountId, Actor, ActorState};
use lee_core::execution_state::{
    ExecutionEnvironment, ExecutionError, PublicExecutionContext, TransactionEntry, TransitionView,
    WholeExecution,
};
use lee_core::program::{ReceiveInput, Transition};
use lee_core::RootCall;

/// The sample's program account.
pub const SAMPLE: AccountId = AccountId::new([7; 32]);
/// The aggregator its push half reads.
pub const AGGREGATOR: AccountId = AccountId::new([11; 32]);
/// The pull half's genesis authority in every chain.
pub const PULL_GENESIS: [u8; 32] = [0x61; 32];
/// The push half's, a different key.
pub const PUSH_GENESIS: [u8; 32] = [0x62; 32];
/// What a run answers when the clock is outside the transaction's window.
pub const OUTSIDE_WINDOW: u32 = u32::MAX;
/// What a run answers when LEZ's executor refuses the transaction for a
/// reason of its own, such as an account nobody admitted.
pub const EXECUTOR: u32 = u32::MAX - 1;

#[derive(Default, Clone)]
pub struct Chain {
    states: BTreeMap<(AccountId, AccountId), Vec<u8>>,
    existing: BTreeSet<AccountId>,
    pub now_ms: u64,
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
        let answer = if program == SAMPLE {
            kanon_feeds_sample::handle(input, &PULL_GENESIS, &PUSH_GENESIS)
        } else if program == AGGREGATOR {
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
            now_ms,
            ..Self::default()
        }
    }

    /// `program`'s state on `account`: empty if nothing was written.
    #[must_use]
    pub fn state_of(&self, program: &AccountId, account: &AccountId) -> Vec<u8> {
        self.states
            .get(&(*program, *account))
            .cloned()
            .unwrap_or_default()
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

    /// Registers `feed` on the aggregator and has it publish `payload`,
    /// through the aggregator's own handler.
    ///
    /// # Errors
    ///
    /// The aggregator's refusal code, or as [`Chain::deliver`].
    pub fn publish(
        &mut self,
        feed: &aggregator_program::FeedAccount,
        payload: &[u8],
    ) -> Result<(), u32> {
        use aggregator_program::{feed_account_id, price_account_id};
        let feed_at = feed_account_id(&AGGREGATOR, &feed.feed_id);
        self.set_of(AGGREGATOR, feed_at, borsh::to_vec(feed).expect("encodes"));
        let to = Actor::new(feed_at, AGGREGATOR);
        self.deliver(
            to,
            &borsh::to_vec(&aggregator_program::Message::SubmitPrice {
                payload: payload.to_vec(),
            })
            .expect("encodes"),
            &[],
            &[
                to,
                Actor::new(price_account_id(&AGGREGATOR, &feed_at), AGGREGATOR),
            ],
        )
    }
}
