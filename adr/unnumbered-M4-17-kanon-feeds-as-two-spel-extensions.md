# Kanon's feeds ship as two SPEL extensions that wrap the reference consumers

- **Status**: accepted
- **Milestone**: M4 (`M4-17`)
- **Requirements**: U5, F9
- **Artefacts**: `kanon-spel/pull`, `kanon-spel/push`, `kanon-spel/sample`, `kanon-spel/fixture/check.sh`

## Decision

U5 asks for SPEL "enhanced so a new program can hook in pull and push feed modes
easily". It is met with SPEL's own extension mechanism (v0.7.0), not with a change
to SPEL's source:

- **Two extensions, not one.** `kanon-spel-pull` (marker `kanon_pull`) and
  `kanon-spel-push` (marker `kanon_push`). F9 requires a pull-only program to reach
  no aggregator crate, and a single crate would carry the aggregator's types into
  every pull program. CI's F9 job checks the pull extension's closure.
- **Each contributes six instructions and one call.** Three authority instructions
  (establish, nominate, accept) and three per-feed registration instructions are
  merged into the program's dispatcher and IDL. The program calls `verify` or
  `read` inside its own instruction.
- **Each carries its own authority, compiled in from a genesis key** that is read
  when the program is built. Rejected: requiring the consumer to also activate
  `mmlado/spel-admin-authority` and gating our instructions with its
  `#[require_admin]`. It is the ecosystem's authority, but it pins SPEL at an
  unreleased commit, which would put a second SPEL in every consumer's graph. Its
  `admin_initialize` also lets the first caller become admin, the race this
  repository's genesis key exists to prevent (`[M2-06:01]`).
- **The instructions wrap the reference consumers' libraries** rather than
  re-implementing them. The authority, registration and verification logic is M3's
  tested code. The accounts and error codes are the consumers' own, and a test
  holds every merged instruction equal to the consumer instruction it stands in for.
- **The reference consumers are not rewritten onto the extensions.** They are M3
  deliverables with their own tests and cost figures. The hook is proven instead by
  `kanon-spel/sample` and by a fresh `spel init` program in CI.

## What the mechanism dictated

- **No account can be injected per feed.** An injected account's seeds are
  constants or other accounts, never an instruction argument, so a per-feed trust or
  source account cannot be injected. The program declares it, with the seeds the
  README gives. `the_accounts_a_program_declares_itself_derive_where_the_extensions_write`
  checks the sample declares them correctly.
- **The price account cannot be declared at all.** It is the aggregator's PDA, and
  SPEL's `pda` derives under the declaring program's own id only. `read` checks its
  address against the registered aggregator before anything else.
- **The marker is matched by exact name, and removed by `#[lez_program]`.** It needs
  no proc-macro crate and no import, and a path form is silently not matched.
- **Discovery runs `cargo metadata --offline` during expansion,** so a new
  dependency has to be fetched before the first build.

## Consequences

- A client written against a reference consumer's IDL drives a hooked program with
  only the instruction names changed.
- An extension's account seeds and codes are tied to the consumer library's. A
  change there changes every hooked program, and the IDL-equality test is what
  makes that visible.
