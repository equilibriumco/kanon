//! Talking to a LEZ sequencer: reads, a signed transaction, and the envelope.
//!
//! Shared by the relayer and the CLI, which need the same three things and must
//! not each hand-roll them. `Cargo.toml` records why this is a crate rather than
//! a module, and why it carries `lee` and not `common`.
//!
//! # What is hand-rolled here, and what is not
//!
//! **Not** the cryptography. The message, its hash, the witness set and the
//! signature are LEZ's own code, reached through `lee`.
//!
//! What is written here is the JSON-RPC around it and the envelope
//! `sendTransaction` takes -- and the envelope is not a format to guess at
//! either: `common::transaction::LeeTransaction`'s `Serialize` is
//! `borsh_base64`, so the wire value is `borsh::to_vec` behind a standard
//! base64, and a borsh enum is its variant index followed by its fields.
//! [`submit::encode`] is those two lines, and
//! `the_relayers_envelope_is_the_one_common_builds` in `e2e/` asserts it equals
//! what `common` produces, in the one workspace where `common` exists.
#![forbid(unsafe_code)]

pub mod gateway_key;
pub mod rpc;
pub mod submit;

pub use gateway_key::{api_key_from_file, authorise, ApiKey, ApiKeyFileError, API_KEY_HEADER};
pub use rpc::{
    account_balance, account_data, account_nonces, account_view, client, read_limited,
    send_transaction, wire_account, zone_id, LimitedRead, RpcError, GATEWAY_BODY_BYTES,
};
pub use submit::{key_from_file, KeyFileError};

/// Bytes as lower-case hex, no prefix: [`account_bytes`]' inverse for an
/// account id, and the one encoder the crates that use this one share.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// An account id, from the hex a caller writes to the 32 bytes the chain uses.
///
/// `None` for anything that is not exactly 32 bytes of hex. Length is part of the
/// check rather than an afterthought: a 31-byte value left-padded to fit would
/// address a different account, and the sequencer would answer about that one
/// rather than failing.
///
/// Hex rather than the base58 the wire wants, because that is how `TESTNET.md`
/// publishes addresses and how `program_id` is spelled beside them. This is the
/// one place the two spellings meet.
#[must_use]
pub fn account_bytes(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let digits = hex.as_bytes();
    let mut bytes = [0_u8; 32];
    // Nibble by nibble rather than through `u8::from_str_radix`, which accepts a
    // leading `+`: `"+1"` would have decoded as one, so a string of those would
    // have passed validation and addressed an account of zeros and ones.
    for (index, byte) in bytes.iter_mut().enumerate() {
        let high = char::from(digits[index * 2]).to_digit(16)?;
        let low = char::from(digits[index * 2 + 1]).to_digit(16)?;
        *byte = u8::try_from(high * 16 + low).ok()?;
    }
    Some(bytes)
}

/// A feed id as the chain names it: right-padded into 32 bytes.
///
/// `None` for one that does not fit, rather than a silent truncation -- which
/// would derive a different account and report *its* price as this feed's.
///
/// One copy, because there were two and they disagreed: the CLI refused and the
/// relayer truncated. The relayer was safe only because `validate()` catches
/// `FeedIdTooLong` before any id reaches it, so the unguarded copy was the one
/// with no guard at its own call site. @diogofriggo on #85.
#[must_use]
pub fn padded_feed_id(id: &str) -> Option<[u8; 32]> {
    let bytes = id.as_bytes();
    if bytes.len() > 32 {
        return None;
    }
    let mut out = [0_u8; 32];
    out[..bytes.len()].copy_from_slice(bytes);
    Some(out)
}

/// Whether an endpoint URL is one we will talk to.
///
/// `https` anywhere, or `http` on loopback only. The loopback exemption is what
/// lets the end-to-end tests stand up a gateway without a certificate; it is
/// deliberately loopback and not "any private address", because the second is a
/// rule nobody can check at a glance.
///
/// Here rather than in the relayer's configuration, which is where it was while
/// the relayer was the only thing with an endpoint. `kanon query` sends a price
/// account id, which discloses which feed is being asked about to whoever is on
/// the path -- the same class of disclosure the daemon's watched account is, and
/// the stated reason for the rule. A check that guards a transport belongs
/// beside the transport. @diogofriggo on #85.
#[must_use]
pub fn is_transport_secure(endpoint: &str) -> bool {
    let (plaintext, rest) = if let Some(rest) = endpoint.strip_prefix("https://") {
        (false, rest)
    } else if let Some(rest) = endpoint.strip_prefix("http://") {
        (true, rest)
    } else {
        return false;
    };

    // The authority is everything before the path, query or fragment. Taken
    // whole and first, because every rule below is about the authority and
    // reading past it is what made the old check wrong.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");

    // Userinfo is refused outright, under either scheme. In
    // `http://localhost:80@evil.example` the authority is
    // `localhost:80@evil.example`: everything before the `@` is *credentials*,
    // and the host `reqwest` connects to is `evil.example`. Reading the host as
    // the text before the first `:` called that loopback, so the watched account
    // would have been posted in plaintext to somebody else's server -- Copilot on
    // #81, and the same hole let `http://[::1]@evil.example` through the bracket
    // branch below.
    //
    // Refused rather than parsed past, and that is the deliberate part. Stripping
    // userinfo means choosing a boundary, and the two specifications disagree:
    // RFC 3986 ends it at the first `@`, WHATWG at the last. A check whose answer
    // depends on which one `reqwest` happens to follow is not a check.
    //
    // The cost is stated rather than incidental, @diogofriggo on #81: this also
    // refuses `https://user:pass@gateway.example`, so an operator whose gateway
    // wants HTTP basic auth cannot express it here. That is a deliberate
    // trade. The `RedStone` DDL gateways this is pointed at are public and take
    // no credentials at all, and a credential in a configuration file is one that
    // reaches logs and process listings -- so if an authenticated gateway is ever
    // needed, the answer is a header from a secret, not a URL.
    if authority.contains('@') {
        return false;
    }

    // An IPv6 literal is bracketed and full of colons, so it is taken whole
    // before the port separator is looked for at all. What follows the bracket
    // must be a port or nothing: `[::1]evil.example` is a different host, and the
    // old code returned on the text inside the brackets without ever looking.
    let host = if let Some(after) = authority.strip_prefix('[') {
        match after.split_once(']') {
            Some((inside, "")) => inside,
            Some((inside, port)) if port.starts_with(':') => inside,
            _ => return false,
        }
    } else {
        // The host ends at the first `:`; anything else after the loopback name
        // makes it a different host entirely. Prefix-matching alone accepted
        // `http://127.0.0.1.evil.tld` and `http://localhost.attacker.com`, which
        // are not loopback and would have been fetched in plaintext.
        // @diogofriggo on #77.
        authority.split(':').next().unwrap_or("")
    };

    // A scheme is not an address. `https://`, `https://?x` and `https://:8080`
    // all satisfied the https branch, which looked no further than the prefix --
    // so they passed validation and failed at the first `.post()` instead, which
    // is exactly the contract validation exists to keep: a bad endpoint should
    // cost a message at load, not a warning every tick for as long as the daemon
    // runs. Copilot on #81.
    if host.is_empty() {
        return false;
    }

    if !plaintext {
        return true;
    }

    host == "127.0.0.1" || host == "localhost" || host == "::1"
}

#[cfg(test)]
mod tests {
    use super::{account_bytes, is_transport_secure, padded_feed_id};

    #[test]
    fn only_thirty_two_bytes_of_hex_is_an_account() {
        assert!(account_bytes(&"a".repeat(64)).is_some());
        assert!(account_bytes("abc").is_none());
        assert!(account_bytes(&"z".repeat(64)).is_none());
        // `u8::from_str_radix` would have taken every pair of these.
        assert!(account_bytes(&"+1".repeat(32)).is_none());
    }

    #[test]
    fn a_feed_id_too_long_to_store_is_refused_rather_than_truncated() {
        assert_eq!(
            padded_feed_id("BTC").map(|id| id[..3].to_vec()),
            Some(b"BTC".to_vec())
        );
        assert_eq!(
            padded_feed_id("BTC").map(|id| id[3]),
            Some(0),
            "padded, not filled"
        );
        assert!(padded_feed_id(&"X".repeat(32)).is_some());
        // The behaviour the relayer's copy did not have: truncating would derive
        // a different account and publish this feed's price onto it.
        assert!(padded_feed_id(&"X".repeat(33)).is_none());
    }

    #[test]
    fn https_anywhere_and_http_only_on_loopback() {
        assert!(is_transport_secure("https://testnet.lez.logos.co"));
        assert!(is_transport_secure("http://127.0.0.1:3055"));
        assert!(is_transport_secure("http://localhost:3055/rpc"));
        assert!(is_transport_secure("http://[::1]:3055"));

        assert!(!is_transport_secure("http://sequencer.example"));
        assert!(!is_transport_secure("ftp://sequencer.example"));
        assert!(!is_transport_secure("sequencer.example"));
    }

    #[test]
    fn a_host_that_only_begins_with_a_loopback_name_is_not_loopback() {
        // Prefix-matching accepted both of these, and neither is loopback.
        assert!(!is_transport_secure("http://127.0.0.1.evil.tld"));
        assert!(!is_transport_secure("http://localhost.attacker.com"));
        // The authority taken whole: what follows a bracketed literal must be a
        // port or nothing.
        assert!(!is_transport_secure("http://[::1]evil.example"));
    }

    #[test]
    fn credentials_in_the_url_are_refused_under_either_scheme() {
        // `http://localhost:80@evil.example` has authority
        // `localhost:80@evil.example`: everything before the `@` is credentials
        // and the host connected to is `evil.example`.
        assert!(!is_transport_secure("http://localhost:80@evil.example"));
        assert!(!is_transport_secure("http://[::1]@evil.example"));
        // Refused under https too, which is the stated cost: an authenticated
        // endpoint wants a header from a secret, not a URL.
        assert!(!is_transport_secure("https://user:pass@sequencer.example"));
    }

    #[test]
    fn a_scheme_is_not_an_address() {
        // Each of these satisfied a prefix check and then failed at the first
        // request instead of at load.
        assert!(!is_transport_secure("https://"));
        assert!(!is_transport_secure("https://?x"));
        assert!(!is_transport_secure("https://:8080"));
    }
}
