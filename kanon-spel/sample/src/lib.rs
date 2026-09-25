//! A program that hooks in both of Kanon's feed modes through the SPEL
//! extensions (M4-17, U5).
//!
//! Everything Kanon-specific here is the two marker attributes, the two
//! dependencies in `Cargo.toml`, one account per instruction and one call. The
//! authority, the per-feed registrations and the verification come from
//! `kanon-spel-pull` and `kanon-spel-push`, and appear in this program's
//! dispatcher and IDL as `kanon_pull_*` and `kanon_push_*` instructions.
//!
//! What the program does with a price is its own business, and here it is the
//! least a program could do with one: record it. `record_pulled_price` verifies a
//! RedStone payload inline; `record_pushed_price` reads what Kanon's aggregator
//! published. Both write the result to the same per-feed account, so a reader can
//! see the two modes answer one question.
//!
//! The marker attributes are bare and not imported. SPEL matches a marker by its
//! name, `#[lez_program]` removes it, and a path such as
//! `#[kanon_spel_pull::kanon_pull]` would not be matched.

use spel_framework::prelude::*;

/// The seed this program's per-feed price record derives from, after the feed id.
pub const LAST_PRICE_SEED: &str = "SAMPLE_LAST_PRICE";

/// What this program records for a feed: the last price it acted on.
#[account_type]
#[derive(BorshSerialize, BorshDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct LastPrice {
    /// On RFP-019's `Q64.64` scale, whichever mode it came from.
    pub price_q64: u128,
    /// When the observation behind it was taken.
    pub timestamp_ms: u64,
}

/// The record's post-state: claimed for this program on its first write,
/// rewritten after that, and refused if some other program owns the address.
fn store(
    last: AccountWithMetadata,
    feed_id: &[u8; 32],
    price: &LastPrice,
    self_program_id: ProgramId,
) -> Result<AccountPostState, SpelError> {
    let first = last.account == Account::default();
    if !first && last.account.program_owner != self_program_id {
        return Err(SpelError::custom(
            1,
            "the price record's address belongs to another program",
        ));
    }
    let mut account = last.account;
    account.data = borsh::to_vec(price)
        .map_err(|_| SpelError::SerializationError {
            message: "encoding the price record failed".into(),
        })?
        .try_into()
        .map_err(|_| SpelError::SerializationError {
            message: "the price record does not fit".into(),
        })?;
    Ok(if first {
        AutoClaim::pda_from_seeds(&[feed_id, &seed_from_str(LAST_PRICE_SEED)])
            .to_post_state(account)
    } else {
        AccountPostState::new(account)
    })
}

// Inside the module, every return is spelled `spel_framework::SpelOutput::execute`
// rather than `SpelOutput::execute`. `#[lez_program]` rewrites a call spelled with
// exactly those two segments into `execute_with_claims`, which takes plain
// accounts and applies the auto-claims its `#[account]` constraints imply, the
// signer one included. These instructions build their own post-states, so they
// use the spelling the rewrite does not match, as Kanon's own guests do.
#[lez_program]
#[kanon_pull]
#[kanon_push]
pub mod kanon_spel_sample {
    #[allow(unused_imports)]
    use super::*;

    /// Verifies a RedStone payload for one feed and records the price.
    ///
    /// Expected accounts: `last`, this program's record for the feed; `trust`,
    /// what the authority registered for it through `kanon_pull_register_feed`;
    /// `clock`, the chain's clock account.
    ///
    /// # Errors
    ///
    /// The extension's refusal, carrying the reference consumers' code, or a
    /// price record at an address another program owns.
    #[allow(
        clippy::too_many_arguments,
        clippy::needless_pass_by_value,
        reason = "the pair is the program's own expectation, held against the registration, and SPEL passes instruction arguments by value"
    )]
    #[instruction]
    pub fn record_pulled_price(
        ctx: ProgramContext,
        #[account(mut, pda = [arg("feed_id"), r#const("SAMPLE_LAST_PRICE")])]
        last: AccountWithMetadata,
        #[account(pda = [arg("feed_id"), r#const("KANON_PULL_TRUST")])] trust: AccountWithMetadata,
        clock: AccountWithMetadata,
        feed_id: [u8; 32],
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        payload: Vec<u8>,
    ) -> SpelResult {
        let verified = kanon_spel_pull::verify(
            &trust,
            &clock,
            feed_id,
            &kanon_spel_pull::AssetPair::new(base_asset, quote_asset),
            &payload,
            ctx.self_program_id,
        )?;
        let price = LastPrice {
            price_q64: verified.price,
            timestamp_ms: verified.timestamp_ms,
        };
        let last = store(last, &feed_id, &price, ctx.self_program_id)?;
        Ok(spel_framework::SpelOutput::execute(
            vec![
                last,
                AccountPostState::new(trust.account),
                AccountPostState::new(clock.account),
            ],
            vec![],
        ))
    }

    /// Reads the price Kanon's aggregator published for one feed and records it.
    ///
    /// Expected accounts: `last`; `source`, what the authority registered for the
    /// feed through `kanon_push_register_source`; `price`, the aggregator's price
    /// account for the feed; `clock`.
    ///
    /// # Errors
    ///
    /// The extension's refusal, carrying the reference consumers' code, or a
    /// price record at an address another program owns.
    #[allow(
        clippy::too_many_arguments,
        clippy::needless_pass_by_value,
        reason = "the pair is the program's own expectation, held against the registration, and SPEL passes instruction arguments by value"
    )]
    #[instruction]
    pub fn record_pushed_price(
        ctx: ProgramContext,
        #[account(mut, pda = [arg("feed_id"), r#const("SAMPLE_LAST_PRICE")])]
        last: AccountWithMetadata,
        #[account(pda = [arg("feed_id"), r#const("KANON_READ_SOURCE")])]
        source: AccountWithMetadata,
        price: AccountWithMetadata,
        clock: AccountWithMetadata,
        feed_id: [u8; 32],
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
    ) -> SpelResult {
        let published = kanon_spel_push::read(
            &source,
            &price,
            &clock,
            feed_id,
            &base_asset,
            &quote_asset,
            ctx.self_program_id,
        )?;
        let record = LastPrice {
            price_q64: published.price_q64,
            timestamp_ms: published.timestamp_ms,
        };
        let last = store(last, &feed_id, &record, ctx.self_program_id)?;
        Ok(spel_framework::SpelOutput::execute(
            vec![
                last,
                AccountPostState::new(source.account),
                AccountPostState::new(price.account),
                AccountPostState::new(clock.account),
            ],
            vec![],
        ))
    }
}
