# The IDL

Kanon publishes two SPEL IDL artefacts, and only one of them is Kanon's to define.

| artefact | what it describes | whose |
| --- | --- | --- |
| `kanon-idl/aggregator-idl.json` | the aggregator program: its instructions, their arguments, and the accounts each one takes | Kanon's |
| `kanon-idl/reference/twap_oracle-idl.json` | the canonical LEZ oracle price account the aggregator writes | RFP-019's, vendored at a named commit |

Both are plain JSON files. A program or a client can take either without
depending on the program behind it — which is what RFP-019 asks of the price
account's IDL, and what the aggregator's is held to as well.

The price account is **re-exported, not forked**: `kanon-idl` re-exports
`OraclePriceAccount` from the crate that defines it, and the vendored IDL is there
so a conformance test notices if the two ever disagree. `kanon-idl/reference/README.md`
records the commit and the reasoning.

## Where the aggregator's IDL comes from

It is generated from the guest program's own source rather than written:

```sh
cargo run -p aggregator-program --bin generate-idl > kanon-idl/aggregator-idl.json
```

So it cannot describe a surface the program does not have. The committed file is a
cache of that output, and CI regenerates it and fails if the two differ
(`the_committed_idl_matches_the_guest_source`).

## What keeps it true

The instruction set and the accounts are each declared twice — once in the IDL,
once in Rust — and SPEL joins the halves positionally. Nothing in the framework ties
them, so tests do:

| what is declared twice | checked by |
| --- | --- |
| an instruction's discriminant: its index in the IDL against its declaration index in `Instruction` | `each_variant_decodes_to_the_instruction_the_idl_names_at_its_index` |
| each instruction's argument order | `each_variants_fields_are_the_arguments_the_idl_lists_in_that_order` |
| the number of instructions | `the_enum_and_the_idl_describe_the_same_number_of_instructions` |
| every program-derived account: the IDL's seeds against `address.rs`'s derivation | `every_address_the_idl_derives_is_the_one_the_program_derives` |

The first three assert against `risc0_zkvm::serde`, the codec the transaction
actually uses, so they are about the wire rather than a restatement of it. The last
*derives* every PDA from the IDL's own seeds, in the IDL's order, and compares the
address — seed order matters because the seeds are hashed in order, so comparing
declarations would not see a reordering.

If any of them drifted, a client built from the IDL and one built on Kanon's Rust
crates would each be internally consistent and would disagree about which
instruction, or which account, they meant.

## Using it

### `spel-cli` — the IDL-driven CLI

SPEL's own CLI reads an IDL and becomes a command line for that program, with a
subcommand per instruction:

```
$ spel --idl kanon-idl/aggregator-idl.json -- --help
🔧 kanon_aggregator v0.1.0 — IDL-driven CLI
...
COMMANDS:
  program-id <FILE> [--format hex|json]  Extract ProgramId from ELF binary(ies)
  inspect <ACCOUNT-ID> --type <TYPE>     Decode account data
  generate-idl [PATH]        Generate IDL JSON (auto-detects methods/guest/src/bin/ if no path given)
  idl                        Print IDL information
  submit-price         --payload <LIST> --feed <BASE58|HEX> --clock <BASE58|HEX>
  register-feed        --feed-id <HEX64|STR≤32> --base-asset <HEX64|STR≤32> --quote-asset <HEX64|STR≤32> --decimals <NUMBER> --max-age-ms <NUMBER> --signers <HEX40,...> --threshold <NUMBER> --admin <BASE58|HEX>
  update-signer-set    --feed-id <HEX64|STR≤32> --signers <HEX40,...> --threshold <NUMBER> --admin <BASE58|HEX>
  deregister-feed      --feed-id <HEX64|STR≤32> --admin <BASE58|HEX>
  pause-feed           --feed-id <HEX64|STR≤32> --admin <BASE58|HEX>
  unpause-feed         --feed-id <HEX64|STR≤32> --admin <BASE58|HEX>
  initialise-admin     --admin <BASE58|HEX>
  nominate-admin       --new-admin <HEX64|STR≤32> --admin <BASE58|HEX>
  accept-admin         --admin <BASE58|HEX>
  revoke-admin         --admin <BASE58|HEX>
```

The first four commands are `spel`'s own; the ten after them are the ten
instructions the IDL declares, one each. Only the usage and option sections
are cut above. The command list is `spel`'s own output, complete, and
`aggregator-program/tests/idl.rs` fails if it and the IDL ever disagree about
which instructions exist.

`--dry-run=json` resolves a call and prints the instruction data and accounts
without sending anything, which is the quickest way to see exactly what a call
will carry.

This is the "CLI generated from the IDL" that M4-12 names, and CI runs it. The
`idl-cli` job builds `spel` at the tag the root manifest pins SPEL to (v0.7.0)
and runs `scripts/spel-cli-check.sh` against the committed artefact. The script
checks that every instruction is a command, and that a dry run of
`deregister-feed BTC` derives, from the IDL alone, the feed and admin config
addresses the public testnet deployment really uses, as `TESTNET.md` records
them from the chain. Separately,
`every_address_the_idl_derives_is_the_one_the_program_derives` checks every
address the IDL derives against the program's own derivation.

### `kanon` — the operator CLI

`CLI.md`. Hand-written, on `kanon-sdk`, which builds each call from the same
`Instruction` enum the tests above tie to the IDL. It exists beside `spel-cli`
because an operator needs things an IDL cannot describe: fetching a RedStone
gateway and recovering the exact signed values, reading the chain's clock, and a
dry run that answers with the aggregator's own error codes.

### `spel-client-gen` — not usable here yet

SPEL also generates a typed Rust client, C FFI wrappers and a C header from an IDL,
and with `--target logos-module` a Qt/QML Basecamp module. Run against this IDL,
the default target produced the client, the FFI and the header; the Qt target was
not tried. The generated Rust cannot be used in this repository today, for two
independent reasons:

- **The generated code targets `nssa`**, which does not exist at Kanon's LEZ pin —
  the crate is `lee`. SPEL v0.7.0's generator emits `nssa` too, so the LEZ v0.2.4
  bump alone does not fix it.
- **The client and FFI depend on `wallet`, `common` and `sequencer_service_rpc`** —
  LEZ's typed client and the Bedrock node behind it, which
  `traceability/tests/source_boundary.rs` keeps out of every delivered lockfile.
  `kanon-chain/`'s header has the measurement.

**Revisit when `spel-client-gen` generates against `lee`**, not merely when the
version is bumped. The second reason would still confine a generated client to a
harness workspace such as `e2e/`.
