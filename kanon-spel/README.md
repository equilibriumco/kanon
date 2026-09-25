# Kanon feeds as SPEL extensions

Two SPEL extensions that let any SPEL program use Kanon's price feeds (M4-17, U5):

| crate | mode | a program gets |
| --- | --- | --- |
| `kanon-spel-pull` | **pull**: verify a RedStone payload inside the program's own instruction | six `kanon_pull_*` instructions and `kanon_spel_pull::verify` |
| `kanon-spel-push` | **push**: read the price Kanon's aggregator published | six `kanon_push_*` instructions and `kanon_spel_push::read` |

They are two crates, not one, because of F9: a pull-only program must not depend on
any aggregator crate. `kanon-spel-pull` depends on no aggregator crate, and CI's
`pull has no aggregator dependency` job checks that.

## Hooking a program in

Four things, all in files the program's author writes.

**1. The dependency**, in the guest's `Cargo.toml`, at the same SPEL tag the
extensions use (v0.7.0). A program that links two SPELs has two `SpelResult` types
and does not compile.

```toml
kanon-spel-pull = { git = "https://github.com/equilibriumco/logos-kanon-dev", rev = "<commit>" }
kanon-spel-push = { git = "https://github.com/equilibriumco/logos-kanon-dev", rev = "<commit>" }
spel-framework = { git = "https://github.com/logos-co/spel.git", tag = "v0.7.0" }
```

Then run **`cargo fetch`** before the first build. SPEL discovers extensions by
running `cargo metadata --offline` while the program macro expands. If the new
dependency is not fetched yet, SPEL refuses to compile the program rather than
build it without the extension.

**2. The marker**, below `#[lez_program]`, **written bare and not imported**:

```rust
#[lez_program]
#[kanon_pull]
#[kanon_push]
mod my_program { … }
```

SPEL matches a marker by its exact name, and `#[lez_program]` removes it. A path
such as `#[kanon_spel_pull::kanon_pull]` is **not** matched, and the program then
compiles without the twelve instructions. Nothing warns about it; only the IDL
shows it.

**3. The account**, on the instruction that needs a price, declared at the seeds
the extension's registration writes under:

| mode | account | declare it as |
| --- | --- | --- |
| pull | the feed's trust | `#[account(pda = [arg("feed_id"), r#const("KANON_PULL_TRUST")])]` |
| push | the feed's source | `#[account(pda = [arg("feed_id"), r#const("KANON_READ_SOURCE")])]` |

Push also takes the aggregator's price account and the clock. The price account
has no constraint, because it is another program's PDA and SPEL's `pda` derives
under the calling program's own id only. `read` checks its address itself, first.

**4. The call.**

```rust
let verified = kanon_spel_pull::verify(&trust, &clock, feed_id, &pair, &payload, ctx.self_program_id)?;
let published = kanon_spel_push::read(&source, &price, &clock, feed_id, &base, &quote, ctx.self_program_id)?;
```

Both take the pair the program means to price, and compare it with what the
authority registered rather than trusting the registration's own pair. A feed
re-registered under another pair is refused.

`kanon-spel/sample` is a complete program built this way, and its tests drive it
over the committed RedStone capture. `kanon-spel/fixture/check.sh` does the same
from a fresh `spel init` program outside this repository, which is what CI's
`spel-hook` job runs.

## Before the program is usable

- **The genesis key is a build input.** `KANON_SPEL_PULL_GENESIS_AUTHORITY` and
  `KANON_SPEL_PUSH_GENESIS_AUTHORITY`, each 64 hex characters, are read when the
  program's guest is built. After deploying, that key calls
  `kanon_pull_establish_authority` (or the push one) once, and then registers
  feeds. Unset, the key is all zeros, which both instructions refuse. A forgotten
  key gives a program nobody can configure, rather than one whoever acts first can.
- **Registrations are per feed.** Pull stores a signer set, a threshold, the
  decimals and `maxAge`. Push stores the aggregator's program id, the pair and a
  maximum age.

## One thing to know about `SpelOutput::execute`

Inside a `#[lez_program]` module, a call spelled exactly `SpelOutput::execute(…)`
is rewritten into `execute_with_claims`. That applies the claims implied by the
instruction's `#[account]` constraints, including SPEL v0.7.0's claim of a
still-unowned signer. It is the scaffold's idiom and fine for most programs. A
program that builds its own post-states must spell it
`spel_framework::SpelOutput::execute`, which the rewrite does not match, as
`kanon-spel/sample` does. This repository holds itself to that:
`traceability/tests/spel_output.rs` refuses a two-segment call anywhere in its
Rust sources, these extensions and the sample included. It cannot check a program
elsewhere, which is why the rule is written here.

## Where the logic is

Every instruction is a thin wrapper over one of the reference consumers'
libraries. The accounts, the error codes and the tests are theirs: pull wraps
`reference-consumer-pull`, push wraps `reference-consumer-aggregator-read`.
`kanon-spel/sample/tests/idl.rs` checks that each merged instruction takes exactly
the accounts and arguments of the reference-consumer instruction it stands in for.
A client written against a reference consumer's IDL therefore drives a hooked
program with only the instruction names changed.
