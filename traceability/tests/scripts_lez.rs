//! `scripts/lez.py` follows the Rust rules it copies (#115).
//!
//! The operator scripts are Python and shell, outside every Rust test, and the
//! two rules they share were each written by hand once already and found wrong:
//! a URL check that matched prefixes, so `http://127.0.0.1.evil.tld` passed as
//! loopback, and a base58 encoder that dropped leading zero bytes, so one
//! account in 256 was polled at the wrong address. Both are held here to the
//! implementations the Rust crates use: the relayer's own lists of hostile and
//! allowed endpoints, read out of its test so there is one list and not two,
//! and the `bs58` crate `kanon-chain` encodes with.

use std::{fs, process::Command};

use traceability::repo_root;

/// A script's exit code and stdout. The code, not just success: the scripts
/// document 2 as "refused, nothing sent" and 1 as "the network, look again",
/// and a traceback exits 1. @diogofriggo on #115.
fn script(name: &str, args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new("python3")
        .arg(repo_root().join("scripts").join(name))
        .args(args)
        .output()
        .expect("python3 runs");
    (
        output.status.code(),
        String::from_utf8(output.stdout)
            .expect("utf-8")
            .trim()
            .to_owned(),
    )
}

fn lez(args: &[&str]) -> (Option<i32>, String) {
    script("lez.py", args)
}

/// The string literals of the array that follows `for {binding} in [` in the
/// relayer's config test.
fn relayer_list(binding: &str) -> Vec<String> {
    let source = fs::read_to_string(repo_root().join("kanon-relayer/tests/config.rs"))
        .expect("the relayer's config test");
    let test = source
        .split_once("fn a_hostile_host_that_merely_starts_with_a_loopback_name_is_not_loopback()")
        .expect("the relayer's hostile-host test")
        .1;
    let body = test
        .split_once(&format!("for {binding} in ["))
        .and_then(|(_, rest)| rest.split_once("] {"))
        .expect("the list")
        .0;
    body.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//"))
        .filter_map(|line| {
            line.strip_prefix('"')?
                .split_once('"')
                .map(|(url, _)| url.to_owned())
        })
        .collect()
}

#[test]
fn every_endpoint_the_relayer_refuses_the_scripts_refuse() {
    let hostile = relayer_list("hostile");
    assert!(
        hostile.len() >= 15,
        "found {} hostile URLs; the parse is wrong",
        hostile.len()
    );
    for url in &hostile {
        assert_eq!(
            lez(&["check-url", url]).0,
            Some(2),
            "scripts/lez.py did not refuse {url}"
        );
    }
}

#[test]
fn every_endpoint_the_relayer_allows_the_scripts_allow() {
    let allowed = relayer_list("allowed");
    assert!(
        allowed.len() >= 6,
        "found {} allowed URLs; the parse is wrong",
        allowed.len()
    );
    for url in &allowed {
        assert_eq!(
            lez(&["check-url", url]).0,
            Some(0),
            "scripts/lez.py refused {url}"
        );
    }
}

/// Accounts to encode: the edge cases by hand, then a spread from a fixed
/// generator, a third of them with leading zero bytes.
fn accounts() -> Vec<[u8; 32]> {
    let mut cases = vec![[0_u8; 32], [0xff; 32]];
    let mut one = [0_u8; 32];
    one[31] = 1;
    cases.push(one);
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    for i in 0..60 {
        let mut account = [0_u8; 32];
        for byte in &mut account {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *byte = state.to_le_bytes()[0];
        }
        for byte in account.iter_mut().take(i % 3 * (i % 5)) {
            *byte = 0;
        }
        cases.push(account);
    }
    cases
}

#[test]
fn the_scripts_spell_an_account_as_bs58_does() {
    let mut leading_zeros = 0;
    for account in accounts() {
        let hex: String = account.iter().map(|b| format!("{b:02x}")).collect();
        let expected = bs58::encode(account).into_string();
        assert_eq!(lez(&["base58", &hex]).1, expected, "base58 of {hex}");
        assert_eq!(lez(&["hex", &expected]).1, hex, "hex of {expected}");
        leading_zeros += usize::from(account[0] == 0);
    }
    assert!(
        leading_zeros >= 10,
        "only {leading_zeros} cases start with a zero byte"
    );

    // And the vector `kanon-chain` took from what the live testnet answered.
    assert_eq!(
        lez(&[
            "base58",
            "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392"
        ])
        .1,
        "78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG5"
    );
}

#[test]
fn only_the_canonical_spelling_of_an_account_is_accepted() {
    // A 32-byte id has exactly one base58 spelling. Thirty-one `1`s is 31 zero
    // bytes, which padded to 32 are spelled with 32 `1`s; a leading `1` added to
    // a real id is a zero byte too many; `0` is not a base58 digit.
    let real = "78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG5";
    for wrong in ["1".repeat(31), format!("1{real}"), "0".repeat(44)] {
        assert_eq!(lez(&["hex", &wrong]).0, Some(2), "{wrong} was accepted");
    }
    assert_eq!(lez(&["hex", real]).0, Some(0));
}

#[test]
fn the_funding_script_takes_only_a_hex_recipient() {
    // Base58 has no checksum: the real id less its last character is the
    // canonical spelling of another account, and would be funded. Hex's fixed
    // length is what refuses a short paste. Refused before any request, so the
    // unreachable endpoints here are never asked.
    let real_hex = "5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392";
    let truncated_b58 = "78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG";
    assert_eq!(
        lez(&["hex", truncated_b58]).0,
        Some(0),
        "it is another valid account, which is why --to takes hex"
    );
    for to in [
        truncated_b58,
        "78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG5",
        &real_hex[..63],
    ] {
        let (code, _) = script(
            "fund-from-bedrock.py",
            &[
                "--bedrock",
                "http://127.0.0.1:1",
                "--bedrock-key",
                "00",
                "--sequencer",
                "http://127.0.0.1:1",
                "--to",
                to,
                "--amount",
                "1",
            ],
        );
        assert_eq!(code, Some(2), "--to {to} was not refused");
    }
}
