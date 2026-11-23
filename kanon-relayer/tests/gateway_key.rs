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
async fn the_race_sends_each_gateway_its_own_key() {
    // Two gateways, two keys, as `RedStone` hands out: each must get its own, so
    // the one whose key is wrong fails and the other wins.
    let wrong = fake_gateway::requiring_key("some-other-key", "wrong").await;
    let right = fake_gateway::requiring_key(KEY, "right").await;
    let path = key_file("race.key", KEY, 0o600);
    let text = config(&format!(
        r#"{{ url = "{}", api_key_file = "{path}" }}, {{ url = "{}", api_key_file = "{path}" }}"#,
        wrong.url, right.url
    ));
    let gateways = RelayerConfig::parse(&text).unwrap().gateways().unwrap();

    let answered = gateway::fetch_first_success(&client(), &gateways, "svc", TIMEOUT)
        .await
        .expect("the gateway with the matching key answers");
    assert_eq!(answered.gateway, right.url);
    assert_eq!(answered.body, "right");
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
