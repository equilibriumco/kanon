//! A feed's registration, as the aggregator's shard of its feed account holds it.

use borsh::{BorshDeserialize, BorshSerialize};
use serde::{Deserialize, Serialize};
use verifier_core::{AssetPair, ConfigError, FeedConfig, SignerAddress};

/// One registered feed: which RedStone feed, priced in what, at what scale, how
/// fresh a price must be, and who must sign it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, BorshSerialize, BorshDeserialize)]
pub struct FeedAccount {
    /// The RedStone feed id, right-padded to 32 bytes.
    pub feed_id: [u8; 32],
    /// The priced asset.
    pub base_asset: [u8; 32],
    /// The asset the price is denominated in.
    pub quote_asset: [u8; 32],
    /// The scale RedStone's values are published at.
    pub decimals: u8,
    /// How old the oldest package behind a price may be.
    pub max_age_ms: u64,
    /// The authorised signers, as 20-byte Ethereum addresses.
    pub signers: Vec<[u8; 20]>,
    /// How many distinct authorised signers a price needs.
    pub threshold: u8,
    /// A paused feed accepts no submissions.
    pub paused: bool,
}

const _: () = assert!(SignerAddress::LEN == 20);

impl FeedAccount {
    /// The signer set as `verifier-core` takes it.
    #[must_use]
    pub fn signer_addresses(&self) -> Vec<SignerAddress> {
        self.signers.iter().copied().map(SignerAddress).collect()
    }

    /// This feed as `verifier-core` verifies against it.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] if the stored configuration is not a usable feed.
    pub fn config<'a>(&self, signers: &'a [SignerAddress]) -> Result<FeedConfig<'a>, ConfigError> {
        FeedConfig::try_new(
            &self.feed_id,
            AssetPair::new(self.base_asset, self.quote_asset),
            self.decimals,
            self.max_age_ms,
            signers,
            self.threshold,
        )
    }
}

/// What a retired feed's shard holds instead of a registration.
///
/// On LEZ v0.2 a retired feed was an account the program owned with no data,
/// and a never-registered one was the default account; the owner told them
/// apart. v0.3 has no owner, and an empty shard is the only unregistered state,
/// so retirement writes this marker. It is not a valid borsh [`FeedAccount`]
/// (too short), so no decode can mistake it for one.
pub const RETIRED: &[u8] = b"KANON_FEED_RETIRED";

/// A feed account's shard, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedState {
    /// Nothing was ever registered here.
    Unregistered,
    /// A feed was registered here and retired.
    Retired,
    /// A live registration.
    Registered(FeedAccount),
}

/// The shard's data is none of the three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Undecodable;

impl FeedState {
    /// Reads a feed account's shard.
    ///
    /// # Errors
    ///
    /// [`Undecodable`] for data that is neither empty, the retired marker, nor
    /// exactly one borsh [`FeedAccount`].
    pub fn read(shard: &[u8]) -> Result<Self, Undecodable> {
        if shard.is_empty() {
            return Ok(Self::Unregistered);
        }
        if shard == RETIRED {
            return Ok(Self::Retired);
        }
        FeedAccount::try_from_slice(shard)
            .map(Self::Registered)
            .map_err(|_| Undecodable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BTC: &[u8] = b"BTC";

    fn registered() -> FeedAccount {
        let mut feed_id = [0u8; 32];
        feed_id[..BTC.len()].copy_from_slice(BTC);
        FeedAccount {
            feed_id,
            base_asset: [1u8; 32],
            quote_asset: [2u8; 32],
            decimals: 8,
            max_age_ms: 60_000,
            signers: vec![[3u8; 20], [4u8; 20], [5u8; 20]],
            threshold: 2,
            paused: false,
        }
    }

    #[test]
    fn a_registered_feed_verifies_against_what_it_stores() {
        let account = registered();
        let signers = account.signer_addresses();
        let config = account.config(&signers).expect("registration is valid");

        assert_eq!(config.assets().base, account.base_asset);
        assert_eq!(config.assets().quote, account.quote_asset);
        assert_eq!(config.decimals(), account.decimals);
        assert_eq!(config.max_age_ms(), account.max_age_ms);
        assert_eq!(config.threshold(), account.threshold);
        assert_eq!(config.signers().len(), account.signers.len());
    }

    #[test]
    fn the_stored_feed_id_survives_the_round_trip_padded() {
        let account = registered();
        let signers = account.signer_addresses();
        let config = account.config(&signers).expect("registration is valid");

        // Stored already padded to the wire width, so configuring it must not
        // pad it a second time or shift the id off the front.
        assert_eq!(config.feed_id(), &account.feed_id);
        assert_eq!(&config.feed_id()[..BTC.len()], BTC);
    }

    #[test]
    fn a_max_age_above_the_ceiling_is_refused_at_the_account_too() {
        let mut account = registered();
        account.max_age_ms = verifier_core::feed::MAX_MAX_AGE_MS + 1;
        let signers = account.signer_addresses();

        assert!(account.config(&signers).is_err());
    }

    #[test]
    fn a_threshold_no_signer_set_can_reach_is_refused() {
        let mut account = registered();
        account.threshold = u8::try_from(account.signers.len()).expect("three fits") + 1;
        let signers = account.signer_addresses();

        assert!(account.config(&signers).is_err());
    }

    #[test]
    fn the_state_round_trips_through_borsh() {
        let account = registered();
        let bytes = borsh::to_vec(&account).expect("serialises");
        let read = FeedAccount::try_from_slice(&bytes).expect("deserialises");

        assert_eq!(read, account);
    }

    #[test]
    fn the_three_states_are_told_apart() {
        assert_eq!(FeedState::read(&[]), Ok(FeedState::Unregistered));
        assert_eq!(FeedState::read(RETIRED), Ok(FeedState::Retired));
        let account = registered();
        assert_eq!(
            FeedState::read(&borsh::to_vec(&account).expect("serialises")),
            Ok(FeedState::Registered(account))
        );
        assert_eq!(FeedState::read(&[1, 2, 3]), Err(Undecodable));
    }

    #[test]
    fn the_retired_marker_cannot_be_a_feed() {
        // Shorter than the smallest feed borsh can encode, so no registration
        // reads as retired, and the marker never reads as a registration.
        assert!(FeedAccount::try_from_slice(RETIRED).is_err());
        let smallest = FeedAccount {
            signers: Vec::new(),
            ..registered()
        };
        assert!(RETIRED.len() < borsh::to_vec(&smallest).expect("serialises").len());
    }

    #[test]
    fn a_registration_is_111_bytes_plus_20_per_signer() {
        // The figure COSTS.md publishes for what a submission carries.
        for n in [0u8, 5, 32] {
            let account = FeedAccount {
                signers: (0..n).map(|i| [i; 20]).collect(),
                ..registered()
            };
            let bytes = borsh::to_vec(&account).expect("serialises");
            assert_eq!(bytes.len(), 111 + 20 * usize::from(n), "{n} signers");
        }
    }
}
