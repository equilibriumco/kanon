//! The sample program's entry point, as LEZ 0.4 executes it.
//!
//! The program is `kanon_feeds_sample::handle`; this file hands it to LEZ's
//! `actor_entrypoint!`, in the `raw` form so the handler decodes the message
//! and an undecodable one is a refusal with a code rather than a panic. The
//! two things decided here are the genesis authorities, one per half, because
//! they are build inputs:
//!
//! ```sh
//! KANON_FEEDS_PULL_GENESIS_AUTHORITY=<64 hex> \
//! KANON_FEEDS_PUSH_GENESIS_AUTHORITY=<64 hex> cargo build
//! ```
//!
//! Unset, a key is all zeros, which that half's `establish` refuses: a build
//! nobody configured cannot be configured by whoever acts first.

const PULL_GENESIS: [u8; 32] = match option_env!("KANON_FEEDS_PULL_GENESIS_AUTHORITY") {
    Some(hex) => genesis_from_hex(hex),
    None => [0u8; 32],
};

const PUSH_GENESIS: [u8; 32] = match option_env!("KANON_FEEDS_PUSH_GENESIS_AUTHORITY") {
    Some(hex) => genesis_from_hex(hex),
    None => [0u8; 32],
};

/// Decodes a genesis key at compile time, so a malformed one is a build
/// failure rather than a deployment that cannot be established.
const fn genesis_from_hex(hex: &str) -> [u8; 32] {
    let bytes = hex.as_bytes();
    assert!(
        bytes.len() == 64,
        "a genesis authority is 64 hex characters"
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
        _ => panic!("a genesis authority is hexadecimal"),
    }
}

#[cfg(not(test))]
lee_core::actor_entrypoint!(raw deliver);

#[cfg_attr(test, allow(dead_code))]
fn deliver(input: &lee_core::program::ReceiveInput) -> lee_core::program::Response {
    kanon_feeds_sample::handle(input, &PULL_GENESIS, &PUSH_GENESIS)
        .unwrap_or_else(|code| refuse(code))
}

/// Ends the run on a refusal: the code in the log, its hundred as the exit
/// code. An exit and not a panic, because LEZ charges a panic the
/// transaction's whole gas limit.
#[cfg_attr(test, allow(dead_code))]
fn refuse(code: u32) -> ! {
    risc0_zkvm::guest::env::log(&format!("sample:{code}"));
    risc0_zkvm::guest::env::exit(match u8::try_from(code / 100) {
        Ok(0) => 1,
        Ok(hundred) => hundred,
        Err(_) => u8::MAX,
    })
}

#[cfg(test)]
mod tests {
    use lee_core::account::{AccountId, Actor};
    use lee_core::program::ReceiveInput;

    #[test]
    fn an_unconfigured_build_refuses_to_establish_either_authority() {
        assert_eq!(
            super::PULL_GENESIS,
            [0u8; 32],
            "CI builds carry no genesis key"
        );
        assert_eq!(
            super::PUSH_GENESIS,
            [0u8; 32],
            "CI builds carry no genesis key"
        );
        let program = AccountId::new([7; 32]);
        let key = Actor::new(AccountId::new([0x61; 32]), program);
        for (to, message) in [
            (
                kanon_feeds_sample_config(&program, true),
                kanon_feeds_pull_governed(),
            ),
            (
                kanon_feeds_sample_config(&program, false),
                kanon_feeds_push_governed(),
            ),
        ] {
            let input = ReceiveInput {
                receiver: to,
                from: Some(key),
                grants: std::collections::BTreeSet::new(),
                pre_state: Vec::new().into(),
                message,
            };
            assert_eq!(
                kanon_feeds_sample::handle(&input, &super::PULL_GENESIS, &super::PUSH_GENESIS)
                    .err(),
                Some(1205)
            );
        }
    }

    fn kanon_feeds_sample_config(program: &AccountId, pull: bool) -> Actor {
        if pull {
            kanon_feeds_sample::kanon_feeds_pull::config_actor(program)
        } else {
            kanon_feeds_sample::kanon_feeds_push::config_actor(program)
        }
    }

    fn kanon_feeds_pull_governed() -> Vec<u8> {
        use kanon_feeds_sample::kanon_feeds_pull::{encode, AuthorityCall, Message};
        encode(&Message::Governed(AuthorityCall::EstablishAuthority))
    }

    fn kanon_feeds_push_governed() -> Vec<u8> {
        use kanon_feeds_sample::kanon_feeds_push::{encode, AuthorityCall, Message};
        encode(&Message::Governed(AuthorityCall::EstablishAuthority))
    }
}
