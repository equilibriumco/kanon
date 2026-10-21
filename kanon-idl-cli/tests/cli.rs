//! The `kanon-idl` binary, run as an operator would run it.
//!
//! The deployment `TESTNET.md` records for LEZ 0.4 read its price accounts back
//! from the chain. Given only the program id it records, the CLI derives each
//! feed's price account from the committed IDL, and they must be the recorded
//! ones: an IDL whose formulas or seeds were wrong would name accounts the
//! chain never wrote.

use base64::Engine as _;
use std::process::Command;

fn kanon_idl(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_kanon-idl"))
        .args(args)
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
        .output()
        .expect("kanon-idl runs");
    assert!(
        output.status.success(),
        "kanon-idl {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8")
}

/// The first table cell after `label` in `TESTNET.md`'s newest section: the
/// LEZ 0.4 record, which comes first.
fn recorded(label: &str) -> String {
    let record = include_str!("../../TESTNET.md");
    let line = record
        .lines()
        .find(|line| line.starts_with(&format!("| {label} |")))
        .unwrap_or_else(|| panic!("TESTNET.md records {label}"));
    line.split('`').nth(1).expect("a code cell").to_owned()
}

fn base58_to_hex(text: &str) -> String {
    hex::encode(bs58::decode(text).into_vec().expect("base58"))
}

#[test]
fn the_cli_derives_the_price_accounts_the_deployment_wrote() {
    let program = recorded("program (header account)");
    for feed in ["BTC", "ETH", "SOL", "XMR", "ZEC"] {
        let out = kanon_idl(&[
            "kanon-idl/aggregator-idl.json",
            "call",
            "submit_price",
            "--program",
            &program,
            "--feed-id",
            feed,
            "--payload",
            "00",
        ]);
        let call: serde_json::Value = serde_json::from_str(&out).expect("JSON");
        let price = call["actors"][1]["account"].as_str().expect("an account");
        assert_eq!(base58_to_hex(price), recorded(feed), "{feed}");
        assert_eq!(
            base58_to_hex(call["to"]["program"].as_str().expect("a program")),
            program
        );
    }
}

#[test]
fn the_cli_lists_every_call_with_its_inputs() {
    let out = kanon_idl(&["kanon-idl/aggregator-idl.json", "calls"]);
    assert!(out.contains("register_feed --feed-id <[u8; 32]>"), "{out}");
    assert!(out.contains("--signer <account_id>"), "{out}");
}

#[test]
fn the_cli_decodes_an_event_as_the_indexer_serves_it() {
    // FeedPaused for "BTC": the selector, and its data as the indexer's
    // base64.
    let mut data = [0_u8; 32];
    data[..3].copy_from_slice(b"BTC");
    let out = kanon_idl(&[
        "kanon-idl/aggregator-idl.json",
        "event",
        "b5b8b4043f0c503e",
        &base64::engine::general_purpose::STANDARD.encode(data),
    ]);
    let event: serde_json::Value = serde_json::from_str(&out).expect("JSON");
    assert_eq!(event["event"], "FeedPaused");
    assert_eq!(event["data"]["feed_id"], hex::encode(data));
}

fn kanon_idl_fails(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_kanon-idl"))
        .args(args)
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
        .output()
        .expect("kanon-idl runs");
    assert!(!output.status.success(), "kanon-idl {args:?} succeeded");
    String::from_utf8(output.stderr).expect("UTF-8")
}

#[test]
fn help_is_the_usage_and_not_a_missing_file() {
    assert!(kanon_idl(&["--help"]).starts_with("usage:"));
}

#[test]
fn hex_data_needs_its_prefix_because_base64_can_look_like_hex() {
    // "deadbeef" is valid hex and valid base64, and they are different bytes.
    // Bare, it is base64, six bytes (75e69d6de79f), which is no u32; with the
    // prefix it is hex, the four bytes de ad be ef, little-endian 0xefbeadde.
    let idl = "kanon-idl/aggregator-idl.json";
    let id = format!("0x{}", "ab".repeat(32));
    let out = kanon_idl(&[idl, "decode", "FeedPaused", &id]);
    assert!(out.contains(&"ab".repeat(32)), "{out}");
    assert!(kanon_idl_fails(&[idl, "decode", "u32", "deadbeef"]).contains("left over"));
    assert_eq!(
        kanon_idl(&[idl, "decode", "u32", "0xdeadbeef"]).trim(),
        "4022250974"
    );
    assert_eq!(
        kanon_idl(&[idl, "encode", "u32", "4022250974"]).trim(),
        "0xdeadbeef",
        "what encode prints, decode reads"
    );
}

#[test]
fn a_flag_given_twice_is_refused_rather_than_overridden() {
    let program = recorded("program (header account)");
    let err = kanon_idl_fails(&[
        "kanon-idl/aggregator-idl.json",
        "call",
        "submit_price",
        "--program",
        &program,
        "--feed-id",
        "BTC",
        "--feed-id",
        "ETH",
        "--payload",
        "00",
    ]);
    assert!(err.contains("given twice"), "{err}");
}
