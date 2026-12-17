//! What the aggregator tells off-chain readers it did.
//!
//! RFP-020 asks for events on price updates, feed registrations and signer-set
//! changes; the rest of what moves a feed or the authority is here too, so an
//! indexer can follow a deployment from its events alone.
//!
//! LEZ 0.4's convention, as its bridge follows it: an event is a selector, the
//! first eight bytes of `sha256("<program>::<Name>")`, and a borsh payload. The
//! runtime attributes it to the emitting program, keeps emission order, and
//! returns it only for a transaction that succeeded -- a refused delivery
//! emits nothing, so a refusal's only record is its exit code.
//!
//! An event's encoding never changes once emitted: a different shape is a
//! different name (`kanon::PricePublishedV2`), so a reader that knows a
//! selector knows its bytes.

use borsh::{BorshDeserialize, BorshSerialize};
use kanon_idl::OraclePriceAccount;
use lee_core::program::ProgramEvent;

use crate::FeedAccount;

/// An event this program emits: its name, the selector derived from it, and
/// its payload.
pub trait Event: BorshSerialize {
    /// `kanon::<Name>`, what the selector is derived from.
    const NAME: &'static str;
    /// The first eight bytes of `sha256(NAME)`.
    const SELECTOR: [u8; 8];

    /// The event as the runtime carries it.
    fn emitted(&self) -> ProgramEvent {
        ProgramEvent {
            selector: Self::SELECTOR,
            data: borsh::to_vec(self).expect("an event encodes"),
        }
    }
}

macro_rules! event {
    ($name:ident, $selector:expr) => {
        impl Event for $name {
            const NAME: &'static str = concat!("kanon::", stringify!($name));
            const SELECTOR: [u8; 8] = $selector;
        }
    };
}

/// A verified price was written to a feed's price account.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PricePublished {
    /// The feed's account, which sent the price.
    pub feed: [u8; 32],
    /// The price account as it now stands.
    pub price: OraclePriceAccount,
}
event!(
    PricePublished,
    [0x3e, 0x2b, 0x16, 0xf5, 0x91, 0xc3, 0x5a, 0x5f]
);

/// A feed was registered, or a retired one registered again.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct FeedRegistered {
    /// The registration as stored.
    pub registration: FeedAccount,
}
event!(
    FeedRegistered,
    [0x95, 0x14, 0x60, 0x1c, 0x9b, 0x7f, 0x6f, 0x3a]
);

/// A feed's signer set and threshold were replaced.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SignerSetUpdated {
    pub feed_id: [u8; 32],
    pub signers: Vec<[u8; 20]>,
    pub threshold: u8,
}
event!(
    SignerSetUpdated,
    [0xa4, 0x5e, 0x66, 0x9f, 0x0a, 0x1d, 0xf6, 0xd6]
);

/// A feed was retired.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct FeedDeregistered {
    pub feed_id: [u8; 32],
}
event!(
    FeedDeregistered,
    [0xf3, 0x6a, 0xd1, 0xee, 0xb3, 0x43, 0xb0, 0x9c]
);

/// A feed stopped accepting submissions.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct FeedPaused {
    pub feed_id: [u8; 32],
}
event!(FeedPaused, [0xb5, 0xb8, 0xb4, 0x04, 0x3f, 0x0c, 0x50, 0x3e]);

/// A paused feed accepts submissions again.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct FeedUnpaused {
    pub feed_id: [u8; 32],
}
event!(
    FeedUnpaused,
    [0x9b, 0xf2, 0xcd, 0x72, 0x0a, 0x2d, 0x75, 0x3d]
);

/// The genesis admin established the authority.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct AdminInitialised {
    pub admin: [u8; 32],
}
event!(
    AdminInitialised,
    [0xb2, 0xf7, 0xb5, 0xc9, 0x9a, 0xf6, 0x74, 0xd1]
);

/// The admin nominated a successor, who has yet to accept.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct AdminNominated {
    pub admin: [u8; 32],
    pub nominee: [u8; 32],
}
event!(
    AdminNominated,
    [0x1f, 0x52, 0x2b, 0xe5, 0xb1, 0x42, 0x02, 0xc1]
);

/// The nominee accepted, and is now the admin.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct AdminAccepted {
    pub admin: [u8; 32],
}
event!(
    AdminAccepted,
    [0x6f, 0x69, 0xd5, 0x19, 0xab, 0x0c, 0x65, 0x15]
);

/// The admin gave the authority up; nothing the admin gates can happen again.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct AdminRevoked {
    pub admin: [u8; 32],
}
event!(
    AdminRevoked,
    [0xa3, 0xed, 0xdc, 0x31, 0x90, 0x3d, 0xb8, 0x3e]
);

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest as _;

    fn derived<E: Event>() -> ([u8; 8], [u8; 8]) {
        let digest = sha2::Sha256::digest(E::NAME.as_bytes());
        (E::SELECTOR, digest[..8].try_into().expect("eight bytes"))
    }

    #[test]
    fn every_selector_is_its_names_sha256_prefix() {
        for (name, (stated, derived)) in [
            (PricePublished::NAME, derived::<PricePublished>()),
            (FeedRegistered::NAME, derived::<FeedRegistered>()),
            (SignerSetUpdated::NAME, derived::<SignerSetUpdated>()),
            (FeedDeregistered::NAME, derived::<FeedDeregistered>()),
            (FeedPaused::NAME, derived::<FeedPaused>()),
            (FeedUnpaused::NAME, derived::<FeedUnpaused>()),
            (AdminInitialised::NAME, derived::<AdminInitialised>()),
            (AdminNominated::NAME, derived::<AdminNominated>()),
            (AdminAccepted::NAME, derived::<AdminAccepted>()),
            (AdminRevoked::NAME, derived::<AdminRevoked>()),
        ] {
            assert_eq!(stated, derived, "{name}");
        }
    }

    #[test]
    fn the_names_are_the_programs_namespace_and_the_types_own() {
        // The selector is only as good as the string: a renamed type with a
        // stale literal would emit under a name no reader expects.
        assert_eq!(PricePublished::NAME, "kanon::PricePublished");
        assert_eq!(AdminRevoked::NAME, "kanon::AdminRevoked");
    }

    #[test]
    fn no_two_events_share_a_selector() {
        let selectors = [
            PricePublished::SELECTOR,
            FeedRegistered::SELECTOR,
            SignerSetUpdated::SELECTOR,
            FeedDeregistered::SELECTOR,
            FeedPaused::SELECTOR,
            FeedUnpaused::SELECTOR,
            AdminInitialised::SELECTOR,
            AdminNominated::SELECTOR,
            AdminAccepted::SELECTOR,
            AdminRevoked::SELECTOR,
        ];
        let distinct: std::collections::BTreeSet<_> = selectors.iter().collect();
        assert_eq!(distinct.len(), selectors.len());
    }
}
