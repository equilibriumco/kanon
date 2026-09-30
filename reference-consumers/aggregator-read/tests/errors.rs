//! One number per leaf cause, across the whole program.
//!
//! What catches a collision *between* blocks. Leaf causes rather than
//! constructible values: `SettleError::Source` and `SettleError::Read` are
//! wrappers, and a wrapper answering with its wrapped cause's number is the
//! intent rather than a clash.

use reference_consumer_aggregator_read::{
    AccountsError, AuthorityError, OpenError, ReadError, Refusal, SettleError, SourceError,
};

fn every_cause() -> Vec<Refusal> {
    let accounts = [
        AccountsError::Count {
            expected: 3,
            got: 2,
        },
        AccountsError::WrongOrderAccount,
        AccountsError::WrongSourceAccount,
        AccountsError::WrongConfigAccount,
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
    let source = [
        SourceError::Unregistered,
        SourceError::Undecodable,
        SourceError::FeedMismatch,
        SourceError::AlreadyRegistered,
        SourceError::Retired,
        SourceError::FeedIsZero,
        SourceError::AggregatorIsZero,
        SourceError::WindowIsZero,
        SourceError::WindowTooWide,
        SourceError::SourceTooLarge,
        SourceError::SourceChanged,
    ];
    let read = [
        ReadError::WrongAccount,
        ReadError::Unavailable,
        ReadError::Undecodable,
        ReadError::NotRedStone,
        ReadError::AssetMismatch,
        ReadError::OlderThanClaimed {
            published_ms: 1,
            claimed_ms: 2,
        },
    ];
    let open = [
        OpenError::OwnerDidNotSign,
        OpenError::AlreadyOpen,
        OpenError::PairMismatch,
        OpenError::OrderTooLarge,
        OpenError::TermsMismatch,
    ];
    let settle = [
        SettleError::NoOrder,
        SettleError::OrderUndecodable,
        SettleError::AlreadyFilled,
        SettleError::OrderIsForAnotherFeed,
        SettleError::OrderTooLarge,
        SettleError::LimitNotReached { price: 1, limit: 2 },
        SettleError::WindowChanged { was: 1, now: 2 },
        SettleError::PairChanged,
        SettleError::OrderChanged,
    ];
    let mut causes: Vec<Refusal> = Vec::new();
    causes.extend(accounts.map(Refusal::Accounts));
    causes.extend(authority.map(Refusal::Authority));
    causes.extend(source.map(Refusal::Source));
    causes.extend(read.map(|e| Refusal::Settle(SettleError::Read(e))));
    causes.extend(open.map(Refusal::Open));
    causes.extend(settle.map(Refusal::Settle));
    causes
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
fn a_wrapped_cause_keeps_its_own_number_by_every_route() {
    for source in [SourceError::Retired, SourceError::Unregistered] {
        let direct = Refusal::Source(source).code();
        assert_eq!(Refusal::Open(OpenError::Source(source)).code(), direct);
        assert_eq!(Refusal::Settle(SettleError::Source(source)).code(), direct);
    }
}

#[test]
fn the_reserved_numbers_stay_unused() {
    // v0.2's ownership, clock and staleness refusals, which v0.3 made
    // structural or the chain's. A number a caller learned for one cause must
    // not come back meaning another.
    let reserved = [
        1207, 1212, 1303, 1306, 2005, 2103, 2107, 2108, 1901, 1902, 1903, 1904,
    ];
    for cause in every_cause() {
        assert!(
            !reserved.contains(&cause.code()),
            "{cause:?} reuses a reserved number"
        );
    }
}
