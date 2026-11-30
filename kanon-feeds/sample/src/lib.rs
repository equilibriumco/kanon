//! A LEZ 0.4 program that hooks in both of Kanon's modes, as a third party's
//! would (U5).
//!
//! It keeps one thing: on each caller's own account, the last price it
//! verified through the pull half and the last bound it had asserted through
//! the push half. Everything else -- the authorities, the trusts and sources,
//! verification, the read of the aggregator -- is `kanon-feeds-pull` and
//! `kanon-feeds-push`, reached by two calls at the top of [`handle`].
//!
//! ```text
//! RecordPulled -> caller's --Verify-->  trust  --Verified--> caller's
//! CheckPushed  -> caller's --Read-->    source --AssertPrice--> aggregator's price
//!                                              --Asserted--> caller's
//! ```
//!
//! A caller's `memo` travels as the request's `reply` and comes back with the
//! answer, which is how the program knows what an answer was for.
#![forbid(unsafe_code)]

use borsh::{BorshDeserialize, BorshSerialize};
use kanon_feeds_pull::Routed as Pulled;
use kanon_feeds_push::Routed as Pushed;

/// The two libraries, re-exported so the guest reaches them through one
/// dependency.
pub use kanon_feeds_pull;
pub use kanon_feeds_push;
use lee_core::program::{ReceiveInput, Response};

/// The program's own messages. A transaction sends either to the program's
/// actor on the caller's own account, which the caller signs for.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Message {
    /// Verify `payload` for the feed and pair, and record the price.
    RecordPulled {
        feed_id: [u8; 32],
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        payload: Vec<u8>,
        memo: Vec<u8>,
    },
    /// Have the aggregator assert the feed's price is at least `at_least_q64`,
    /// and record the bound.
    CheckPushed {
        feed_id: [u8; 32],
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        at_least_q64: u128,
        memo: Vec<u8>,
    },
}

/// What the program keeps on a caller's account.
#[derive(Debug, Clone, Default, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Log {
    pub pulled: Option<PulledPrice>,
    pub pushed: Option<PushedBound>,
}

/// The last price verified through the pull half.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PulledPrice {
    pub feed_id: [u8; 32],
    pub price_q64: u128,
    pub timestamp_ms: u64,
    pub memo: Vec<u8>,
}

/// The last bound asserted through the push half.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PushedBound {
    pub feed_id: [u8; 32],
    pub at_least_q64: u128,
    pub memo: Vec<u8>,
}

/// The program's own refusals, in the 2400 block.
pub const UNDECODABLE: u32 = 2401;
/// A request not signed for by the caller whose account it records on.
pub const NOT_SIGNED: u32 = 2402;
/// A request sent by a program rather than by the transaction.
pub const NOT_FROM_THE_TRANSACTION: u32 = 2403;
/// The caller's account holds bytes that are not a [`Log`].
pub const LOG_UNDECODABLE: u32 = 2404;

/// One delivery.
///
/// # Errors
///
/// The refusal's code: one of this program's, or the pull or push half's.
pub fn handle(
    input: &ReceiveInput,
    pull_genesis: &[u8; 32],
    push_genesis: &[u8; 32],
) -> Result<Response, u32> {
    match kanon_feeds_pull::route(input, pull_genesis) {
        Pulled::NotOurs => {}
        Pulled::Done(done) => return done.map_err(|refusal| refusal.code()),
        Pulled::Verified(verified) => {
            let verified = verified.map_err(|refusal| refusal.code())?;
            let mut log = stored(input)?;
            log.pulled = Some(PulledPrice {
                feed_id: verified.feed_id,
                price_q64: verified.price_q64,
                timestamp_ms: verified.timestamp_ms,
                memo: verified.reply,
            });
            return Ok(write(&log));
        }
    }
    match kanon_feeds_push::route(input, push_genesis) {
        Pushed::NotOurs => {}
        Pushed::Done(done) => return done.map_err(|refusal| refusal.code()),
        Pushed::Asserted(asserted) => {
            let asserted = asserted.map_err(|refusal| refusal.code())?;
            let mut log = stored(input)?;
            log.pushed = Some(PushedBound {
                feed_id: asserted.feed_id,
                at_least_q64: asserted.at_least_q64,
                memo: asserted.reply,
            });
            return Ok(write(&log));
        }
    }

    let message = Message::try_from_slice(&input.message).map_err(|_| UNDECODABLE)?;
    if input.from.is_some() {
        return Err(NOT_FROM_THE_TRANSACTION);
    }
    if !input.is_authorized() {
        return Err(NOT_SIGNED);
    }
    let program = input.receiver.program_account_id;
    Ok(match message {
        Message::RecordPulled {
            feed_id,
            base_asset,
            quote_asset,
            payload,
            memo,
        } => Response::keep_state().send(kanon_feeds_pull::verify(
            &program,
            kanon_feeds_pull::Request {
                feed_id,
                base_asset,
                quote_asset,
                payload,
                reply: memo,
            },
        )),
        Message::CheckPushed {
            feed_id,
            base_asset,
            quote_asset,
            at_least_q64,
            memo,
        } => Response::keep_state().send(kanon_feeds_push::read(
            &program,
            kanon_feeds_push::Request {
                feed_id,
                base_asset,
                quote_asset,
                at_least_q64,
                reply: memo,
            },
        )),
    })
}

fn stored(input: &ReceiveInput) -> Result<Log, u32> {
    if input.pre_state.is_empty() {
        return Ok(Log::default());
    }
    Log::try_from_slice(&input.pre_state).map_err(|_| LOG_UNDECODABLE)
}

fn write(log: &Log) -> Response {
    Response::set_state(borsh::to_vec(log).expect("a log encodes"))
}
