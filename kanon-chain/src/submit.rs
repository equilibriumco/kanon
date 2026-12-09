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

use std::collections::BTreeMap;

use base64::Engine as _;
use kanon_sdk::Call;
use lee::public_transaction::{Message, WitnessSet};
use lee::signature::{public_account_id, PublicAccountSecret, Signer, INITIAL_KEY_TYPE};
use lee::{AccountId, Authority, FeeDeclaration, PublicTransaction};
use lee_core::account::Nonce;

/// Why a submission could not be built or sent.
#[derive(Debug, thiserror::Error)]
pub enum SubmitError {
    #[error("the instruction could not be encoded: {0}")]
    InstructionMalformed(String),

    /// Not constructed since LEZ v0.4.1, where any 32 bytes are a secret (see
    /// [`signing_account`]). Kept so that a key refused again later is not an
    /// API change, and so its code stays the one `RELAYER.md` documents.
    #[error("the signing key is not a valid key")]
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

    /// Past [`KEY_FILE_BYTES`], so not read to the end: whatever it is, it is
    /// not a key file, and "does not hold 64 hex characters" was true but did
    /// not say so. @diogofriggo on #149.
    #[error(
        "the signing key file {0:?} is over {KEY_FILE_BYTES} bytes, and a key file is 64 hex \
         characters; is `key_file` the key, or some other file?"
    )]
    TooLarge(String),
}

impl KeyFileError {
    /// The stable code, emitted as the `reason` field.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unreadable { .. } | Self::Exposed(_) | Self::Malformed(_) | Self::TooLarge(_) => {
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
    use std::io::Read as _;
    let unreadable = |error: std::io::Error| KeyFileError::Unreadable {
        path: path.to_owned(),
        detail: error.to_string(),
    };
    // Opened once, and the permissions checked on that handle, as the gateway
    // key reader does: checking the path and then opening it again let a
    // rename swap a world-readable file in between, read past the check.
    // QA #432.
    let file = std::fs::File::open(path).map_err(unreadable)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = file.metadata().map_err(unreadable)?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(KeyFileError::Exposed(path.to_owned()));
        }
    }

    // A key is 64 hex characters and a newline. A file far past that is not
    // one, and is not read whole to find out.
    let mut text = String::new();
    file.take(KEY_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(unreadable)?;
    if text.len() as u64 > KEY_FILE_BYTES {
        return Err(KeyFileError::TooLarge(path.to_owned()));
    }
    crate::account_bytes(text.trim()).ok_or_else(|| KeyFileError::Malformed(path.to_owned()))
}

/// The most of a key file read: a key, a newline and room for stray
/// whitespace.
const KEY_FILE_BYTES: u64 = 1024;

/// The account a key signs as.
///
/// Its own function because the relayer needs it twice: to ask for the signer's
/// nonce, and to know which account the wallet monitor should be watching.
///
/// Since LEZ v0.4.1 a key file holds the account's *secret*, as a LEZ wallet's
/// does: the account signs with a fresh Schnorr key per nonce derived from it,
/// and its id is the hash of the nonce-0 key. Before, the 32 bytes were a
/// secp256k1 key and the id hashed its public key, so the same file names a
/// different account on v0.4.1 than it did on rc3.
///
/// # Errors
///
/// None since v0.4.1, where any 32 bytes are a secret; the `Result` is kept so
/// a key that is refused again later is not an API change.
pub fn signing_account(key: &[u8; 32]) -> Result<[u8; 32], SubmitError> {
    Ok(public_account_id(&PublicAccountSecret::new(*key)).into_value())
}

/// What a transaction offers to pay.
///
/// LEZ refuses a user transaction without a fee declaration, and charges
/// gas as cycles, one for one, up to `gas_limit`. A transaction that runs out
/// reverts and still pays, so the limit is set from what the program costs,
/// not from the wallet's default: 2M, below a submission's ~3.1M.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fees {
    /// The most cycles the transaction may run.
    pub gas_limit: u64,
    /// The most the payer will be charged.
    pub max_fee: u128,
    /// What the payer offers the sequencer on top of the base fee.
    pub tip: u64,
}

impl Fees {
    /// `gas_limit`, with the LEZ wallet's own rule for the rest: no tip, and a
    /// `max_fee` of `(gas_limit + 100_000) * 64`, which prices the gas and a
    /// 100 KB data allowance at eight times the genesis base fee.
    #[must_use]
    pub const fn for_gas(gas_limit: u64) -> Self {
        Self {
            gas_limit,
            max_fee: (gas_limit as u128 + 100_000) * 64,
            tip: 0,
        }
    }
}

/// Builds and signs one call, paid for by the key that signs it, encoded as
/// `sendTransaction` takes it.
///
/// On LEZ 0.4 a transaction is a root message to one actor, every public
/// actor the execution touches, and a nonce for each account that signs.
/// [`Call`] carries the first two; the signing key is the only signer and the
/// payer, so `nonce` is its account's. An admin call names that same account
/// as the one it speaks for, which is what its signature authorises.
///
/// Since LEZ v0.4.1 two more things go in. Each actor carries its authority, and
/// an actor on the signing account is marked [`Authority::Signer`] -- which
/// grants only the root call (#1144); a program passes authority on only by
/// attaching it to a message. And the signature covers `zone`, the chain's
/// [`crate::zone_id`], so it is refused on any other chain (#1168).
///
/// # Errors
///
/// [`SubmitError`] when the message or envelope cannot be encoded.
pub fn signed(
    call: &Call,
    nonce: Nonce,
    key: &[u8; 32],
    fees: Fees,
    zone: &[u8; 32],
) -> Result<String, SubmitError> {
    let secret = PublicAccountSecret::new(*key);
    let signer = Signer::new(&secret, nonce, INITIAL_KEY_TYPE, INITIAL_KEY_TYPE);
    let payer = signer.account_id();
    let actors = call.actors.iter().map(|actor| {
        let authority = if actor.account_id == payer {
            Authority::Signer
        } else {
            Authority::None
        };
        (*actor, authority)
    });
    let message = Message::try_new_with_fees(
        call.to,
        actors,
        BTreeMap::from([(payer, nonce)]),
        &call.message,
        FeeDeclaration::new(payer, fees.gas_limit, fees.tip, fees.max_fee),
    )
    .map_err(|error| SubmitError::InstructionMalformed(format!("{error:?}")))?;
    let witness = WitnessSet::sign(&message, zone, &[signer]);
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

/// The program a configuration names: its program account, from hex.
///
/// On LEZ a program is named by the account its header lives in, not by its
/// image id, so this is an account id like any other.
#[must_use]
pub fn program_id(hex: &str) -> Option<AccountId> {
    crate::account_bytes(hex).map(AccountId::new)
}

#[cfg(test)]
mod tests {
    use super::{program_id, signed, signing_account, Fees, PUBLIC_VARIANT};
    use base64::Engine as _;
    use lee::{AccountId, PublicTransaction};
    use lee_core::account::Nonce;

    /// The aggregator `TESTNET.md` publishes.
    const PROGRAM: &str = "9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7";

    #[test]
    fn a_program_id_is_the_account_its_hex_names() {
        let id = program_id(PROGRAM).expect("32 hex bytes");
        let back = id.value().iter().fold(String::new(), |mut text, byte| {
            use std::fmt::Write as _;
            write!(text, "{byte:02x}").expect("writing to a String");
            text
        });
        assert_eq!(back, PROGRAM);
    }

    /// A zone to sign for, and one that is not it.
    const ZONE: [u8; 32] = [0x5A; 32];
    const OTHER_ZONE: [u8; 32] = [0x5B; 32];

    #[test]
    fn a_transaction_is_signed_by_the_payer_it_declares() {
        use lee::Authority;
        use lee_core::account::Actor;

        let key = [7_u8; 32];
        let payer = AccountId::new(signing_account(&key).expect("a valid key"));
        let program = program_id(PROGRAM).expect("an id");
        let call = kanon_sdk::call::initialise_admin(&program, payer);
        let wire = signed(&call, Nonce(3), &key, Fees::for_gas(4_000_000), &ZONE).expect("signs");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(wire)
            .expect("base64");
        assert_eq!(bytes[0], PUBLIC_VARIANT);
        let transaction: PublicTransaction =
            borsh::from_slice(&bytes[1..]).expect("a public transaction");
        let message = transaction.message();
        assert_eq!(message.execution.root.to, Actor::new(payer, program));
        assert_eq!(
            message.execution.root.message,
            borsh::to_vec(&call.message).expect("encodes")
        );
        // Every actor the call declares and no other; the payer's own actor is
        // the one its signature grants, and nothing else is granted.
        let expected: std::collections::BTreeMap<Actor, Authority> = call
            .actors
            .iter()
            .map(|actor| {
                let authority = if actor.account_id == payer {
                    Authority::Signer
                } else {
                    Authority::None
                };
                (*actor, authority)
            })
            .collect();
        assert_eq!(message.public_context.actors, expected);
        assert_eq!(
            message
                .public_context
                .actors
                .get(&Actor::new(payer, program)),
            Some(&Authority::Signer)
        );
        assert_eq!(
            message.nonces,
            std::collections::BTreeMap::from([(payer, Nonce(3))])
        );
        let fee = message.fee.expect("LEZ refuses a transaction without one");
        assert_eq!(fee.payer, payer);
        assert_eq!(fee.gas_limit, 4_000_000);
        assert!(lee::is_fee_authorized(message));
    }

    #[test]
    fn the_signature_holds_for_its_zone_and_no_other() {
        // What the sequencer does with a new account's first transaction: read
        // the initial key out of the witness, check it is the account's, and
        // authenticate the signature over the message bound to the chain's zone.
        use lee::signature::{authenticate, current_key};

        let key = [9_u8; 32];
        let payer = AccountId::new(signing_account(&key).expect("a valid key"));
        let program = program_id(PROGRAM).expect("an id");
        let call = kanon_sdk::call::initialise_admin(&program, payer);
        let wire = signed(&call, Nonce(0), &key, Fees::for_gas(4_000_000), &ZONE).expect("signs");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(wire)
            .expect("base64");
        let transaction: PublicTransaction =
            borsh::from_slice(&bytes[1..]).expect("a public transaction");
        let entries = transaction.witness_set().entries();
        assert_eq!(entries.len(), 1, "one signer: the payer");
        let entry = &entries[0];
        let (current, signature) =
            current_key(None, payer, &entry.auth_data).expect("the key is the payer's");

        let verify = |zone: &[u8; 32]| {
            let bound = transaction.message().message_with_keys(zone, &[entry.next]);
            authenticate(&current, &bound, signature, &entry.next)
        };
        assert!(verify(&ZONE).is_ok(), "the zone it was signed for");
        assert!(verify(&OTHER_ZONE).is_err(), "any other zone refuses it");
    }

    #[test]
    fn a_secret_derives_the_account_lez_publishes_for_it() {
        // LEZ's own vector: `testnet_initial_state`'s first genesis account, its
        // secret and the address its tests pin (`PUB_ACC_A_TEXT_ADDR`). A key
        // file read any other way would sign as an account nobody funded.
        let secret = [
            16, 162, 106, 154, 236, 125, 52, 184, 35, 100, 238, 174, 69, 197, 41, 77, 187, 10, 118,
            75, 0, 11, 148, 238, 185, 181, 133, 17, 220, 72, 124, 77,
        ];
        let account = signing_account(&secret).expect("any 32 bytes are a secret");
        assert_eq!(
            crate::wire_account(&account),
            "7VDm7YRPvimbZgCzuFqCGf6RwPsTV3XY5W9DzT71oain"
        );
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

    #[cfg(unix)]
    #[test]
    fn a_key_file_is_its_owners_alone_and_no_longer_than_a_key() {
        use super::{key_from_file, KeyFileError};
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("kanon-signing-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("signer.key");
        let path_text = path.to_str().unwrap();
        let key = "11".repeat(32);

        std::fs::write(&path, format!("{key}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(key_from_file(path_text), Ok([0x11; 32]));

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(
            key_from_file(path_text),
            Err(KeyFileError::Exposed(path_text.to_owned()))
        );

        // A key followed by more whitespace than any key file holds: refused
        // whole, not read as far as the bound and accepted for its first line.
        std::fs::write(&path, format!("{key}\n{}", " ".repeat(2048))).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            key_from_file(path_text),
            Err(KeyFileError::TooLarge(path_text.to_owned()))
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
