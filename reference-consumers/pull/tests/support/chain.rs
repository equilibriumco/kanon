//! A chain in miniature, for driving the consumer the way LEZ 0.4 does.
//!
//! Each transaction runs through LEZ's own executor (`lee_core`'s
//! `WholeExecution`), which is what the sequencer runs: it delivers the root
//! message, computes each delivery's sender and authorisation, admits public
//! accounts, and delivers the sync messages a handler sends, depth first.
//! Where the sequencer would load the guest, this calls [`handle`] natively.
//! The writes land only if every delivery succeeds and the chain's clock is
//! inside the transaction's timestamp window.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use lee_core::account::{AccountId, Actor, ActorState};
use lee_core::execution_state::{
    ExecutionEnvironment, ExecutionError, PublicExecutionContext, TransactionEntry, TransitionView,
    WholeExecution,
};
use lee_core::program::{ReceiveInput, Transition};
use lee_core::RootCall;
use reference_consumer_pull::{
    config_address, handle, order_address, trust_address, AuthorityCall, FeedTrust, Message,
    OrderAccount,
};

/// This program's account, in every test.
pub const PROGRAM: AccountId = AccountId::new([7; 32]);
/// The genesis authority of the build every administered chain runs.
pub const GENESIS: [u8; 32] = [0x61; 32];
/// The code a run answers when the chain's clock is outside the
/// transaction's window. Not one of the consumer's.
pub const OUTSIDE_WINDOW: u32 = u32::MAX;
/// The code a run answers when LEZ's executor refuses the transaction for a
/// reason of its own, such as an account nobody admitted.
pub const EXECUTOR: u32 = u32::MAX - 1;

#[derive(Default, Clone)]
pub struct Chain {
    states: BTreeMap<AccountId, Vec<u8>>,
    /// Accounts that exist without this program's state: every account that
    /// has signed a transaction, since signing bumps its nonce.
    existing: BTreeSet<AccountId>,
    pub now_ms: u64,
    /// The genesis key of the build this chain runs.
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
        assert_eq!(
            input.receiver.program_account_id, PROGRAM,
            "the consumer sends messages only to its own actors"
        );
        handle(input, &self.chain.genesis)
            .map(|response| response.into_transition(input.clone()))
            .map_err(|refusal| Failed::Refused(refusal.code()))
    }

    fn public_actor_state(&mut self, actor: Actor) -> Result<ActorState, Failed> {
        Ok(self.chain.state(&actor.account_id).into())
    }

    fn admits(&mut self, account_id: AccountId) -> Result<bool, Failed> {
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
        }
    }

    /// A chain at `now_ms` whose authority [`GENESIS`] established.
    #[must_use]
    pub fn administered(now_ms: u64) -> Self {
        let mut chain = Self::at(now_ms);
        chain
            .authority(GENESIS, AuthorityCall::EstablishAuthority)
            .expect("the genesis key establishes");
        chain
    }

    /// This program's state on `account`: empty if nothing was written.
    #[must_use]
    pub fn state(&self, account: &AccountId) -> Vec<u8> {
        self.states.get(account).cloned().unwrap_or_default()
    }

    /// Puts `data` in this program's state on `account`, as an earlier
    /// transaction would have.
    pub fn set(&mut self, account: AccountId, data: Vec<u8>) {
        self.states.insert(account, data);
    }

    /// This program's actor on `account`.
    #[must_use]
    pub const fn actor(account: AccountId) -> Actor {
        Actor::new(account, PROGRAM)
    }

    /// Sends `message` to this program's actor on `to`, signed by `signers`,
    /// declaring `actors` (and `to`) as the public actors it touches.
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
        let context = PublicExecutionContext::new(
            actors
                .iter()
                .copied()
                .chain([to])
                .map(Self::actor)
                .map(|actor| {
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
            to: Self::actor(to),
            message: borsh::to_vec(message).expect("a message encodes"),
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
        // The outcome names every declared account; only the actor states it
        // carries were written.
        for (account, data) in outcome.public.accounts {
            if let Some(state) = data.actor_states.get(&PROGRAM) {
                self.states.insert(account, state.clone().into_inner());
            }
        }
        Ok(())
    }

    /// An authority call, as `key`, through `key`'s own actor, `key` signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn authority(&mut self, key: [u8; 32], call: AuthorityCall) -> Result<(), u32> {
        let signer = AccountId::new(key);
        let mut actors = vec![config_address(&PROGRAM)];
        if let Some(feed_id) = call.feed_id() {
            actors.push(trust_address(&PROGRAM, feed_id));
        }
        self.send(signer, &Message::Authority(call), &[signer], &actors)
    }

    /// Registers `trust` as [`GENESIS`].
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn register(&mut self, trust: &FeedTrust) -> Result<(), u32> {
        self.authority(
            GENESIS,
            AuthorityCall::RegisterFeedTrust {
                trust: trust.clone(),
            },
        )
    }

    /// Opens `order` under `order_id`, its owner signing.
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn open(&mut self, order_id: [u8; 32], order: &OrderAccount) -> Result<(), u32> {
        let owner = AccountId::new(order.owner);
        self.send(
            owner,
            &Message::OpenOrder {
                order_id,
                feed_id: order.feed_id,
                base_asset: order.base_asset,
                quote_asset: order.quote_asset,
                decimals: order.decimals,
                max_age_ms: order.max_age_ms,
                limit_price_q64: order.limit_price_q64,
            },
            &[owner],
            &[
                trust_address(&PROGRAM, &order.feed_id),
                order_address(&PROGRAM, &order_id),
            ],
        )
    }

    /// Settles `order_id` with `payload`, as anyone may, declaring the order
    /// and its feed's trust.
    ///
    /// # Errors
    ///
    /// As [`Chain::send`].
    pub fn settle(&mut self, order_id: [u8; 32], payload: &[u8]) -> Result<(), u32> {
        let at = order_address(&PROGRAM, &order_id);
        let actors: Vec<AccountId> = borsh::from_slice::<OrderAccount>(&self.state(&at))
            .map(|order| vec![trust_address(&PROGRAM, &order.feed_id)])
            .unwrap_or_default();
        self.send(
            at,
            &Message::Settle {
                order_id,
                payload: payload.to_vec(),
            },
            &[],
            &actors,
        )
    }

    /// The trust stored for `feed_id`.
    #[must_use]
    pub fn trust(&self, feed_id: &[u8; 32]) -> FeedTrust {
        borsh::from_slice(&self.state(&trust_address(&PROGRAM, feed_id))).expect("a live trust")
    }

    /// The order stored under `order_id`.
    #[must_use]
    pub fn order(&self, order_id: &[u8; 32]) -> OrderAccount {
        borsh::from_slice(&self.state(&order_address(&PROGRAM, order_id))).expect("an order")
    }
}
