//! Reference consumer B's entry point, as LEZ v0.3 executes it.
//!
//! The program is `reference_consumer_pull`'s `plan` and `apply`; this file
//! hands them to LEZ's `run_program`. The one thing decided here is the genesis
//! authority, because it is a build input.

#![cfg_attr(not(test), no_main)]

#[cfg(not(test))]
risc0_zkvm::guest::entry!(main);

/// This build's genesis authority: the only signer that may establish the config
/// account, and nothing afterwards.
///
/// A build input rather than a committed key, so a devnet deployment and a real
/// one do not share one. All zeros is a build nobody configured, and `establish`
/// refuses it — which is what stops a forgotten key becoming an open first write,
/// the race whoever watches for a deployment would otherwise win.
///
/// Set it at build time:
///
/// ```sh
/// KANON_PULL_GENESIS_AUTHORITY=<64 hex characters> cargo build
/// ```
///
/// It recurs per build and not per deployment: a program's id is its image id, so
/// a rebuild from unchanged inputs lands on the same config account while a build
/// with a changed input presents a fresh one. The aggregator's `[M2-06:01]` works
/// through the same mechanism.
const GENESIS_AUTHORITY: [u8; 32] = match option_env!("KANON_PULL_GENESIS_AUTHORITY") {
    Some(hex) => genesis_from_hex(hex),
    None => [0u8; 32],
};

/// Decodes the genesis key at compile time, so a malformed one is a build failure
/// rather than a deployment that cannot be established.
const fn genesis_from_hex(hex: &str) -> [u8; 32] {
    let bytes = hex.as_bytes();
    assert!(
        bytes.len() == 64,
        "KANON_PULL_GENESIS_AUTHORITY must be 64 hex characters"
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
        _ => panic!("KANON_PULL_GENESIS_AUTHORITY is not hexadecimal"),
    }
}

fn main() {
    lee_core::program::run_program(
        |input, instruction| {
            reference_consumer_pull::try_plan(input, instruction, &GENESIS_AUTHORITY)
                .unwrap_or_else(|refusal| refuse(refusal.code(), &refusal))
        },
        |effect: reference_consumer_pull::Effect, shard: &[u8]| {
            reference_consumer_pull::try_apply(effect, shard)
                .unwrap_or_else(|refusal| refuse(refusal.code(), &refusal))
        },
    );
}

/// Ends the run on a refusal: the whole code in the log, its hundred as the
/// exit code. An exit and not a panic, because LEZ charges a panic the
/// transaction's whole gas limit (`reference_consumer_pull::exit_code`).
fn refuse(code: u32, cause: &impl core::fmt::Display) -> ! {
    risc0_zkvm::guest::env::log(&format!("pull:{code} {cause}"));
    risc0_zkvm::guest::env::exit(reference_consumer_pull::exit_code(code))
}

#[cfg(test)]
mod tests {
    use lee_core::account::AccountId;
    use lee_core::program::{AccountMeta, PlanInput};
    use reference_consumer_pull::{config_address, try_plan, Instruction};

    #[test]
    fn an_unconfigured_build_refuses_to_establish_an_authority() {
        // That the guest passes `GENESIS_AUTHORITY` rather than a genesis of
        // its own, and that a build nobody configured refuses everyone. The
        // unconfigured case is the one CI can build.
        assert_eq!(
            super::GENESIS_AUTHORITY,
            [0u8; 32],
            "CI builds carry no genesis key"
        );

        let program = AccountId::new([7; 32]);
        let key = AccountId::new([0x61; 32]);
        let input = PlanInput {
            self_account_id: program,
            caller_account_id: None,
            accounts: vec![
                AccountMeta {
                    account_id: config_address(&program),
                    is_authorized: false,
                    program_account_id: program,
                },
                AccountMeta {
                    account_id: key,
                    is_authorized: true,
                    program_account_id: key,
                },
            ],
            instruction_data: borsh::to_vec(&Instruction::EstablishAuthority).expect("encodes"),
        };
        let refused = try_plan(
            &input,
            Instruction::EstablishAuthority,
            &super::GENESIS_AUTHORITY,
        )
        .err()
        .expect("a build with no genesis authority must refuse");
        assert_eq!(refused.code(), 1205);
    }
}
