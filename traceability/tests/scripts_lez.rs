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

fn lez(args: &[&str]) -> (bool, String) {
    let output = Command::new("python3")
        .arg(repo_root().join("scripts/lez.py"))
        .args(args)
        .output()
        .expect("python3 runs");
    (
        output.status.success(),
        String::from_utf8(output.stdout)
            .expect("utf-8")
            .trim()
            .to_owned(),
    )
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
        assert!(!lez(&["check-url", url]).0, "scripts/lez.py accepted {url}");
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
        assert!(lez(&["check-url", url]).0, "scripts/lez.py refused {url}");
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
