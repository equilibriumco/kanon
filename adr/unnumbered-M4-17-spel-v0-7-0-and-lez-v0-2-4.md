# SPEL v0.7.0 and LEZ v0.2.4, moved together with lez-programs

- **Status**: accepted
- **Milestone**: M4 (the prerequisite for M4-17's SPEL hook)
- **Requirements**: F1, P1, P2, U5
- **Artefacts**: every product `Cargo.toml` and lockfile, `scaffold.toml`,
  `kanon-module/flake.nix`, `methods/tests/bytes.rs`, `methods/tests/cost.rs`, `COSTS.md`

## Decision

The product moves, as one decision (ADR 31):

| pin | from | to |
| --- | --- | --- |
| SPEL | v0.6.0 (`0cb7e098`) | v0.7.0 (`4107dcb1`) |
| LEZ | v0.2.0 (`a58fbce2`) | v0.2.4 (`47eba256`) |
| lez-programs (`twap_oracle_core`) | `4363f139` | `f3dfe819` |

`m0/` does not move (ADR 7, 8).

## What was checked, and how

- **It is three pins, not the two ADR 31 names.** `twap_oracle_core` pins `lee_core` by
  tag on its own, so moving SPEL and LEZ without lez-programs puts two `lee_core`
  versions in the graph, and the guest fails with nine type errors. `f3dfe819` is the
  lez-programs revision that moved to v0.2.4.
- **Every product lockfile resolves one LEZ**, `47eba256`, across nine lockfiles
  (`scripts/lez-sequencer.sh` refuses otherwise, and caught two stale ones during the bump).
- **Two SPELs remain in the graph, and that is lez-programs', not ours.** `twap_oracle_core`
  at `f3dfe819` still pins `spel-framework-macros` by revision at v0.6.0's `1ef0500f`. LEZ
  unifies; SPEL does not. Nothing crosses the twap boundary in SPEL types, only in
  `lee_core` types, which do unify, so every workspace builds and passes.
- **SPEL v0.7.0's signer auto-claim does not reach Kanon.** v0.7.0 makes
  `#[account(signer)]` claim a still-unowned signer (`AutoClaim::ClaimedIfDefault`), and its
  changelog warns that a wallet account a SPEL program claims that way can then receive but
  never send native tokens. The claim is applied only through
  `SpelOutput::execute_with_claims`. All three product guests return post-states their
  libraries build, through `SpelOutput::execute`, whose `IntoPostState for AccountPostState`
  is the identity, so no claim is added to anything Kanon returns. `AdminUnowned` (and the
  consumers' `KeyUnowned`) still refuses an unowned key where an authority is established.
- **The per-transaction budget did not move.** `MAX_NUM_CYCLES_PUBLIC_EXECUTION` is still
  `1024 * 1024 * 32` at v0.2.4, in `lee/state_machine/src/program/mod.rs`.
- **The vendored price-account IDL did not move.** lez-programs' `twap_oracle-idl.json` at
  `f3dfe819` is byte-identical to the copy vendored at `4363f139`.
- **The committed aggregator IDL did not move.** Regenerated with SPEL v0.7.0's generator,
  it matches the committed file exactly, and `spel` v0.7.0's command list for it is the
  same as v0.6.0's.
- **There is still no fee.** v0.2.4's public `Message` is `{ program_id, account_ids,
  nonces, instruction_data }`, and there is no `fees.rs`.

## What moved: cycles, in SPEL's wrapping only

Measured on the containerised guests, the way CI measures them. Every figure for
verification, reading and the settlement bodies is unchanged. What moved is the code SPEL
generates around a body — the dispatcher, the validator and the output wrapping — and the
aggregator's first-write claim:

| figure | v0.6.0 / v0.2.0 | v0.7.0 / v0.2.4 | Δ |
| --- | ---: | ---: | ---: |
| pull settlement, whole transaction | 3,525,809 | 3,525,784 | −25 |
| push update, whole transaction | 3,483,709 | 3,483,749 | +40 |
| push consumer read, whole transaction | 324,667 | 324,687 | +20 |
| push first write, the write | 7,386 | 7,376 | −10 |
| push update, the write | 8,582 | 8,583 | +1 |
| `AutoClaim::pda_from_seeds`, isolated | 1,304 | 1,305 | +1 |

Every rounded figure `COSTS.md` publishes from these — the budget shares, the precompile
reduction factors, the write's share of the body — rounds the same. Three small differences
did move: `read - claim` is 137 rather than 138, `publish - (claim + build)` is 654
rather than 655, and the gap between the two modes' precompile residuals is 198 rather
than 199. The first was missed when the bump was first written up and caught in review
on #90, along with one line in `cost.rs` that showed the new operands and the old 655.

While re-measuring, two tests were reshaped to report everything that moved in one run:
`what_each_mode_costs_as_a_transaction_is_what_is_published` and
`the_push_write_costs_what_is_published` each asserted mode by mode, so the first mismatch
hid the rest, and a bump took a run per mode to measure.

## Consequences

- **The program id changes.** It is a hash of the compiled guest, so every address in
  `TESTNET.md`, all of them derived from it, belongs to the deployment built on the old
  pins. `TESTNET.md` is left describing that deployment as it is. The deployment S1 asks
  for is M5's, and it will be built from these pins.
- **M4-17 can start.** SPEL's extension mechanism, which the hook is to use, is in v0.7.0.
