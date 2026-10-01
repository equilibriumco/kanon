//! The aggregator as a LEZ v0.3 program: `plan` and `apply`.
//!
//! v0.3 runs a program in two phases. `plan` sees the instruction and each
//! account's metadata (its id, whether it signed, which program's shard it
//! names), never its data. `apply` then runs once per account the plan named,
//! with that account's own shard and the effect the plan assigned it. No phase
//! sees two accounts' data, so every check that used to read one account and
//! write another is split: `plan` checks what the instruction and the
//! signatures can answer, and each account's `apply` checks and writes its own
//! data.
//!
//! [`try_plan`] and [`try_apply`] return typed refusals, with the same codes
//! the v0.2 program answered with, so a host (a test, `kanon dry-run`, the
//! relayer's pre-flight) learns exactly why. The guest runs [`plan`] and
//! [`apply`], which fail the transaction with the code in the panic message:
//! v0.3 has no error channel, and a failed transaction is simply not executed.

use borsh::{BorshDeserialize, BorshSerialize};
use core::fmt;
use kanon_idl::OraclePriceAccount;
use lee_core::account::{AccountId, ShardData};
use lee_core::program::{AccountMeta, Plan, PlanInput, TimestampValidityWindow};
use verifier_core::backend::InProgramBackend;
use verifier_core::decode::Payload;
use verifier_core::{
    verify_feed_as_signed, AsSigned, AssetPair, FeedConfig, SignerAddress, VerifyError,
};

use crate::address::{admin_config_id, feed_account_id, price_account_id};
use crate::admin::{self, AdminError};
use crate::feed_account::{FeedState, RETIRED};
use crate::manage::ManageError;
use crate::publish;
use crate::register::RegisterError;
use crate::submit::SubmitError;
use crate::{FeedAccount, Instruction};

/// What `plan` asks one account's `apply` to do.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Effect {
    // The feed account.
    /// Submission: the stored registration must be exactly this one, and live.
    FeedIs(FeedAccount),
    /// Registration: write this, if nothing live is registered.
    Register(FeedAccount),
    /// Replace the named feed's signer set and threshold.
    Rotate {
        feed_id: [u8; 32],
        signers: Vec<[u8; 20]>,
        threshold: u8,
    },
    /// Retire the named feed.
    Retire { feed_id: [u8; 32] },
    /// Pause the named feed.
    Pause { feed_id: [u8; 32] },
    /// Unpause the named feed.
    Unpause { feed_id: [u8; 32] },

    // The price account.
    /// Submission: publish this, if it is newer.
    Publish(OraclePriceAccount),
    /// Registration: if a price is published here, it must price this pair.
    PairIs { base: [u8; 32], quote: [u8; 32] },

    // The admin config account.
    /// The stored authority must be this signer.
    Authorised([u8; 32]),
    /// Establish the authority as this key.
    Initialise([u8; 32]),
    /// The authority, `by`, nominates `new_admin`.
    Nominate { by: [u8; 32], new_admin: [u8; 32] },
    /// The nominee, `by`, takes the authority.
    Accept { by: [u8; 32] },
    /// The authority, `by`, gives it up.
    Revoke { by: [u8; 32] },
}

/// The accounts are not the ones the instruction needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountsError {
    /// Too many or too few.
    Count { expected: usize, got: usize },
    /// Not the feed account the instruction's feed id derives to, or not this
    /// program's shard of it.
    WrongFeedAccount,
    /// Not that feed's price account, or not this program's shard of it.
    WrongPriceAccount,
    /// Not this program's admin config account.
    WrongAdminConfig,
}

impl AccountsError {
    /// Codes in the submission layer's 100 block, after its own.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Count { .. } => 108,
            Self::WrongFeedAccount => 109,
            Self::WrongPriceAccount => 110,
            Self::WrongAdminConfig => 111,
        }
    }
}

/// Why an instruction was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Accounts(AccountsError),
    Submit(SubmitError),
    Register(RegisterError),
    Manage(ManageError),
    Admin(AdminError),
}

impl Refusal {
    /// The cause's stable code.
    #[must_use]
    pub const fn code(&self) -> u32 {
        match self {
            Self::Accounts(err) => err.code(),
            Self::Submit(err) => err.code(),
            Self::Register(err) => err.code(),
            Self::Manage(err) => err.code(),
            Self::Admin(err) => err.code(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Accounts(err) => write!(f, "{err:?}"),
            Self::Submit(err) => write!(f, "{err}"),
            Self::Register(err) => write!(f, "{err}"),
            Self::Manage(err) => write!(f, "{err}"),
            Self::Admin(err) => write!(f, "{err}"),
        }
    }
}

impl From<AccountsError> for Refusal {
    fn from(err: AccountsError) -> Self {
        Self::Accounts(err)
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

fn signed(account: &AccountMeta) -> Result<[u8; 32], AdminError> {
    if account.is_authorized {
        Ok(*account.account_id.value())
    } else {
        Err(AdminError::NotSigned)
    }
}

/// The plan for `instruction`, as a host can call it.
///
/// # Errors
///
/// A [`Refusal`] carrying the code the v0.2 program answered with for the same
/// cause, or one of the v0.3 account checks (108-111).
///
/// # Panics
///
/// Only on an invariant: a registration that passed its configuration check
/// has a nonzero `max_age_ms`, so its window is never empty.
#[allow(clippy::too_many_lines)]
pub fn try_plan(
    input: &PlanInput,
    instruction: Instruction,
    genesis: &[u8; 32],
) -> Result<Plan, Refusal> {
    let program = input.self_account_id;
    let mut plan = Plan::new(input);
    match instruction {
        Instruction::SubmitPrice {
            registration,
            payload,
        } => {
            let [feed, price] = accounts::<2>(input)?;
            is(
                &feed,
                &program,
                feed_account_id(&program, &registration.feed_id),
                AccountsError::WrongFeedAccount,
            )?;
            is(
                &price,
                &program,
                price_account_id(&program, &feed.account_id),
                AccountsError::WrongPriceAccount,
            )?;
            if registration.paused {
                return Err(SubmitError::FeedPaused.into());
            }
            let signers = registration.signer_addresses();
            let config = registration.config(&signers).map_err(SubmitError::Config)?;
            let payload = Payload::decode(&payload)
                .map_err(|e| SubmitError::Verify(VerifyError::Malformed(e)))?;
            let AsSigned { verified, fresh } =
                verify_feed_as_signed(&payload, &config, config.assets(), &InProgramBackend::new())
                    .map_err(SubmitError::Verify)?;

            plan.effect(&feed, &Effect::FeedIs(registration.clone()));
            plan.effect(
                &price,
                &Effect::Publish(publish::price_account(&config, &verified)),
            );
            // Staleness is the chain's to enforce: verification ran at the
            // packages' own moment, and `fresh` is the rule it would have
            // applied against a clock, solved for the clock.
            plan.timestamp_window(
                TimestampValidityWindow::try_from(fresh)
                    .expect("max_age_ms > 0, which the configuration check above holds"),
            );
        }

        Instruction::RegisterFeed {
            feed_id,
            base_asset,
            quote_asset,
            decimals,
            max_age_ms,
            signers,
            threshold,
        } => {
            let [feed, price, config, admin] = accounts::<4>(input)?;
            is(
                &feed,
                &program,
                feed_account_id(&program, &feed_id),
                AccountsError::WrongFeedAccount,
            )?;
            is(
                &price,
                &program,
                price_account_id(&program, &feed.account_id),
                AccountsError::WrongPriceAccount,
            )?;
            is(
                &config,
                &program,
                admin_config_id(&program),
                AccountsError::WrongAdminConfig,
            )?;
            let by = signed(&admin)?;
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

            plan.effect(&config, &Effect::Authorised(by));
            plan.effect(
                &feed,
                &Effect::Register(FeedAccount {
                    feed_id,
                    base_asset,
                    quote_asset,
                    decimals,
                    max_age_ms,
                    signers,
                    threshold,
                    paused: false,
                }),
            );
            plan.effect(
                &price,
                &Effect::PairIs {
                    base: base_asset,
                    quote: quote_asset,
                },
            );
        }

        Instruction::UpdateSignerSet {
            feed_id,
            signers,
            threshold,
        } => managed(
            input,
            &mut plan,
            feed_id,
            &Effect::Rotate {
                feed_id,
                signers,
                threshold,
            },
        )?,
        Instruction::DeregisterFeed { feed_id } => {
            managed(input, &mut plan, feed_id, &Effect::Retire { feed_id })?;
        }
        Instruction::PauseFeed { feed_id } => {
            managed(input, &mut plan, feed_id, &Effect::Pause { feed_id })?;
        }
        Instruction::UnpauseFeed { feed_id } => {
            managed(input, &mut plan, feed_id, &Effect::Unpause { feed_id })?;
        }

        Instruction::InitialiseAdmin => {
            let [config, admin] = admin_accounts(input)?;
            if *genesis == [0u8; 32] {
                return Err(AdminError::NoGenesisAuthority.into());
            }
            let by = signed(&admin)?;
            if by != *genesis {
                return Err(AdminError::NotGenesisAdmin.into());
            }
            plan.effect(&config, &Effect::Initialise(by));
        }
        Instruction::NominateAdmin { new_admin } => {
            let [config, admin] = admin_accounts(input)?;
            if new_admin == [0u8; 32] {
                return Err(AdminError::AuthorityIsZero.into());
            }
            let by = signed(&admin)?;
            plan.effect(&config, &Effect::Nominate { by, new_admin });
        }
        Instruction::AcceptAdmin => {
            let [config, nominee] = admin_accounts(input)?;
            let by = signed(&nominee)?;
            plan.effect(&config, &Effect::Accept { by });
        }
        Instruction::RevokeAdmin => {
            let [config, admin] = admin_accounts(input)?;
            let by = signed(&admin)?;
            plan.effect(&config, &Effect::Revoke { by });
        }
    }
    Ok(plan)
}

/// `[feed, admin config, admin]`, the admin signing: the four feed-management
/// instructions share it.
fn managed(
    input: &PlanInput,
    plan: &mut Plan,
    feed_id: [u8; 32],
    effect: &Effect,
) -> Result<(), Refusal> {
    let program = input.self_account_id;
    let [feed, config, admin] = accounts::<3>(input)?;
    is(
        &feed,
        &program,
        feed_account_id(&program, &feed_id),
        AccountsError::WrongFeedAccount,
    )?;
    is(
        &config,
        &program,
        admin_config_id(&program),
        AccountsError::WrongAdminConfig,
    )?;
    let by = signed(&admin)?;
    plan.effect(&config, &Effect::Authorised(by));
    plan.effect(&feed, effect);
    Ok(())
}

fn admin_accounts(input: &PlanInput) -> Result<[AccountMeta; 2], Refusal> {
    let program = input.self_account_id;
    let [config, admin] = accounts::<2>(input)?;
    is(
        &config,
        &program,
        admin_config_id(&program),
        AccountsError::WrongAdminConfig,
    )?;
    Ok([config, admin])
}

/// A live feed, named by the caller: the management instructions' shared read.
fn live(shard: &[u8], feed_id: &[u8; 32]) -> Result<FeedAccount, ManageError> {
    match FeedState::read(shard).map_err(|_| ManageError::FeedUndecodable)? {
        FeedState::Unregistered => Err(ManageError::FeedNotOurs),
        FeedState::Retired => Err(ManageError::FeedDeregistered),
        FeedState::Registered(stored) if stored.feed_id != *feed_id => {
            Err(ManageError::FeedMismatch)
        }
        FeedState::Registered(stored) => Ok(stored),
    }
}

fn encoded<T: BorshSerialize>(value: &T, too_large: Refusal) -> Result<Vec<u8>, Refusal> {
    let bytes = borsh::to_vec(value).map_err(|_| too_large)?;
    ShardData::try_from(bytes.clone()).map_err(|_| too_large)?;
    Ok(bytes)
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
/// Only if borsh cannot encode a price account or an authority, which are
/// fixed-size.
pub fn try_apply(effect: Effect, shard: &[u8]) -> Result<Option<Vec<u8>>, Refusal> {
    match effect {
        Effect::FeedIs(claimed) => {
            match FeedState::read(shard).map_err(|_| SubmitError::FeedUndecodable)? {
                FeedState::Unregistered => Err(SubmitError::FeedNotOurs.into()),
                FeedState::Retired => Err(SubmitError::FeedDeregistered.into()),
                FeedState::Registered(stored) if stored.paused => {
                    Err(SubmitError::FeedPaused.into())
                }
                FeedState::Registered(stored) if stored != claimed => {
                    Err(SubmitError::RegistrationChanged.into())
                }
                FeedState::Registered(_) => Ok(None),
            }
        }
        Effect::Register(new) => match FeedState::read(shard) {
            Ok(FeedState::Unregistered | FeedState::Retired) => {
                Ok(Some(encoded(&new, RegisterError::FeedTooLarge.into())?))
            }
            Ok(FeedState::Registered(_)) => Err(RegisterError::AlreadyRegistered.into()),
            Err(_) => Err(RegisterError::FeedUndecodable.into()),
        },
        Effect::Rotate {
            feed_id,
            signers,
            threshold,
        } => {
            let mut stored = live(shard, &feed_id)?;
            stored.signers = signers;
            stored.threshold = threshold;
            let addresses = stored.signer_addresses();
            stored.config(&addresses).map_err(ManageError::Config)?;
            Ok(Some(encoded(&stored, ManageError::FeedTooLarge.into())?))
        }
        Effect::Retire { feed_id } => {
            live(shard, &feed_id)?;
            Ok(Some(RETIRED.to_vec()))
        }
        Effect::Pause { feed_id } => {
            let mut stored = live(shard, &feed_id)?;
            if stored.paused {
                return Err(ManageError::AlreadyPaused.into());
            }
            stored.paused = true;
            Ok(Some(encoded(&stored, ManageError::FeedTooLarge.into())?))
        }
        Effect::Unpause { feed_id } => {
            let mut stored = live(shard, &feed_id)?;
            if !stored.paused {
                return Err(ManageError::NotPaused.into());
            }
            stored.paused = false;
            Ok(Some(encoded(&stored, ManageError::FeedTooLarge.into())?))
        }

        Effect::Publish(new) => {
            if shard.is_empty() {
                return Ok(Some(borsh::to_vec(&new).expect("a price account encodes")));
            }
            let mut stored = OraclePriceAccount::try_from_slice(shard)
                .map_err(|_| SubmitError::PriceAccountUndecodable)?;
            publish::update(&mut stored, &new).map_err(SubmitError::Publish)?;
            Ok(Some(
                borsh::to_vec(&stored).expect("a price account encodes"),
            ))
        }
        Effect::PairIs { base, quote } => {
            // An unpublished feed has nothing to keep; anything else has to be
            // a price account, or the guard would pass by not being able to
            // read what it guards.
            if !shard.is_empty() {
                let published = OraclePriceAccount::try_from_slice(shard)
                    .map_err(|_| RegisterError::PriceAccountUndecodable)?;
                let pair = AssetPair::new(
                    *published.base_asset.value(),
                    *published.quote_asset.value(),
                );
                if pair != AssetPair::new(base, quote) {
                    return Err(RegisterError::PairChanged.into());
                }
            }
            Ok(None)
        }

        Effect::Authorised(by) => {
            admin::authorise(&admin::stored(shard)?, &by)?;
            Ok(None)
        }
        Effect::Initialise(genesis) => {
            let established = admin::initialise(shard, &genesis)?;
            Ok(Some(
                borsh::to_vec(&established).expect("an authority encodes"),
            ))
        }
        Effect::Nominate { by, new_admin } => {
            let next = admin::nominate(&admin::stored(shard)?, &by, new_admin)?;
            Ok(Some(borsh::to_vec(&next).expect("an authority encodes")))
        }
        Effect::Accept { by } => {
            let next = admin::accept(&admin::stored(shard)?, &by)?;
            Ok(Some(borsh::to_vec(&next).expect("an authority encodes")))
        }
        Effect::Revoke { by } => {
            let next = admin::revoke(&admin::stored(shard)?, &by)?;
            Ok(Some(borsh::to_vec(&next).expect("an authority encodes")))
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
/// `kanon:<code> <cause>`; the exit code is what LEZ's own error reports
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
    use crate::publish::PublishError;
    use verifier_core::backend::BackendError;
    use verifier_core::decode::DecodeError;
    use verifier_core::feed::MAX_SIGNERS;
    use verifier_core::ConfigError;

    const ADMIN: [u8; 32] = [0xAD; 32];

    fn feed() -> FeedAccount {
        let mut feed_id = [0u8; 32];
        feed_id[..3].copy_from_slice(b"BTC");
        FeedAccount {
            feed_id,
            base_asset: [1; 32],
            quote_asset: [2; 32],
            decimals: 8,
            max_age_ms: 60_000,
            signers: vec![[3; 20], [4; 20], [5; 20]],
            threshold: 2,
            paused: false,
        }
    }

    fn stored(value: &impl BorshSerialize) -> Vec<u8> {
        borsh::to_vec(value).expect("encodes")
    }

    fn written(effect: Effect, shard: &[u8]) -> Vec<u8> {
        try_apply(effect, shard).expect("applies").expect("writes")
    }

    fn code(effect: Effect, shard: &[u8]) -> u32 {
        try_apply(effect, shard).expect_err("refused").code()
    }

    /// One representative of every cause an instruction can be refused for.
    /// A cause two instructions share (101, 102, 106, the 300 block) appears
    /// once: see `a_shared_cause_keeps_one_number`.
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
        // 605 and 606 are not reachable on chain (the window refuses first),
        // and `kanon dry-run` still answers them, so they keep their numbers.
        let verify = [
            VerifyError::UnauthorisedSigner,
            VerifyError::ThresholdNotMet {
                met: 1,
                required: 2,
            },
            VerifyError::TimestampMismatch {
                expected: 1,
                found: 2,
            },
            VerifyError::TooManyPackages { max: 32 },
            VerifyError::StalePackage,
            VerifyError::FuturePackage,
            VerifyError::AssetMismatch,
            VerifyError::ValueOutOfRange,
            VerifyError::ScalingOutOfRange,
        ];
        let publish = [
            PublishError::AssetMismatch,
            PublishError::SourceMismatch,
            PublishError::NotNewer {
                stored: 2,
                offered: 1,
            },
        ];
        let admin = [
            AdminError::ConfigUndecodable,
            AdminError::NotSigned,
            AdminError::Unauthorised,
            AdminError::NoAuthority,
            AdminError::NotGenesisAdmin,
            AdminError::AlreadyInitialised,
            AdminError::AuthorityIsZero,
            AdminError::NoNomination,
            AdminError::NotTheNominee,
            AdminError::NoGenesisAuthority,
        ];

        let mut causes: Vec<Refusal> = vec![
            AccountsError::Count {
                expected: 2,
                got: 1,
            }
            .into(),
            AccountsError::WrongFeedAccount.into(),
            AccountsError::WrongPriceAccount.into(),
            AccountsError::WrongAdminConfig.into(),
            SubmitError::FeedNotOurs.into(),
            SubmitError::FeedUndecodable.into(),
            SubmitError::FeedPaused.into(),
            SubmitError::PriceAccountUndecodable.into(),
            SubmitError::FeedDeregistered.into(),
            SubmitError::RegistrationChanged.into(),
            RegisterError::AlreadyRegistered.into(),
            RegisterError::PairChanged.into(),
            RegisterError::FeedTooLarge.into(),
            ManageError::FeedMismatch.into(),
            ManageError::AlreadyPaused.into(),
            ManageError::NotPaused.into(),
            ManageError::FeedTooLarge.into(),
        ];
        causes.extend(config.map(|e| Refusal::Submit(SubmitError::Config(e))));
        causes.extend(
            decode.map(|e| Refusal::Submit(SubmitError::Verify(VerifyError::Malformed(e)))),
        );
        causes.extend(
            backend.map(|e| Refusal::Submit(SubmitError::Verify(VerifyError::InvalidSignature(e)))),
        );
        causes.extend(verify.map(|e| Refusal::Submit(SubmitError::Verify(e))));
        causes.extend(publish.map(|e| Refusal::Submit(SubmitError::Publish(e))));
        causes.extend(admin.map(Refusal::from));
        causes
    }

    #[test]
    fn the_reserved_numbers_stay_unused() {
        // v0.2's price-account owner, clock and ownership refusals, which v0.3 made
        // structural or the chain's. A number a caller learned for one cause
        // must not come back meaning another.
        let reserved = [104, 201, 202, 203, 204, 801, 812];
        for cause in every_cause() {
            assert!(
                !reserved.contains(&cause.code()),
                "{cause:?} reuses a reserved number"
            );
        }
    }

    #[test]
    fn no_two_causes_share_a_code() {
        // ADR 23: a caller that cannot tell two failures apart cannot act on
        // either.
        let causes = every_cause();
        for (i, left) in causes.iter().enumerate() {
            for right in &causes[i + 1..] {
                assert_ne!(left.code(), right.code(), "{left:?} and {right:?}");
            }
        }
    }

    #[test]
    fn a_shared_cause_keeps_one_number() {
        let pairs: [(Refusal, Refusal); 7] = [
            (
                SubmitError::FeedUndecodable.into(),
                RegisterError::FeedUndecodable.into(),
            ),
            (
                SubmitError::PriceAccountUndecodable.into(),
                RegisterError::PriceAccountUndecodable.into(),
            ),
            (
                SubmitError::FeedNotOurs.into(),
                ManageError::FeedNotOurs.into(),
            ),
            (
                SubmitError::FeedUndecodable.into(),
                ManageError::FeedUndecodable.into(),
            ),
            (
                SubmitError::FeedDeregistered.into(),
                ManageError::FeedDeregistered.into(),
            ),
            (
                SubmitError::Config(ConfigError::ThresholdZero).into(),
                RegisterError::Config(ConfigError::ThresholdZero).into(),
            ),
            (
                SubmitError::Config(ConfigError::ThresholdZero).into(),
                ManageError::Config(ConfigError::ThresholdZero).into(),
            ),
        ];
        for (left, right) in pairs {
            assert_eq!(left.code(), right.code(), "{left:?} and {right:?}");
        }
    }

    #[test]
    fn a_shard_that_does_not_decode_is_reported_as_such() {
        let garbage = [0xFFu8; 7];
        assert_eq!(code(Effect::FeedIs(feed()), &garbage), 102);
        assert_eq!(
            code(
                Effect::Pause {
                    feed_id: feed().feed_id
                },
                &garbage
            ),
            102
        );
        assert_eq!(code(Effect::Publish(publish_value()), &garbage), 105);
        assert_eq!(code(Effect::Authorised(ADMIN), &garbage), 802);
        assert_eq!(
            code(Effect::Register(feed()), &garbage),
            102,
            "a corrupted feed shard is reported as one, not as a registered feed"
        );
        assert_eq!(
            code(
                Effect::PairIs {
                    base: [1; 32],
                    quote: [2; 32]
                },
                &garbage
            ),
            105,
            "the pair guard refuses a price shard it cannot read rather than passing"
        );
    }

    fn publish_value() -> OraclePriceAccount {
        OraclePriceAccount {
            base_asset: AccountId::new([1; 32]),
            quote_asset: AccountId::new([2; 32]),
            price: 1,
            timestamp: 1,
            source_id: publish::REDSTONE_SOURCE_ID,
            confidence_interval: 0,
        }
    }

    #[test]
    fn the_maximum_signer_set_fits_a_shard() {
        let max = u8::try_from(MAX_SIGNERS).expect("fits a u8");
        let set: Vec<[u8; 20]> = (1..=max).map(|i| [i; 20]).collect();
        let big = FeedAccount {
            signers: set.clone(),
            threshold: max,
            ..feed()
        };
        written(Effect::Register(big), &[]);
        let rotated = written(
            Effect::Rotate {
                feed_id: feed().feed_id,
                signers: set,
                threshold: max,
            },
            &stored(&feed()),
        );
        let read = FeedAccount::try_from_slice(&rotated).expect("a feed");
        assert_eq!(read.signers.len(), MAX_SIGNERS);
    }

    #[test]
    fn a_paused_feed_can_be_retired() {
        let paused = FeedAccount {
            paused: true,
            ..feed()
        };
        assert_eq!(
            written(
                Effect::Retire {
                    feed_id: feed().feed_id
                },
                &stored(&paused)
            ),
            RETIRED
        );
    }

    #[test]
    fn a_feed_named_by_another_id_is_refused() {
        let mut other = [0u8; 32];
        other[..3].copy_from_slice(b"ETH");
        assert_eq!(
            code(Effect::Pause { feed_id: other }, &stored(&feed())),
            1001
        );
    }

    #[test]
    fn a_second_nomination_replaces_the_first_and_revoking_cancels_it() {
        let held = stored(&admin::AdminAccount {
            admin: Some(ADMIN),
            pending: Some([1; 32]),
        });
        let renominated = written(
            Effect::Nominate {
                by: ADMIN,
                new_admin: [2; 32],
            },
            &held,
        );
        assert_eq!(code(Effect::Accept { by: [1; 32] }, &renominated), 810);
        written(Effect::Accept { by: [2; 32] }, &renominated);

        let revoked = written(Effect::Revoke { by: ADMIN }, &held);
        assert_eq!(
            code(Effect::Accept { by: [1; 32] }, &revoked),
            809,
            "a revocation takes the pending nomination with it"
        );
    }

    #[test]
    fn a_pair_check_on_an_unpublished_price_account_passes_and_writes_nothing() {
        assert_eq!(
            try_apply(
                Effect::PairIs {
                    base: [9; 32],
                    quote: [9; 32]
                },
                &[]
            ),
            Ok(None)
        );
    }
}
