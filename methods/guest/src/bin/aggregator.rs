//! The aggregator's entry point, as LEZ 0.4 executes it.
//!
//! The program is `aggregator_program::handle`; this file hands it to LEZ's
//! `actor_entrypoint!`, which reads the delivery, runs the handler and commits
//! the transition. The handler decodes the message itself (the macro's `raw`
//! form), so a message that is not one of ours is a refusal with a code
//! rather than a panic. The one thing decided here is the genesis key, because
//! it is a build input.

/// This build's genesis authority: the only signer that may establish the admin
/// account, and nothing afterwards.
///
/// A build input rather than a committed key, so devnet and mainnet do not share
/// one. All zeros is a build nobody configured, and `initialise` refuses it —
/// which is what stops a forgotten key becoming an open first write, the race
/// `[M2-06:01]` records as recurring once per build.
///
/// Set it at build time:
///
/// ```sh
/// KANON_GENESIS_ADMIN=<64 hex characters> cargo build
/// ```
const GENESIS_ADMIN: [u8; 32] = match option_env!("KANON_GENESIS_ADMIN") {
    Some(hex) => genesis_from_hex(hex),
    None => [0u8; 32],
};

/// Decode the genesis key at compile time, so a malformed one is a build failure
/// rather than a program that refuses every administrator at run time.
const fn genesis_from_hex(hex: &str) -> [u8; 32] {
    let bytes = hex.as_bytes();
    assert!(
        bytes.len() == 64,
        "KANON_GENESIS_ADMIN must be exactly 64 hexadecimal characters"
    );

    let mut key = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        key[i] = (nibble(bytes[i * 2]) << 4) | nibble(bytes[i * 2 + 1]);
        i += 1;
    }
    key
}

const fn nibble(character: u8) -> u8 {
    match character {
        b'0'..=b'9' => character - b'0',
        b'a'..=b'f' => character - b'a' + 10,
        b'A'..=b'F' => character - b'A' + 10,
        _ => panic!("KANON_GENESIS_ADMIN is not hexadecimal"),
    }
}

#[cfg(not(test))]
lee_core::actor_entrypoint!(raw deliver);

#[cfg_attr(test, allow(dead_code))]
fn deliver(input: &lee_core::program::ReceiveInput) -> lee_core::program::Response {
    aggregator_program::handle(input, &GENESIS_ADMIN)
        .unwrap_or_else(|refusal| refuse(refusal.code(), &refusal))
}

/// Ends the run on a refusal: the whole code in the log, its hundred as the
/// exit code. An exit and not a panic, because LEZ charges a panic the
/// transaction's whole gas limit (`aggregator_program::exit_code`).
#[cfg_attr(test, allow(dead_code))]
fn refuse(code: u32, cause: &impl core::fmt::Display) -> ! {
    risc0_zkvm::guest::env::log(&format!("kanon:{code} {cause}"));
    risc0_zkvm::guest::env::exit(aggregator_program::exit_code(code))
}

#[cfg(test)]
mod tests {
    use aggregator_program::{admin_config_id, handle, AdminCall, Message};
    use lee_core::account::{AccountId, Actor};
    use lee_core::program::ReceiveInput;

    #[test]
    fn an_unconfigured_build_refuses_to_establish_an_authority() {
        // What this covers that the host suite cannot: that the guest passes
        // `GENESIS_ADMIN` rather than a genesis of its own, and that a build
        // nobody configured refuses everyone instead of accepting the first
        // caller. It asserts the unconfigured case because that is the one CI
        // can build; `[M2-06:01]` records that the key is a build input.
        assert_eq!(
            super::GENESIS_ADMIN,
            [0u8; 32],
            "CI builds carry no genesis key"
        );

        let program = AccountId::new([7; 32]);
        let input = ReceiveInput {
            receiver: Actor::new(admin_config_id(&program), program),
            from: Some(Actor::new(AccountId::new([0xAD; 32]), program)),
            grants: std::collections::BTreeSet::new(),
            pre_state: Vec::new().into(),
            message: borsh::to_vec(&Message::Authority(AdminCall::InitialiseAdmin))
                .expect("encodes"),
        };
        let refused = handle(&input, &super::GENESIS_ADMIN)
            .err()
            .expect("a build with no genesis authority must refuse");
        assert_eq!(refused.code(), 811);
    }
}
