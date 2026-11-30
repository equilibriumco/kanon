//! A chain in miniature, for driving the aggregator the way LEZ 0.4 does.
//!
//! Each transaction runs through LEZ's own executor (`lee_core`'s
//! `WholeExecution`), which is what the sequencer runs: it delivers the root
//! message, computes each delivery's sender and authorisation, admits public
//! accounts, and delivers the sync messages a handler sends, depth first.
//! Where the sequencer would load a guest, this calls [`handle`] natively. The
//! writes land only if every delivery succeeds and the chain's clock is inside
//! the transaction's timestamp window, since a failed transaction changes
//! nothing.
//!
//! What it does not model is the zkVM, fees, and every other program's state:
//! the aggregator only ever reads and writes its own.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use aggregator_program::address::{admin_config_id, feed_account_id, price_account_id};
use aggregator_program::{handle, AdminCall, FeedAccount, Message};
use lee_core::account::{AccountId, Actor, ActorState};
use lee_core::execution_state::{
    ExecutionEnvironment, ExecutionError, PublicExecutionContext, TransactionEntry, TransitionView,
    WholeExecution,
};
use lee_core::program::{ProgramEvent, ReceiveInput, Transition};
use lee_core::RootCall;

/// This program's account, in every test.
pub const PROGRAM: AccountId = AccountId::new([7; 32]);

/// The code a run answers when the chain's clock is outside the transaction's
/// timestamp window. Not one of the aggregator's: the chain refuses the
/// transaction after every handler has run.
pub const OUTSIDE_WINDOW: u32 = u32::MAX;

/// The code a run answers when LEZ's executor refuses the transaction for a
/// reason of its own, such as an account nobody admitted.
pub const EXECUTOR: u32 = u32::MAX - 1;

/// The genesis admin key of the build every administered chain runs.
pub const GENESIS: [u8; 32] = [0xAD; 32];

/// Another program on the chain: it sends, as a sync message, whatever its
/// root message says to whichever actor it names. It stands for any program
/// a key-holder might sign a transaction for -- what that program may then do
/// with the key's authority is what the tests that use it check.
pub const FORWARDER: AccountId = AccountId::new([0xF0; 32]);

/// The aggregator's state on each account, and the chain's clock.
#[derive(Default, Clone)]
pub struct Chain {
    states: BTreeMap<AccountId, Vec<u8>>,
    /// Accounts that exist on chain without this program's state: every
    /// account that has signed a transaction, since signing bumps its nonce.
    existing: BTreeSet<AccountId>,
    pub now_ms: u64,
    /// The genesis key of the build this chain runs.
    pub genesis: [u8; 32],
    /// What the last delivery emitted, in emission order: nothing if it was
    /// refused, as LEZ keeps a failed transaction's events from its readers.
    pub events: Vec<(Actor, ProgramEvent)>,
}

/// Why a transaction failed, as the executor reports it.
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

/// The aggregator, as the executor's program runtime.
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
        if input.receiver.program_account_id == FORWARDER {
            let (to, message): (Actor, Vec<u8>) =
                borsh::from_slice(&input.message).expect("an actor and the bytes to send it");
            let forward = lee_core::program::SyncMessage {
                to,
                message,
                pda_seeds: BTreeSet::new(),
                grants: BTreeSet::new(),
            };
            return Ok(lee_core::program::Response::keep_state()
                .send(forward)
                .into_transition(input.clone()));
        }
        assert_eq!(
            input.receiver.program_account_id, PROGRAM,
            "the aggregator sends messages only to its own actors"
        );
        handle(input, &self.chain.genesis)
            .map(|response| response.into_transition(input.clone()))
            .map_err(|refusal| Failed::Refused(refusal.code()))
    }

    fn public_actor_state(&mut self, actor: Actor) -> Result<ActorState, Failed> {
        Ok(self.chain.state(&actor.account_id).into())
    }

    fn admits(&mut self, account_id: AccountId) -> Result<bool, Failed> {
        // What the sequencer admits: an account that exists, or one the
        // transaction gives evidence for, which its signers are.
        Ok(self.chain.states.contains_key(&account_id)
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
            events: Vec::new(),
        }
    }

    /// The aggregator's state on `account`: empty if nothing was written.
    #[must_use]
    pub fn state(&self, account: &AccountId) -> Vec<u8> {
        self.states.get(account).cloned().unwrap_or_default()
    }

    /// Puts `data` in the aggregator's state on `account`, as an earlier
    /// transaction would have.
    pub fn set(&mut self, account: AccountId, data: Vec<u8>) {
        self.states.insert(account, data);
    }

    /// The aggregator's actor on `account`.
    #[must_use]
    pub const fn actor(account: AccountId) -> Actor {
        Actor::new(account, PROGRAM)
    }

    /// Sends `message` to `to`, signed by `signers`, declaring `actors` as the
    /// public actors the transaction touches.
    ///
    /// # Errors
    ///
    /// The refusal's code, [`OUTSIDE_WINDOW`] or [`EXECUTOR`]; nothing is
    /// written.
    pub fn send(
        &mut self,
        to: AccountId,
        message: &Message,
        signers: &[AccountId],
        actors: &[AccountId],
    ) -> Result<(), u32> {
        let actors: Vec<Actor> = actors
            .iter()
            .copied()
            .chain([to])
            .map(Self::actor)
            .collect();
        self.deliver(Self::actor(to), message, signers, &actors)
    }

    /// Sends `message` to `to`, signed by `signers`, declaring exactly
    /// `actors` -- which must include `to` -- as the public actors the
    /// transaction touches.
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn deliver(
        &mut self,
        to: Actor,
        message: &Message,
        signers: &[AccountId],
        actors: &[Actor],
    ) -> Result<(), u32> {
        self.deliver_bytes(
            to,
            &borsh::to_vec(message).expect("a message encodes"),
            signers,
            actors,
        )
    }

    /// [`Chain::deliver`] with the root message already encoded, for a
    /// program other than the aggregator.
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn deliver_bytes(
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
        // A failed transaction is still included, and still bumps its
        // signers' nonces, so they exist either way.
        self.existing.extend(signers.iter().copied());
        self.events.clear();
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
        self.events = outcome.public.events;
        // The outcome names every declared account; only the actor states it
        // carries were written, as LEZ merges a projection into an account.
        for (account, data) in outcome.public.accounts {
            if let Some(state) = data.actor_states.get(&PROGRAM) {
                self.states.insert(account, state.clone().into_inner());
            }
        }
        Ok(())
    }

    /// Submits `payload` to `feed_id`'s feed, as anyone may.
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn submit(&mut self, feed_id: &[u8; 32], payload: &[u8]) -> Result<(), u32> {
        let feed = feed_account_id(&PROGRAM, feed_id);
        self.send(
            feed,
            &Message::SubmitPrice {
                payload: payload.to_vec(),
            },
            &[],
            &[price_account_id(&PROGRAM, &feed)],
        )
    }

    /// Runs `call` as `key`, through `key`'s own actor, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn admin(&mut self, key: [u8; 32], call: AdminCall) -> Result<(), u32> {
        let signer = AccountId::new(key);
        let mut actors = vec![admin_config_id(&PROGRAM)];
        if let Some(feed_id) = call.feed_id() {
            let feed = feed_account_id(&PROGRAM, feed_id);
            actors.extend([feed, price_account_id(&PROGRAM, &feed)]);
        }
        self.send(signer, &Message::Admin(call), &[signer], &actors)
    }

    /// A chain at `now_ms` whose authority [`GENESIS`] established.
    #[must_use]
    pub fn administered(now_ms: u64) -> Self {
        let mut chain = Self::at(now_ms);
        chain
            .admin(GENESIS, AdminCall::InitialiseAdmin)
            .expect("the genesis key initialises");
        chain
    }

    /// Registers `feed`, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn register(&mut self, key: [u8; 32], feed: &FeedAccount) -> Result<(), u32> {
        self.admin(
            key,
            AdminCall::RegisterFeed {
                feed_id: feed.feed_id,
                base_asset: feed.base_asset,
                quote_asset: feed.quote_asset,
                decimals: feed.decimals,
                max_age_ms: feed.max_age_ms,
                signers: feed.signers.clone(),
                threshold: feed.threshold,
            },
        )
    }

    /// The feed stored at `feed_id`'s account.
    #[must_use]
    pub fn feed(&self, feed_id: &[u8; 32]) -> FeedAccount {
        borsh::from_slice(&self.state(&feed_account_id(&PROGRAM, feed_id))).expect("a live feed")
    }
}
