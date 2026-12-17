//! Why something was refused, in a word an operator can grep for (M4-06).
//!
//! Equilibrium operates this daemon under the SLA, so its logs are a deliverable
//! rather than a convenience. The question they have to answer at three in the
//! morning is always the same -- *why did this feed stop publishing* -- and the
//! answer has to survive being read by someone who did not write the code, six
//! months later, through a log shipper that only kept the fields.
//!
//! So every rejection carries a [`Reason`]: a short, stable code emitted as the
//! `reason` field. Prose belongs in the message beside it, where it can be
//! improved without breaking a dashboard; the code is the part nothing may change
//! casually. A free-text message is not a taxonomy -- it drifts one word at a
//! time until the alert that matched it stops firing, and nobody notices until
//! the outage it was meant to catch.
//!
//! # Why a conversion rather than a field on each error
//!
//! The errors already say what went wrong, in sentences aimed at a person. This
//! maps each of them onto the small closed set an operator groups by. The matches
//! below are exhaustive on purpose: adding a variant to [`PackageError`] or
//! [`FetchError`] without deciding how an operator should see it stops compiling,
//! which is the only reliable way to keep a taxonomy complete.

use crate::gateway::{FetchError, PackageError, RoundFailed};

/// The closed set of reasons the daemon refuses or drops something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    /// A gateway could not be reached, or gave up part-way.
    GatewayUnreachable,
    /// A gateway answered with a status that retrying may clear: a 5xx, or one of
    /// the 4xx that mean *not now* rather than *not ever*.
    GatewayRejected,
    /// A gateway answered with a status no amount of retrying will change -- a
    /// wrong URL, a revoked credential, a data service that no longer exists.
    ///
    /// Separated from [`Self::GatewayRejected`] because the back-off cannot fix
    /// it and an operator has to. Copilot raised on #80 that folding every
    /// non-success status into one transient reason means a mistyped gateway is
    /// treated as weather and may never page anyone.
    GatewayRefused,
    /// A gateway refused with a 4xx that may be the provider's rather than this
    /// daemon's: a 404 during a path change, a 451 for one region. Retried at the
    /// back-off ceiling and logged as an error, so it alerts without ending the
    /// run (R.4: a temporary upstream error leaves the daemon able to push again
    /// once upstream recovers). iftech/qa-audits#70.
    ///
    /// Separated from [`Self::GatewayRefused`], which since gateways need a key
    /// is 401 and 403: `RedStone`'s gateways answer 403 both to no key and to a
    /// wrong one (checked against the live gateway, 2026-12-07), and no wait
    /// clears either. @diogofriggo on #145.
    GatewayDenied,
    /// A gateway did not answer within the configured timeout.
    ///
    /// The timeout spans the whole request, connection included, so this does not
    /// promise the connection was ever established -- only that nothing came back
    /// in time. A connection that *failed* rather than stalled reads as
    /// [`Self::GatewayUnreachable`], because `reqwest` marks it, and that is the
    /// distinction the classification can actually make. Copilot on #80 caught
    /// the earlier wording claiming more than that.
    GatewayTimeout,
    /// A fetch task did not run to completion. A bug here, not an outage.
    FetchInternal,
    /// A gateway's answer passed the size no gateway response needs, and was
    /// abandoned rather than buffered. Transient: it says nothing about the
    /// configuration, and a daemon that stopped over it would stop because one
    /// gateway misbehaved. logos-co/audit-reports#432, K-05.
    GatewayOversized,
    /// A package's signature was not the shape a signature is.
    PackageSignatureMalformed,
    /// A package named a signer that is not an address.
    PackageSignerMalformed,
    /// A package's value was not a number this can scale.
    PackageValueMalformed,
    /// No candidate value the gateway's rendering could stand for produced the
    /// signature it claims. The package cannot be assembled into bytes a verifier
    /// would accept.
    PackageUnverifiable,
}

impl Reason {
    /// The stable code, emitted as the `reason` field.
    ///
    /// Changing one of these strings breaks every alert and dashboard built on
    /// it, so `the_codes_are_stable` pins them: a rename has to be deliberate
    /// enough to edit a test that says so.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::GatewayUnreachable => "gateway_unreachable",
            Self::GatewayRejected => "gateway_rejected",
            Self::GatewayRefused => "gateway_refused",
            Self::GatewayDenied => "gateway_denied",
            Self::GatewayTimeout => "gateway_timeout",
            Self::FetchInternal => "fetch_internal",
            Self::GatewayOversized => "gateway_oversized",
            Self::PackageSignatureMalformed => "package_signature_malformed",
            Self::PackageSignerMalformed => "package_signer_malformed",
            Self::PackageValueMalformed => "package_value_malformed",
            Self::PackageUnverifiable => "package_unverifiable",
        }
    }

    /// Whether this is something an operator can act on.
    ///
    /// The distinction a page at 3am turns on. A gateway being unreachable is
    /// weather: it passes, and the back-off is the response. A package that no
    /// candidate verifies is not weather -- it means the gateway is serving
    /// something this daemon cannot use, which stays broken until someone looks.
    #[must_use]
    pub const fn is_transient(self) -> bool {
        match self {
            Self::GatewayUnreachable
            | Self::GatewayRejected
            | Self::GatewayDenied
            | Self::GatewayTimeout
            | Self::GatewayOversized => true,
            Self::GatewayRefused
            | Self::FetchInternal
            | Self::PackageSignatureMalformed
            | Self::PackageSignerMalformed
            | Self::PackageValueMalformed
            | Self::PackageUnverifiable => false,
        }
    }
}

impl From<&FetchError> for Reason {
    fn from(error: &FetchError) -> Self {
        match error {
            // `reqwest` folds every transport failure into one type. A failure to
            // establish the connection is checked first and wins: the timeout
            // covers the connect phase too, so a connection that timed out would
            // otherwise read as a gateway that answered and went quiet, which is a
            // different thing to an operator.
            FetchError::Transport { source, .. } => {
                if source.is_connect() {
                    Self::GatewayUnreachable
                } else if source.is_timeout() {
                    Self::GatewayTimeout
                } else {
                    Self::GatewayUnreachable
                }
            }
            FetchError::Status { status, .. } => classify_status(*status),
            FetchError::TaskFailed { .. } => Self::FetchInternal,
            FetchError::TooLarge { .. } => Self::GatewayOversized,
        }
    }
}

impl From<&PackageError> for Reason {
    fn from(error: &PackageError) -> Self {
        match error {
            PackageError::SignatureNotBase64(_) | PackageError::SignatureWrongLength(_) => {
                Self::PackageSignatureMalformed
            }
            PackageError::SignerAddressMalformed(_) => Self::PackageSignerMalformed,
            PackageError::ValueMalformed(_) | PackageError::ValueTooLarge(_, _) => {
                Self::PackageValueMalformed
            }
            PackageError::NoCandidateVerifies(_) => Self::PackageUnverifiable,
        }
    }
}

/// Which statuses a back-off can clear, and which need a person.
///
/// 5xx is the server having a bad day and is exactly what retrying is for. Most
/// 4xx is this daemon asking for something that does not exist or is not allowed,
/// and no amount of back-off changes that. The two exceptions are the 4xx that
/// explicitly mean *later*: 408 and 429.
// The arms are deliberately not merged. Two pairs share a body, and collapsing
// them would put 408 beside 5xx and a redirect beside a 404 -- which is where the
// reasoning lives, and the reasoning is the only thing keeping this table honest
// as statuses are added.
#[allow(clippy::match_same_arms)]
const fn classify_status(status: u16) -> Reason {
    match status {
        // "not now" rather than "not ever": exactly what a back-off is for.
        408 | 429 => Reason::GatewayRejected,
        // The key is missing or wrong. `RedStone`'s gateways answer 403 to both
        // (no key, and a key they do not accept), not 401; only the operator
        // can fix either, so these are the refusals worth stopping for. A WAF's
        // 403 is caught too, and the three-round streak is what spares a blip.
        // @diogofriggo on #145.
        401 | 403 => Reason::GatewayRefused,
        // The rest of 4xx may be this daemon's mistake or the provider's
        // passing state -- a 404 mid-migration, a 451 for one region -- and
        // from here the two look alike. Backed off and alerted on rather than
        // stopped, so the daemon is still there when the gateway recovers.
        400..=499 => Reason::GatewayDenied,
        // A server having a bad day.
        500..=599 => Reason::GatewayRejected,
        // 1xx and 3xx reach here too, because `fetch_latest` raises `Status` on
        // anything that is not a success, and the client follows no redirect
        // (logos-co/audit-reports#432, K-04). A gateway answering 301 to a request
        // this daemon is configured to make is a misconfiguration, not weather,
        // so it is permanent rather than retried forever. Copilot on #80 caught
        // the catch-all sending these to the transient arm while the comment said
        // 5xx.
        _ => Reason::GatewayRefused,
    }
}

/// Emits one structured line per package a gateway served that could not be used.
///
/// One line each rather than a count, because the feed and the reason are what an
/// operator groups by, and a count of four hides that all four were the same
/// signer. The prose goes in `detail`, where it can be reworded without breaking
/// anything that matched on `reason`.
///
/// `gateway` is a field of its own, for the reason it is one on a fetch failure:
/// a round may try several, and a rejection that does not say which one served
/// the package leaves an operator unable to tell a bad gateway from a healthy
/// fallback -- the exact question the parallel fetch exists to let them answer.
/// Copilot on #82, making the point @diogofriggo made about `detail` on #78.
pub fn log_rejections(gateway: &str, rejections: &[(String, PackageError)]) {
    for (feed, error) in rejections {
        let reason = Reason::from(error);
        tracing::warn!(
            gateway = %gateway,
            feed = %feed,
            reason = reason.code(),
            transient = reason.is_transient(),
            detail = %error,
            "a package the gateway served could not be used"
        );
    }
}

/// Emits one structured line per gateway that failed, and one summary.
///
/// The summary exists because "every gateway failed" is a different event from
/// "a gateway failed", and only the first means the round produced nothing.
///
/// Takes a [`RoundFailed`] rather than a slice of errors, because that is the
/// type that carries the guarantee the summary asserts. A `&[FetchError]` could
/// be any subset, and the line saying every gateway failed would have been true
/// only for today's one caller. @diogofriggo on #80.
///
/// `gateway` is a field of its own. It was inside `detail` -- the field the
/// module doc says may be reworded freely because nothing depends on it -- so
/// "which gateway is down", the question #77 aggregated every failure to answer,
/// was exactly what a shipper keeping only the fields could not group by.
pub fn log_fetch_failures(round: &RoundFailed) {
    for error in &round.failures {
        let reason = Reason::from(error);
        // By status, not by reason: `GatewayRefused` also covers 1xx and 3xx,
        // and a captive portal redirecting an unkeyed request is not a missing
        // key. @diogofriggo on #145.
        let missing_key = matches!(
            error,
            FetchError::Status {
                keyed: false,
                status: 401 | 403,
                ..
            }
        );
        if missing_key {
            // The likeliest cause has a name: `RedStone`'s gateways answer 403 to
            // a request without a key, so the line says what to fix.
            tracing::error!(
                gateway = %error.gateway(),
                reason = reason.code(),
                transient = reason.is_transient(),
                detail = %error,
                "a gateway refused a request that carried no API key; RedStone's \
                 gateways need one: give this gateway an api_key_file"
            );
        } else if reason == Reason::GatewayRefused {
            tracing::error!(
                gateway = %error.gateway(),
                reason = reason.code(),
                transient = reason.is_transient(),
                detail = %error,
                "a gateway refused the request, which no retry clears; check the key \
                 and the URL, as a heartbeat of such rounds stops the daemon"
            );
        } else if reason == Reason::GatewayDenied {
            // An error, not a warning: retried like weather, but somebody should
            // look, because it may be the configuration rather than the provider.
            tracing::error!(
                gateway = %error.gateway(),
                reason = reason.code(),
                transient = reason.is_transient(),
                detail = %error,
                "a gateway refused the request; retrying at the back-off, but check \
                 the URL if it persists"
            );
        } else {
            tracing::warn!(
                gateway = %error.gateway(),
                reason = reason.code(),
                transient = reason.is_transient(),
                detail = %error,
                "a gateway did not answer"
            );
        }
    }
    if !round.failures.is_empty() {
        tracing::error!(
            gateways = round.failures.len(),
            "every gateway failed, so this round fetched nothing"
        );
    }
}
