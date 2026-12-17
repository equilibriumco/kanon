# Auditing Kanon

Where to start reviewing Kanon's on-chain code, what has to hold in it, and what
we already know is weak. Everything this page names is checked by
`traceability/tests/audit.rs`: each `test:` below is a test function in this
repository, and each path exists.

The proposal scopes a later audit to `verifier-core`, the admin and update
paths, and the M-of-N threshold logic. RFP-020 does not require an audit; the
bundle is so that one can start without us in the room.

## The bundle

```sh
KANON_GENESIS_ADMIN=<the deployment's admin account, hex> scripts/audit-bundle.sh
```

It writes `target/audit-bundle/kanon-<commit>/` from a clean checkout: the
source at that commit, the image ids of a container build and the ELFs behind
them, the whole product test suite as it ran, `cargo deny` over every
workspace, lines of code in scope, and a manifest hashing all of it. The
script's header says what each file is. The genesis keys are compiled into the
guests, so a deployed image id is reproduced only with the keys that deployment
was built with; `kanon program` reads the deployed one back. The suite runs
first with no key, as CI runs it, because the cycle counts `COSTS.md` publishes
are an unconfigured build's: a configured guest is a different ELF and can
measure a cycle apart.

## Scope

| crate | what it is |
| --- | --- |
| `verifier-core` | decoding, signature recovery, the threshold, the median, freshness and value rules. Both modes call it. |
| `aggregator-program` | the push program: one message handler over three kinds of actor (the admin config, each feed, each price), for submission, registration, rotation, pause, retirement, and the admin authority |
| `methods/guest` | the guest binary that hands the handler to LEZ's `actor_entrypoint!`, and the genesis key it is built with |
| `pull-lib` | pull mode: one call over `verifier-core`, with the consumer's own roster |
| `reference-consumers/pull` | a consumer that verifies inline, and the trust it keeps |
| `reference-consumers/aggregator-read` | a consumer that reads the push program's price account |

Out of scope: everything off chain. The relayer, `kanon-cli`, `kanon-sdk`,
`kanon-chain`, `kanon-clock`, `kanon-app` and `kanon-module` hold keys but no
authority the chain does not check again: short of mishandling a key, the worst
they can do is submit nothing, or submit something the program refuses. Also out: `m0/` (measurement), `e2e/`
(the harness), `kanon-feeds/sample/` (a demonstration program, deployed nowhere), and LEZ
itself.

## How it works, in four lines

A submission carries RedStone's signed packages, sent to the feed's actor. It
verifies them in `verifier-core` against the registration it holds, sets the
transaction's timestamp window, and sends the median to the feed's price
account, whose actor writes it if it is newer and accepts it from that feed
alone. [ADR M5-00:02][m5002] is the design on LEZ 0.4, for the aggregator and
both reference consumers; [ADR M5-00:01][m500] is what it replaced.

## What must hold

1. **A price needs M distinct registered signers on one round.** Repeating a
   feed, copying a package or mixing rounds does not add a signer.
   `verifier-core/src/feed.rs`, [ADR 24][adr24], [ADR 27][adr27].
   `test:the_threshold_boundary_accepts_at_m_and_rejects_at_m_minus_one`,
   `test:one_signer_cannot_reach_the_threshold_alone_by_repeating_the_feed`,
   `test:a_payload_carrying_two_whole_rounds_is_refused`.
2. **No signer outside the feed's set counts, in either mode.** In pull mode the
   set is the consumer's, never the payload's.
   `test:an_unknown_signer_rejects_the_payload_even_when_quorum_is_present`,
   `test:only_the_consumers_own_roster_is_ever_verified_against`.
3. **One bad value refuses the payload,** even when the rest reach the threshold:
   zero, negative, or not representable.
   `test:one_unusable_value_rejects_even_when_the_other_signers_reach_threshold`,
   `test:an_agreed_price_too_large_for_the_account_is_reported_not_wrapped`.
4. **Freshness is two-sided and the chain enforces it.** Packages must sit inside
   the feed's `max_age_ms` on both sides, and the window is the transaction's,
   so no caller supplies the clock. [ADR 18][adr18], [ADR 29][adr29].
   `test:the_window_is_two_sided_both_edges_inclusive_and_the_chain_enforces_it`,
   `test:freshness_is_the_registered_window_and_the_chain_enforces_it`,
   `test:a_max_age_wider_than_redstones_own_default_is_rejected`.
5. **The asset pair is the registration's.** A package names a feed, not a pair,
   so the pair is a registration claim and a mismatch refuses. [ADR 16][adr16].
   `test:a_feed_registered_against_another_pair_is_refused`,
   `test:a_pair_matching_only_on_the_base_is_still_a_mismatch`.
6. **Each message the program sends itself is accepted from one sender only.**
   On 0.4 a price write, a feed change and an authority call are messages
   between the program's own actors, and each checks who sent it (109-111):
   otherwise anyone could send a price account a price. This is the place a
   v0.3 reviewer would not look. The two consumers are built the same way, and
   a settlement carries nothing a caller could lie about.
   `test:each_internal_message_is_accepted_from_its_one_sender_only`,
   `test:a_price_written_by_anything_but_its_feed_is_refused`,
   `test:a_settlement_is_held_to_the_order_it_is_sent_to`.
7. **A price only moves forward.** An older or equal observation changes nothing.
   `test:an_older_observation_inside_the_window_cannot_move_the_price_backwards`,
   `test:replaying_the_same_payload_cannot_move_the_price`.
8. **Only the authority administers, and it is established once.** The first
   write is the genesis key's; handover takes a nomination and an acceptance,
   each signed; revocation is permanent. A build without a genesis key cannot
   initialise. [\[M2-06:01\]][m206].
   `test:the_genesis_key_establishes_the_authority_once`,
   `test:a_build_without_a_genesis_key_cannot_initialise`,
   `test:a_handover_lands_in_two_transactions_and_moves_the_authority_once`,
   `test:a_revocation_leaves_nobody_able_to_administer_for_good`. On LEZ 0.4 a
   signature grants the transaction's root message only, and a sync message
   carries the grants its sender attaches, so a program the admin's signed
   transaction reaches could forward the grant. An admin call is therefore
   accepted only as the transaction's own message, never from another program
   running in it (112).
   `test:an_admin_call_another_program_sends_in_a_transaction_the_admin_signed_is_refused`.
9. **A paused, retired or unregistered feed publishes nothing,** and a retired
   id cannot change its pair once it has published.
   `test:a_paused_retired_or_unregistered_feed_publishes_nothing`,
   `test:a_feed_id_may_not_change_its_pair_once_it_has_published`.
10. **The wrong accounts are refused before any verification runs.**
    `test:a_submission_to_an_account_holding_no_feed_is_refused`,
    `test:any_other_account_is_refused_before_its_contents_are_read`.
11. **No input panics.** A panic aborts the transaction and is charged the full gas
    limit; every refusal is an error, and the program exits with its code.
    A transaction outside a timestamp window the program states is not a
    refusal and does not get that treatment: LEZ checks the window after every
    handler has run and charges the whole declared limit (QA #432, K-03). That
    covers a submission whose round went stale and a consumer assertion
    against a stale price.
    Guest-reachable code is `no_std` and `forbid(unsafe_code)`. [ADR 4][adr4],
    [ADR 21][adr21].
    `test:truncation_at_every_length_is_rejected_rather_than_panicking`,
    `test:a_corrupted_payload_is_answered_rather_than_panicked_on`,
    `test:a_refusal_exits_with_its_hundred_and_never_with_zero`.
12. **A payload cannot choose what verification costs.** Size and package count
    are capped before parsing, and the largest roster's worst payload fits the gas
    a submission declares. [ADR 25][adr25], [ADR 26][adr26].
    `test:a_payload_past_the_size_limit_is_refused_before_it_is_parsed`,
    `test:one_package_past_the_ceiling_is_refused_rather_than_answered`,
    `test:the_longest_payload_a_full_roster_may_send_fits_as_well`.

`TRACEABILITY.md` maps every RFP-020 requirement to its tests; the list above is
the part an attacker cares about.

## Known weaknesses

Accepted, documented, and not bugs to report. Each is argued where it is linked.

- **Two compromised signers decide a 3-of-N feed.** The threshold is a median.
  `MANIPULATION-ANALYSIS.md`, *Signer compromise*.
- **A whole round replayed intact is accepted** inside the window. It cannot move
  a price backwards (7), but where the stored price is older than the replayed
  round, or there is none, it publishes a genuine price up to `max_age_ms` old
  as though it were current. `MANIPULATION-ANALYSIS.md`, *Replay of stale
  packages*.
- **One key administers every feed, and the roster is ours,** not synchronised
  with RedStone's. `CENTRALISATION.md`, claims 1 and 2.
- **Until the header is frozen, its key can replace the program.** Deployed
  mutable on purpose; one `UpdateHeader` ends it. `CENTRALISATION.md`, claim 8,
  and `RUNBOOK.md`, *Freeze the program*.
- **Pull consumers keep their own roster,** and nothing updates it for them.
  `MANIPULATION-ANALYSIS.md`, *Signer-set update delays*.
- **At most twelve signers a roster.** A service signing with more is served by
  registering twelve of them: the relayer and `kanon submit` send only the
  roster's packages and name each signer they leave out. Which twelve is the
  operator's choice, and the program cannot tell. [ADR M5-00:01][m500],
  decision 10.
- **Submission is permissionless,** and a refused one is charged, for what it
  ran, to whoever sent it. `MANIPULATION-ANALYSIS.md`, *Signer compromise*.
- **A private transaction's timestamp window is public, and it dates the
  round.** LEZ checks the window in the clear, and the pull library sets it to
  exactly the payload's fresh range, `[at - MAX_AHEAD_MS, at + max_age_ms]`
  (`fresh_while`). An observer reads off the RedStone round to the millisecond
  and the consumer's `max_age_ms`, and with a guess at the feed, the price the
  transaction used, since RedStone publishes every round. A push read leaks the
  same of the published price. A window coarser than the fresh range but inside
  it would hide the exact round; it is not offered. `doc-packets/sdk.md`,
  *Privacy caveat*.
- **RedStone's own price formation is trusted.** Kanon checks that a quorum
  signed, not that what they signed was right.
- **Dependency advisories are open and untriaged.** `cargo deny check
  advisories` reports RustSec advisories against dependencies, among them
  `ark-crypto-primitives`, `ruint`, `rsa` and `serde_json`. CI reports them
  without gating, because the advisory database is fetched fresh on every run
  and would otherwise fail the licence gate overnight. Whether any reaches
  shipped code has not been established; that is part of an audit.

## Where we would look first

- The sender checks (6): every message the program sends its own actors, and
  whether each actor accepts it from its one sender and no other.
- Retirement: an empty state is the only unregistered one, so a `RETIRED` marker
  stands in, and re-registration under the same pair is allowed (ADR M5-00:01,
  decision 4).
- The decoder's length arithmetic in `verifier-core/src/decode.rs`, against the
  32 KiB cap.
- The round grouping and median in `verifier-core/src/feed.rs`: which package
  wins when a signer appears twice.

[m500]: adr/unnumbered-M5-00-kanon-on-lez-v0-3.md
[m5002]: adr/unnumbered-M5-00-kanon-on-lez-0-4.md
[m206]: adr/unnumbered-M2-06-where-the-admin-authority-comes-from.md
[adr4]: adr/0004-guest-reachable-code-is-no-std-unsafe-free-and-panic-free.md
[adr16]: adr/0016-the-asset-pair-is-a-registration-claim.md
[adr18]: adr/0018-timestamp-validity-is-two-sided-and-costs-one-signer.md
[adr21]: adr/0021-property-tests-for-the-invariants-examples-cannot-reach.md
[adr24]: adr/0024-a-duplicate-package-is-skipped.md
[adr25]: adr/0025-a-payload-cannot-choose-how-much-of-the-budget-verification-spends.md
[adr26]: adr/0026-a-maximum-payload-size-and-where-it-has-to-be-enforced.md
[adr27]: adr/0027-one-price-comes-from-one-round-and-a-mixed-payload-is-refused.md
[adr29]: adr/0029-a-staleness-window-has-an-upper-bound-and-it-is-enforced.md
