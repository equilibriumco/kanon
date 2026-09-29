//! The configuration both modes read, and the price both modes produce.
//!
//! U1 asks that switching between push and pull leave payload handling
//! unchanged. That is a claim about types before it is a claim about ergonomics:
//! if the two modes take different configurations and return different prices,
//! a caller rewrites everything around them however thin the call is.
//!
//! So there is one [`Feed`] and one [`Price`], and the two entry points differ
//! only in what they need besides — a chain account for push, a payload for
//! pull. `tests/mode_switch.rs` is what holds that honest.
//!
//! # One dent in that, worth naming
//!
//! The two modes do not validate a [`Feed`] alike. `pull::verify` reaches
//! verification through [`Feed::config`], so a roster that is empty or a
//! `max_age_ms` of zero is refused as a [`ConfigError`]. `push::read_price` never
//! builds a configuration — it has an account to read, not a payload to verify —
//! so it takes the same `Feed`'s `max_age_ms` at face value and never looks at
//! the roster at all.
//!
//! That is not an oversight and it is not free. It is right in the sense that a
//! push reader genuinely has no use for a signer set, and that reference consumer
//! A draws the line in the same place, which is what keeps the two reads in
//! agreement. It is a dent in the sense that "one `Feed`, both modes" is then
//! true of the type and not quite of its validation: a `Feed` push accepts is not
//! always one pull would.

use kanon_clock::LezClock;
use verifier_core::{AssetPair, ConfigError, FeedConfig, SignerAddress, VerifiedFeed};

/// What a consumer knows about a feed, in either mode.
///
/// The same five things the aggregator stores per feed and a pull consumer
/// supplies per call, which is not a coincidence: it is `verifier-core`'s own
/// [`FeedConfig`], and both modes reach verification through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Feed<'a> {
    /// The RedStone feed id, right-padded to the wire width.
    pub feed_id: &'a [u8; 32],
    /// The pair this feed prices.
    pub assets: AssetPair,
    /// The power of ten the signers scale values by.
    pub decimals: u8,
    /// How old the oldest package behind a price may be.
    pub max_age_ms: u64,
    /// The authorised signers.
    pub signers: &'a [SignerAddress],
    /// How many of them must agree.
    pub threshold: u8,
}

impl<'a> Feed<'a> {
    /// The verifier's own configuration, validated.
    ///
    /// # Errors
    ///
    /// [`ConfigError`], from [`FeedConfig::try_new`]. Nothing is re-checked here:
    /// a second set of rules would be a second answer to the same question.
    pub fn config(&self) -> Result<FeedConfig<'a>, ConfigError> {
        FeedConfig::try_new(
            self.feed_id,
            self.assets,
            self.decimals,
            self.max_age_ms,
            self.signers,
            self.threshold,
        )
    }
}

/// A price, however it was obtained.
///
/// Both modes fill `price_q64` and `timestamp_ms` and mean the same thing by
/// them: the value on RFP-019's `Q64.64` scale, and when the observation behind
/// it was taken rather than when it was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    /// The price on RFP-019's `Q64.64` scale.
    pub price_q64: u128,
    /// When the oldest package behind it was signed.
    pub timestamp_ms: u64,
    /// How many authorised signers stood behind it, where that is knowable.
    ///
    /// `Some` in pull mode, which recovers them and counts. **`None` in push
    /// mode, and that is a property of the chain rather than of this crate**: the
    /// canonical price account records the value, the pair, the timestamp and the
    /// source, and no signer count. A push reader is trusting the aggregator to
    /// have enforced the threshold at write time, which it does — the account
    /// simply does not carry the evidence.
    ///
    /// So a consumer that needs to see the quorum for itself is a consumer that
    /// wants pull mode, and this field is where that shows up in the type rather
    /// than in a document.
    pub signers: Option<u8>,
}

impl Price {
    /// How old this price is against a clock, in milliseconds.
    ///
    /// Saturating rather than signed: a price ahead of the clock is refused
    /// before a caller can reach this, so the only way here is a non-negative
    /// age, and returning a signed type would invite handling a case that cannot
    /// arrive.
    #[must_use]
    pub fn age_ms(&self, clock: &LezClock) -> u64 {
        clock.timestamp_ms().saturating_sub(self.timestamp_ms)
    }
}

impl From<VerifiedFeed> for Price {
    fn from(verified: VerifiedFeed) -> Self {
        Self {
            price_q64: verified.price,
            timestamp_ms: verified.timestamp_ms,
            signers: Some(verified.signers),
        }
    }
}

/// A `Q64.64` fixed-point value in decimal.
///
/// Rendered rather than approximated through a float: the fractional part is
/// taken digit by digit, so what is printed is the stored value and not the
/// nearest `f64` to it. Eighteen digits, which is past what any feed's decimals
/// carry.
///
/// Here rather than in `kanon-cli`, where it started, so the CLI and the Logos
/// module's dashboard render a price one way.
#[must_use]
pub fn decimal(raw: u128) -> String {
    const DIGITS: u32 = 18;
    let whole = raw >> 64;
    let mut fraction = raw & ((1_u128 << 64) - 1);

    let mut out = String::new();
    for _ in 0..DIGITS {
        fraction *= 10;
        out.push(char::from_digit(u32::try_from(fraction >> 64).unwrap_or(0), 10).unwrap_or('0'));
        fraction &= (1_u128 << 64) - 1;
    }
    let trimmed = out.trim_end_matches('0');
    if trimmed.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{trimmed}")
    }
}

/// A `Q64.64` price in decimal, rounded to `decimals` places, trailing zeros
/// dropped.
///
/// What a person reads a price as. [`decimal`] renders the stored value exactly,
/// which for a RedStone value is not the number that was signed: `62818.95637347`
/// at eight decimals is stored as `62818.956373469999999999...`, because a tenth
/// has no exact binary form. Rounded to the feed's own decimals it is the signed
/// number again. Rounded to nearest, halves up, and not truncated: truncating
/// would read `...346`, one unit short.
///
/// Only the fractional part is scaled, so nothing overflows for any `decimals` a
/// feed can register: at most [`MAX_DECIMALS`], 19, which a feed configuration
/// refuses to exceed (`DecimalsOutOfRange`). The fraction is below 2^64 and
/// 10^19 below 2^64, so their product is below 2^128. Anything above is rendered
/// at 19 places, which no registered feed can ask for.
///
/// [`MAX_DECIMALS`]: verifier_core::value::MAX_DECIMALS
#[must_use]
pub fn decimal_at(raw: u128, decimals: u8) -> String {
    let places = decimals.min(verifier_core::value::MAX_DECIMALS);
    let scale = 10_u128.pow(u32::from(places));
    let mut whole = raw >> 64;
    let fraction = raw & ((1_u128 << 64) - 1);
    // Round to nearest: add half a unit of 2^64 before shifting back down.
    let mut digits = (fraction * scale + (1_u128 << 63)) >> 64;
    if digits == scale {
        // The fraction rounded up to a whole unit.
        whole += 1;
        digits = 0;
    }
    if decimals == 0 || digits == 0 {
        return whole.to_string();
    }
    let places = usize::from(places);
    let text = format!("{digits:0places$}");
    format!("{whole}.{}", text.trim_end_matches('0'))
}

#[cfg(test)]
mod tests {
    use super::decimal;

    #[test]
    fn a_q64_64_renders_as_the_value_stored_rather_than_the_nearest_float() {
        assert_eq!(decimal(0), "0");
        assert_eq!(decimal(1_u128 << 64), "1");
        assert_eq!(decimal(3_u128 << 63), "1.5");
        // A tenth is not representable in binary, so this is the exact value the
        // account holds rather than "0.1" -- which is the point of rendering it
        // digit by digit instead of through an `f64`.
        let tenth = (1_u128 << 64) / 10;
        assert_eq!(
            decimal(tenth),
            "0.099999999999999999",
            "the stored value, computed rather than guessed at"
        );
        assert_ne!(
            decimal(tenth),
            "0.1",
            "rounding to the nearest float is what this renderer exists to avoid"
        );
    }

    #[test]
    fn a_price_rounded_to_its_feeds_decimals_is_the_number_that_was_signed() {
        // Expected values computed in Python's `decimal` at 80 digits, rounding
        // half up, not with this function.
        use super::decimal_at;
        // The committed RedStone capture's medians, at eight decimals.
        assert_eq!(
            decimal_at(1_158_805_211_198_926_588_953_539, 8),
            "62818.95637347"
        );
        assert_eq!(decimal_at(34_613_043_685_357_248_865_818, 8), "1876.376858");
        assert_eq!(decimal_at(1_391_991_331_598_422_620_028, 8), "75.46000129");
        // A tenth comes back as a tenth, which `decimal` cannot give.
        assert_eq!(decimal_at((1_u128 << 64) / 10, 8), "0.1");
        // Rounding that carries into the whole part.
        assert_eq!(decimal_at((1_u128 << 64) - 1, 8), "1");
        // Halves round up, at no decimals too.
        assert_eq!(decimal_at(3_u128 << 63, 0), "2");
        assert_eq!(decimal_at(0, 8), "0");
        assert_eq!(decimal_at(1_u128 << 64, 8), "1");
    }

    #[test]
    fn rounding_is_not_truncation() {
        // Truncating BTC's stored value at eight places reads one unit short.
        use super::{decimal, decimal_at};
        let btc = 1_158_805_211_198_926_588_953_539_u128;
        assert!(
            decimal(btc).starts_with("62818.95637346"),
            "{}",
            decimal(btc)
        );
        assert_eq!(decimal_at(btc, 8), "62818.95637347");
    }

    #[test]
    fn the_nineteenth_place_a_feed_can_register_is_rendered() {
        // Python `decimal` at 100 digits, halves up. Both differ at 18 places,
        // where the smallest fraction reads 0 and the largest rounds up to 1.
        use super::decimal_at;
        assert_eq!(decimal_at(1, 19), "0.0000000000000000001");
        assert_eq!(decimal_at((1_u128 << 64) - 1, 19), "0.9999999999999999999");
    }
}
