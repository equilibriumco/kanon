//! Kanon's pull mode for any LEZ 0.4 program (U5).
//!
//! A program that depends on this crate gets what the pull reference consumer
//! has, without writing it: an authority established by the build's genesis
//! key and moved by nomination and acceptance, a trust per feed (roster,
//! threshold, pair, scale, window) registered, rotated and retired behind it,
//! and verification of a signed RedStone payload against that trust.
//!
//! # Hooking a program in
//!
//! **1. Route.** The first thing the program's handler does:
//!
//! ```ignore
//! match kanon_feeds_pull::route(input, &PULL_GENESIS) {
//!     Routed::NotOurs => {}
//!     Routed::Done(done) => return done,
//!     Routed::Verified(verified) => { /* act on verified?.price_q64 */ }
//! }
//! ```
//!
//! This crate's messages start with [`TAG`], eight bytes no borsh encoding of
//! the program's own message enum starts with in practice, so the program's
//! own messages pass through untouched.
//!
//! **2. Ask for a price.** An actor of the program that needs a price sends
//! [`verify`] to the feed's trust actor. The trust actor verifies the payload
//! against the roster it holds and the pair the program names, binds the
//! transaction to the window in which the price is fresh, and sends
//! [`Verified`] back to the asking actor, carrying the program's own `reply`
//! bytes so it knows what the price was for.
//!
//! **3. Declare the trust.** A transaction that asks for a price declares the
//! feed's trust actor, [`trust_actor`], beside its own.
//!
//! On LEZ 0.4 an actor sees only its own account's state, so this is the only
//! shape verification can take: the roster lives on the trust's account and is
//! read by the trust actor, never by the program's. That is what makes the
//! roster the program's registration and never the caller's (SEC2).
//!
//! # Where the logic is
//!
//! The authority, the trust and the codes are the pull reference consumer's
//! (`reference-consumer-pull`), reused, so a client of one drives the other.
//! This crate depends on no aggregator crate (F9).
#![forbid(unsafe_code)]

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use lee_core::account::{AccountId, Actor};
use lee_core::program::{ReceiveInput, Response, SyncMessage, TimestampValidityWindow};
use reference_consumer_pull::pull_lib::{
    self, verify_price_as_signed, AsSigned, InProgramBackend, VerifyError,
};
use reference_consumer_pull::trust::MAX_DATA_SERVICE_ID_LEN;
use std::collections::BTreeSet;

pub use reference_consumer_pull::{
    authority, config_address, config_seed, padded, trust, trust_address, trust_seed,
    AuthorityCall, AuthorityError, ConfigAccount, FeedTrust, TrustCall, TrustError, TrustState,
    RETIRED,
};

/// The first eight bytes of every message this crate sends or accepts:
/// `sha256("kanon::feeds::pull")[..8]`.
pub const TAG: [u8; 8] = [0x18, 0x42, 0x1d, 0x69, 0xa0, 0x38, 0xd4, 0xb1];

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
    /// trust.
    Trust(TrustCall),
    /// An actor of this program asks a feed's trust to verify a payload.
    Verify(Request),
    /// The trust's answer, to the actor that asked.
    Verified(Verified),
}

/// What an actor asks a feed's trust to verify.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Request {
    /// The feed, which is also where its trust lives.
    pub feed_id: [u8; 32],
    /// The base asset the program means to price, held to the registration's.
    pub base_asset: [u8; 32],
    /// The quote asset the program means to price.
    pub quote_asset: [u8; 32],
    /// The payload as RedStone serialises it.
    pub payload: Vec<u8>,
    /// The asking program's own bytes, returned unread in [`Verified::reply`].
    pub reply: Vec<u8>,
}

/// A price a feed's trust verified, as the asking actor receives it.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Verified {
    /// The feed whose trust verified it.
    pub feed_id: [u8; 32],
    /// The pair it was verified for, as the request named it.
    pub base_asset: [u8; 32],
    pub quote_asset: [u8; 32],
    /// The median, on RFP-019's `Q64.64` scale.
    pub price_q64: u128,
    /// When the oldest package behind it was signed. The transaction is
    /// already bound to the window in which it is fresh.
    pub timestamp_ms: u64,
    /// How many distinct registered signers reported.
    pub signers: u8,
    /// The request's `reply`.
    pub reply: Vec<u8>,
}

/// A message this crate's half refused for who sent it, or where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// Tagged as this crate's, and not one of its messages.
    Undecodable,
    /// An authority call sent by a program rather than by the transaction.
    NotFromTheTransaction,
    /// A governed call anywhere but the config, or from another program.
    NotAGovernedCall,
    /// A trust change from anything but the config.
    NotFromConfig,
    /// A verification request from another program's actor.
    NotFromThisProgram,
    /// A verification request delivered anywhere but the feed's trust.
    NotItsTrust,
    /// A [`Verified`] from anything but the trust of the feed it names.
    NotFromItsTrust,
}

impl RouteError {
    /// Codes in the 2200 block, which neither reference consumer uses.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Undecodable => 2201,
            Self::NotFromTheTransaction => 2202,
            Self::NotAGovernedCall => 2203,
            Self::NotFromConfig => 2204,
            Self::NotFromThisProgram => 2205,
            Self::NotItsTrust => 2206,
            Self::NotFromItsTrust => 2207,
        }
    }
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Undecodable => "the message carries Kanon's pull tag and is not one of its messages",
            Self::NotFromTheTransaction => {
                "an authority call is accepted only as the signed transaction's own message"
            }
            Self::NotAGovernedCall => {
                "an authority call is carried out only by this program's config, at this program's request"
            }
            Self::NotFromConfig => "only this program's config changes a feed's trust",
            Self::NotFromThisProgram => "only this program's own actors ask its trusts to verify",
            Self::NotItsTrust => "a verification is asked of the trust of the feed it names",
            Self::NotFromItsTrust => "only the trust of the feed it names answers a verification",
        })
    }
}

/// Why this crate's half refused a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Route(RouteError),
    Authority(AuthorityError),
    Trust(TrustError),
    /// The trust refused the payload: the verifier's typed cause, with the
    /// pull reference consumer's code for it.
    Verify(VerifyError),
}

impl Refusal {
    /// The cause's stable code.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Route(err) => err.code(),
            Self::Authority(err) => err.code(),
            Self::Trust(err) => err.code(),
            Self::Verify(err) => reference_consumer_pull::verify_code(*err),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Route(err) => write!(f, "{err}"),
            Self::Authority(err) => write!(f, "{err}"),
            Self::Trust(err) => write!(f, "{err}"),
            Self::Verify(err) => write!(f, "{err:?}"),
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

/// What [`route`] made of a delivery.
pub enum Routed {
    /// Not this crate's: the program handles it.
    NotOurs,
    /// This crate's, handled: the program returns it as it is.
    Done(Result<Response, Refusal>),
    /// A verified price, for the program to act on, checked to come from the
    /// trust of the feed it names.
    Verified(Result<Verified, Refusal>),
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

/// A sync message to `to` carrying `message`.
fn sync(to: Actor, message: &Message) -> SyncMessage {
    SyncMessage {
        to,
        message: encode(message),
        pda_seeds: BTreeSet::new(),
    }
}

/// The trust actor of `feed_id` in `program`, which a transaction asking for
/// that feed's price declares.
#[must_use]
pub fn trust_actor(program: &AccountId, feed_id: &[u8; 32]) -> Actor {
    Actor::new(trust_address(program, feed_id), *program)
}

/// The config actor of `program`, which every authority call declares.
#[must_use]
pub fn config_actor(program: &AccountId) -> Actor {
    Actor::new(config_address(program), *program)
}

/// The message an actor of `program` sends to ask for `request`'s price. The
/// answer comes back to that actor as [`Routed::Verified`].
#[must_use]
pub fn verify(program: &AccountId, request: Request) -> SyncMessage {
    let feed_id = request.feed_id;
    sync(trust_actor(program, &feed_id), &Message::Verify(request))
        .with_pda_seeds([trust_seed(&feed_id)])
}

/// The bytes of an authority call, for a transaction's root message to the
/// program's actor on the signer's own account.
#[must_use]
pub fn authority_call(call: AuthorityCall) -> Vec<u8> {
    encode(&Message::Authority(call))
}

/// Handles `input` if it is this crate's.
///
/// `genesis` is the build's genesis authority for the pull half: the only key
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
        Message::Trust(call) => Routed::Done(if input.from == Some(config_actor(&program)) {
            change_trust(input, call)
        } else {
            Err(RouteError::NotFromConfig.into())
        }),
        Message::Verify(request) => Routed::Done(verify_at_trust(input, &request)),
        Message::Verified(verified) => Routed::Verified(
            if input.from == Some(trust_actor(&program, &verified.feed_id)) {
                Ok(verified)
            } else {
                Err(RouteError::NotFromItsTrust.into())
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

/// The config checks the authority, then changes itself or a feed's trust:
/// the pull reference consumer's rules, unchanged.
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
        AuthorityCall::RegisterFeedTrust { trust } => {
            authority::authorise(&authority::stored(&input.pre_state)?, &by)?;
            if trust.data_service_id.len() > MAX_DATA_SERVICE_ID_LEN {
                return Err(TrustError::DataServiceIdTooLong {
                    len: trust.data_service_id.len(),
                    max: MAX_DATA_SERVICE_ID_LEN,
                }
                .into());
            }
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
        sync(trust_actor(&program, &feed_id), &Message::Trust(change))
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

/// The trust verifies a payload against its own roster and the pair the
/// request names, and answers the actor that asked.
fn verify_at_trust(input: &ReceiveInput, request: &Request) -> Result<Response, Refusal> {
    let program = input.receiver.program_account_id;
    let Some(from) = input.from.filter(|from| from.program_account_id == program) else {
        return Err(RouteError::NotFromThisProgram.into());
    };
    if input.receiver.account_id != trust_address(&program, &request.feed_id) {
        return Err(RouteError::NotItsTrust.into());
    }
    let registered = trust::live(&input.pre_state, &request.feed_id)?;
    let signers = registered.signer_addresses();
    let config = registered.config(&signers).map_err(TrustError::Config)?;
    // The program's pair against the registration's: two records written by
    // different parties, held against each other.
    let AsSigned { verified, fresh } = verify_price_as_signed(
        &request.payload,
        &config,
        &pull_lib::AssetPair::new(request.base_asset, request.quote_asset),
        &InProgramBackend::new(),
    )
    .map_err(Refusal::Verify)?;
    Ok(Response::keep_state()
        .send(sync(
            from,
            &Message::Verified(Verified {
                feed_id: request.feed_id,
                base_asset: request.base_asset,
                quote_asset: request.quote_asset,
                price_q64: verified.price,
                timestamp_ms: verified.timestamp_ms,
                signers: verified.signers,
                reply: request.reply.clone(),
            }),
        ))
        .timestamp_window(
            TimestampValidityWindow::try_from(fresh)
                .expect("max_age_ms > 0, which the registration's configuration check holds"),
        ))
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
        assert_eq!(code(&route(&governed, KEY.value())), Some(2203));
    }

    #[test]
    fn a_registration_change_from_anything_but_the_config_is_refused() {
        let change = input(
            Actor::new(AccountId::new([1; 32]), PROGRAM),
            Some(Actor::new(KEY, PROGRAM)),
            encode(&Message::Trust(TrustCall::Retire { feed_id: [1; 32] })),
        );
        assert_eq!(code(&route(&change, KEY.value())), Some(2204));
    }

    #[test]
    fn an_authority_call_from_another_program_is_refused() {
        let from_program = input(
            Actor::new(KEY, PROGRAM),
            Some(Actor::new(AccountId::new([3; 32]), PROGRAM)),
            encode(&Message::Authority(AuthorityCall::EstablishAuthority)),
        );
        assert_eq!(code(&route(&from_program, KEY.value())), Some(2202));
    }

    #[test]
    fn tagged_bytes_that_are_no_message_are_refused_and_untagged_ones_pass() {
        let mut garbage = TAG.to_vec();
        garbage.push(0xff);
        let tagged = input(Actor::new(KEY, PROGRAM), None, garbage);
        assert_eq!(code(&route(&tagged, KEY.value())), Some(2201));
        let untagged = input(Actor::new(KEY, PROGRAM), None, vec![0, 1, 2]);
        assert!(matches!(route(&untagged, KEY.value()), Routed::NotOurs));
    }

    #[test]
    fn the_tag_is_its_names_sha256_prefix() {
        assert_eq!(TAG[..], sha2::Sha256::digest(b"kanon::feeds::pull")[..8]);
    }
}
