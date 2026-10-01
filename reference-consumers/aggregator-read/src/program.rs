//! The consumer as a LEZ v0.3 program: `plan` and `apply`.
//!
//! `plan` sees the instruction and each account's metadata, never its data;
//! `apply` runs once per account the plan named, with that account's shard and
//! the effect the plan assigned it. A settlement names three: the order and
//! the source, this program's own shards, and the price account, which is the
//! *aggregator's* shard. `plan` inspects that one (`Plan::inspect`), so this
//! program's `apply` runs against the aggregator's bytes, able to refuse and
//! unable to write.
//!
//! [`try_plan`] and [`try_apply`] return typed refusals; the guest runs
//! [`plan`] and [`apply`], which fail the transaction with the code in the
//! panic message.

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use lee_core::account::{AccountId, ShardData};
use lee_core::program::{AccountMeta, Plan, PlanInput, TimestampValidityWindow};

use crate::address::{config_address, order_address, source_address};
use crate::authority::{self, AuthorityError};
use crate::order::{terms_still_hold, OpenError, OrderAccount, SettleError};
use crate::read::{fresh_while, price_account_address, read_published, ReadError};
use crate::source::{self, PriceSource, SourceError, SourceState, RETIRED};
use crate::Instruction;

/// What `plan` asks one account's `apply` to do.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Effect {
    // The config account.
    /// The stored authority must be this signer.
    Authorised([u8; 32]),
    /// Establish the authority as this key.
    Establish([u8; 32]),
    /// The authority, `by`, nominates `nominee`.
    Nominate { by: [u8; 32], nominee: [u8; 32] },
    /// The nominee, `by`, takes the authority.
    Accept { by: [u8; 32] },

    // A source account.
    /// Write this, if nothing live is registered.
    Register(PriceSource),
    /// Point the named feed at another aggregator.
    Follow {
        feed_id: [u8; 32],
        aggregator: AccountId,
    },
    /// Retire the named feed's source.
    Retire { feed_id: [u8; 32] },
    /// An order is opening: the source must price this pair under this window.
    Offers {
        feed_id: [u8; 32],
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        max_age_ms: u64,
    },
    /// A settlement read this source: it must be the stored one.
    SourceIs(PriceSource),

    // An order account.
    /// Write this order, if the id is unspent.
    Open(OrderAccount),
    /// A settlement filled this order: it must be the stored one, unfilled.
    Fill(OrderAccount),

    // The aggregator's shard of a price account: read, never written.
    /// The published price must be for this pair, observed no earlier than
    /// `observed_ms`, and at least `limit`.
    PriceReaches {
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        observed_ms: u64,
        limit: u128,
    },
}

/// The accounts are not the ones the instruction needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountsError {
    /// Too many or too few.
    Count { expected: usize, got: usize },
    /// Not the order account the order id derives to, or not this program's
    /// shard of it.
    WrongOrderAccount,
    /// Not the source account the feed id derives to, or not this program's
    /// shard of it.
    WrongSourceAccount,
    /// Not this program's config account.
    WrongConfigAccount,
}

impl AccountsError {
    /// A stable number per cause, in this program's 1100 block.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Count { .. } => 1101,
            Self::WrongOrderAccount => 1102,
            Self::WrongSourceAccount => 1103,
            Self::WrongConfigAccount => 1104,
        }
    }
}

/// Why an instruction was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Accounts(AccountsError),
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
            Self::Accounts(err) => err.code(),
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
            Self::Accounts(err) => write!(f, "{err:?}"),
            Self::Authority(err) => write!(f, "{err}"),
            Self::Source(err) => write!(f, "{err}"),
            Self::Open(err) => write!(f, "{err}"),
            Self::Settle(err) => write!(f, "{err}"),
        }
    }
}

impl From<AccountsError> for Refusal {
    fn from(err: AccountsError) -> Self {
        Self::Accounts(err)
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

fn accounts<const N: usize>(input: &PlanInput) -> Result<[AccountMeta; N], AccountsError> {
    <[AccountMeta; N]>::try_from(input.accounts.clone()).map_err(|given| AccountsError::Count {
        expected: N,
        got: given.len(),
    })
}

/// That `account` is `expected`, in the shard of `owner`.
fn is<E>(account: &AccountMeta, owner: &AccountId, expected: AccountId, wrong: E) -> Result<(), E> {
    if account.account_id == expected && account.program_account_id == *owner {
        Ok(())
    } else {
        Err(wrong)
    }
}

fn signed(account: &AccountMeta) -> Option<[u8; 32]> {
    account.is_authorized.then(|| *account.account_id.value())
}

/// `[source, authority, config]`, the authority signing: the three source
/// instructions share it.
fn managed(
    input: &PlanInput,
    plan: &mut Plan,
    feed_id: &[u8; 32],
    effect: &Effect,
) -> Result<(), Refusal> {
    let program = input.self_account_id;
    let [source, authority, config] = accounts::<3>(input)?;
    is(
        &source,
        &program,
        source_address(&program, feed_id),
        AccountsError::WrongSourceAccount,
    )?;
    is(
        &config,
        &program,
        config_address(&program),
        AccountsError::WrongConfigAccount,
    )?;
    let by = signed(&authority).ok_or(AuthorityError::NotSigned)?;
    plan.effect(&config, &Effect::Authorised(by));
    plan.effect(&source, effect);
    Ok(())
}

/// `[config, signer]`: the three authority instructions share it.
fn authority_accounts(input: &PlanInput) -> Result<(AccountMeta, [u8; 32]), Refusal> {
    let program = input.self_account_id;
    let [config, signer] = accounts::<2>(input)?;
    is(
        &config,
        &program,
        config_address(&program),
        AccountsError::WrongConfigAccount,
    )?;
    let by = signed(&signer).ok_or(AuthorityError::NotSigned)?;
    Ok((config, by))
}

/// The plan for `instruction`, as a host can call it.
///
/// # Errors
///
/// A [`Refusal`] with the cause's code.
///
/// # Panics
///
/// Only on an invariant: a registered source has a nonzero `max_age_ms`, so
/// its freshness window is never empty.
#[allow(clippy::too_many_lines)]
pub fn try_plan(
    input: &PlanInput,
    instruction: Instruction,
    genesis: &[u8; 32],
) -> Result<Plan, Refusal> {
    let program = input.self_account_id;
    let mut plan = Plan::new(input);
    match instruction {
        Instruction::EstablishAuthority => {
            if *genesis == [0u8; 32] {
                return Err(AuthorityError::NoGenesisAuthority.into());
            }
            let (config, by) = authority_accounts(input)?;
            if by != *genesis {
                return Err(AuthorityError::NotGenesisKey.into());
            }
            plan.effect(&config, &Effect::Establish(by));
        }
        Instruction::NominateAuthority { nominee } => {
            let (config, by) = authority_accounts(input)?;
            if nominee == [0u8; 32] {
                return Err(AuthorityError::NomineeIsZero.into());
            }
            plan.effect(&config, &Effect::Nominate { by, nominee });
        }
        Instruction::AcceptAuthority => {
            let (config, by) = authority_accounts(input)?;
            plan.effect(&config, &Effect::Accept { by });
        }

        Instruction::RegisterPriceSource { source } => {
            source::check(&source)?;
            let feed_id = source.feed_id;
            managed(input, &mut plan, &feed_id, &Effect::Register(source))?;
        }
        Instruction::UpdateAggregator {
            feed_id,
            aggregator,
        } => {
            if *aggregator.value() == [0u8; 32] {
                return Err(SourceError::AggregatorIsZero.into());
            }
            managed(
                input,
                &mut plan,
                &feed_id,
                &Effect::Follow {
                    feed_id,
                    aggregator,
                },
            )?;
        }
        Instruction::DeregisterPriceSource { feed_id } => {
            managed(input, &mut plan, &feed_id, &Effect::Retire { feed_id })?;
        }

        Instruction::OpenOrder {
            order_id,
            feed_id,
            base_asset,
            quote_asset,
            max_age_ms,
            limit_price_q64,
        } => {
            let [order, owner, source] = accounts::<3>(input)?;
            is(
                &order,
                &program,
                order_address(&program, &order_id),
                AccountsError::WrongOrderAccount,
            )?;
            is(
                &source,
                &program,
                source_address(&program, &feed_id),
                AccountsError::WrongSourceAccount,
            )?;
            let owner = signed(&owner).ok_or(OpenError::OwnerDidNotSign)?;
            plan.effect(
                &order,
                &Effect::Open(OrderAccount {
                    owner,
                    feed_id,
                    base_asset,
                    quote_asset,
                    max_age_ms,
                    limit_price_q64,
                    filled: false,
                }),
            );
            plan.effect(
                &source,
                &Effect::Offers {
                    feed_id,
                    base_asset,
                    quote_asset,
                    max_age_ms,
                },
            );
        }

        Instruction::Settle {
            order_id,
            order: claimed,
            source: registered,
            observed_ms,
        } => {
            let [order, source, price] = accounts::<3>(input)?;
            is(
                &order,
                &program,
                order_address(&program, &order_id),
                AccountsError::WrongOrderAccount,
            )?;
            // The order decides the feed.
            is(
                &source,
                &program,
                source_address(&program, &claimed.feed_id),
                AccountsError::WrongSourceAccount,
            )?;
            if claimed.filled {
                return Err(SettleError::AlreadyFilled.into());
            }
            if registered.feed_id != claimed.feed_id {
                return Err(SettleError::OrderIsForAnotherFeed.into());
            }
            terms_still_hold(&registered, &claimed)?;
            // The address and the shard together: the account the source's
            // aggregator derives for the feed, in that aggregator's shard, which
            // nobody but the aggregator can have written.
            is(
                &price,
                &registered.aggregator,
                price_account_address(&registered.aggregator, &claimed.feed_id),
                SettleError::Read(ReadError::WrongAccount),
            )?;

            plan.effect(&order, &Effect::Fill(claimed.clone()));
            plan.effect(&source, &Effect::SourceIs(registered.clone()));
            plan.inspect(
                &price,
                registered.aggregator,
                &Effect::PriceReaches {
                    base_asset: registered.base_asset,
                    quote_asset: registered.quote_asset,
                    observed_ms,
                    limit: claimed.limit_price_q64,
                },
            );
            plan.timestamp_window(
                TimestampValidityWindow::try_from(fresh_while(observed_ms, registered.max_age_ms))
                    .expect("a registered window is nonzero"),
            );
        }
    }
    Ok(plan)
}

fn encoded<T: BorshSerialize>(value: &T, too_large: Refusal) -> Result<Vec<u8>, Refusal> {
    let bytes = borsh::to_vec(value).map_err(|_| too_large)?;
    ShardData::try_from(bytes.clone()).map_err(|_| too_large)?;
    Ok(bytes)
}

fn config_bytes(config: &authority::ConfigAccount) -> Vec<u8> {
    borsh::to_vec(config).expect("a config is fixed-size and encodes")
}

/// One account's step, as a host can call it. `Ok(None)` keeps the shard as it
/// is, `Ok(Some(bytes))` replaces it.
///
/// # Errors
///
/// A [`Refusal`] with the cause's code.
///
/// # Panics
///
/// Only if borsh cannot encode an authority, which is fixed-size.
#[allow(clippy::too_many_lines)]
pub fn try_apply(effect: Effect, shard: &[u8]) -> Result<Option<Vec<u8>>, Refusal> {
    match effect {
        Effect::Authorised(by) => {
            authority::authorise(&authority::stored(shard)?, &by)?;
            Ok(None)
        }
        Effect::Establish(genesis) => {
            Ok(Some(config_bytes(&authority::establish(shard, &genesis)?)))
        }
        Effect::Nominate { by, nominee } => Ok(Some(config_bytes(&authority::nominate(
            &authority::stored(shard)?,
            &by,
            nominee,
        )?))),
        Effect::Accept { by } => Ok(Some(config_bytes(&authority::accept(
            &authority::stored(shard)?,
            &by,
        )?))),

        Effect::Register(new) => match SourceState::read(shard) {
            Ok(SourceState::Unregistered | SourceState::Retired) => {
                Ok(Some(encoded(&new, SourceError::SourceTooLarge.into())?))
            }
            Ok(SourceState::Registered(_)) => Err(SourceError::AlreadyRegistered.into()),
            Err(error) => Err(error.into()),
        },
        Effect::Follow {
            feed_id,
            aggregator,
        } => {
            let stored = source::live(shard, &feed_id)?;
            let followed = PriceSource {
                aggregator,
                ..stored
            };
            Ok(Some(encoded(
                &followed,
                SourceError::SourceTooLarge.into(),
            )?))
        }
        Effect::Retire { feed_id } => {
            source::live(shard, &feed_id)?;
            Ok(Some(RETIRED.to_vec()))
        }
        Effect::Offers {
            feed_id,
            base_asset,
            quote_asset,
            max_age_ms,
        } => {
            let registered = source::live(shard, &feed_id).map_err(OpenError::Source)?;
            if registered.base_asset != base_asset || registered.quote_asset != quote_asset {
                return Err(OpenError::PairMismatch.into());
            }
            if registered.max_age_ms != max_age_ms {
                return Err(OpenError::TermsMismatch.into());
            }
            Ok(None)
        }
        Effect::SourceIs(claimed) => {
            let stored = source::live(shard, &claimed.feed_id).map_err(SettleError::Source)?;
            if stored != claimed {
                return Err(SettleError::Source(SourceError::SourceChanged).into());
            }
            Ok(None)
        }

        Effect::Open(order) => {
            if !shard.is_empty() {
                return Err(OpenError::AlreadyOpen.into());
            }
            Ok(Some(encoded(&order, OpenError::OrderTooLarge.into())?))
        }
        Effect::Fill(claimed) => {
            if shard.is_empty() {
                return Err(SettleError::NoOrder.into());
            }
            let mut stored =
                OrderAccount::try_from_slice(shard).map_err(|_| SettleError::OrderUndecodable)?;
            if stored.filled {
                return Err(SettleError::AlreadyFilled.into());
            }
            if stored != claimed {
                return Err(SettleError::OrderChanged.into());
            }
            stored.filled = true;
            Ok(Some(encoded(&stored, SettleError::OrderTooLarge.into())?))
        }

        Effect::PriceReaches {
            base_asset,
            quote_asset,
            observed_ms,
            limit,
        } => {
            let published = read_published(shard, &base_asset, &quote_asset, observed_ms)
                .map_err(SettleError::Read)?;
            if published.price_q64 < limit {
                return Err(SettleError::LimitNotReached {
                    price: published.price_q64,
                    limit,
                }
                .into());
            }
            // Never a write: this is the aggregator's shard.
            Ok(None)
        }
    }
}

/// The exit code the guest halts with when it refuses: the refusal's code
/// divided by 100, which is the block it belongs to, and never zero.
///
/// A refusal ends the run with `env::exit` rather than a panic because LEZ v0.3
/// charges the two differently: a non-zero exit pays the cycles it ran, a panic
/// pays the transaction's whole declared gas limit. An exit code is a `u8` and
/// the codes are not, so the guest logs the whole code beside it as
/// `read:<code> <cause>`; the exit code is what LEZ's own error reports
/// ("Program exited with non-zero code ...").
#[must_use]
pub fn exit_code(code: u32) -> u8 {
    match u8::try_from(code / 100) {
        Ok(0) => 1,
        Ok(hundred) => hundred,
        Err(_) => u8::MAX,
    }
}

#[cfg(test)]
mod exit_tests {
    use super::exit_code;

    #[test]
    fn a_refusal_exits_with_its_hundred_and_never_with_zero() {
        assert_eq!(exit_code(107), 1);
        assert_eq!(exit_code(1409), 14);
        assert_eq!(exit_code(2109), 21);
        assert_eq!(exit_code(99), 1, "an exit of zero would read as success");
        assert_eq!(exit_code(u32::MAX), u8::MAX);
    }
}
