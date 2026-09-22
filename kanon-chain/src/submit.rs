//! Signing a submission and putting it on the wire.
//!
//! # The step no task defined
//!
//! M4-01 to M4-10 are the skeleton, the fetch, the gateways, the triggers,
//! retry, logging, wallet monitoring, shutdown and the operator documentation.
//! None of them is the transaction, and neither is anything in M5 -- while M4's
//! done gate asks that the relayer "runs headless end to end". This module is
//! that gap, filled.
//!
//! # `lee` and not `common`, measured rather than preferred
//!
//! The envelope `sendTransaction` takes is `common::transaction::LeeTransaction`,
//! and `common` cannot come in here: it pulls the whole Bedrock node, taking the
//! relayer's lockfile from 473 packages to 756 and bringing every git source
//! `deny.toml` marks `# harness-only` with it, which
//! `traceability/tests/source_boundary.rs` keeps out of every lockfile for
//! something delivered. `lee` alone costs 49 packages and no marked source at
//! all.
//!
//! So everything that is easy to get wrong is LEZ's own code -- the message, its
//! hash, the signature, the witness set -- and the only thing written here is the
//! envelope around it. That envelope is not a format to guess at either:
//! `LeeTransaction`'s `Serialize` is `borsh_base64`, so the wire value is
//! `borsh::to_vec` of the enum behind a standard base64, and a borsh enum is its
//! variant index followed by its fields. [`encode`] is those two lines, and
//! `the_relayers_envelope_is_the_one_common_builds` in `e2e/` asserts it equals
//! what `common` produces, in the one workspace where `common` exists.

use base64::Engine as _;
use kanon_sdk::Call;
use lee::public_transaction::{Message, WitnessSet};
use lee::{AccountId, PrivateKey, ProgramId, PublicTransaction};
use lee_core::account::Nonce;

/// Why a submission could not be built or sent.
#[derive(Debug, thiserror::Error)]
pub enum SubmitError {
    #[error("the instruction could not be encoded: {0}")]
    InstructionMalformed(String),

    #[error("the signing key is not a valid secp256k1 key")]
    KeyInvalid,

    #[error("the transaction could not be encoded: {0}")]
    EnvelopeMalformed(String),
}

impl SubmitError {
    /// The stable code, emitted as the `reason` field.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InstructionMalformed(_) => "submission_instruction_malformed",
            Self::KeyInvalid => "submission_key_invalid",
            Self::EnvelopeMalformed(_) => "submission_envelope_malformed",
        }
    }
}

/// `LeeTransaction::Public` is the first variant, and borsh writes an enum as its
/// variant index followed by the variant's fields.
const PUBLIC_VARIANT: u8 = 0;

/// Why a signing key could not be read from a file.
///
/// Its own type because both callers need the same three answers and the same
/// refusals. It was `ConfigError`'s business while the relayer was the only
/// thing that signed; `kanon submit`, `kanon register` and `kanon signers` all
/// read a key the same way, and a second copy of the `0o077` check is the last
/// copy anyone should make.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KeyFileError {
    #[error("the signing key file {path:?} cannot be read: {detail}")]
    Unreadable { path: String, detail: String },

    #[error(
        "the signing key file {0:?} is readable or writable by somebody other than its owner; \
         chmod 600 it, and assume the key has left the machine"
    )]
    Exposed(String),

    #[error("the signing key file {0:?} does not hold 64 hex characters")]
    Malformed(String),
}

impl KeyFileError {
    /// The stable code, emitted as the `reason` field.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unreadable { .. } | Self::Exposed(_) | Self::Malformed(_) => {
                "signer_key_unusable"
            }
        }
    }
}

/// Reads a signing key from a file, refusing one anybody else can read.
///
/// Read on demand rather than held: a key kept in a long-lived struct is a key
/// in every core dump and every `Debug` print of the struct.
///
/// The permission check is the reason this is a function rather than two lines
/// at each call site. Group and other bits, both read and write: a key file is
/// its owner's alone, and anything wider means the key must be assumed to have
/// left the machine. `chmod 600` and a trailing newline -- which is how a key
/// file written by `echo` arrives -- are both accepted.
///
/// # Errors
///
/// [`KeyFileError`] naming the file and what was wrong with it.
pub fn key_from_file(path: &str) -> Result<[u8; 32], KeyFileError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = std::fs::metadata(path).map_err(|error| KeyFileError::Unreadable {
            path: path.to_owned(),
            detail: error.to_string(),
        })?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(KeyFileError::Exposed(path.to_owned()));
        }
    }

    let text = std::fs::read_to_string(path).map_err(|error| KeyFileError::Unreadable {
        path: path.to_owned(),
        detail: error.to_string(),
    })?;
    crate::account_bytes(text.trim()).ok_or_else(|| KeyFileError::Malformed(path.to_owned()))
}

/// The account a key signs as.
///
/// Its own function because the relayer needs it twice: to ask for the signer's
/// nonce, and to know which account the wallet monitor should be watching.
///
/// # Errors
///
/// [`SubmitError::KeyInvalid`] when the bytes are not a secp256k1 scalar.
pub fn signing_account(key: &[u8; 32]) -> Result<[u8; 32], SubmitError> {
    let key = PrivateKey::try_new(*key).map_err(|_| SubmitError::KeyInvalid)?;
    Ok(AccountId::from(&lee::PublicKey::new_from_private_key(&key)).into_value())
}

/// Builds and signs one submission, encoded as `sendTransaction` takes it.
///
/// `nonces` is one per **signer**, not one per account in the call. A nonce for
/// every account is refused by the block builder with `InvalidInput("Mismatch
/// between number of nonces and signatures/public keys")`, which -- being the
/// block builder -- is invisible at the send and costs an afternoon to
/// rediscover. `e2e/tests/support/chain.rs` records it; this repeats it because
/// the two call sites are in different workspaces.
///
/// # Errors
///
/// [`SubmitError`] when the key is not a key, or the instruction or envelope
/// cannot be encoded.
pub fn signed(
    program: ProgramId,
    call: &Call,
    nonces: Vec<Nonce>,
    key: &[u8; 32],
) -> Result<String, SubmitError> {
    let key = PrivateKey::try_new(*key).map_err(|_| SubmitError::KeyInvalid)?;
    let message = Message::try_new(program, call.accounts.clone(), nonces, &call.instruction)
        .map_err(|error| SubmitError::InstructionMalformed(format!("{error:?}")))?;
    let witness = WitnessSet::for_message(&message, &[&key]);
    encode(&PublicTransaction::new(message, witness))
}

/// The wire value: borsh behind base64, as `common::borsh_base64` writes it.
///
/// # Errors
///
/// [`SubmitError::EnvelopeMalformed`] when the transaction will not borsh, which
/// would be a bug in `lee` rather than in a configuration.
pub fn encode(transaction: &PublicTransaction) -> Result<String, SubmitError> {
    let mut bytes = vec![PUBLIC_VARIANT];
    borsh::to_writer(&mut bytes, transaction)
        .map_err(|error| SubmitError::EnvelopeMalformed(error.to_string()))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(&bytes))
}

/// The program id a configuration names, as the chain spells it.
///
/// Hex in, `[u32; 8]` out, little-endian per word -- the rendering `TESTNET.md`
/// publishes and the one `methods`' image ids agree with, checked there against a
/// build that reproduces the published id exactly.
#[must_use]
pub fn program_id(hex: &str) -> Option<ProgramId> {
    let bytes = crate::account_bytes(hex)?;
    let mut words = [0_u32; 8];
    for (index, word) in words.iter_mut().enumerate() {
        let at = index * 4;
        *word = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::{program_id, signing_account};

    /// The aggregator `TESTNET.md` publishes.
    const PROGRAM: &str = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7";

    #[test]
    fn a_program_id_round_trips_through_the_rendering_testnet_md_publishes() {
        let words = program_id(PROGRAM).expect("the published id is 32 hex bytes");
        let back: String = words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(back, PROGRAM, "little-endian per word is the convention");
    }

    #[test]
    fn a_program_id_that_is_not_32_bytes_of_hex_is_refused() {
        assert!(program_id("abc").is_none());
        assert!(program_id(&"z".repeat(64)).is_none());
    }

    #[test]
    fn a_key_yields_the_account_it_signs_as() {
        // Any 32 bytes below the curve order is a key; what is asserted is that
        // the derivation is deterministic and not the key itself, which is the
        // property the nonce request depends on.
        let key = [7_u8; 32];
        let first = signing_account(&key).expect("a valid key");
        let second = signing_account(&key).expect("a valid key");
        assert_eq!(first, second);
        assert_ne!(first, key, "the account is derived, not the key");
    }
}
