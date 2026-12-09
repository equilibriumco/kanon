# M5-00:01. Kanon on LEZ v0.3

- **Status**: accepted. Decisions 1 and 3 are superseded for the aggregator by
  [M5-00:02](unnumbered-M5-00-kanon-on-lez-0-4.md), which moves Kanon to LEZ 0.4.
- **Milestone**: M5, task M5-00
- **Requirements**: F1, F5, F6, F8, F9, U2, U4, U5, U6, U7, SEC1, SEC2, P1–P3
- **Artefacts**: `aggregator-program/src/program.rs`, `reference-consumers/*/src/program.rs`,
  `verifier-core::verify_feed_as_signed`, `kanon-chain/src/submit.rs`, `e2e/`

## Context

LEZ v0.3.0 (db66590, 2026-09-30) is a new program model:

- A program is `plan` plus `apply`. `plan` sees the instruction and each account's metadata,
  never its data. `apply` runs once per account the plan named, with that account's shard
  only.
- An account holds one shard per program and has no owner.
- A program is named by its program-loader header account, not by its image id.
- Every user transaction declares a fee, and gas is cycles, 1:1, capped at 10M.

SPEL has no v0.3 support. The code is authoritative where the LIP specification lags.

## Decisions

1. **Claim and check.** Where `plan` needs stored state, the instruction carries it as the
   caller read it. The owning account's `apply` then refuses anything but what is stored:
   - a submission's registration (107)
   - pull's order (1409) and trust (2009)
   - aggregator-read's order (1409) and source (2012)

   SEC2 rests on the trust check. `only_the_consumers_own_roster_is_ever_verified_against`
   shows that a roster the payload satisfies but the consumer does not store is refused.

2. **Freshness is the chain's.** Verification runs at the packages' own moment
   (`verify_feed_as_signed`). The staleness rule is handed back as `AsSigned::fresh` and
   stated as the transaction's timestamp window. There is no clock account on chain, and
   605/606 (1604/1605 in pull) now come only from `kanon dry-run`.
   `the_freshness_window_is_the_clock_rule_solved_for_the_clock` holds the window to the
   verifier's rule.

3. **A foreign read is an `inspect`.** Aggregator-read names the aggregator's shard of the
   price account. Its own `apply` reads it and can refuse, but cannot write it. The shard,
   not an owner check, is what makes the bytes the aggregator's. The guard accepts the
   claimed observation or a newer one (2109), so a settlement does not race the next
   submission.

4. **Retirement writes a marker.** A shard cannot be handed back, so each program keeps a
   `RETIRED` constant shorter than any encoded record. That keeps a retired id from reading
   as never registered.

5. **Codes.**
   - New: aggregator 107–111; consumers 1101–1104, 1307, 1409; pull 2009; aggregator-read
     2012, 2109.
   - Reserved, with tests saying so: aggregator 104, 2xx, 801, 812; consumers 1207, 1212,
     1303, 1306; pull 2002 and 19xx; aggregator-read 2005, 2103, 2107 and 2108.
   - Moved: a price account for another pair is now 701 (it was 607). The admin
     initialisation checks the genesis key (806) before the stored authority (807).

6. **Fees.** Every signed transaction declares the signing key as payer, and a
   gas limit sized to what it runs (decision 12). The relayer skips a paused or
   retired feed, because v0.3 charges for a refused transaction.
7. **SPEL-dependent deliverables are frozen.** The IDL (U4) and the SPEL extensions (U5)
   stay as delivered on milestone4. Their CI jobs are disabled until SPEL supports v0.3.

8. **The harness uses the product's transport.** e2e drops `common` and the typed RPC client.
   At v0.3 they pull in the Bedrock node, whose libp2p needs `k256` 0.13.4, while
   `verifier-core` pins 0.13.3 for the guests' accelerated fork.

9. **The program header is mutable until it is frozen** (Jos, 2026-09-30).
   Mutable lets a fix keep every derived address: feeds, prices, configs and orders.
   The cost is that the header's key can replace the program, which CENTRALISATION.md
   records as claim 8.
   - The header key is held apart from the admin key.
   - `UpdateHeader { immutable: true }` freezes the header for good, once the code is
     audited or at mainnet, whichever comes first.
   - Freezing is one-way, which is why the header starts mutable rather than
     immutable.

10. **A feed's roster is at most twelve, and so is a payload's package count**
    (Jos, 2026-10-01). `MAX_SIGNERS` and `MAX_RECOVERIES` were 32, a figure set
    against v0.2's 33,554,432-cycle budget. A roster must hold every signer the
    feed's service publishes from, because ADR 15 refuses a package from anyone
    outside it, so a full roster is the largest honest payload. At 32 that
    measured 19,417,652 gas, past v0.3's 10,000,000 cap; at twelve it is
    7,317,659, and 7,470,126 padded to `MAX_PAYLOAD_BYTES`, both under the
    8,120,000 such a submission declares (decision 12)
    (`the_largest_roster_a_feed_may_register_fits_the_gas_a_submission_declares`,
    `the_longest_payload_a_full_roster_may_send_fits_as_well`).
    - `MAX_RECOVERIES` is `MAX_SIGNERS` now, held by a compile-time assertion:
      fewer would refuse a full roster.
    - `redstone-primary-prod` signs every feed with five. A service with more
      than twelve cannot be registered whole, and a narrower roster refuses its
      payloads until a submitter keeps only the roster's packages, which nothing
      does yet. That is the revisit trigger. *2026-10-05:* the relayer, `kanon
      submit` and `kanon dry-run` now do (`kanon_sdk::payload::on_roster`), so a
      larger service is served by a roster of twelve of its signers.
    - The stack buffers sized by `MAX_SIGNERS` shrank, which moved the component
      table by tens of cycles a row and a submission's plan by about 2,500.

11. **A refusal is a non-zero exit, not a panic** (Jos, 2026-10-01). LEZ v0.3
    meters a success or a non-zero exit at the cycles it ran, and charges a
    panic or running out of gas the transaction's whole declared limit
    (`validated_state_diff`'s metered execution). The programs refused with
    `panic!("kanon:<code> ...")`, so every refusal -- a 107 after a rotation
    race, `NotNewer`, a stale window -- cost the full limit.
    - Amended for 0.4 (QA #432, K-03): a stale window is no longer a refusal
      at all. The feed states a timestamp window, LEZ checks it after the
      handlers run and charges `OutOfValidityWindow` the whole limit. This
      decision still holds for every coded exit.
    - Each guest's `main` calls `try_plan` and `try_apply`; on a refusal it logs
      `kanon:<code> <cause>` (`pull:`, `read:` for the consumers) and exits with
      `exit_code(code)`, the code divided by 100, never zero. An exit code is a
      `u8` and the codes are not, so the log carries the whole code and LEZ's
      error the hundred.
    - `a_refused_submission_exits_with_its_code_and_pays_for_what_it_ran` runs a
      refused submission on the product ELF: `Halted(6)` for 601, after 619,531
      cycles.
    - What still panics is what cannot be a refusal: an `expect` on a value the
      program wrote itself. Those pay the full limit, and should never happen.
    - **An exit discards state exactly as a panic does.** Both are chargeable
      errors, and `validated_state_diff::from_public_transaction_metered`
      replaces the whole transaction's diff with the signers' nonce bumps on any
      chargeable error (`public_diff: HashMap::new()`), so nothing an earlier
      apply returned survives a later apply's refusal; only the cycles charged
      differ. `a_refusal_in_a_later_apply_discards_an_earlier_write` holds that
      on a real chain: a re-registration writes the feed shard in its second
      apply and is refused `PairChanged` in its third. @diogofriggo on #99.

12. **The gas limit is sized to the call** (Jos, 2026-10-01). The declared limit
    is also a cap per block: a block admits a transaction only while the gas it
    has already charged plus that limit fits 10,000,000. A flat 8,000,000 let
    one submission into a block. `kanon_sdk::call::submission_gas` declares
    320,000 plus 650,000 per registered signer (3,570,000 for five), and
    `ADMIN_GAS`, 1,000,000, covers every other call.
    `the_submission_gas_covers_every_roster_a_feed_may_register` measures every
    roster size from one to twelve, each with its payload padded to
    `MAX_PAYLOAD_BYTES`, and holds the declared figure above the cost and within
    a quarter of it. The base carries that padding because the payload's length
    is not the roster's to bound: unsigned metadata pads it without a key, at
    about 150,000 whatever the roster, which at a base of 150,000 left a
    one-signer submission 817,982 against 800,000 declared (@diogofriggo on
    #99). Not clamped to the cap: past it the sequencer refuses at the door,
    where a clamp would admit it under-declared and charge it in full.
    `[chain] gas_limit` and `--gas-limit` remain as overrides.

## Consequences

- Measured on LEZ v0.3 (`methods/tests/phases.rs`):
  - a submission is 3.09M cycles over five signers, down from 3.48M on v0.2,
    and at most 7.47M from the largest roster a feed may register
  - an aggregator-read settlement is 71k, against 3.11M for a pull settlement
- Both modes run end to end on a v0.3 sequencer (`e2e/`), including the relayer's own
  signed submission and the CLI's six commands.
- The rows' notes in `traceability/matrix.toml` still describe v0.2 mechanisms. The header
  there says so until they are rewritten.
