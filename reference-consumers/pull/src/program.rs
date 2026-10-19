//! The consumer as a LEZ 0.4 actor: one handler, one message per delivery.
//!
//! A handler sees the state this program keeps on the account a message was
//! delivered to, who sent it, and whether that account authorised it. The
//! consumer keeps three kinds of state, each on its own PDA
//! ([`crate::address`]): the config (the authority), a feed's trust, and an
//! order. Operations that touch more than one are chains of sync messages
//! between the program's own actors, and every internal message is accepted
//! from exactly one sender:
//!
//! ```text
//! Authority -> signer's --Governed--> config --Trust--> trust
//! OpenOrder -> owner's  --Offer-->    trust  --Open-->  order
//! Settle    -> order    --Verify-->   trust  --Fill-->  order
//! ```
//!
//! So the roster a settlement verifies against is the trust actor's own state
//! and never the caller's (SEC2), and 0.3's claim-and-check refusals (1409,
//! 2009) are gone. A refusal anywhere fails the whole transaction.
//!
//! [`handle`] returns typed refusals, for a host that wants to know why. The
//! guest turns a refusal into a logged code and a non-zero exit.

use borsh::BorshDeserialize;
use core::fmt;
use lee_core::account::Actor;
use lee_core::program::{ReceiveInput, Response, SyncMessage, TimestampValidityWindow};
use pull_lib::{verify_price_as_signed, AsSigned, InProgramBackend};

use crate::address::{
    config_address, config_seed, order_address, order_seed, trust_address, trust_seed,
};
use crate::authority::{self, AuthorityError};
use crate::instruction::{AuthorityCall, Message, TrustCall};
use crate::order::{terms_still_hold, OpenError, OrderAccount, SettleError};
use crate::trust::{self, FeedTrust, TrustError, TrustState, MAX_DATA_SERVICE_ID_LEN, RETIRED};

/// A message that reached an actor it may not, or from a sender it may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// The message is not one of [`Message`]'s variants.
    Undecodable,
    /// A verification request from anything but the order it names.
    NotFromItsOrder,
    /// An open or a fill from anything but the trust of the order's feed.
    NotFromItsTrust,
    /// A trust change from anything but this program's config.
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
            Self::NotFromItsTrust => 1103,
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
            Self::NotFromItsOrder => "only the order itself asks for its settlement to be verified",
            Self::NotFromItsTrust => "only the trust of the order's feed opens or fills it",
            Self::NotFromConfig => "only this program's config changes a feed's trust",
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
    Trust(TrustError),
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
            Self::Trust(err) => err.code(),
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
            Self::Trust(err) => write!(f, "{err}"),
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
impl From<TrustError> for Refusal {
    fn from(err: TrustError) -> Self {
        Self::Trust(err)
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
/// Only on an invariant: a trust that passed its configuration check has a
/// nonzero `max_age_ms`, so its freshness window is never empty; and borsh
/// encodes the states this program writes.
#[allow(clippy::too_many_lines)]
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
            decimals,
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
                decimals,
                max_age_ms,
                limit_price_q64,
                filled: false,
            };
            Ok(Response::keep_state().send_sync(
                ours(trust_address(&program, &feed_id)),
                &Message::Offer { order_id, order },
            ))
        }
        Message::Settle { order_id, payload } => {
            if order_address(&program, &order_id) != input.receiver.account_id {
                return Err(RouteError::NotThisOrdersId.into());
            }
            let order = stored_order(&input.pre_state)?;
            if order.filled {
                return Err(SettleError::AlreadyFilled.into());
            }
            Ok(Response::keep_state().send_sync(
                ours(trust_address(&program, &order.feed_id)),
                &Message::Verify {
                    order_id,
                    order,
                    payload,
                },
            ))
        }

        Message::Governed(call) => governed(input, call, genesis),
        Message::Trust(call) => {
            if input.from != Some(ours(config_address(&program))) {
                return Err(RouteError::NotFromConfig.into());
            }
            change_trust(input, call)
        }
        Message::Offer { order_id, order } => {
            if input.from != Some(ours(lee_core::account::AccountId::new(order.owner))) {
                return Err(RouteError::NotFromItsOwner.into());
            }
            offer(input, order_id, order)
        }
        Message::Open(order) => {
            from_its_trust(input, &order.feed_id)?;
            if !input.pre_state.is_empty() {
                return Err(OpenError::AlreadyOpen.into());
            }
            Ok(Response::set_state(
                borsh::to_vec(&order).expect("an order encodes"),
            ))
        }
        Message::Verify {
            order_id,
            order,
            payload,
        } => {
            if input.from != Some(ours(order_address(&program, &order_id))) {
                return Err(RouteError::NotFromItsOrder.into());
            }
            verify(input, order_id, &order, &payload)
        }
        Message::Fill => {
            let mut order = stored_order(&input.pre_state)?;
            from_its_trust(input, &order.feed_id)?;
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

/// That an open or a fill came from the trust of `feed_id`.
fn from_its_trust(input: &ReceiveInput, feed_id: &[u8; 32]) -> Result<(), RouteError> {
    let program = input.receiver.program_account_id;
    if input.from == Some(Actor::new(trust_address(&program, feed_id), program)) {
        Ok(())
    } else {
        Err(RouteError::NotFromItsTrust)
    }
}

/// The config checks the authority, then changes itself or a feed's trust.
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
            // First, because a build with no genesis key has no caller who
            // could pass anything below, and that is a different fault from
            // getting the key wrong.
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
        AuthorityCall::RegisterFeedTrust { trust } => {
            authority::authorise(&authority::stored(&input.pre_state)?, &by)?;
            if trust.data_service_id.len() > MAX_DATA_SERVICE_ID_LEN {
                return Err(TrustError::DataServiceIdTooLong {
                    len: trust.data_service_id.len(),
                    max: MAX_DATA_SERVICE_ID_LEN,
                }
                .into());
            }
            // An unusable configuration stored here would answer every later
            // settlement with the same `ConfigError`, where nobody can act on it.
            trust
                .config(&trust.signer_addresses())
                .map_err(TrustError::Config)?;
            TrustCall::Register(trust)
        }
        AuthorityCall::RotateSigners {
            feed_id,
            signers,
            threshold,
        } => {
            authority::authorise(&authority::stored(&input.pre_state)?, &by)?;
            TrustCall::Rotate {
                feed_id,
                signers,
                threshold,
            }
        }
        AuthorityCall::DeregisterFeedTrust { feed_id } => {
            authority::authorise(&authority::stored(&input.pre_state)?, &by)?;
            TrustCall::Retire { feed_id }
        }
    };

    let feed_id = change.feed_id();
    Ok(Response::keep_state().send(
        SyncMessage::new(
            Actor::new(trust_address(&program, &feed_id), program),
            &Message::Trust(change),
        )
        .with_pda_seeds([trust_seed(&feed_id)]),
    ))
}

/// The trust actor changes itself, at the config's request.
fn change_trust(input: &ReceiveInput, call: TrustCall) -> Result<Response, Refusal> {
    let state =
        |trust: &FeedTrust| Response::set_state(borsh::to_vec(trust).expect("a trust encodes"));
    match call {
        TrustCall::Register(new) => match TrustState::read(&input.pre_state)? {
            TrustState::Unregistered | TrustState::Retired => Ok(state(&new)),
            TrustState::Registered(_) => Err(TrustError::AlreadyRegistered.into()),
        },
        TrustCall::Rotate {
            feed_id,
            signers,
            threshold,
        } => {
            let mut stored = trust::live(&input.pre_state, &feed_id)?;
            stored.signers = signers;
            stored.threshold = threshold;
            // Before the write, so a rotation that would leave the feed
            // unverifiable is refused while the old set is still in place.
            stored
                .config(&stored.signer_addresses())
                .map_err(TrustError::Config)?;
            Ok(state(&stored))
        }
        TrustCall::Retire { feed_id } => {
            trust::live(&input.pre_state, &feed_id)?;
            Ok(Response::set_state(RETIRED.to_vec()))
        }
    }
}

/// The trust holds an offered order's terms to its registration, then opens
/// the order.
fn offer(
    input: &ReceiveInput,
    order_id: [u8; 32],
    order: OrderAccount,
) -> Result<Response, Refusal> {
    let registered = trust::live(&input.pre_state, &order.feed_id).map_err(OpenError::Trust)?;
    // The owner's expectation against the program's registration, once, here.
    // Nothing on the wire says which assets a feed prices, so this is the only
    // place a mislabelled registration can be caught, and the owner is the
    // party that has to catch it.
    if registered.pair() != pull_lib::AssetPair::new(order.base_asset, order.quote_asset) {
        return Err(OpenError::PairMismatch.into());
    }
    if registered.decimals != order.decimals || registered.max_age_ms != order.max_age_ms {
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

/// The trust verifies a payload against its own roster and the order's terms,
/// and fills the order if the price reached its limit.
fn verify(
    input: &ReceiveInput,
    order_id: [u8; 32],
    order: &OrderAccount,
    payload: &[u8],
) -> Result<Response, Refusal> {
    let registered = trust::live(&input.pre_state, &order.feed_id).map_err(SettleError::Trust)?;
    if registered.feed_id != order.feed_id {
        return Err(SettleError::OrderIsForAnotherFeed.into());
    }
    terms_still_hold(&registered, order)?;

    // The order's pair against the trust's configuration: two independently
    // written records held against each other, which is what makes the pair
    // comparison a check. An authority that retired the feed and registered
    // it again under another pair meets `AssetMismatch` here.
    let signers = registered.signer_addresses();
    let config = registered
        .config(&signers)
        .map_err(|err| SettleError::Trust(TrustError::Config(err)))?;
    let AsSigned { verified, fresh } = verify_price_as_signed(
        payload,
        &config,
        &pull_lib::AssetPair::new(order.base_asset, order.quote_asset),
        &InProgramBackend::new(),
    )
    .map_err(SettleError::Verify)?;
    if verified.price < order.limit_price_q64 {
        return Err(SettleError::LimitNotReached {
            price: verified.price,
            limit: order.limit_price_q64,
        }
        .into());
    }

    let program = input.receiver.program_account_id;
    // Staleness is the chain's to enforce, under the registration's window,
    // which `terms_still_hold` held to the order's.
    Ok(Response::keep_state()
        .send_sync(
            Actor::new(order_address(&program, &order_id), program),
            &Message::Fill,
        )
        .timestamp_window(
            TimestampValidityWindow::try_from(fresh)
                .expect("max_age_ms > 0, which the configuration check above holds"),
        ))
}

/// The exit code the guest halts with when it refuses: the refusal's code
/// divided by 100, which is the block it belongs to, and never zero.
///
/// A refusal ends the run with `env::exit` rather than a panic because LEZ
/// charges the two differently: a non-zero exit pays the cycles it ran, a panic
/// pays the transaction's whole declared gas limit. An exit code is a `u8` and
/// the codes are not, so the guest logs the whole code beside it as
/// `pull:<code> <cause>`.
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
