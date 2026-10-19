//! The consumer as a LEZ 0.4 actor: one handler, one message per delivery.
//!
//! A handler sees the state this program keeps on the account a message was
//! delivered to, who sent it, and whether that account authorised it. The
//! consumer keeps three kinds of state, each on its own PDA
//! ([`crate::address`]): the config (the authority), a feed's price source,
//! and an order. Operations that touch more than one are chains of sync
//! messages between the program's own actors, each accepted from exactly one
//! sender, and a settlement ends in a message to the aggregator:
//!
//! ```text
//! Authority -> signer's --Governed--> config --Source-->      source
//! OpenOrder -> owner's  --Offer-->    source --Open-->        order
//! Settle    -> order    --Quote-->    source --AssertPrice--> the aggregator's price account
//!                                            --Fill-->        order
//! ```
//!
//! On 0.4 this program cannot read the price account: it is the aggregator's
//! state, and a handler sees only its own. So the source asks the aggregator
//! to assert what the order needs -- RedStone's price, for the pair this
//! consumer's authority wrote down, at or above the limit, no older than this
//! consumer's window -- and the aggregator refuses, failing the settlement,
//! otherwise. [`crate::read`] still decodes the account, for a reader off
//! chain.
//!
//! [`handle`] returns typed refusals, for a host that wants to know why. The
//! guest turns a refusal into a logged code and a non-zero exit.

use borsh::BorshDeserialize;
use core::fmt;
use lee_core::account::{AccountId, Actor};
use lee_core::program::{ReceiveInput, Response, SyncMessage};

use crate::address::{
    config_address, config_seed, order_address, order_seed, source_address, source_seed,
};
use crate::authority::{self, AuthorityError};
use crate::instruction::{AssertPrice, AuthorityCall, Message, SourceCall, ASSERT_PRICE};
use crate::order::{terms_still_hold, OpenError, OrderAccount, SettleError};
use crate::read::price_account_address;
use crate::source::{self, PriceSource, SourceError, SourceState, RETIRED};

/// A message that reached an actor it may not, or from a sender it may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// The message is not one of [`Message`]'s variants.
    Undecodable,
    /// A quote request from anything but the order it names.
    NotFromItsOrder,
    /// An open or a fill from anything but the source of the order's feed.
    NotFromItsSource,
    /// A source change from anything but this program's config.
    NotFromConfig,
    /// An authority call delivered anywhere but this program's config, or
    /// sent by anything but this program.
    NotAGovernedCall,
    /// An order offered by anything but its owner's actor.
    NotFromItsOwner,
    /// A settlement naming an order id that does not derive to the order it
    /// was sent to.
    NotThisOrdersId,
    /// An authority call or an order sent by a program rather than by the
    /// transaction. A key that signed a transaction authorises its account
    /// for every delivery in it, including messages other programs in that
    /// transaction send, so only the root message is the key's request.
    NotFromTheTransaction,
}

impl RouteError {
    /// A stable number per cause, in this program's 1100 block. 1101-1104
    /// were 0.3's account checks, which 0.4 has no accounts list to need.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Undecodable => 1101,
            Self::NotFromItsOrder => 1102,
            Self::NotFromItsSource => 1103,
            Self::NotFromConfig => 1104,
            Self::NotAGovernedCall => 1105,
            Self::NotFromItsOwner => 1106,
            Self::NotThisOrdersId => 1107,
            Self::NotFromTheTransaction => 1108,
        }
    }
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Undecodable => "the message is not one this program accepts",
            Self::NotFromItsOrder => "only the order itself asks for a quote",
            Self::NotFromItsSource => "only the source of the order's feed opens or fills it",
            Self::NotFromConfig => "only this program's config changes a feed's source",
            Self::NotAGovernedCall => {
                "an authority call is carried out only by this program's config, at this program's request"
            }
            Self::NotFromItsOwner => "only its owner offers an order",
            Self::NotThisOrdersId => "the order id does not derive to this order's address",
            Self::NotFromTheTransaction => {
                "an authority call or an order is accepted only as the signed transaction's own message"
            }
        })
    }
}

/// Why a message was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Route(RouteError),
    Authority(AuthorityError),
    Source(SourceError),
    Open(OpenError),
    Settle(SettleError),
}

impl Refusal {
    /// The cause's stable code.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Route(err) => err.code(),
            Self::Authority(err) => err.code(),
            Self::Source(err) => err.code(),
            Self::Open(err) => err.code(),
            Self::Settle(err) => err.code(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Route(err) => write!(f, "{err}"),
            Self::Authority(err) => write!(f, "{err}"),
            Self::Source(err) => write!(f, "{err}"),
            Self::Open(err) => write!(f, "{err}"),
            Self::Settle(err) => write!(f, "{err}"),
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
impl From<OpenError> for Refusal {
    fn from(err: OpenError) -> Self {
        Self::Open(err)
    }
}
impl From<SettleError> for Refusal {
    fn from(err: SettleError) -> Self {
        Self::Settle(err)
    }
}

/// One delivery, as a host can call it: the guest's whole job, short of
/// committing the result.
///
/// `genesis` is the build's genesis authority, the only key that may
/// establish the config.
///
/// # Errors
///
/// A [`Refusal`] with the cause's code.
///
/// # Panics
///
/// Only if borsh cannot encode a state this program writes, all of which are
/// fixed-size.
pub fn handle(input: &ReceiveInput, genesis: &[u8; 32]) -> Result<Response, Refusal> {
    let message = Message::try_from_slice(&input.message).map_err(|_| RouteError::Undecodable)?;
    let program = input.receiver.program_account_id;
    let ours = |account| Actor::new(account, program);
    match message {
        Message::Authority(call) => {
            if input.from.is_some() {
                return Err(RouteError::NotFromTheTransaction.into());
            }
            if !input.is_authorized {
                return Err(AuthorityError::NotSigned.into());
            }
            Ok(Response::keep_state().send(
                SyncMessage::new(ours(config_address(&program)), &Message::Governed(call))
                    .with_pda_seeds([config_seed()]),
            ))
        }
        Message::OpenOrder {
            order_id,
            feed_id,
            base_asset,
            quote_asset,
            max_age_ms,
            limit_price_q64,
        } => {
            if input.from.is_some() {
                return Err(RouteError::NotFromTheTransaction.into());
            }
            if !input.is_authorized {
                return Err(OpenError::OwnerDidNotSign.into());
            }
            let order = OrderAccount {
                owner: *input.receiver.account_id.value(),
                feed_id,
                base_asset,
                quote_asset,
                max_age_ms,
                limit_price_q64,
                filled: false,
            };
            Ok(Response::keep_state().send_sync(
                ours(source_address(&program, &feed_id)),
                &Message::Offer { order_id, order },
            ))
        }
        Message::Settle { order_id } => {
            if order_address(&program, &order_id) != input.receiver.account_id {
                return Err(RouteError::NotThisOrdersId.into());
            }
            let order = stored_order(&input.pre_state)?;
            if order.filled {
                return Err(SettleError::AlreadyFilled.into());
            }
            Ok(Response::keep_state().send_sync(
                ours(source_address(&program, &order.feed_id)),
                &Message::Quote { order_id, order },
            ))
        }

        Message::Governed(call) => governed(input, call, genesis),
        Message::Source(call) => {
            if input.from != Some(ours(config_address(&program))) {
                return Err(RouteError::NotFromConfig.into());
            }
            change_source(input, call)
        }
        Message::Offer { order_id, order } => {
            if input.from != Some(ours(AccountId::new(order.owner))) {
                return Err(RouteError::NotFromItsOwner.into());
            }
            offer(input, order_id, order)
        }
        Message::Open(order) => {
            from_its_source(input, &order.feed_id)?;
            if !input.pre_state.is_empty() {
                return Err(OpenError::AlreadyOpen.into());
            }
            Ok(Response::set_state(
                borsh::to_vec(&order).expect("an order encodes"),
            ))
        }
        Message::Quote { order_id, order } => {
            if input.from != Some(ours(order_address(&program, &order_id))) {
                return Err(RouteError::NotFromItsOrder.into());
            }
            quote(input, order_id, &order)
        }
        Message::Fill => {
            let mut order = stored_order(&input.pre_state)?;
            from_its_source(input, &order.feed_id)?;
            if order.filled {
                return Err(SettleError::AlreadyFilled.into());
            }
            order.filled = true;
            Ok(Response::set_state(
                borsh::to_vec(&order).expect("an order encodes"),
            ))
        }
    }
}

/// The order an order actor holds.
fn stored_order(state: &[u8]) -> Result<OrderAccount, SettleError> {
    if state.is_empty() {
        return Err(SettleError::NoOrder);
    }
    OrderAccount::try_from_slice(state).map_err(|_| SettleError::OrderUndecodable)
}

/// That an open or a fill came from the source of `feed_id`.
fn from_its_source(input: &ReceiveInput, feed_id: &[u8; 32]) -> Result<(), RouteError> {
    let program = input.receiver.program_account_id;
    if input.from == Some(Actor::new(source_address(&program, feed_id), program)) {
        Ok(())
    } else {
        Err(RouteError::NotFromItsSource)
    }
}

/// The config checks the authority, then changes itself or a feed's source.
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
    let state = |config: &authority::ConfigAccount| {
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
        SyncMessage::new(
            Actor::new(source_address(&program, &feed_id), program),
            &Message::Source(change),
        )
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

/// The source holds an offered order's terms to its registration, then opens
/// the order.
fn offer(
    input: &ReceiveInput,
    order_id: [u8; 32],
    order: OrderAccount,
) -> Result<Response, Refusal> {
    let registered = source::live(&input.pre_state, &order.feed_id).map_err(OpenError::Source)?;
    // The owner's expectation against the source, once, here: nothing the
    // aggregator publishes says which assets a feed really prices, and the
    // owner is the only party that can catch a mislabelled source.
    if registered.base_asset != order.base_asset || registered.quote_asset != order.quote_asset {
        return Err(OpenError::PairMismatch.into());
    }
    if registered.max_age_ms != order.max_age_ms {
        return Err(OpenError::TermsMismatch.into());
    }
    let program = input.receiver.program_account_id;
    Ok(Response::keep_state().send(
        SyncMessage::new(
            Actor::new(order_address(&program, &order_id), program),
            &Message::Open(order),
        )
        .with_pda_seeds([order_seed(&order_id)]),
    ))
}

/// The source has the aggregator assert that the published price reaches the
/// order's limit, then fills the order.
fn quote(
    input: &ReceiveInput,
    order_id: [u8; 32],
    order: &OrderAccount,
) -> Result<Response, Refusal> {
    let registered = source::live(&input.pre_state, &order.feed_id).map_err(SettleError::Source)?;
    if registered.feed_id != order.feed_id {
        return Err(SettleError::OrderIsForAnotherFeed.into());
    }
    terms_still_hold(&registered, order)?;

    let program = input.receiver.program_account_id;
    // The pair is the source's -- what this consumer's authority wrote down --
    // and the aggregator compares it against what it published: the account's
    // claim held to the consumer's record, not to itself. The window is the
    // consumer's too, and the aggregator states it to the chain.
    let aggregator = Actor::new(
        price_account_address(&registered.aggregator, &order.feed_id),
        registered.aggregator,
    );
    Ok(Response::keep_state()
        .send_sync(
            aggregator,
            &AssertPrice {
                variant: ASSERT_PRICE,
                base_asset: registered.base_asset,
                quote_asset: registered.quote_asset,
                at_least_q64: order.limit_price_q64,
                max_age_ms: registered.max_age_ms,
            },
        )
        .send_sync(
            Actor::new(order_address(&program, &order_id), program),
            &Message::Fill,
        ))
}

/// The exit code the guest halts with when it refuses: the refusal's code
/// divided by 100, which is the block it belongs to, and never zero.
///
/// A refusal ends the run with `env::exit` rather than a panic because LEZ
/// charges the two differently: a non-zero exit pays the cycles it ran, a panic
/// pays the transaction's whole declared gas limit. An exit code is a `u8` and
/// the codes are not, so the guest logs the whole code beside it as
/// `read:<code> <cause>`.
#[must_use]
pub fn exit_code(code: u32) -> u8 {
    match u8::try_from(code / 100) {
        Ok(0) => 1,
        Ok(hundred) => hundred,
        Err(_) => u8::MAX,
    }
}

#[cfg(test)]
mod tests;
