//! A gateway that asks for an API key gets one, and nothing prints it.
//!
//! `RedStone`'s gateways have asked for an `x-api-key` since November 2026
//! (`FEEDS.md`, *Gateways*). The fake gateway here answers only a request
//! carrying the right one, so each test would fail if the header were dropped:
//! without it the fake answers 403, as theirs does.

use std::time::Duration;

#[path = "support/fake_gateway.rs"]
mod fake_gateway;

use kanon_relayer::{gateway, ConfigError, FetchError, GatewayEntry, RelayerConfig};

const KEY: &str = "test-key-0123456789";
const TIMEOUT: Duration = Duration::from_secs(2);

fn client() -> reqwest::Client {
    reqwest::Client::builder().build().expect("a client")
}

/// A key file of this test's own, with `mode`, holding `text`.
fn key_file(name: &str, text: &str, mode: u32) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("kanon-gateway-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let path = dir.join(name);
    std::fs::write(&path, text).expect("the key file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("its mode");
    path.to_str().expect("a UTF-8 path").to_owned()
}

/// A configuration whose one gateway is `entry`, written as TOML.
fn config(entry: &str) -> String {
    format!(
        r#"
[data_service]
name = "redstone-primary-prod"
gateways = [{entry}]

[chain]
sequencer_url = "https://testnet.lez.logos.co"
program_id = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7"

[triggers]
heartbeat_ms = 900000
deviation_bps = 50

[[feed]]
id = "BTC"
"#
    )
}

#[tokio::test]
async fn a_keyed_gateway_is_sent_its_key() {
    let fake = fake_gateway::requiring_key(KEY, "{}").await;
    let path = key_file("sent.key", &format!("{KEY}\n"), 0o600);
    let text = config(&format!(
        r#"{{ url = "{}", api_key_file = "{path}" }}"#,
        fake.url
    ));
    let gateways = RelayerConfig::parse(&text)
        .expect("a keyed gateway is valid")
        .gateways()
        .expect("its key file is readable and its owner's alone");

    let body = gateway::fetch_latest(&client(), &gateways[0], "svc", TIMEOUT)
        .await
        .expect("the gateway accepts the key it was sent");
    assert_eq!(body, "{}");
}

#[tokio::test]
async fn without_its_key_the_gateway_refuses_and_the_relayer_says_403() {
    // The control for the test above: the same fake, asked without a key,
    // answers what `RedStone`'s does.
    let fake = fake_gateway::requiring_key(KEY, "{}").await;
    let error = gateway::fetch_latest(
        &client(),
        &gateway::Gateway::open(fake.url.clone()),
        "svc",
        TIMEOUT,
    )
    .await
    .expect_err("no key, no answer");
    assert!(
        matches!(error, FetchError::Status { status: 403, .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn each_gateway_is_sent_its_own_key() {
    // Two gateways, two keys, as `RedStone` hands out. Each accepts only its
    // own, so a regression sending one entry's key to every gateway fails one
    // of the two fetches. The first version of this test gave both entries the
    // same file, which such a regression passed. @diogofriggo on #144.
    let first = fake_gateway::requiring_key("first-key", "first").await;
    let second = fake_gateway::requiring_key("second-key", "second").await;
    let first_file = key_file("first.key", "first-key", 0o600);
    let second_file = key_file("second.key", "second-key", 0o600);
    let text = config(&format!(
        r#"{{ url = "{}", api_key_file = "{first_file}" }}, {{ url = "{}", api_key_file = "{second_file}" }}"#,
        first.url, second.url
    ));
    let gateways = RelayerConfig::parse(&text).unwrap().gateways().unwrap();

    for (gateway, body) in gateways.iter().zip(["first", "second"]) {
        let answered = gateway::fetch_latest(&client(), gateway, "svc", TIMEOUT)
            .await
            .unwrap_or_else(|error| panic!("{} was refused its own key: {error}", gateway.url));
        assert_eq!(answered, body);
    }
}

#[tokio::test]
async fn a_refusal_names_the_key_file_as_well_as_the_url() {
    // Two keys for one URL: the error has to say which was refused, by the
    // file's path and never the key. @diogofriggo on #144.
    let fake = fake_gateway::requiring_key(KEY, "{}").await;
    let good = key_file("named-good.key", KEY, 0o600);
    let revoked = key_file("named-revoked.key", "a-revoked-key", 0o600);
    let text = config(&format!(
        r#"{{ url = "{url}", api_key_file = "{good}" }}, {{ url = "{url}", api_key_file = "{revoked}" }}"#,
        url = fake.url
    ));
    let gateways = RelayerConfig::parse(&text).unwrap().gateways().unwrap();

    let error = gateway::fetch_latest(&client(), &gateways[1], "svc", TIMEOUT)
        .await
        .expect_err("a key the gateway does not accept");
    let said = error.to_string();
    assert!(said.contains(&revoked), "{said}");
    assert!(
        !said.contains("a-revoked-key"),
        "the key itself was printed: {said}"
    );

    let answered = gateway::fetch_first_success(&client(), &gateways, "svc", TIMEOUT)
        .await
        .expect("the good key answers");
    assert_eq!(answered.from, gateways[0]);
    assert!(answered.gateway.contains(&good), "{}", answered.gateway);
}

#[test]
fn gateway_urls_match_without_case_in_the_host_or_a_trailing_slash_but_with_the_query() {
    // What the module's dry run uses to find a configured key for the URL the
    // mini-app's form sends. @diogofriggo on #144.
    for (a, b) in [
        (
            "https://oracle-gateway.a.redstone.finance",
            "https://oracle-gateway.a.redstone.finance/",
        ),
        (
            "HTTPS://Oracle-Gateway.A.Redstone.Finance",
            "https://oracle-gateway.a.redstone.finance",
        ),
        ("https://gw.example/base/", "https://gw.example/base"),
        // A default port written out is the same gateway. @diogofriggo on #144.
        ("https://gw.example:443", "https://gw.example"),
        ("http://gw.example:80/base", "http://gw.example/base/"),
        // Neither is sent as part of which gateway: see `same_url`.
        ("https://u:p@gw.example", "https://gw.example"),
        ("https://gw.example/#latest", "https://gw.example"),
        ("https://gw.example/?v=1", "https://gw.example?v=1"),
    ] {
        assert!(gateway::same_url(a, b), "{a} and {b}");
    }
    for (a, b) in [
        ("https://gw.example", "https://gw2.example"),
        ("https://gw.example/Base", "https://gw.example/base"),
        ("http://gw.example", "https://gw.example"),
        ("https://gw.example:8443", "https://gw.example"),
        ("http://gw.example:443", "http://gw.example"),
        // The query is part of the request, so a different one is a different
        // gateway. @diogofriggo on #146.
        ("https://gw.example?v=1", "https://gw.example?v=2"),
        ("https://gw.example?v=1", "https://gw.example"),
    ] {
        assert!(!gateway::same_url(a, b), "{a} and {b}");
    }
}

#[test]
fn a_bare_url_still_parses_and_asks_for_no_key() {
    let text = config(r#""https://gateway.example""#);
    let config = RelayerConfig::parse(&text).expect("a bare URL is a gateway with no key");
    assert_eq!(
        config.data_service.gateways,
        vec![GatewayEntry::Url("https://gateway.example".to_owned())]
    );
    assert_eq!(config.gateways().unwrap()[0].key, None);
}

#[test]
fn a_key_file_others_can_read_is_refused() {
    let path = key_file("exposed.key", KEY, 0o644);
    let text = config(&format!(
        r#"{{ url = "https://gateway.example", api_key_file = "{path}" }}"#
    ));
    let config = RelayerConfig::parse(&text).expect("the file is read later, not at parse");
    assert_eq!(config.gateways(), Err(ConfigError::GatewayKeyExposed(path)));
}

#[test]
fn a_missing_key_file_is_named() {
    let text = config(
        r#"{ url = "https://gateway.example", api_key_file = "/nonexistent/redstone.key" }"#,
    );
    let config = RelayerConfig::parse(&text).unwrap();
    assert!(matches!(
        config.gateways(),
        Err(ConfigError::GatewayKeyUnreadable { path, .. }) if path == "/nonexistent/redstone.key"
    ));
}

#[test]
fn an_empty_key_file_path_is_refused_at_parse() {
    let text = config(r#"{ url = "https://gateway.example", api_key_file = "" }"#);
    assert_eq!(
        RelayerConfig::parse(&text),
        Err(ConfigError::GatewayKeyFileEmpty(
            "https://gateway.example".to_owned()
        ))
    );
}

#[test]
fn a_misspelled_key_field_is_refused_rather_than_sending_no_key() {
    // `api_key` for `api_key_file`: without `deny_unknown_fields` on the keyed
    // form this would fail to match it and be refused anyway, but say nothing
    // useful; with it, it is refused at parse and never becomes an open gateway.
    let text = config(r#"{ url = "https://gateway.example", api_key = "inline" }"#);
    assert!(matches!(
        RelayerConfig::parse(&text),
        Err(ConfigError::Syntax(_))
    ));
}

#[test]
fn a_keyed_gateway_must_still_be_https() {
    let path = key_file("plain.key", KEY, 0o600);
    let text = config(&format!(
        r#"{{ url = "http://gateway.example", api_key_file = "{path}" }}"#
    ));
    assert_eq!(
        RelayerConfig::parse(&text),
        Err(ConfigError::InsecureGateway(
            "http://gateway.example".to_owned()
        ))
    );
}

#[test]
fn no_debug_print_carries_the_key() {
    let path = key_file("debug.key", KEY, 0o600);
    let text = config(&format!(
        r#"{{ url = "https://gateway.example", api_key_file = "{path}" }}"#
    ));
    let config = RelayerConfig::parse(&text).unwrap();
    let gateways = config.gateways().unwrap();
    assert!(gateways[0].key.is_some());
    for printed in [format!("{config:?}"), format!("{gateways:?}")] {
        assert!(
            !printed.contains(KEY),
            "a Debug print leaked the key: {printed}"
        );
    }
}

#[tokio::test]
async fn a_redirect_is_not_followed_so_the_key_goes_nowhere_else() {
    // `reqwest` follows up to ten redirects by default and strips
    // `Authorization` on a hop to another host, not `x-api-key`: a gateway's
    // 302 sent the key to a host nobody configured, and the transport rule was
    // never applied to the hop. logos-co/audit-reports#432, K-04. The client every
    // fetch uses follows none, so the 302 is the answer.
    let elsewhere = fake_gateway::requiring_key(KEY, "{}").await;
    let redirecting = fake_gateway::redirecting_to(format!("{}/stolen", elsewhere.url)).await;
    let path = key_file("redirect.key", KEY, 0o600);
    let text = config(&format!(
        r#"{{ url = "https://gw.example", api_key_file = "{path}" }}"#
    ));
    let mut gateway = RelayerConfig::parse(&text)
        .unwrap()
        .gateways()
        .unwrap()
        .remove(0);
    gateway.url.clone_from(&redirecting.url);
    let client = kanon_relayer::chain::client().expect("a client");

    let error = gateway::fetch_latest(&client, &gateway, "svc", TIMEOUT)
        .await
        .expect_err("a redirect is not a gateway's answer");

    assert!(
        matches!(error, FetchError::Status { status: 302, .. }),
        "{error:?}"
    );
    // And says what to do: a gateway that redirects http to https, or adds a
    // trailing slash, is one the operator fixes in the configuration.
    // @diogofriggo on #147.
    assert!(
        error.to_string().contains("configure the URL it points to"),
        "{error}"
    );
    assert_eq!(redirecting.served(), 1);
    assert_eq!(
        elsewhere.served(),
        0,
        "the redirect was followed, and the key with it"
    );
}

#[tokio::test]
async fn a_gateway_body_past_the_bound_is_abandoned_rather_than_buffered() {
    // `text()` read whatever arrived; one gateway could make the daemon, or
    // the Logos host through the module's dry run, hold as much as it liked.
    // logos-co/audit-reports#432, K-05.
    let huge = fake_gateway::oversized(kanon_relayer::chain::GATEWAY_BODY_BYTES + 1).await;
    let client = kanon_relayer::chain::client().expect("a client");

    let error = gateway::fetch_latest(
        &client,
        &gateway::Gateway::open(huge.url.clone()),
        "svc",
        Duration::from_secs(10),
    )
    .await
    .expect_err("past the bound");

    assert!(matches!(error, FetchError::TooLarge { .. }), "{error:?}");
    assert_eq!(
        kanon_relayer::Reason::from(&error).code(),
        "gateway_oversized"
    );
}

#[test]
fn the_signing_keys_file_is_refused_as_a_gateway_key() {
    // A signing key is 64 hex characters at mode 0600, which the gateway key
    // reader accepts, and a gateway key is sent on every request: naming the
    // one as the other sent the signing key to the gateway.
    // logos-co/audit-reports#432, K-01. Refused by file, so a symlink to it is
    // refused too.
    let signing = key_file(
        "signing.key",
        "1111111111111111111111111111111111111111111111111111111111111111",
        0o600,
    );
    let link = format!("{signing}.link");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&signing, &link).expect("a symlink");
    for named in [&signing, &link] {
        let text = config(&format!(
            r#"{{ url = "https://gw.example", api_key_file = "{named}" }}"#
        ))
        .replace(
            "[[feed]]",
            &format!("[signer]\nkey_file = \"{signing}\"\n\n[[feed]]"),
        );
        assert_eq!(
            RelayerConfig::parse(&text),
            Err(ConfigError::GatewayKeyIsSigningKey(named.clone())),
            "{named}"
        );
    }
}
