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

pub mod rpc;
pub mod submit;

pub use rpc::{
    account_balance, account_data, account_nonces, client, send_transaction, BalanceError,
};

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

#[cfg(test)]
mod tests {
    use super::account_bytes;

    #[test]
    fn only_thirty_two_bytes_of_hex_is_an_account() {
        assert!(account_bytes(&"a".repeat(64)).is_some());
        assert!(account_bytes("abc").is_none());
        assert!(account_bytes(&"z".repeat(64)).is_none());
        // `u8::from_str_radix` would have taken every pair of these.
        assert!(account_bytes(&"+1".repeat(32)).is_none());
    }
}
