//! The consumer as a LEZ v0.3 program: `plan` and `apply`.
//!
//! `plan` sees the instruction and each account's metadata, never its data;
//! `apply` runs once per account the plan named, with that account's shard and
//! the effect the plan assigned it. So each check lands where its inputs are:
//! signatures, derivations and the payload in `plan`, stored state in the
//! `apply` of the account that stores it.
//!
//! [`try_plan`] and [`try_apply`] return typed refusals, for a host that wants
//! to know why. The guest runs [`plan`] and [`apply`], which fail the
//! transaction with the code in the panic message: v0.3 has no error channel.

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use lee_core::account::{AccountId, ShardData};
use lee_core::program::{AccountMeta, Plan, PlanInput, TimestampValidityWindow};
use pull_lib::{verify_price_as_signed, AsSigned, InProgramBackend};

use crate::address::{config_address, order_address, trust_address};
use crate::authority::{self, AuthorityError};
use crate::order::{terms_still_hold, OpenError, OrderAccount, SettleError};
use crate::trust::{self, FeedTrust, TrustError, TrustState, MAX_DATA_SERVICE_ID_LEN, RETIRED};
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

    // A trust account.
    /// Write this, if nothing live is registered.
    Register(FeedTrust),
    /// Replace the named feed's roster and threshold.
    Rotate {
        feed_id: [u8; 32],
        signers: Vec<[u8; 20]>,
        threshold: u8,
    },
    /// Retire the named feed.
    Retire { feed_id: [u8; 32] },
    /// An order is opening: the registration must price this pair on these
    /// terms.
    Offers {
        feed_id: [u8; 32],
        base_asset: [u8; 32],
        quote_asset: [u8; 32],
        decimals: u8,
        max_age_ms: u64,
    },
    /// A settlement verified against this trust: it must be the stored one.
    TrustIs(FeedTrust),

    // An order account.
    /// Write this order, if the id is unspent.
    Open(OrderAccount),
    /// A settlement filled this order: it must be the stored one, unfilled.
    Fill(OrderAccount),
}

/// The accounts are not the ones the instruction needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountsError {
    /// Too many or too few.
    Count { expected: usize, got: usize },
    /// Not the order account the order id derives to, or not this program's
    /// shard of it.
    WrongOrderAccount,
    /// Not the trust account the feed id derives to, or not this program's
    /// shard of it.
    WrongTrustAccount,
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
            Self::WrongTrustAccount => 1103,
            Self::WrongConfigAccount => 1104,
        }
    }
}

/// Why an instruction was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Accounts(AccountsError),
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
            Self::Accounts(err) => err.code(),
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
            Self::Accounts(err) => write!(f, "{err:?}"),
            Self::Authority(err) => write!(f, "{err}"),
            Self::Trust(err) => write!(f, "{err}"),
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

fn accounts<const N: usize>(input: &PlanInput) -> Result<[AccountMeta; N], AccountsError> {
    <[AccountMeta; N]>::try_from(input.accounts.clone()).map_err(|given| AccountsError::Count {
        expected: N,
        got: given.len(),
    })
}

/// That `account` is `expected`, and this program's shard of it.
fn is(
    account: &AccountMeta,
    program: &AccountId,
    expected: AccountId,
    wrong: AccountsError,
) -> Result<(), AccountsError> {
    if account.account_id == expected && account.program_account_id == *program {
        Ok(())
    } else {
        Err(wrong)
    }
}

fn signed(account: &AccountMeta) -> Option<[u8; 32]> {
    account.is_authorized.then(|| *account.account_id.value())
}

/// `[trust, authority, config]`, the authority signing: the three trust
/// instructions share it.
fn managed(
    input: &PlanInput,
    plan: &mut Plan,
    feed_id: &[u8; 32],
    effect: &Effect,
) -> Result<(), Refusal> {
    let program = input.self_account_id;
    let [trust, authority, config] = accounts::<3>(input)?;
    is(
        &trust,
        &program,
        trust_address(&program, feed_id),
        AccountsError::WrongTrustAccount,
    )?;
    is(
        &config,
        &program,
        config_address(&program),
        AccountsError::WrongConfigAccount,
    )?;
    let by = signed(&authority).ok_or(AuthorityError::NotSigned)?;
    plan.effect(&config, &Effect::Authorised(by));
    plan.effect(&trust, effect);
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
/// Only on an invariant: a trust that passed its configuration check has a
/// nonzero `max_age_ms`, so its freshness window is never empty.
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
            // First, because a build with no genesis key has no caller who
            // could pass anything below, and that is a different fault from
            // getting the key wrong.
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

        Instruction::RegisterFeedTrust { trust } => {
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
            let feed_id = trust.feed_id;
            managed(input, &mut plan, &feed_id, &Effect::Register(trust))?;
        }
        Instruction::RotateSigners {
            feed_id,
            signers,
            threshold,
        } => managed(
            input,
            &mut plan,
            &feed_id,
            &Effect::Rotate {
                feed_id,
                signers,
                threshold,
            },
        )?,
        Instruction::DeregisterFeedTrust { feed_id } => {
            managed(input, &mut plan, &feed_id, &Effect::Retire { feed_id })?;
        }

        Instruction::OpenOrder {
            order_id,
            feed_id,
            base_asset,
            quote_asset,
            decimals,
            max_age_ms,
            limit_price_q64,
        } => {
            let [order, owner, trust] = accounts::<3>(input)?;
            is(
                &order,
                &program,
                order_address(&program, &order_id),
                AccountsError::WrongOrderAccount,
            )?;
            is(
                &trust,
                &program,
                trust_address(&program, &feed_id),
                AccountsError::WrongTrustAccount,
            )?;
            let owner = signed(&owner).ok_or(OpenError::OwnerDidNotSign)?;
            plan.effect(
                &order,
                &Effect::Open(OrderAccount {
                    owner,
                    feed_id,
                    base_asset,
                    quote_asset,
                    decimals,
                    max_age_ms,
                    limit_price_q64,
                    filled: false,
                }),
            );
            plan.effect(
                &trust,
                &Effect::Offers {
                    feed_id,
                    base_asset,
                    quote_asset,
                    decimals,
                    max_age_ms,
                },
            );
        }

        Instruction::Settle {
            order_id,
            order: claimed,
            trust: registered,
            payload,
        } => {
            let [order, trust] = accounts::<2>(input)?;
            is(
                &order,
                &program,
                order_address(&program, &order_id),
                AccountsError::WrongOrderAccount,
            )?;
            // The order decides the feed, so the trust account is the order's
            // feed's, whatever the instruction's trust names.
            is(
                &trust,
                &program,
                trust_address(&program, &claimed.feed_id),
                AccountsError::WrongTrustAccount,
            )?;
            // Every check here is a comparison: nothing recovers a signature
            // until the cheap refusals have had their turn.
            if claimed.filled {
                return Err(SettleError::AlreadyFilled.into());
            }
            if registered.feed_id != claimed.feed_id {
                return Err(SettleError::OrderIsForAnotherFeed.into());
            }
            terms_still_hold(&registered, &claimed)?;

            // The order's pair against the trust's configuration: two
            // independently written records held against each other, which is
            // what makes the pair comparison a check. An authority that retired
            // the feed and registered it again under another pair meets
            // `AssetMismatch` here.
            let signers = registered.signer_addresses();
            let config = registered
                .config(&signers)
                .map_err(|err| SettleError::Trust(TrustError::Config(err)))?;
            let AsSigned { verified, fresh } = verify_price_as_signed(
                &payload,
                &config,
                &pull_lib::AssetPair::new(claimed.base_asset, claimed.quote_asset),
                &InProgramBackend::new(),
            )
            .map_err(SettleError::Verify)?;
            if verified.price < claimed.limit_price_q64 {
                return Err(SettleError::LimitNotReached {
                    price: verified.price,
                    limit: claimed.limit_price_q64,
                }
                .into());
            }

            plan.effect(&order, &Effect::Fill(claimed));
            plan.effect(&trust, &Effect::TrustIs(registered));
            // Staleness is the chain's to enforce, under the registration's
            // window, which `terms_still_hold` held to the order's.
            plan.timestamp_window(
                TimestampValidityWindow::try_from(fresh)
                    .expect("max_age_ms > 0, which the configuration check above holds"),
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

        Effect::Register(new) => match TrustState::read(shard) {
            Ok(TrustState::Unregistered | TrustState::Retired) => {
                Ok(Some(encoded(&new, TrustError::TrustTooLarge.into())?))
            }
            Ok(TrustState::Registered(_)) => Err(TrustError::AlreadyRegistered.into()),
            Err(error) => Err(error.into()),
        },
        Effect::Rotate {
            feed_id,
            signers,
            threshold,
        } => {
            let mut stored = trust::live(shard, &feed_id)?;
            stored.signers = signers;
            stored.threshold = threshold;
            // Before the write, so a rotation that would leave the feed
            // unverifiable is refused while the old set is still in place.
            stored
                .config(&stored.signer_addresses())
                .map_err(TrustError::Config)?;
            Ok(Some(encoded(&stored, TrustError::TrustTooLarge.into())?))
        }
        Effect::Retire { feed_id } => {
            trust::live(shard, &feed_id)?;
            Ok(Some(RETIRED.to_vec()))
        }
        Effect::Offers {
            feed_id,
            base_asset,
            quote_asset,
            decimals,
            max_age_ms,
        } => {
            let registered = trust::live(shard, &feed_id).map_err(OpenError::Trust)?;
            // The owner's expectation against the program's registration, once,
            // here. Nothing on the wire says which assets a feed prices, so this
            // is the only place a mislabelled registration can be caught, and
            // the owner is the party that has to catch it.
            if registered.pair() != pull_lib::AssetPair::new(base_asset, quote_asset) {
                return Err(OpenError::PairMismatch.into());
            }
            if registered.decimals != decimals || registered.max_age_ms != max_age_ms {
                return Err(OpenError::TermsMismatch.into());
            }
            Ok(None)
        }
        Effect::TrustIs(claimed) => {
            let stored = trust::live(shard, &claimed.feed_id).map_err(SettleError::Trust)?;
            if stored != claimed {
                return Err(SettleError::Trust(TrustError::TrustChanged).into());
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
    }
}

/// The exit code the guest halts with when it refuses: the refusal's code
/// divided by 100, which is the block it belongs to, and never zero.
///
/// A refusal ends the run with `env::exit` rather than a panic because LEZ v0.3
/// charges the two differently: a non-zero exit pays the cycles it ran, a panic
/// pays the transaction's whole declared gas limit. An exit code is a `u8` and
/// the codes are not, so the guest logs the whole code beside it as
/// `pull:<code> <cause>`; the exit code is what LEZ's own error reports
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
mod tests {
    use super::*;

    #[test]
    fn a_refusal_exits_with_its_hundred_and_never_with_zero() {
        assert_eq!(exit_code(107), 1);
        assert_eq!(exit_code(1409), 14);
        assert_eq!(exit_code(2109), 21);
        assert_eq!(exit_code(99), 1, "an exit of zero would read as success");
        assert_eq!(exit_code(u32::MAX), u8::MAX);
    }
    use pull_lib::{BackendError, ConfigError, DecodeError, VerifyError};

    fn trust() -> FeedTrust {
        FeedTrust {
            data_service_id: "redstone-primary-prod".to_owned(),
            feed_id: crate::padded(b"BTC"),
            base_asset: [1; 32],
            quote_asset: [2; 32],
            decimals: 8,
            max_age_ms: 60_000,
            signers: vec![[3; 20], [4; 20], [5; 20]],
            threshold: 2,
        }
    }

    fn code(effect: Effect, shard: &[u8]) -> u32 {
        try_apply(effect, shard).expect_err("refused").code()
    }

    /// One representative of every cause, across every layer. A cause two
    /// layers reach (the configuration, a trust state) appears once.
    #[allow(clippy::too_many_lines)]
    fn every_cause() -> Vec<Refusal> {
        let config = [
            ConfigError::NoSigners,
            ConfigError::ThresholdZero,
            ConfigError::ThresholdExceedsSigners {
                threshold: 2,
                signers: 1,
            },
            ConfigError::TooManySigners {
                signers: 33,
                max: 32,
            },
            ConfigError::DuplicateSigner,
            ConfigError::ZeroSignerAddress,
            ConfigError::FeedIdTooLong { len: 33 },
            ConfigError::ZeroFeedId,
            ConfigError::DecimalsOutOfRange {
                decimals: 40,
                max: 38,
            },
            ConfigError::MaxAgeZero,
            ConfigError::MaxAgeTooLarge {
                max_age_ms: u64::MAX,
                max: 900_000,
            },
        ];
        let decode = [
            DecodeError::MissingMarker,
            DecodeError::Truncated,
            DecodeError::LengthOutOfRange,
            DecodeError::NumberOverflow,
            DecodeError::TooLong { len: 1, max: 0 },
            DecodeError::NoDataPackages,
            DecodeError::NoDataPoints,
            DecodeError::ZeroWidthValue,
            DecodeError::TrailingBytes(3),
        ];
        let backend = [
            BackendError::InvalidRecoveryId,
            BackendError::InvalidSignature,
            BackendError::RecoveryFailed,
        ];
        let verify = [
            VerifyError::UnauthorisedSigner,
            VerifyError::ThresholdNotMet {
                met: 1,
                required: 2,
            },
            VerifyError::AssetMismatch,
            VerifyError::StalePackage,
            VerifyError::FuturePackage,
            VerifyError::ValueOutOfRange,
            VerifyError::ScalingOutOfRange,
            VerifyError::TimestampMismatch {
                expected: 1,
                found: 2,
            },
            VerifyError::TooManyPackages { max: 32 },
        ];
        let authority = [
            AuthorityError::NotEstablished,
            AuthorityError::ConfigUndecodable,
            AuthorityError::NotSigned,
            AuthorityError::Unauthorised,
            AuthorityError::NoGenesisAuthority,
            AuthorityError::AlreadyEstablished,
            AuthorityError::NotGenesisKey,
            AuthorityError::NomineeIsZero,
            AuthorityError::NoNomination,
            AuthorityError::NotTheNominee,
        ];
        let trust = [
            TrustError::AlreadyRegistered,
            TrustError::NotRegistered,
            TrustError::Deregistered,
            TrustError::TrustUndecodable,
            TrustError::FeedMismatch,
            TrustError::DataServiceIdTooLong { len: 65, max: 64 },
            TrustError::TrustTooLarge,
            TrustError::TrustChanged,
        ];
        let mut causes: Vec<Refusal> = vec![
            AccountsError::Count {
                expected: 2,
                got: 1,
            }
            .into(),
            AccountsError::WrongOrderAccount.into(),
            AccountsError::WrongTrustAccount.into(),
            AccountsError::WrongConfigAccount.into(),
            OpenError::OwnerDidNotSign.into(),
            OpenError::AlreadyOpen.into(),
            OpenError::PairMismatch.into(),
            OpenError::TermsMismatch.into(),
            OpenError::OrderTooLarge.into(),
            SettleError::NoOrder.into(),
            SettleError::OrderUndecodable.into(),
            SettleError::AlreadyFilled.into(),
            SettleError::OrderIsForAnotherFeed.into(),
            SettleError::OrderTooLarge.into(),
            SettleError::LimitNotReached { price: 1, limit: 2 }.into(),
            SettleError::ScaleChanged {
                priced_at: 8,
                registered: 6,
            }
            .into(),
            SettleError::WindowChanged {
                priced_at: 1,
                registered: 2,
            }
            .into(),
            SettleError::OrderChanged.into(),
        ];
        causes.extend(config.map(|e| Refusal::Trust(TrustError::Config(e))));
        causes.extend(
            decode.map(|e| Refusal::Settle(SettleError::Verify(VerifyError::Malformed(e)))),
        );
        causes.extend(
            backend.map(|e| Refusal::Settle(SettleError::Verify(VerifyError::InvalidSignature(e)))),
        );
        causes.extend(verify.map(|e| Refusal::Settle(SettleError::Verify(e))));
        causes.extend(authority.map(Refusal::Authority));
        causes.extend(trust.map(Refusal::Trust));
        causes
    }

    #[test]
    fn the_reserved_numbers_stay_unused() {
        // v0.2's ownership and clock refusals, which v0.3 made
        // structural or the chain's. A number a caller learned for one cause
        // must not come back meaning another.
        let reserved = [1207, 1212, 1303, 1306, 2002, 1901, 1902, 1903, 1904];
        for cause in every_cause() {
            assert!(
                !reserved.contains(&cause.code()),
                "{cause:?} reuses a reserved number"
            );
        }
    }

    #[test]
    fn no_two_causes_answer_with_the_same_number() {
        let causes = every_cause();
        for (i, left) in causes.iter().enumerate() {
            for right in &causes[i + 1..] {
                assert_ne!(left.code(), right.code(), "{left:?} and {right:?}");
            }
        }
    }

    #[test]
    fn a_cause_keeps_its_number_by_every_route() {
        let pairs: [(Refusal, Refusal); 3] = [
            (
                TrustError::Config(ConfigError::ThresholdZero).into(),
                SettleError::Verify(VerifyError::InvalidConfig(ConfigError::ThresholdZero)).into(),
            ),
            (
                TrustError::Deregistered.into(),
                OpenError::Trust(TrustError::Deregistered).into(),
            ),
            (
                TrustError::Deregistered.into(),
                SettleError::Trust(TrustError::Deregistered).into(),
            ),
        ];
        for (left, right) in pairs {
            assert_eq!(left.code(), right.code(), "{left:?} and {right:?}");
        }
    }

    #[test]
    fn a_shard_that_does_not_decode_is_reported_as_such() {
        let garbage = [0xFFu8; 7];
        assert_eq!(code(Effect::Authorised([1; 32]), &garbage), 1202);
        assert_eq!(code(Effect::TrustIs(trust()), &garbage), 2004);
        assert_eq!(code(Effect::Fill(order()), &garbage), 1402);
        assert_eq!(
            code(Effect::Register(trust()), &garbage),
            2004,
            "a corrupted trust shard is reported as one, not as a registered trust"
        );
    }

    fn order() -> OrderAccount {
        OrderAccount {
            owner: [9; 32],
            feed_id: trust().feed_id,
            base_asset: [1; 32],
            quote_asset: [2; 32],
            decimals: 8,
            max_age_ms: 60_000,
            limit_price_q64: 1,
            filled: false,
        }
    }

    #[test]
    fn the_retired_marker_cannot_be_a_trust() {
        assert_eq!(TrustState::read(RETIRED), Ok(TrustState::Retired));
        let smallest = FeedTrust {
            data_service_id: String::new(),
            signers: Vec::new(),
            ..trust()
        };
        assert!(RETIRED.len() < borsh::to_vec(&smallest).expect("encodes").len());
        assert!(FeedTrust::try_from_slice(RETIRED).is_err());
    }

    #[test]
    fn the_largest_trust_fits_a_shard() {
        let max = u8::try_from(pull_lib::MAX_SIGNERS).expect("fits");
        let largest = FeedTrust {
            data_service_id: "x".repeat(MAX_DATA_SERVICE_ID_LEN),
            signers: (1..=max).map(|i| [i; 20]).collect(),
            threshold: max,
            ..trust()
        };
        try_apply(Effect::Register(largest), &[]).expect("fits");
    }
}
