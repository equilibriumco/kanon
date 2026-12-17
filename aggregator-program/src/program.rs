//! The aggregator as a LEZ 0.4 actor: one handler, one message per delivery.
//!
//! On 0.4 a program keeps one state per account, and its handler sees only the
//! state on the account a message was delivered to, plus who sent it and
//! whether that account authorised the delivery. The aggregator keeps three
//! kinds of state, each on its own PDA ([`crate::address`]): the admin
//! configuration, a feed's registration, and a feed's price.
//!
//! An operation that touches more than one of them is a chain of sync
//! messages from this program to its own actors, and every internal message
//! is accepted from exactly one sender:
//!
//! ```text
//! SubmitPrice  -> feed       --Publish-->  price
//! Admin        -> signer's   --Authority-> admin config --Feed--> feed --PairIs--> price
//! AssertPrice  -> price      (from anyone: another program reading a price)
//! ```
//!
//! A refusal anywhere fails the whole transaction, which is what lets each step
//! check only what it can see. A submission is verified by the feed actor
//! against the registration it holds, so 0.3's claimed registration, and the
//! refusal for a claim that went stale (107), are gone.
//!
//! [`handle`] returns typed refusals with stable codes, so a host (a test,
//! `kanon dry-run`, the relayer's pre-flight) learns exactly why. The guest
//! turns a refusal into a logged code and a non-zero exit.

use borsh::BorshDeserialize;
use core::fmt;
use kanon_idl::OraclePriceAccount;
use lee_core::account::Actor;
use lee_core::program::{ReceiveInput, Response, SyncMessage, TimestampValidityWindow};
use verifier_core::backend::InProgramBackend;
use verifier_core::decode::Payload;
use verifier_core::{
    verify_feed_as_signed, AsSigned, AssetPair, FeedConfig, SignerAddress, VerifyError,
};

use crate::address::{
    admin_config_id, admin_config_seed, feed_account_id, feed_seed, price_account_id, price_seed,
};
use crate::admin::{self, AdminError};
use crate::event::{
    AdminAccepted, AdminInitialised, AdminNominated, AdminRevoked, Event as _, FeedDeregistered,
    FeedPaused, FeedRegistered, FeedUnpaused, PricePublished, SignerSetUpdated,
};
use crate::feed_account::{FeedState, RETIRED};
use crate::instruction::{AdminCall, FeedCall, Message};
use crate::manage::ManageError;
use crate::publish;
use crate::read::AssertError;
use crate::register::RegisterError;
use crate::submit::SubmitError;
use crate::FeedAccount;

/// A message that reached an actor it may not, or from a sender it may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// The message is not one of [`Message`]'s variants.
    Undecodable,
    /// A feed change from anything but this program's admin config.
    NotFromAdminConfig,
    /// A price write from anything but the feed it belongs to.
    NotFromItsFeed,
    /// An authority call delivered anywhere but this program's admin config,
    /// or sent by anything but this program.
    NotAnAuthorityCall,
    /// An admin call sent by a program rather than by the transaction.
    ///
    /// A signature grants the transaction's root message only; a sync message
    /// carries the grants its sender attaches, and a program the signed root
    /// reached may attach that one. So the signer's actor accepts an admin
    /// call only as the transaction's own root message, where the signature
    /// means the key asked for it.
    NotFromTheTransaction,
}

impl RouteError {
    /// Codes in the submission layer's 100 block, after its own. They reuse
    /// 0.3's account-check numbers, which 0.4 has no accounts list to need.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Undecodable => 108,
            Self::NotFromAdminConfig => 109,
            Self::NotFromItsFeed => 110,
            Self::NotAnAuthorityCall => 111,
            Self::NotFromTheTransaction => 112,
        }
    }
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Undecodable => "the message is not one this program accepts",
            Self::NotFromAdminConfig => "only this program's admin config changes a feed",
            Self::NotFromItsFeed => "only its own feed writes a price account",
            Self::NotAnAuthorityCall => {
                "an authority call is carried out only by this program's admin config, at this program's request"
            }
            Self::NotFromTheTransaction => {
                "an admin call is accepted only as the signed transaction's own message, not from another program"
            }
        })
    }
}

/// Why a message was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Route(RouteError),
    Submit(SubmitError),
    Register(RegisterError),
    Manage(ManageError),
    Admin(AdminError),
    Assert(AssertError),
}

impl Refusal {
    /// The cause's stable code.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Route(err) => err.code(),
            Self::Submit(err) => err.code(),
            Self::Register(err) => err.code(),
            Self::Manage(err) => err.code(),
            Self::Admin(err) => err.code(),
            Self::Assert(err) => err.code(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Route(err) => write!(f, "{err}"),
            Self::Submit(err) => write!(f, "{err}"),
            Self::Register(err) => write!(f, "{err}"),
            Self::Manage(err) => write!(f, "{err}"),
            Self::Admin(err) => write!(f, "{err}"),
            Self::Assert(err) => write!(f, "{err}"),
        }
    }
}

impl From<RouteError> for Refusal {
    fn from(err: RouteError) -> Self {
        Self::Route(err)
    }
}
impl From<SubmitError> for Refusal {
    fn from(err: SubmitError) -> Self {
        Self::Submit(err)
    }
}
impl From<RegisterError> for Refusal {
    fn from(err: RegisterError) -> Self {
        Self::Register(err)
    }
}
impl From<ManageError> for Refusal {
    fn from(err: ManageError) -> Self {
        Self::Manage(err)
    }
}
impl From<AdminError> for Refusal {
    fn from(err: AdminError) -> Self {
        Self::Admin(err)
    }
}
impl From<AssertError> for Refusal {
    fn from(err: AssertError) -> Self {
        Self::Assert(err)
    }
}

/// One delivery, as a host can call it: the guest's whole job, short of
/// committing the result.
///
/// `genesis` is the build's genesis authority, the only key that may
/// establish the admin config.
///
/// # Errors
///
/// A [`Refusal`] carrying the cause's code.
///
/// # Panics
///
/// Only on an invariant: a registration that passed its configuration check
/// has a nonzero `max_age_ms`, so its freshness window is never empty; and
/// borsh encodes the fixed-size states this program writes.
pub fn handle(input: &ReceiveInput, genesis: &[u8; 32]) -> Result<Response, Refusal> {
    let message = Message::try_from_slice(&input.message).map_err(|_| RouteError::Undecodable)?;
    match message {
        Message::SubmitPrice { payload } => submit(input, &payload),
        Message::Admin(call) => {
            if input.from.is_some() {
                return Err(RouteError::NotFromTheTransaction.into());
            }
            if !input.is_authorized() {
                return Err(AdminError::NotSigned.into());
            }
            let program = input.receiver.program_account_id;
            Ok(Response::keep_state().send(
                SyncMessage::new(
                    Actor::new(admin_config_id(&program), program),
                    &Message::Authority(call),
                )
                .with_pda_seeds([admin_config_seed()]),
            ))
        }
        Message::Authority(call) => authority(input, call, genesis),
        Message::Feed(call) => feed(input, call),
        Message::Publish(new) => {
            let feed = from_its_feed(input)?.account_id;
            let next = if input.pre_state.is_empty() {
                new
            } else {
                let mut stored = OraclePriceAccount::try_from_slice(&input.pre_state)
                    .map_err(|_| SubmitError::PriceAccountUndecodable)?;
                publish::update(&mut stored, &new).map_err(SubmitError::Publish)?;
                stored
            };
            // The event owns the account; the state is written from its field.
            let published = PricePublished {
                feed: *feed.value(),
                price: next,
            };
            Ok(Response::set_state(
                borsh::to_vec(&published.price).expect("a price account encodes"),
            )
            .event(published.emitted()))
        }
        Message::PairIs { base, quote } => {
            from_its_feed(input)?;
            // An unpublished feed has nothing to keep; anything else has to be
            // a price account, or the guard would pass by not being able to
            // read what it guards.
            if !input.pre_state.is_empty() {
                let published = OraclePriceAccount::try_from_slice(&input.pre_state)
                    .map_err(|_| RegisterError::PriceAccountUndecodable)?;
                let pair = AssetPair::new(
                    *published.base_asset.value(),
                    *published.quote_asset.value(),
                );
                if pair != AssetPair::new(base, quote) {
                    return Err(RegisterError::PairChanged.into());
                }
            }
            Ok(Response::keep_state())
        }
        Message::AssertPrice {
            base_asset,
            quote_asset,
            at_least_q64,
            max_age_ms,
        } => assert_price(
            &input.pre_state,
            base_asset,
            quote_asset,
            at_least_q64,
            max_age_ms,
        ),
    }
}

/// A price account answers what another program asked of it ([`crate::read`]).
fn assert_price(
    state: &[u8],
    base_asset: [u8; 32],
    quote_asset: [u8; 32],
    at_least_q64: u128,
    max_age_ms: u64,
) -> Result<Response, Refusal> {
    if max_age_ms == 0 {
        return Err(AssertError::MaxAgeZero.into());
    }
    if state.is_empty() {
        return Err(AssertError::Unpublished.into());
    }
    let published = OraclePriceAccount::try_from_slice(state)
        .map_err(|_| SubmitError::PriceAccountUndecodable)?;
    if published.source_id != publish::REDSTONE_SOURCE_ID {
        return Err(AssertError::NotRedStone.into());
    }
    if *published.base_asset.value() != base_asset || *published.quote_asset.value() != quote_asset
    {
        return Err(AssertError::PairMismatch.into());
    }
    if published.price < at_least_q64 {
        return Err(AssertError::BelowLimit {
            price: published.price,
            at_least: at_least_q64,
        }
        .into());
    }
    // The rule verification applies to a payload, applied to the published
    // observation: no further ahead of the chain than RedStone tolerates, no
    // older than the consumer's own window.
    Ok(Response::keep_state().timestamp_window(
        TimestampValidityWindow::try_from(verifier_core::feed::fresh_while(
            published.timestamp,
            max_age_ms,
        ))
        .expect("a nonzero max_age_ms gives a nonempty window"),
    ))
}

/// The feed actor verifies a payload against the registration it holds, and
/// sends the price to its price account.
fn submit(input: &ReceiveInput, payload: &[u8]) -> Result<Response, Refusal> {
    let registration =
        match FeedState::read(&input.pre_state).map_err(|_| SubmitError::FeedUndecodable)? {
            FeedState::Unregistered => return Err(SubmitError::FeedNotOurs.into()),
            FeedState::Retired => return Err(SubmitError::FeedDeregistered.into()),
            FeedState::Registered(stored) if stored.paused => {
                return Err(SubmitError::FeedPaused.into())
            }
            FeedState::Registered(stored) => stored,
        };
    let signers = registration.signer_addresses();
    let config = registration.config(&signers).map_err(SubmitError::Config)?;
    let payload =
        Payload::decode(payload).map_err(|e| SubmitError::Verify(VerifyError::Malformed(e)))?;
    let AsSigned { verified, fresh } =
        verify_feed_as_signed(&payload, &config, config.assets(), &InProgramBackend::new())
            .map_err(SubmitError::Verify)?;

    let program = input.receiver.program_account_id;
    let feed = input.receiver.account_id;
    // Staleness is the chain's to enforce: verification ran at the packages'
    // own moment, and `fresh` is the rule it would have applied against a
    // clock, solved for the clock.
    let window = TimestampValidityWindow::try_from(fresh)
        .expect("max_age_ms > 0, which the configuration check above holds");
    Ok(Response::keep_state()
        .send(
            SyncMessage::new(
                Actor::new(price_account_id(&program, &feed), program),
                &Message::Publish(publish::price_account(&config, &verified)),
            )
            .with_pda_seeds([price_seed(&feed)]),
        )
        .timestamp_window(window))
}

/// The admin config checks the authority, then changes itself or a feed.
fn authority(
    input: &ReceiveInput,
    call: AdminCall,
    genesis: &[u8; 32],
) -> Result<Response, Refusal> {
    let program = input.receiver.program_account_id;
    let by = match input.from {
        Some(from)
            if from.program_account_id == program
                && input.receiver.account_id == admin_config_id(&program) =>
        {
            *from.account_id.value()
        }
        _ => return Err(RouteError::NotAnAuthorityCall.into()),
    };
    let state = |account: &admin::AdminAccount| {
        Response::set_state(borsh::to_vec(account).expect("an authority encodes"))
    };

    let change = match call {
        AdminCall::InitialiseAdmin => {
            if *genesis == [0u8; 32] {
                return Err(AdminError::NoGenesisAuthority.into());
            }
            if by != *genesis {
                return Err(AdminError::NotGenesisAdmin.into());
            }
            let account = admin::initialise(&input.pre_state, genesis)?;
            return Ok(state(&account).event(AdminInitialised { admin: *genesis }.emitted()));
        }
        AdminCall::NominateAdmin { new_admin } => {
            if new_admin == [0u8; 32] {
                return Err(AdminError::AuthorityIsZero.into());
            }
            let stored = admin::stored(&input.pre_state)?;
            let account = admin::nominate(&stored, &by, new_admin)?;
            return Ok(state(&account).event(
                AdminNominated {
                    admin: by,
                    nominee: new_admin,
                }
                .emitted(),
            ));
        }
        AdminCall::AcceptAdmin => {
            let stored = admin::stored(&input.pre_state)?;
            let account = admin::accept(&stored, &by)?;
            return Ok(state(&account).event(AdminAccepted { admin: by }.emitted()));
        }
        AdminCall::RevokeAdmin => {
            let stored = admin::stored(&input.pre_state)?;
            let account = admin::revoke(&stored, &by)?;
            return Ok(state(&account).event(AdminRevoked { admin: by }.emitted()));
        }
        AdminCall::RegisterFeed { .. }
        | AdminCall::UpdateSignerSet { .. }
        | AdminCall::DeregisterFeed { .. }
        | AdminCall::PauseFeed { .. }
        | AdminCall::UnpauseFeed { .. } => {
            admin::authorise(&admin::stored(&input.pre_state)?, &by)?;
            feed_change(call)?
        }
    };

    let feed_id = change.feed_id();
    Ok(Response::keep_state().send(
        SyncMessage::new(
            Actor::new(feed_account_id(&program, &feed_id), program),
            &Message::Feed(change),
        )
        .with_pda_seeds([feed_seed(&feed_id)]),
    ))
}

/// What a feed-changing admin call asks of the feed, checked as far as it can
/// be without the feed's state.
fn feed_change(call: AdminCall) -> Result<FeedCall, Refusal> {
    Ok(match call {
        AdminCall::RegisterFeed {
            feed_id,
            base_asset,
            quote_asset,
            decimals,
            max_age_ms,
            signers,
            threshold,
        } => {
            let addresses: Vec<SignerAddress> =
                signers.iter().copied().map(SignerAddress).collect();
            FeedConfig::try_new(
                &feed_id,
                AssetPair::new(base_asset, quote_asset),
                decimals,
                max_age_ms,
                &addresses,
                threshold,
            )
            .map_err(RegisterError::Config)?;
            FeedCall::Register(FeedAccount {
                feed_id,
                base_asset,
                quote_asset,
                decimals,
                max_age_ms,
                signers,
                threshold,
                paused: false,
            })
        }
        AdminCall::UpdateSignerSet {
            feed_id,
            signers,
            threshold,
        } => FeedCall::Rotate {
            feed_id,
            signers,
            threshold,
        },
        AdminCall::DeregisterFeed { feed_id } => FeedCall::Retire { feed_id },
        AdminCall::PauseFeed { feed_id } => FeedCall::Pause { feed_id },
        AdminCall::UnpauseFeed { feed_id } => FeedCall::Unpause { feed_id },
        AdminCall::InitialiseAdmin
        | AdminCall::NominateAdmin { .. }
        | AdminCall::AcceptAdmin
        | AdminCall::RevokeAdmin => unreachable!("the admin config's own calls change no feed"),
    })
}

/// The feed actor changes its registration, at the admin config's request.
fn feed(input: &ReceiveInput, call: FeedCall) -> Result<Response, Refusal> {
    let program = input.receiver.program_account_id;
    if input.from != Some(Actor::new(admin_config_id(&program), program)) {
        return Err(RouteError::NotFromAdminConfig.into());
    }
    let state =
        |feed: &FeedAccount| Response::set_state(borsh::to_vec(feed).expect("a feed encodes"));

    match call {
        FeedCall::Register(new) => match FeedState::read(&input.pre_state) {
            Ok(FeedState::Unregistered | FeedState::Retired) => {
                let feed = input.receiver.account_id;
                // The event owns the registration; the state is written from
                // its field.
                let registered = FeedRegistered { registration: new };
                let new = &registered.registration;
                Ok(state(new).event(registered.emitted()).send(
                    SyncMessage::new(
                        Actor::new(price_account_id(&program, &feed), program),
                        &Message::PairIs {
                            base: new.base_asset,
                            quote: new.quote_asset,
                        },
                    )
                    .with_pda_seeds([price_seed(&feed)]),
                ))
            }
            Ok(FeedState::Registered(_)) => Err(RegisterError::AlreadyRegistered.into()),
            Err(_) => Err(RegisterError::FeedUndecodable.into()),
        },
        FeedCall::Rotate {
            feed_id,
            signers,
            threshold,
        } => {
            let mut stored = live(&input.pre_state, &feed_id)?;
            stored.signers = signers;
            stored.threshold = threshold;
            let addresses = stored.signer_addresses();
            stored.config(&addresses).map_err(ManageError::Config)?;
            let updated = SignerSetUpdated {
                feed_id,
                signers: stored.signers.clone(),
                threshold: stored.threshold,
            };
            Ok(state(&stored).event(updated.emitted()))
        }
        FeedCall::Retire { feed_id } => {
            live(&input.pre_state, &feed_id)?;
            Ok(Response::set_state(RETIRED.to_vec()).event(FeedDeregistered { feed_id }.emitted()))
        }
        FeedCall::Pause { feed_id } => {
            let mut stored = live(&input.pre_state, &feed_id)?;
            if stored.paused {
                return Err(ManageError::AlreadyPaused.into());
            }
            stored.paused = true;
            Ok(state(&stored).event(FeedPaused { feed_id }.emitted()))
        }
        FeedCall::Unpause { feed_id } => {
            let mut stored = live(&input.pre_state, &feed_id)?;
            if !stored.paused {
                return Err(ManageError::NotPaused.into());
            }
            stored.paused = false;
            Ok(state(&stored).event(FeedUnpaused { feed_id }.emitted()))
        }
    }
}

/// That a price-account message came from the feed whose price account this
/// is; the feed, which the caller would otherwise unwrap from `input.from` --
/// and a panic in the guest is charged the whole declared limit, not the
/// refusal's cycles. @diogofriggo on #128.
fn from_its_feed(input: &ReceiveInput) -> Result<Actor, RouteError> {
    let program = input.receiver.program_account_id;
    match input.from {
        Some(from)
            if from.program_account_id == program
                && price_account_id(&program, &from.account_id) == input.receiver.account_id =>
        {
            Ok(from)
        }
        _ => Err(RouteError::NotFromItsFeed),
    }
}

/// A live feed, named by the caller: the management calls' shared read.
fn live(state: &[u8], feed_id: &[u8; 32]) -> Result<FeedAccount, ManageError> {
    match FeedState::read(state).map_err(|_| ManageError::FeedUndecodable)? {
        FeedState::Unregistered => Err(ManageError::FeedNotOurs),
        FeedState::Retired => Err(ManageError::FeedDeregistered),
        FeedState::Registered(stored) if stored.feed_id != *feed_id => {
            Err(ManageError::FeedMismatch)
        }
        FeedState::Registered(stored) => Ok(stored),
    }
}

/// The exit code the guest halts with when it refuses: the refusal's code
/// divided by 100, which is the block it belongs to, and never zero.
///
/// A refusal ends the run with `env::exit` rather than a panic because LEZ
/// charges the two differently: a non-zero exit pays the cycles it ran, a panic
/// pays the transaction's whole declared gas limit (`validated_state_diff`, at
/// the `ProgramExitedWithCode` arm). An exit code is a `u8` and the codes are
/// not, so the guest logs the whole code beside it as `kanon:<code> <cause>`.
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
