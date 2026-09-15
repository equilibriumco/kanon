//! The taxonomy: stable codes, no duplicates, and every error mapped.
//!
//! These logs are a deliverable -- Equilibrium operates the daemon under the SLA
//! -- so the `reason` field is an interface. Prose can be reworded; a code that
//! changes silently breaks every alert built on it, and nobody notices until the
//! outage it was meant to catch.

use std::collections::BTreeSet;

use kanon_relayer::{
    gateway::{self, FetchError, PackageError},
    reject::Reason,
    triggers::TriggerError,
};

/// Every variant, so the tests below cannot quietly miss one.
const EVERY_REASON: [Reason; 10] = [
    Reason::GatewayUnreachable,
    Reason::GatewayRejected,
    Reason::GatewayRefused,
    Reason::GatewayTimeout,
    Reason::FetchInternal,
    Reason::PackageSignatureMalformed,
    Reason::PackageSignerMalformed,
    Reason::PackageValueMalformed,
    Reason::PackageUnverifiable,
    Reason::ScaleMismatch,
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
            "gateway_timeout",
            "fetch_internal",
            "package_signature_malformed",
            "package_signer_malformed",
            "package_value_malformed",
            "package_unverifiable",
            "scale_mismatch",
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
fn a_scale_mismatch_is_its_own_reason() {
    let error = TriggerError::ScaleMismatch {
        published: 8,
        candidate: 18,
    };
    assert_eq!(Reason::from(error), Reason::ScaleMismatch);
}

#[test]
fn only_the_gateway_reasons_are_transient() {
    // The distinction a page turns on: a gateway being unreachable is weather and
    // the back-off is the response, but a package no candidate verifies stays
    // broken until somebody looks at it.
    for reason in EVERY_REASON {
        let expected = matches!(
            reason,
            Reason::GatewayUnreachable | Reason::GatewayRejected | Reason::GatewayTimeout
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
    let error = gateway::fetch_latest(&client, &url, "svc", std::time::Duration::from_millis(150))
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
    let error = gateway::fetch_latest(&client, &dead, "svc", std::time::Duration::from_secs(2))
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
    for status in [400_u16, 401, 403, 404, 410, 451] {
        let error = FetchError::Status {
            gateway: "https://gw.example".to_owned(),
            status,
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

#[test]
fn a_status_that_means_later_rather_than_never_stays_transient() {
    // The two 4xx that explicitly mean "not now": back-off is exactly the right
    // response to both, and classifying them as permanent would page an operator
    // for a gateway that is merely busy.
    for status in [408_u16, 429] {
        let error = FetchError::Status {
            gateway: "https://gw.example".to_owned(),
            status,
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
        };
        assert_eq!(Reason::from(&error), Reason::GatewayRejected);
        assert!(Reason::from(&error).is_transient());
    }
}
