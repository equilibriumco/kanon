//! Kanon's push mode for any LEZ 0.4 program (U5).
//!
//! A program that depends on this crate gets what the aggregator-read
//! reference consumer has, without writing it: an authority established by
//! the build's genesis key and moved by nomination and acceptance, a price
//! source per feed (which aggregator deployment, which pair, how old a price
//! may be) registered, re-pointed and retired behind it, and a read of the
//! price that aggregator published.
//!
//! # Hooking a program in
//!
//! **1. Route.** The first thing the program's handler does:
//!
//! ```ignore
//! match kanon_feeds_push::route(input, &PUSH_GENESIS) {
//!     Routed::NotOurs => {}
//!     Routed::Done(done) => return done,
//!     Routed::Asserted(asserted) => { /* the price is at least asserted?.at_least_q64 */ }
//! }
//! ```
//!
//! This crate's messages start with [`TAG`], so the program's own pass
//! through untouched. It can be hooked in beside `kanon-feeds-pull`; the two
//! tags, the two sets of accounts and the two code blocks are distinct.
//!
//! **2. Ask for a price.** An actor of the program sends [`read`] to the
//! feed's source actor, naming the pair it means and the least price it will
//! accept. The source holds the pair to its registration, has the aggregator's
//! price account assert that it holds a RedStone price for that pair, at or
//! above the bound and within the source's window, and sends [`Asserted`] back
//! to the asking actor with the program's own `reply` bytes.
//!
//! **3. Declare the actors.** A transaction that reads a price declares the
//! feed's source actor, [`source_actor`], and the aggregator's price account,
//! [`price_actor`], beside its own.
//!
//! On LEZ 0.4 one program cannot read another's state, so a push read is an
//! assertion and not a value: the aggregator refuses the transaction unless
//! its published price satisfies the bound, which is the same read the
//! aggregator-read reference consumer makes (ADR M5-00:02, decision 9).
//!
//! # Where the logic is
//!
//! The authority, the source and the codes are the aggregator-read reference
//! consumer's (`reference-consumer-aggregator-read`), reused.
#![forbid(unsafe_code)]

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use lee_core::account::{AccountId, Actor};
use lee_core::program::{ReceiveInput, Response, SyncMessage};
use std::collections::BTreeSet;

pub use reference_consumer_aggregator_read::{
    authority, config_address, config_seed, price_account_address, source, source_address,
    source_seed, AssertPrice, AuthorityCall, AuthorityError, ConfigAccount, PriceSource,
    SourceCall, SourceError, SourceState, ASSERT_PRICE, RETIRED,
};

/// The first eight bytes of every message this crate sends or accepts:
/// `sha256("kanon::feeds::push")[..8]`.
pub const TAG: [u8; 8] = [0x55, 0x7f, 0x16, 0x4c, 0xc4, 0xa7, 0x00, 0xf5];

/// Everything this crate's half of a program accepts, after [`TAG`].
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Message {
    /// An operation the authority gates, or one that moves it.
    ///
    /// To the program's actor on the signer's own account, as the
    /// transaction's own message, which the signer authorises by signing.
    Authority(AuthorityCall),
    /// Internal: the signer's actor asks the config to check the authority and
    /// carry the call out.
    Governed(AuthorityCall),
    /// Internal: the config, having checked the authority, changes a feed's
    /// source.
    Source(SourceCall),
    /// An actor of this program asks a feed's source for its price.
    Read(Request),
    /// The source's answer, to the actor that asked.
    Asserted(Asserted),
}

/// What an actor asks a feed's source.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Request {
    /// The feed, which is also where its source lives.
    pub feed_id: [u8; 32],
    /// The base asset the program means to price, held to the source's.
    pub base_asset: [u8; 32],
    /// The quote asset the program means to price.
    pub quote_asset: [u8; 32],
    /// The least price, on RFP-019's `Q64.64` scale, the program accepts.
    pub at_least_q64: u128,
    /// The asking program's own bytes, returned unread in [`Asserted::reply`].
    pub reply: Vec<u8>,
}

/// A bound the aggregator asserted, as the asking actor receives it.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Asserted {
    /// The feed whose source asked.
    pub feed_id: [u8; 32],
    /// The pair asserted, the source's and the request's both.
    pub base_asset: [u8; 32],
    pub quote_asset: [u8; 32],
    /// The published price is at least this.
    pub at_least_q64: u128,
    /// And no older than this, which the transaction's window is bound to.
    pub max_age_ms: u64,
    /// The aggregator deployment that asserted it.
    pub aggregator: AccountId,
    /// The request's `reply`.
    pub reply: Vec<u8>,
}

/// A message this crate's half refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// Tagged as this crate's, and not one of its messages.
    Undecodable,
    /// An authority call sent by a program rather than by the transaction.
    NotFromTheTransaction,
    /// A governed call anywhere but the config, or from another program.
    NotAGovernedCall,
    /// A source change from anything but the config.
    NotFromConfig,
    /// A read from another program's actor.
    NotFromThisProgram,
    /// A read delivered anywhere but the feed's source.
    NotItsSource,
    /// An [`Asserted`] from anything but the source of the feed it names.
    NotFromItsSource,
    /// A read for another pair than the one the source registered.
    PairMismatch,
}

impl RouteError {
    /// Codes in the 2300 block: neither reference consumer's, nor the pull
    /// half's, so a program with both halves can tell which refused.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Undecodable => 2301,
            Self::NotFromTheTransaction => 2302,
            Self::NotAGovernedCall => 2303,
            Self::NotFromConfig => 2304,
            Self::NotFromThisProgram => 2305,
            Self::NotItsSource => 2306,
            Self::NotFromItsSource => 2307,
            Self::PairMismatch => 2308,
        }
    }
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Undecodable => "the message carries Kanon's push tag and is not one of its messages",
            Self::NotFromTheTransaction => {
                "an authority call is accepted only as the signed transaction's own message"
            }
            Self::NotAGovernedCall => {
                "an authority call is carried out only by this program's config, at this program's request"
            }
            Self::NotFromConfig => "only this program's config changes a feed's source",
            Self::NotFromThisProgram => "only this program's own actors read through its sources",
            Self::NotItsSource => "a read is asked of the source of the feed it names",
            Self::NotFromItsSource => "only the source of the feed it names answers a read",
            Self::PairMismatch => "the read names another pair than the source registered",
        })
    }
}

/// Why this crate's half refused a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Route(RouteError),
    Authority(AuthorityError),
    Source(SourceError),
}

impl Refusal {
    /// The cause's stable code.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Route(err) => err.code(),
            Self::Authority(err) => err.code(),
            Self::Source(err) => err.code(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Route(err) => write!(f, "{err}"),
            Self::Authority(err) => write!(f, "{err}"),
            Self::Source(err) => write!(f, "{err}"),
        }
    }
}

impl From<RouteError> for Refusal {
    fn from(err: RouteError) -> Self {
        Self::Route(err)
    }
}
impl From<AuthorityError> for Refusal {
    fn from(err: AuthorityError) -> Self {
        Self::Authority(err)
    }
}
impl From<SourceError> for Refusal {
    fn from(err: SourceError) -> Self {
        Self::Source(err)
    }
}

/// What [`route`] made of a delivery.
pub enum Routed {
    /// Not this crate's: the program handles it.
    NotOurs,
    /// This crate's, handled: the program returns it as it is.
    Done(Result<Response, Refusal>),
    /// An asserted bound, for the program to act on, checked to come from the
    /// source of the feed it names.
    Asserted(Result<Asserted, Refusal>),
}

/// `message`, as this crate sends it: [`TAG`], then borsh.
///
/// # Panics
///
/// Never: borsh writing to a `Vec` cannot fail.
#[must_use]
pub fn encode(message: &Message) -> Vec<u8> {
    let mut bytes = TAG.to_vec();
    borsh::to_writer(&mut bytes, message).expect("borsh writes to a Vec");
    bytes
}

fn sync(to: Actor, message: &Message) -> SyncMessage {
    SyncMessage {
        to,
        message: encode(message),
        pda_seeds: BTreeSet::new(),
    }
}

/// The source actor of `feed_id` in `program`, which a transaction reading
/// that feed declares.
#[must_use]
pub fn source_actor(program: &AccountId, feed_id: &[u8; 32]) -> Actor {
    Actor::new(source_address(program, feed_id), *program)
}

/// The config actor of `program`, which every authority call declares.
#[must_use]
pub fn config_actor(program: &AccountId) -> Actor {
    Actor::new(config_address(program), *program)
}

/// The aggregator's price account for `feed_id`, which a transaction reading
/// that feed declares too: the aggregator's actor on it.
#[must_use]
pub fn price_actor(aggregator: &AccountId, feed_id: &[u8; 32]) -> Actor {
    Actor::new(price_account_address(aggregator, feed_id), *aggregator)
}

/// The message an actor of `program` sends to read `request`'s price. The
/// answer comes back to that actor as [`Routed::Asserted`].
#[must_use]
pub fn read(program: &AccountId, request: Request) -> SyncMessage {
    let feed_id = request.feed_id;
    sync(source_actor(program, &feed_id), &Message::Read(request))
        .with_pda_seeds([source_seed(&feed_id)])
}

/// The bytes of an authority call, for a transaction's root message to the
/// program's actor on the signer's own account.
#[must_use]
pub fn authority_call(call: AuthorityCall) -> Vec<u8> {
    encode(&Message::Authority(call))
}

/// Handles `input` if it is this crate's.
///
/// `genesis` is the build's genesis authority for the push half: the only key
/// that may establish it.
#[must_use]
pub fn route(input: &ReceiveInput, genesis: &[u8; 32]) -> Routed {
    let Some(body) = input.message.strip_prefix(&TAG) else {
        return Routed::NotOurs;
    };
    let Ok(message) = Message::try_from_slice(body) else {
        return Routed::Done(Err(RouteError::Undecodable.into()));
    };
    let program = input.receiver.program_account_id;
    match message {
        Message::Authority(call) => Routed::Done(authority_root(input, call)),
        Message::Governed(call) => Routed::Done(governed(input, call, genesis)),
        Message::Source(call) => Routed::Done(if input.from == Some(config_actor(&program)) {
            change_source(input, call)
        } else {
            Err(RouteError::NotFromConfig.into())
        }),
        Message::Read(request) => Routed::Done(read_at_source(input, &request)),
        Message::Asserted(asserted) => Routed::Asserted(
            if input.from == Some(source_actor(&program, &asserted.feed_id)) {
                Ok(asserted)
            } else {
                Err(RouteError::NotFromItsSource.into())
            },
        ),
    }
}

/// The signer's actor passes an authority call to the config.
fn authority_root(input: &ReceiveInput, call: AuthorityCall) -> Result<Response, Refusal> {
    if input.from.is_some() {
        return Err(RouteError::NotFromTheTransaction.into());
    }
    if !input.is_authorized {
        return Err(AuthorityError::NotSigned.into());
    }
    let program = input.receiver.program_account_id;
    Ok(Response::keep_state().send(
        sync(config_actor(&program), &Message::Governed(call)).with_pda_seeds([config_seed()]),
    ))
}

/// The config checks the authority, then changes itself or a feed's source:
/// the aggregator-read reference consumer's rules, unchanged.
fn governed(
    input: &ReceiveInput,
    call: AuthorityCall,
    genesis: &[u8; 32],
) -> Result<Response, Refusal> {
    let program = input.receiver.program_account_id;
    let by = match input.from {
        Some(from)
            if from.program_account_id == program
                && input.receiver.account_id == config_address(&program) =>
        {
            *from.account_id.value()
        }
        _ => return Err(RouteError::NotAGovernedCall.into()),
    };
    let state = |config: &ConfigAccount| {
        Response::set_state(borsh::to_vec(config).expect("a config is fixed-size and encodes"))
    };

    let change = match call {
        AuthorityCall::EstablishAuthority => {
            if *genesis == [0u8; 32] {
                return Err(AuthorityError::NoGenesisAuthority.into());
            }
            if by != *genesis {
                return Err(AuthorityError::NotGenesisKey.into());
            }
            return Ok(state(&authority::establish(&input.pre_state, genesis)?));
        }
        AuthorityCall::NominateAuthority { nominee } => {
            if nominee == [0u8; 32] {
                return Err(AuthorityError::NomineeIsZero.into());
            }
            let stored = authority::stored(&input.pre_state)?;
            return Ok(state(&authority::nominate(&stored, &by, nominee)?));
        }
        AuthorityCall::AcceptAuthority => {
            let stored = authority::stored(&input.pre_state)?;
            return Ok(state(&authority::accept(&stored, &by)?));
        }
        AuthorityCall::RegisterPriceSource { source } => {
            authority::authorise(&authority::stored(&input.pre_state)?, &by)?;
            source::check(&source)?;
            SourceCall::Register(source)
        }
        AuthorityCall::UpdateAggregator {
            feed_id,
            aggregator,
        } => {
            authority::authorise(&authority::stored(&input.pre_state)?, &by)?;
            if *aggregator.value() == [0u8; 32] {
                return Err(SourceError::AggregatorIsZero.into());
            }
            SourceCall::Follow {
                feed_id,
                aggregator,
            }
        }
        AuthorityCall::DeregisterPriceSource { feed_id } => {
            authority::authorise(&authority::stored(&input.pre_state)?, &by)?;
            SourceCall::Retire { feed_id }
        }
    };

    let feed_id = change.feed_id();
    Ok(Response::keep_state().send(
        sync(source_actor(&program, &feed_id), &Message::Source(change))
            .with_pda_seeds([source_seed(&feed_id)]),
    ))
}

/// The source actor changes itself, at the config's request.
fn change_source(input: &ReceiveInput, call: SourceCall) -> Result<Response, Refusal> {
    let state = |source: &PriceSource| {
        Response::set_state(borsh::to_vec(source).expect("a source is fixed-size and encodes"))
    };
    match call {
        SourceCall::Register(new) => match SourceState::read(&input.pre_state)? {
            SourceState::Unregistered | SourceState::Retired => Ok(state(&new)),
            SourceState::Registered(_) => Err(SourceError::AlreadyRegistered.into()),
        },
        SourceCall::Follow {
            feed_id,
            aggregator,
        } => {
            let stored = source::live(&input.pre_state, &feed_id)?;
            Ok(state(&PriceSource {
                aggregator,
                ..stored
            }))
        }
        SourceCall::Retire { feed_id } => {
            source::live(&input.pre_state, &feed_id)?;
            Ok(Response::set_state(RETIRED.to_vec()))
        }
    }
}

/// The source has the aggregator assert the bound for its registered pair and
/// window, then answers the actor that asked. If the aggregator refuses, the
/// whole transaction does, answer included.
fn read_at_source(input: &ReceiveInput, request: &Request) -> Result<Response, Refusal> {
    let program = input.receiver.program_account_id;
    let Some(from) = input.from.filter(|from| from.program_account_id == program) else {
        return Err(RouteError::NotFromThisProgram.into());
    };
    if input.receiver.account_id != source_address(&program, &request.feed_id) {
        return Err(RouteError::NotItsSource.into());
    }
    let registered = source::live(&input.pre_state, &request.feed_id)?;
    // The program's pair against the source's: two records written by
    // different parties. The aggregator then holds the source's pair to what
    // it published.
    if registered.base_asset != request.base_asset || registered.quote_asset != request.quote_asset
    {
        return Err(RouteError::PairMismatch.into());
    }
    Ok(Response::keep_state()
        .send_sync(
            price_actor(&registered.aggregator, &request.feed_id),
            &AssertPrice {
                variant: ASSERT_PRICE,
                base_asset: registered.base_asset,
                quote_asset: registered.quote_asset,
                at_least_q64: request.at_least_q64,
                max_age_ms: registered.max_age_ms,
            },
        )
        .send(sync(
            from,
            &Message::Asserted(Asserted {
                feed_id: request.feed_id,
                base_asset: registered.base_asset,
                quote_asset: registered.quote_asset,
                at_least_q64: request.at_least_q64,
                max_age_ms: registered.max_age_ms,
                aggregator: registered.aggregator,
                reply: request.reply.clone(),
            }),
        )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest as _;

    const PROGRAM: AccountId = AccountId::new([7; 32]);
    const KEY: AccountId = AccountId::new([0x61; 32]);

    /// A delivery of `message` to `to`, from `from`.
    fn input(to: Actor, from: Option<Actor>, message: Vec<u8>) -> ReceiveInput {
        ReceiveInput {
            receiver: to,
            from,
            is_authorized: from.is_none(),
            pre_state: Vec::new().into(),
            message,
        }
    }

    fn code(routed: &Routed) -> Option<u32> {
        match routed {
            Routed::Done(Err(refusal)) => Some(refusal.code()),
            _ => None,
        }
    }

    #[test]
    fn a_build_without_a_genesis_key_can_establish_no_authority() {
        let governed = input(
            config_actor(&PROGRAM),
            Some(Actor::new(KEY, PROGRAM)),
            encode(&Message::Governed(AuthorityCall::EstablishAuthority)),
        );
        assert_eq!(code(&route(&governed, &[0; 32])), Some(1205));
        assert!(matches!(route(&governed, KEY.value()), Routed::Done(Ok(_))));
    }

    #[test]
    fn a_governed_call_from_another_program_is_refused() {
        let foreign = Actor::new(KEY, AccountId::new([9; 32]));
        let governed = input(
            config_actor(&PROGRAM),
            Some(foreign),
            encode(&Message::Governed(AuthorityCall::EstablishAuthority)),
        );
        assert_eq!(code(&route(&governed, KEY.value())), Some(2303));
    }

    #[test]
    fn a_registration_change_from_anything_but_the_config_is_refused() {
        let change = input(
            Actor::new(AccountId::new([1; 32]), PROGRAM),
            Some(Actor::new(KEY, PROGRAM)),
            encode(&Message::Source(SourceCall::Retire { feed_id: [1; 32] })),
        );
        assert_eq!(code(&route(&change, KEY.value())), Some(2304));
    }

    #[test]
    fn an_authority_call_from_another_program_is_refused() {
        let from_program = input(
            Actor::new(KEY, PROGRAM),
            Some(Actor::new(AccountId::new([3; 32]), PROGRAM)),
            encode(&Message::Authority(AuthorityCall::EstablishAuthority)),
        );
        assert_eq!(code(&route(&from_program, KEY.value())), Some(2302));
    }

    #[test]
    fn tagged_bytes_that_are_no_message_are_refused_and_untagged_ones_pass() {
        let mut garbage = TAG.to_vec();
        garbage.push(0xff);
        let tagged = input(Actor::new(KEY, PROGRAM), None, garbage);
        assert_eq!(code(&route(&tagged, KEY.value())), Some(2301));
        let untagged = input(Actor::new(KEY, PROGRAM), None, vec![0, 1, 2]);
        assert!(matches!(route(&untagged, KEY.value()), Routed::NotOurs));
    }

    #[test]
    fn the_tag_is_its_names_sha256_prefix() {
        assert_eq!(TAG[..], sha2::Sha256::digest(b"kanon::feeds::push")[..8]);
    }
}
