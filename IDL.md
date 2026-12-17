# The IDL

Kanon publishes one IDL per program, plus the price-account standard it writes.

| artefact | what it describes | whose |
| --- | --- | --- |
| `kanon-idl/aggregator-idl.json` | the push aggregator | Kanon's |
| `reference-consumers/pull/pull-consumer-idl.json` | the pull-mode reference consumer | Kanon's |
| `reference-consumers/aggregator-read/aggregator-read-consumer-idl.json` | the aggregator-read reference consumer | Kanon's |
| `kanon-idl/reference/twap_oracle-idl.json` | the canonical LEZ oracle price account the aggregator writes | RFP-019's, vendored at a named commit |

All are plain JSON files. A client can take one without depending on the
program behind it.

The price account is **a conformance-tested copy, not yet a re-export**.
Usability 4 asks for it to be re-exported, not forked, and up to LEZ v0.2
`kanon-idl` did re-export upstream's type. Upstream (`twap_oracle_core` in
`logos-blockchain/lez-programs`) had no LEZ 0.3 or 0.4 build, and its 0.2 crate
cannot share a graph with 0.4, so `kanon-idl` now defines `OraclePriceAccount`
itself, field for field and in upstream's order, so the borsh encoding is the
same. The vendored IDL is there so a conformance test notices if the field lists
ever disagree. It compares names, types and order, not meaning.

This is a deviation from Usability 4 until the re-export is back. A 0.4.1 build
of `twap_oracle_core` now exists on `lez-programs`' unmerged
`refactor/lez-v0.4.x` branch, and its `OraclePrice` has the same fields. Going
back to it changes the aggregator guest, because `kanon-idl` is compiled into
it, so it waits for that branch to merge and ships with a program upgrade.
`kanon-idl/reference/README.md` records the vendored commit.

## Why not SPEL

Up to LEZ v0.2 the IDLs were SPEL's, generated from the guest source, and
SPEL's `spel` CLI read them (M4-12). SPEL had no LEZ 0.3 or 0.4 support while
Kanon was ported (v0.8, built on 0.4, came after and retired the macro M4 used), and
the client advised going without it for now (2026-10-21). SPEL's format also no longer fits: it describes
instructions over a list of accounts, and on LEZ 0.4 a program is an actor
per account that receives one message.

So the three Kanon IDLs are written in a small format of Kanon's own,
`kanon-lez-0.4`, and read by `kanon-idl-cli`. Types are spelled as SPEL spells
them, so a reader of one reads the other.

## The format

On LEZ 0.4 a transaction delivers one borsh-encoded message to one actor (an
account, as one program sees it), and declares every public actor its execution
touches. For each program, the IDL gives:

| key | what it says |
| --- | --- |
| `encoding` | `borsh`, the only codec |
| `message` | the type every message is a variant of |
| `actors` | each kind of account the program acts on: given by the caller (`{"input": "signer"}`), or a PDA from a seed name and value. Also whether it signs, which program it belongs to if not this one, and the type of the state it holds |
| `pda` | the seed and address formulas, stated in full, so a client in another language can derive every address |
| `calls` | what a transaction may send: the variant path (`["Admin", "RegisterFeed"]`), the actor it goes to, the actors it must declare, and any inputs beyond the message's fields |
| `internal` | the variants only the program sends itself, which a transaction never should |
| `events` | each event's name and selector; its data is the struct of the same name |
| `types` | structs and enums, borsh-encoded in declaration order |

A call's inputs are its variant's fields, its own `inputs`, and the account ids
its actors are given by. An input can be read from another one rather than
given: the pull consumer's `register_feed_trust` takes a whole `trust`, and
addresses the trust actor by `trust.feed_id`.

## What keeps it true

The IDLs are written by hand, so tests in `kanon-idl-cli/tests/` hold each one
to the Rust it describes. Each test was checked by mutating the IDL and seeing
it fail:
- swapped fields
- a dropped or added variant
- a reordered enum
- a changed seed name
- a missing or superfluous actor
- a wrong selector
- a narrowed integer
- an input read from the wrong field

| what is checked | how | tests |
| --- | --- | --- |
| aggregator calls | each built from the IDL alone and compared with `kanon-sdk`'s builder: the same message bytes, recipient, declared actors in order, and signers. `kanon-sdk` runs those builders through LEZ's executor | `aggregator.rs`: `the_feed_admin_calls_are_what_the_sdk_sends` and its siblings |
| consumer calls | each built from the IDL alone and run through the consumer's own harness (LEZ's executor with the handler) as a whole lifecycle, from establishing the authority to settling an order on a captured RedStone payload. Each must succeed as declared, and fail with any one declared actor left out | `pull.rs`, `aggregator_read.rs`: `every_call_the_idl_declares_runs_on_the_chain_as_built` |
| types | every struct and every enum variant encoded from the IDL is decoded by the Rust type, which must read the same variant and the same fields in the same order, re-encode to the same bytes, and know no variant past the IDL's | `the_idls_types_are_the_programs` |
| coverage | every message variant is a call or internal; every call is tested; every event the aggregator's source declares is in the IDL | `every_message_is_a_call_or_internal_…`, `every_event_is_declared_with_its_selector_and_its_data` |
| addresses on a real chain | `kanon-idl` derives each feed's price account from the program id `TESTNET.md` records for the LEZ 0.4 deployment, and gets the accounts that deployment wrote | `cli.rs`: `the_cli_derives_the_price_accounts_the_deployment_wrote` |

`kanon-idl-cli` checks every IDL when it reads it. It refuses a file that:
- names a type, actor or variant it does not define;
- states a formula other than the one it computes;
- gives an event a selector its formula does not produce.

## Using it

### `kanon-idl`, the IDL-driven CLI

`kanon-idl` reads an IDL and becomes a command line for that program. It builds
the parts of a transaction and sends nothing: signing and sending are the
wallet's.

```
$ cargo run -q -p kanon-idl-cli -- kanon-idl/aggregator-idl.json calls
kanon_aggregator v0.1.0

  submit_price --payload <Vec<u8>> --feed-id <[u8; 32]>
      Verify a signed RedStone payload against the feed's registration and publish its price. Permissionless: authenticity comes from the signatures inside the payload.
  register_feed --feed-id <[u8; 32]> --base-asset <[u8; 32]> --quote-asset <[u8; 32]> --decimals <u8> --max-age-ms <u64> --signers <Vec<[u8; 20]>> --threshold <u8> --signer <account_id>
  ...

$ cargo run -q -p kanon-idl-cli -- kanon-idl/aggregator-idl.json call deregister_feed \
    --program 8c755e2d1068c125dbdbca77b178185ea098076590a46217f5172fd786704f92 \
    --feed-id BTC --signer 28c88a8d070b4031fe142cc00b6d14b1b44dc6916cd80374275c0bfe9a89ca9f
{ "to": {..}, "actors": [..], "signers": [..], "message": "0102425443000000…" }
```

Account ids print in base58, as LEZ's RPC takes them, and bytes in hex. Inputs
are accepted in these forms:
- a byte array takes hex of its exact length, or text no longer than it,
  right-padded (`--feed-id BTC`);
- an account id takes base58 or hex;
- a list takes JSON or a comma-separated string.

`kanon-idl` reads what the chain hands back too. `decode <TYPE> <DATA>`
decodes an account's state, and `event <SELECTOR> <DATA>` decodes an event as
LEZ's indexer serves it. `DATA` is base64, as the indexer writes it, or hex
with a `0x` prefix, as `encode` prints it. The prefix is required, because
`deadbeef` is valid in both and reads as different bytes.

### `kanon`, the operator CLI

See `CLI.md`. It is hand-written, on `kanon-sdk`, which the tests above hold
the IDL to. It exists beside `kanon-idl` because an operator needs things no
IDL describes:
- fetching a RedStone gateway and recovering the exact signed values;
- reading the chain's clock;
- a dry run that answers with the aggregator's own error codes.
