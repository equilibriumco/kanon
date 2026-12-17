//! One number per leaf cause, across the whole program.
//!
//! What catches a collision *between* blocks. Leaf causes rather than
//! constructible values: `SettleError::Source` is a wrapper, and a wrapper
//! answering with its wrapped cause's number is the intent rather than a
//! clash. [`ReadError`] is the off-chain reader's, outside [`Refusal`] on 0.4,
//! and shares the numbering all the same.

use reference_consumer_aggregator_read::{
    AuthorityError, OpenError, ReadError, Refusal, RouteError, SettleError, SourceError,
};

/// Every leaf cause, by name, with its number.
fn every_cause() -> Vec<(String, u32)> {
    let route = [
        RouteError::Undecodable,
        RouteError::NotFromItsOrder,
        RouteError::NotFromItsSource,
        RouteError::NotFromConfig,
        RouteError::NotAGovernedCall,
        RouteError::NotFromItsOwner,
        RouteError::NotThisOrdersId,
        RouteError::NotFromTheTransaction,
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
        OpenError::TermsMismatch,
    ];
    let settle = [
        SettleError::NoOrder,
        SettleError::OrderUndecodable,
        SettleError::AlreadyFilled,
        SettleError::OrderIsForAnotherFeed,
        SettleError::WindowChanged { was: 1, now: 2 },
        SettleError::PairChanged,
    ];
    let mut causes: Vec<Refusal> = Vec::new();
    causes.extend(route.map(Refusal::Route));
    causes.extend(authority.map(Refusal::Authority));
    causes.extend(source.map(Refusal::Source));
    causes.extend(open.map(Refusal::Open));
    causes.extend(settle.map(Refusal::Settle));
    let mut named: Vec<(String, u32)> = causes
        .iter()
        .map(|cause| (format!("{cause:?}"), cause.code()))
        .collect();
    named.extend(read.map(|e| (format!("{e:?}"), e.code())));
    named
}

#[test]
fn no_two_causes_answer_with_the_same_number() {
    let causes = every_cause();
    for (i, (left, left_code)) in causes.iter().enumerate() {
        for (right, right_code) in &causes[i + 1..] {
            assert_ne!(left_code, right_code, "{left} and {right}");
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
    // structural or the chain's; v0.3's stale claims (1409, 2012); the
    // account-size refusals 0.4 has no cap for (1305, 1405, 2011); and the
    // limit, which on 0.4 is the aggregator's to refuse (1406). A number a
    // caller learned for one cause must not come back meaning another.
    let reserved = [
        1207, 1212, 1303, 1305, 1306, 1405, 1406, 1409, 2005, 2011, 2012, 2103, 2107, 2108, 1901,
        1902, 1903, 1904,
    ];
    for (cause, code) in every_cause() {
        assert!(
            !reserved.contains(&code),
            "{cause} reuses a reserved number"
        );
    }
}
