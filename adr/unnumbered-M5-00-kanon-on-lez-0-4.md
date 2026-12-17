# M5-00:02. Kanon on LEZ 0.4

- **Status**: accepted. Supersedes decisions 1 and 3 of
  [M5-00:01](unnumbered-M5-00-kanon-on-lez-v0-3.md); the rest of M5-00:01
  stands.
- **Milestone**: M5, task M5-00
- **Requirements**: F1, F5, F6, F8, F9, SEC1, SEC2, U4, U5, U6, U7, P1–P3
- **Artefacts**: `aggregator-program/src/program.rs`, `aggregator-program/src/read.rs`,
  `reference-consumers/*/src/program.rs`, the three guests, `kanon-sdk/src/call.rs`,
  each crate's `tests/support/chain.rs`, `methods/tests/phases.rs`,
  `aggregator-program/src/event.rs`, the three IDLs and `kanon-idl-cli/`,
  `kanon-feeds/`

## Context

On 2026-10-19 the client asked for everything on LEZ 0.4 as soon as possible, to find
out what works and what is awkward; no compatibility with the v0.2 or v0.3 work
is needed. 0.4 is the actor model merged into LEZ `dev` by PR #935
(`fa68310`, 2026-10-14). It has no tag yet.

- A program is one handler, `actor_entrypoint!(handle)`. It receives one
  message on one *actor* -- one program's state on one account -- and sees that
  state, the sender (`from`), and whether the account authorised the delivery.
- It answers with the actor's new state, sync messages (delivered in the same
  transaction, depth first, rolled back with it) and async ones, events, and
  validity windows.
- A transaction delivers one root message and declares every public actor its
  execution touches. A public account is admitted if it exists, if the
  transaction gives evidence for it (a signer, a PDA), or if a program sends to
  it with the PDA seed attached.
- Fees, gas as cycles with a 10M cap, the program-loader header as the
  program's id, and a non-zero exit charged at the cycles it ran are all as on
  v0.3.

## Decisions

1. **LEZ is pinned to a `dev` commit by `rev`** (`f6afdd28`), spelled the same
   in every manifest, and moved deliberately: `dev` still renames things.
   *Moved 2026-11-12* to the release candidate `v0.4.0-rc3` (`bafd07be`), still
   by `rev`, since a tag can be moved and a commit cannot. What the move changed
   for Kanon was the clock: LEZ #988 left one clock account,
   `/LEZ/ClockProgramAccount/0000000`, where there had been three.
   *Moved 2026-11-30* to the release `v0.4.1` (`34782113`), the version the
   public 0.4 testnet runs. What that move changed for Kanon:
   - **A signature grants only the root call** (LEZ #1144). Each actor a
     transaction declares carries an authority, and a program passes authority
     on only by attaching a grant to a message it sends; a PDA seed grants the
     actor it derives. The programs already checked authority at the root and
     identified every later hop by its sender, with each hop's PDA seed
     attached, so `is_authorized` became a method and nothing else moved. The
     transport marks the signing account's actors `Signer`.
   - **Signatures are bound to the zone** (LEZ #1168): `sha256(channel id ‖
     genesis hash)`, asked of the sequencer (`getZoneId`) whenever a
     transaction is signed rather than configured, since a recreated chain is a
     new zone.
   - **A key file holds the account's secret.** A public account now signs
     with a fresh Schnorr key per nonce derived from its secret, and its id is
     the hash of the nonce-0 key, so the same 32 bytes name a different account
     than on rc3. `kanon-chain` pins LEZ's own genesis vector for it.
   - **System programs are PDAs of the system upgrader** (LEZ #946), which
     moved the clock program's id; `kanon-clock` pins the new one.
   - **RISC Zero 3.1**: `lee_core` requires `risc0-zkvm` 3.1.0, so the guests
     move from 3.0.5 with it.

2. **Three actors, and chains of messages between them.** The aggregator keeps
   a feed's registration, a feed's price, and the admin config, each on its own
   PDA as before. An operation that touches more than one is a chain of sync
   messages from the program to its own actors:

   ```text
   SubmitPrice  -> feed       --Publish-->  price
   Admin        -> signer's   --Authority-> admin config --Feed--> feed --PairIs--> price
   ```

   A refusal anywhere fails the whole transaction, so each step checks only
   what it can see.

3. **Each internal message is accepted from exactly one sender**, checked
   against `from`:
   - `Feed` only from the admin config's actor (109);
   - `Publish` and `PairIs` only from the feed whose price account this is,
     re-derived from the sender's address (110);
   - `Authority` only at the admin config, and only from an actor of this
     program (111). The signer is `from.account_id`, never a field of the
     message.

   Without these, anyone could send `Publish` to a price account. The tests
   that hold each one send the internal message straight from a transaction.

4. **The submission is verified against the feed's own state.** The feed actor
   holds the registration, so the message carries only the payload. v0.3's
   claimed registration, and its refusal when the claim went stale (107), are
   gone; 107 is reserved.

5. **An admin call is addressed to the program's actor on the signer's own
   account, as the transaction's own message.** That delivery is authorised
   because the signer signed (803 otherwise), and it forwards the call to the
   admin config. It is refused when another actor sent it (112), even with
   `is_authorized` set: on 0.4 a signature authorises the account for *every*
   delivery in the transaction, so any program running in a transaction the
   admin signed could otherwise send `Admin(RevokeAdmin)` to the admin's actor
   and have it honoured. LEZ's actor-model manual names this as the model's
   main footgun (`foundations/authorization.md`, *What `is_authorized` does
   not mean*), and its rule is this one: an operation only the owner may start
   checks `is_authorized` and `input.from.is_none()`. The cost is that a
   program cannot hold the authority through a PDA; admitting one would mean
   naming which program may, and nothing needs it yet.

6. **PDAs are admitted by their seeds.** Each message to a PDA the program
   may be creating (the config on initialisation, a feed on registration, a
   price on first publish) carries its seed. The seed functions are public in
   `address.rs` for that.

7. **The handler decodes the message itself** (`actor_entrypoint!(raw ..)`), so
   bytes that are not one of ours are a refusal (108) rather than a panic,
   which would be charged the whole gas limit. Refusals still exit non-zero
   (M5-00:01, decision 11).

8. **Codes.** 108–111 are redefined for routing, 112 is new (decision 5),
   and 1101–1105 are new: the aggregator's answers to a consumer's assertion
   (decision 9). 107, 902 and
   1002 are reserved: the stale claim, and a feed too large for an account,
   which 0.4 has no cap for. The rest keep their numbers.

9. **A consumer reads a price by having the aggregator assert it.** On 0.4 a
   program sees only its own state, so reference consumer A cannot read the
   price account as v0.3's `Plan::inspect` let it. Of the two patterns 0.4
   offers -- ask the owner to assert, or ask it to reply and resume in a later
   message -- A asserts, as LEZ's clock does (`AssertTimestamp`): its source
   sends the aggregator's price actor `AssertPrice { base_asset, quote_asset,
   at_least_q64, max_age_ms }`, and the aggregator refuses (its 1100 block)
   unless the published price is RedStone's, for that pair, at or above the
   limit, and states the consumer's window, through `verifier_core`'s own
   `fresh_while`, as the transaction's timestamp window. The pair and the
   window are the consumer's -- what its authority wrote down -- so the pair
   is still checked against a record the account did not write. No pending
   state, no reply to route. A links no aggregator crate, so it encodes the
   message itself and `tests/derivation.rs` holds the bytes to the
   aggregator's.
   - Amended (QA #432, K-03): a transaction outside that window is charged its
     whole declared limit, not what it ran (`COSTS.md`), so a consumer checks
     freshness off chain before sending.

10. **Both consumers follow decisions 2, 3, 5 and 7.** Each keeps a config, a
    per-feed record (B's trust, A's source) and orders on PDAs; operations are
    chains between its own actors, each accepted from one sender (1102–1107);
    an authority call goes through the signer's own actor and an order is
    opened through its owner's, each only as the transaction's own message
    (1108, for decision 5's reason). A settlement carries only the order id, which the
    order checks derives to itself (1107), so the claim-and-check refusals of
    v0.3 are reserved: B's 1409 and 2009, A's 1409 and 2012. Codes for
    account-size limits 0.4 does not have are reserved too (B's 1305, 1405,
    2006; A's 1305, 1405, 2011), and A's 1406: a price below the limit is the
    aggregator's 1104 now. The aggregator's numbers and a consumer's are
    separate spaces, told apart by the log prefix (`kanon:` against `read:`
    or `pull:`), so the aggregator's 1104 is not A's own 1104.

11. **The host tests run LEZ's own executor.** `tests/support/chain.rs` drives
   `lee_core`'s `WholeExecution` with the aggregator's handler in place of a
   guest, so sender, authorisation, admission and the order of deliveries are
   LEZ's, not a model of them. `kanon-sdk`'s `call_accounts.rs` runs every
   call it builds through the same executor, declaring exactly the actors the
   call names, and checks that leaving any one out is refused.

12. **Costs are measured per delivery.** A 0.4 transaction is a chain of
    guest runs, so `methods/tests/phases.rs` runs each transaction through
    the executor with every delivery executed on the product ELF in the zkVM,
    and pins each delivery's cycles. A five-signer update is 3,078,677 (v0.3:
    3,091,165; `v0.4.0-rc3`: 3,077,359), a pull settlement 3,102,916, an
    aggregator-read settlement 67,233 across four deliveries, a registration
    79,718 across four. The
    gas a submission declares (M5-00:01, decision 12) still covers every
    roster size within a quarter.

13. **The aggregator emits an event for every change it makes**, from the
    actor that makes it: `PricePublished` from the price account (the feed
    that sent it, and the account as written), `FeedRegistered`,
    `SignerSetUpdated`, `FeedDeregistered`, `FeedPaused` and `FeedUnpaused`
    from the feed, and `AdminInitialised`, `AdminNominated`, `AdminAccepted`
    and `AdminRevoked` from the admin config. RFP-020 asks for the first
    three (its LP-0012 soft dependency); the rest let an indexer follow a
    deployment from events alone. Each is LEZ's bridge convention: an 8-byte
    selector, `sha256("kanon::<Name>")[..8]`, and a borsh payload, and an
    encoding never changes once emitted -- another shape is another name.
    `tests/events.rs` checks each through the executor, and
    `the_aggregators_events_reach_the_indexer` (`e2e/`) reads
    `AdminInitialised`, `FeedRegistered` and `PricePublished` back from LEZ's
    indexer and decodes each to what was written. They cost cycles,
    not fees of their own: with them a price write costs 1,152 to 1,302
    cycles more than before, and a registration 1,609.
14. **The IDLs are in a format of Kanon's own, written by hand.** SPEL
    generated them up to v0.2 and had no 0.3 or 0.4 support at the port, and the client advised
    going without it for now (2026-10-21). Its format would not fit
    anyway: it describes instructions over account lists, and a 0.4 call is a
    message to one actor plus the actors it touches. `kanon-lez-0.4`
    (`IDL.md`) says, per call, the borsh variant path, the actor it is sent
    to and the actors it declares, with each PDA's seed and address formula
    stated in full; plus the state types, the events and their selectors.
    It keeps SPEL's type spelling. Generating it would mean reflection Rust
    does not have, or a derive macro of our own; instead `kanon-idl-cli`'s
    tests hold each file to its program, and every one of them was seen to
    fail when the IDL was mutated. That crate is also the IDL-driven CLI
    M4-12 names, `kanon-idl`, in place of `spel`.
15. **The SPEL extensions become two libraries, `kanon-feeds-pull` and
    `kanon-feeds-push`** (U5). A 0.4 program is a message handler, so
    hooking a mode in is a dependency and one `route` call at the top of the
    handler; each half's messages carry an 8-byte tag
    (`sha256("kanon::feeds::pull")[..8]`, and `…push`) so the program's own
    pass through. Each gives the reference consumer's authority and
    registrations, reused rather than copied. The price is the new part: an
    actor cannot read the trust's or the source's state, so it asks, and the
    trust (pull: verify against its roster) or the source (push: have the
    aggregator assert a bound) answers the asking actor with a `Verified` or
    `Asserted` carrying the program's own `reply` bytes. `route` accepts an
    answer only from the feed's trust or source. Two code blocks, 2200 and
    2300, so a program with both halves can tell which refused. M4-17's
    `kanon-spel/` and its `spel-hook` job are removed; `kanon-feeds/sample`
    and its guest are the proof that a program hooks in.

## Consequences

- A transaction must declare every actor it touches. `kanon_sdk::call` builds
  the lists; a registration also declares the price account, which it checks,
  and an aggregator-read settlement the aggregator's price actor.
- A submission to a feed that was never registered is not delivered at all
  (the account does not exist, so it is not admitted), rather than refused
  with 101.
- **Events need the whole stack.** LEZ serves them only from its indexer
  (`getEvents`, `subscribeToEvents`), and the indexer follows Bedrock, so a
  standalone sequencer cannot show one. `KANON_SEQUENCER_MODE=indexed
  scripts/lez-sequencer.sh start` runs LEZ's single-node Bedrock, a sequencer
  built without `standalone`, and the indexer; CI's `events` job runs the
  read-back test against it. The reference consumers emit none.
- **Awkward, for the client: events.** A refused transaction's events are
  discarded, where LP-0012 asked that they survive a failure, so a refusal's
  only record is its exit code. The sequencer's RPC has no event method;
  only the indexer serves them, and an indexer left at its default
  `event_filter` keeps none. And the indexer can stop indexing silently: it
  indexes a few blocks, then nothing, while the sequencer and Bedrock carry
  on, and it logs nothing. Without an external `r0vm` it stopped every time
  (CI's first `events` runs; the image now carries one), and in the local
  runs with RISC0 dev mode on, which LEZ's own `Justfile` suggests for it. With
  `r0vm` and dev mode off it still stopped in 3 of 10 CI runs on unchanged
  code (after 2, 7 and 10 blocks) and in none of 8 local runs, so that is not
  a fix, and the earlier claim that it was is withdrawn. The cause is open.
  Two stalls diagnosed in CI rule out two candidates: Bedrock kept
  finalising, and the indexer was not hung on a request -- it kept polling
  Bedrock and every request was answered, having indexed block 1 and nothing
  after. What is left is whether the sequencer's later blocks reached its
  channel on Bedrock at all, which `scripts/lez-sequencer.sh diagnose` now
  reports; the `events` job runs it on a failure, and no longer gates a merge
  until this is understood.
- **Awkward, for the client.** 0.4's guidance is "ask the owner, don't read its
  data", but RFP-019's price account is defined as bytes a consumer reads. On
  0.4 the bytes are an off-chain contract only; on chain a consumer depends on
  the aggregator's `AssertPrice`, a message interface the RFP does not
  describe, and every consumer of every oracle on 0.4 will need one like it.
