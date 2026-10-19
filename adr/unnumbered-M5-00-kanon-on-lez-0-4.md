# M5-00:02. Kanon on LEZ 0.4

- **Status**: accepted. Supersedes decisions 1 and 3 of
  [M5-00:01](unnumbered-M5-00-kanon-on-lez-v0-3.md) for the aggregator; the
  rest of M5-00:01 stands.
- **Milestone**: M5, task M5-00
- **Requirements**: F1, F5, F6, F8, SEC1, SEC2, U6
- **Artefacts**: `aggregator-program/src/program.rs`,
  `aggregator-program/src/instruction.rs`, `methods/guest/src/bin/aggregator.rs`,
  `kanon-sdk/src/call.rs`, `aggregator-program/tests/support/chain.rs`

## Context

On 2026-10-19 Logos asked for everything on LEZ 0.4 as soon as possible, to find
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
   account.** That delivery is authorised because the signer signed (803
   otherwise), and it forwards the call to the admin config. A program can
   hold the authority the same way, by sending from a PDA it controls; nothing
   here assumes the admin is a key.

6. **PDAs are admitted by their seeds.** Each message to a PDA the program
   may be creating (the config on initialisation, a feed on registration, a
   price on first publish) carries its seed. The seed functions are public in
   `address.rs` for that.

7. **The handler decodes the message itself** (`actor_entrypoint!(raw ..)`), so
   bytes that are not one of ours are a refusal (108) rather than a panic,
   which would be charged the whole gas limit. Refusals still exit non-zero
   (M5-00:01, decision 11).

8. **Codes.** 108–111 are redefined for routing. 107, 902 and 1002 are
   reserved: the stale claim, and a feed too large for an account, which 0.4
   has no cap for. The rest keep their numbers.

9. **The host tests run LEZ's own executor.** `tests/support/chain.rs` drives
   `lee_core`'s `WholeExecution` with the aggregator's handler in place of a
   guest, so sender, authorisation, admission and the order of deliveries are
   LEZ's, not a model of them. `kanon-sdk`'s `call_accounts.rs` runs every
   call it builds through the same executor, declaring exactly the actors the
   call names, and checks that leaving any one out is refused.

## Consequences

- A transaction must declare every actor it touches. `kanon_sdk::call` builds
  the lists; a registration also declares the price account, which it checks.
- A submission to a feed that was never registered is not delivered at all
  (the account does not exist, so it is not admitted), rather than refused
  with 101.
- **Not done yet.** No events are emitted. The consumers, the transport
  (`kanon-chain`), the CLI, the relayer, the module and `e2e/` are still on
  v0.3. The gas constants in `kanon_sdk::call` are v0.3's measurements; a
  submission is now two guest deliveries, and `methods/tests/phases.rs`
  re-measures once the guest is rebuilt.
- **Awkward, for Logos.** 0.4's guidance is "ask the owner, don't read its
  data", but RFP-019's price account is defined as bytes a consumer reads.
  Reference consumer A (`aggregator-read`) can no longer read the price
  account; it will need the aggregator to answer a read message, which makes
  the canonical layout an off-chain contract only.
