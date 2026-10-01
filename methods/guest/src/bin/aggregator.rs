//! The aggregator's entry point, as LEZ v0.3 executes it.
//!
//! The program is `aggregator_program`'s `plan` and `apply`; this file hands
//! them to LEZ's `run_program`, which reads the call, runs the phase it names
//! and commits the result. The one thing decided here is the genesis key,
//! because it is a build input.

#![cfg_attr(not(test), no_main)]

#[cfg(not(test))]
risc0_zkvm::guest::entry!(main);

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

fn main() {
    lee_core::program::run_program(
        |input, instruction| {
            aggregator_program::try_plan(input, instruction, &GENESIS_ADMIN)
                .unwrap_or_else(|refusal| refuse(refusal.code(), &refusal))
        },
        |effect: aggregator_program::Effect, shard: &[u8]| {
            aggregator_program::try_apply(effect, shard)
                .unwrap_or_else(|refusal| refuse(refusal.code(), &refusal))
        },
    );
}

/// Ends the run on a refusal: the whole code in the log, its hundred as the
/// exit code. An exit and not a panic, because LEZ charges a panic the
/// transaction's whole gas limit (`aggregator_program::exit_code`).
fn refuse(code: u32, cause: &impl core::fmt::Display) -> ! {
    risc0_zkvm::guest::env::log(&format!("kanon:{code} {cause}"));
    risc0_zkvm::guest::env::exit(aggregator_program::exit_code(code))
}

#[cfg(test)]
mod tests {
    use aggregator_program::{admin_config_id, try_plan, Instruction};
    use lee_core::account::AccountId;
    use lee_core::program::{AccountMeta, PlanInput};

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
        let input = PlanInput {
            self_account_id: program,
            caller_account_id: None,
            accounts: vec![
                AccountMeta {
                    account_id: admin_config_id(&program),
                    is_authorized: false,
                    program_account_id: program,
                },
                AccountMeta {
                    account_id: AccountId::new([0xAD; 32]),
                    is_authorized: true,
                    program_account_id: AccountId::new([0xAD; 32]),
                },
            ],
            instruction_data: borsh::to_vec(&Instruction::InitialiseAdmin).expect("encodes"),
        };
        let refused = try_plan(&input, Instruction::InitialiseAdmin, &super::GENESIS_ADMIN)
            .err()
            .expect("a build with no genesis authority must refuse");
        assert_eq!(refused.code(), 811);
    }
}
