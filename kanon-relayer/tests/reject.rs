//! The taxonomy: stable codes, no duplicates, and every error mapped.
//!
//! These logs are a deliverable -- Equilibrium operates the daemon under the SLA
//! -- so the `reason` field is an interface. Prose can be reworded; a code that
//! changes silently breaks every alert built on it, and nobody notices until the
//! outage it was meant to catch.

use std::collections::BTreeSet;

use kanon_relayer::{
    gateway::{self, FetchError, PackageError},
    reject::{self, Reason},
};

#[path = "support/capture.rs"]
mod capture;

#[test]
fn a_rejection_carries_the_gateway_that_served_it() {
    // The same point @diogofriggo made on #78 about fetch failures, one level
    // down. A round may try several gateways, and a rejection that does not say
    // which one served the package leaves an operator unable to tell a bad
    // gateway from a healthy fallback -- which is the question the parallel fetch
    // exists to let them answer. Copilot on #82.
    let gateway = "https://oracle-gateway-2.b.redstone.finance";
    let capture = capture::Capture::start();

    reject::log_rejections(
        gateway,
        &[(
            "BTC".to_owned(),
            PackageError::NoCandidateVerifies("0xabc".to_owned()),
        )],
    );

    let events = capture.events();
    assert_eq!(events.len(), 1, "one line per rejection: {events:#?}");
    assert_eq!(
        events[0].field("gateway"),
        Some(gateway),
        "a field of its own, not buried in `detail` where nothing can group by it"
    );
    assert_eq!(events[0].field("feed"), Some("BTC"));
    assert_eq!(events[0].field("reason"), Some("package_unverifiable"));
}

/// Forces `EVERY_REASON` to be updated when a variant is added.
///
/// Copilot on #80: an array is not exhaustive in Rust, so a new variant could be
/// added, matched in `code` and `is_transient`, and still be missing here --
/// silently exempt from the uniqueness, naming and transient tests that are the
/// safeguards this taxonomy relies on. This match is exhaustive, so the compiler
/// refuses the omission.
fn assert_inventory_is_complete(reason: Reason) {
    let known = match reason {
        Reason::GatewayUnreachable
        | Reason::GatewayRejected
        | Reason::GatewayRefused
        | Reason::GatewayDenied
        | Reason::GatewayTimeout
        | Reason::FetchInternal
        | Reason::GatewayOversized
        | Reason::PackageSignatureMalformed
        | Reason::PackageSignerMalformed
        | Reason::PackageValueMalformed
        | Reason::PackageUnverifiable => true,
    };
    assert!(
        known && EVERY_REASON.contains(&reason),
        "{} is missing from EVERY_REASON",
        reason.code()
    );
}

#[test]
fn the_inventory_covers_every_variant() {
    for reason in EVERY_REASON {
        assert_inventory_is_complete(reason);
    }
    assert_eq!(
        EVERY_REASON.len(),
        11,
        "a variant was added without extending the inventory"
    );
}

/// Every variant, so the tests below cannot quietly miss one.
const EVERY_REASON: [Reason; 11] = [
    Reason::GatewayUnreachable,
    Reason::GatewayRejected,
    Reason::GatewayRefused,
    Reason::GatewayDenied,
    Reason::GatewayTimeout,
    Reason::FetchInternal,
    Reason::GatewayOversized,
    Reason::PackageSignatureMalformed,
    Reason::PackageSignerMalformed,
    Reason::PackageValueMalformed,
    Reason::PackageUnverifiable,
];

#[test]
fn the_codes_are_stable() {
    // Pinned, so a rename has to be deliberate enough to edit this test. Every
    // one of these strings is something an alert or a dashboard can be built on.
    let codes: Vec<&str> = EVERY_REASON.iter().map(|reason| reason.code()).collect();
    assert_eq!(
        codes,
        [
            "gateway_unreachable",
            "gateway_rejected",
            "gateway_refused",
            "gateway_denied",
            "gateway_timeout",
            "fetch_internal",
            "gateway_oversized",
            "package_signature_malformed",
            "package_signer_malformed",
            "package_value_malformed",
            "package_unverifiable",
        ]
    );
}

#[test]
fn no_two_reasons_share_a_code() {
    // Two reasons behind one code cannot be told apart in a log, which defeats
    // the point of having both.
    let unique: BTreeSet<&str> = EVERY_REASON.iter().map(|reason| reason.code()).collect();
    assert_eq!(unique.len(), EVERY_REASON.len());
}

#[test]
fn codes_are_lowercase_snake_case_so_they_survive_a_log_pipeline() {
    for reason in EVERY_REASON {
        let code = reason.code();
        assert!(
            code.bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'_'),
            "{code} is not lowercase snake case"
        );
    }
}

#[test]
fn every_package_failure_maps_to_the_reason_an_operator_would_group_by() {
    let cases = [
        (
            PackageError::SignatureNotBase64("!".to_owned()),
            Reason::PackageSignatureMalformed,
        ),
        (
            PackageError::SignatureWrongLength(64),
            Reason::PackageSignatureMalformed,
        ),
        (
            PackageError::SignerAddressMalformed("0x".to_owned()),
            Reason::PackageSignerMalformed,
        ),
        (
            PackageError::ValueMalformed("e".to_owned()),
            Reason::PackageValueMalformed,
        ),
        (
            PackageError::ValueTooLarge("1".to_owned(), 8),
            Reason::PackageValueMalformed,
        ),
        (
            PackageError::NoCandidateVerifies("0xabc".to_owned()),
            Reason::PackageUnverifiable,
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(Reason::from(&error), expected, "for {error:?}");
    }
}

#[test]
fn only_the_gateway_reasons_are_transient() {
    // The distinction a page turns on: a gateway being unreachable is weather and
    // the back-off is the response, but a package no candidate verifies stays
    // broken until somebody looks at it.
    for reason in EVERY_REASON {
        let expected = matches!(
            reason,
            Reason::GatewayUnreachable
                | Reason::GatewayRejected
                | Reason::GatewayDenied
                | Reason::GatewayTimeout
                | Reason::GatewayOversized
        );
        assert_eq!(
            reason.is_transient(),
            expected,
            "{} is classified wrongly",
            reason.code()
        );
    }
}

#[tokio::test]
async fn a_gateway_that_goes_quiet_reads_as_a_timeout_and_not_as_unreachable() {
    // reqwest folds every transport failure into one type, so this is the mapping
    // most easily got wrong -- and the two mean different things to an operator:
    // unreachable is a gateway that is down, timeout is one that answered the
    // connection and then stopped.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let url = format!(
        "http://{}",
        listener.local_addr().expect("the bound address")
    );
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });

    let client = reqwest::Client::builder().build().expect("a client");
    let error = gateway::fetch_latest(
        &client,
        &gateway::Gateway::open(url.clone()),
        "svc",
        std::time::Duration::from_millis(150),
    )
    .await
    .expect_err("a gateway that never answers is not a success");

    assert_eq!(Reason::from(&error), Reason::GatewayTimeout);
    assert!(Reason::from(&error).is_transient());
}

#[tokio::test]
async fn a_gateway_that_is_not_listening_reads_as_unreachable() {
    let dead = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a loopback port");
        let addr = listener.local_addr().expect("the bound address");
        drop(listener);
        format!("http://{addr}")
    };

    let client = reqwest::Client::builder().build().expect("a client");
    let error = gateway::fetch_latest(
        &client,
        &gateway::Gateway::open(dead.clone()),
        "svc",
        std::time::Duration::from_secs(2),
    )
    .await
    .expect_err("nothing is listening");

    assert_eq!(Reason::from(&error), Reason::GatewayUnreachable);
}

#[test]
fn a_status_no_retry_can_fix_is_not_treated_as_weather() {
    // Copilot on #80. Folding every non-success status into one transient reason
    // means a mistyped gateway URL or a revoked credential is classified as
    // weather -- the back-off absorbs it quietly and it may never page anyone,
    // even though nothing will ever clear it.
    //
    // Since RedStone's gateways need a key, those statuses are 401 and 403: a
    // missing or wrong key, which RedStone answers with 403 (iftech/qa-audits#70,
    // @diogofriggo on #145).
    for status in [401_u16, 403] {
        for keyed in [true, false] {
            let error = FetchError::Status {
                gateway: "https://gw.example".to_owned(),
                status,
                keyed,
            };
            let reason = Reason::from(&error);
            assert_eq!(
                reason,
                Reason::GatewayRefused,
                "{status} should be permanent"
            );
            assert!(
                !reason.is_transient(),
                "{status} cannot be cleared by retrying"
            );
        }
    }
}

#[test]
fn a_refusal_that_may_be_the_providers_is_retried_not_stopped_on() {
    // R.4: a temporary upstream error leaves the daemon able to push again. A
    // 404 mid-migration may be one, and from here it looks the same as a wrong
    // URL, so it is retried at the back-off and logged as an error rather than
    // ending the run. iftech/qa-audits#70.
    for status in [400_u16, 404, 410, 451] {
        let error = FetchError::Status {
            gateway: "https://gw.example".to_owned(),
            status,
            keyed: true,
        };
        let reason = Reason::from(&error);
        assert_eq!(
            reason,
            Reason::GatewayDenied,
            "{status} is denied, not refused"
        );
        assert!(reason.is_transient(), "{status} is retried");
    }
}

#[test]
fn a_status_that_means_later_rather_than_never_stays_transient() {
    // The two 4xx that explicitly mean "not now": back-off is exactly the right
    // response to both, and classifying them as permanent would page an operator
    // for a gateway that is merely busy.
    for status in [408_u16, 429] {
        let error = FetchError::Status {
            gateway: "https://gw.example".to_owned(),
            status,
            keyed: true,
        };
        let reason = Reason::from(&error);
        assert_eq!(
            reason,
            Reason::GatewayRejected,
            "{status} should be transient"
        );
        assert!(reason.is_transient());
    }
}

#[test]
fn server_errors_are_what_the_back_off_is_for() {
    for status in [500_u16, 502, 503, 504] {
        let error = FetchError::Status {
            gateway: "https://gw.example".to_owned(),
            status,
            keyed: true,
        };
        assert_eq!(Reason::from(&error), Reason::GatewayRejected);
        assert!(Reason::from(&error).is_transient());
    }
}

#[test]
fn a_gateway_failure_carries_its_gateway_in_a_field_of_its_own() {
    // The module's own premise. `detail` may be reworded freely because nothing
    // depends on it -- so a shipper that kept only the fields could not answer
    // "which gateway is down", which is the question #77 aggregated every failure
    // to answer. @diogofriggo on #80.
    let error = FetchError::Status {
        gateway: "https://gw.example".to_owned(),
        status: 503,
        keyed: true,
    };
    assert_eq!(error.gateway(), "https://gw.example");

    let timed_out = FetchError::TaskFailed {
        gateway: "https://other.example".to_owned(),
        detail: "panicked".to_owned(),
    };
    assert_eq!(timed_out.gateway(), "https://other.example");
}

#[test]
fn a_redirect_or_an_informational_status_is_not_retried_forever() {
    // 1xx and 3xx reach the classifier too: `fetch_latest` raises Status on
    // anything that is not a success, and reqwest has already followed the
    // redirects it will follow. A gateway answering 301 to the request this
    // daemon is configured to make is a misconfiguration, not weather.
    for status in [100_u16, 101, 301, 302, 307, 308] {
        let error = FetchError::Status {
            gateway: "https://gw.example".to_owned(),
            status,
            keyed: true,
        };
        let reason = Reason::from(&error);
        assert!(
            !reason.is_transient(),
            "{status} was classified as weather, so it would be retried forever"
        );
    }
}
