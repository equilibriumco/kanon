# [Journey] Use a RedStone price in a LEZ program or Logos module with the Kanon SDK, in push or pull mode

<!--
Doc packet for logos-co/logos-docs, `resources/templates/doc-packet.md`
(M5-04, RFP-020 Supportability 5). Filed there as an issue labelled
`type:journey`; this copy is the source.

The happy path's output was captured on 2026-10-22 against a local LEZ 0.4
sequencer (`dev` at `f6afdd28`, standalone) with a feed deployed and published
as `cli.md` describes, from the commit under *Scope*.

`kanon-cli/tests/operator_doc.rs` holds the `kanon` invocations to the binary.
The cost figures are `COSTS.md`'s 0.4 phase table, asserted by
`methods/tests/phases.rs`, and `traceability/tests/cost_quotes.rs` holds the
ones quoted here to it.
-->

## Minimum required information

### 1. Outcome and purpose

- **What the user achieves:** their program or module reads a verified
  RedStone price, either from the price account Kanon's aggregator publishes
  (push) or by verifying a signed payload itself (pull), and knows which of the
  two its use calls for.
- **Why it matters:** an oracle price is only as good as the check a consumer
  makes before acting on it. Each mode moves that check to a different place,
  and the SDK keeps the code the same while the mode changes.
- **Key components:**
  - **`kanon-sdk`** is the integrator's crate. It has one `Feed` and one `Price`
    for both modes, `push::read_price` for the published account, and
    `pull::verify` for a payload.
  - **`pull-lib`** is the verification a pull consumer links into its own
    program. It has no dependency on the aggregator, and CI holds that.
  - **The aggregator** publishes push-mode prices into RFP-019 price accounts.
  - **The reference consumers**, `reference-consumers/aggregator-read` (push)
    and `reference-consumers/pull`, are two programs holding the same limit
    order, one per mode. They are the pattern to copy.
  - **`kanon-feeds-pull` and `kanon-feeds-push`** give a program of your own
    either mode without copying: the reference consumers' authority and feed
    registrations, and a price, behind one `route` call in its handler
    (`kanon-feeds/README.md`).

### 2. Scope

- **Repositories:** `https://github.com/equilibriumco/kanon` at
  `aedf72bf5ee6`; and LEZ at `v0.4.1`, as `cli.md` says. The capture below was
  made earlier, on `dev` at `f6afdd28`.
- **Runtime target:** local (a standalone LEZ 0.4 sequencer), where the
  capture below was made. The public v0.4.1 testnet carries a deployment too
  (`TESTNET.md`), with no RedStone price published on it yet.
- **Prerequisites:** `cli.md`'s, and a feed registered and published as its
  steps 1 to 6 leave one. The capture below is a separate run of those steps,
  so its program id is not the one `cli.md` shows.

### 3. Happy path

**1. Read one feed both ways, off chain.** `examples/read-a-price` is what a
Logos module or a dashboard does: read the feed's registration, the chain's
clock, and the published price account; then fetch the gateway's current
payload and verify it against the same registration.

```sh
KANON_GATEWAY_KEY_FILE=~/.config/kanon/redstone.key \
cargo run --manifest-path examples/read-a-price/Cargo.toml -- \
  http://127.0.0.1:3055 \
  d53a16baf7b8a7bbf413aaaaf654c1805a844873ef4e1a8fc15c2a7fc262b5c2 \
  BTC https://oracle-gateway.a.redstone.finance
```

```
push  81985.4449229 at 1792665200000 ms
pull  81985.60750058 at 1792665230000 ms, 5 signers
```

Push answers what the aggregator last published. Pull answers what RedStone
signed thirty seconds later, and says how many signed: the published account
records no signer count, so only pull can.

The two calls take the same `Feed`:

```rust
let feed = Feed {
    feed_id: &feed_id,
    assets: AssetPair::new(registration.base_asset, registration.quote_asset),
    decimals: registration.decimals,
    max_age_ms: registration.max_age_ms,
    signers: &signers,
    threshold: registration.threshold,
};
let pushed = push::read_price(&program, &feed, &selector, &published, &now);
let pulled = pull::verify(&payload::payload(packages), &feed, DATA_SERVICE,
                          clock.account_id.value(), &clock_data);
```

**2. Do the same inside a program.** A consumer program reads the price in its
own transaction, and refuses to act on one it cannot vouch for. The two
reference consumers are the pattern, under *Recommended consumer pattern*
below. Their tests run them on a real sequencer:

```sh
cargo test --manifest-path e2e/Cargo.toml --test pull_consumer_e2e
```

```
test the_pull_path_verifies_and_settles_across_a_real_sequencer ... ok
```

To give a program of your own either mode, depend on `kanon-feeds-pull` or
`kanon-feeds-push` and route its messages first; `kanon-feeds/README.md` walks
through it, and `kanon-feeds/sample` is a program built on both.

### 4. Verification

- **Success command:** the `read-a-price` run in step 1.
- **Expected result:** two lines, `push` and `pull`, each with a price at the
  feed's decimals, and exit 0. A mode that refuses prints a `refused:` line
  naming the cause in the SDK's own terms, and the run exits 1: `Stale` when
  the published price is older than the feed's window, which means nothing has
  pushed recently; `Unavailable` when nothing ever has. Captured just past the
  feed's fifteen-minute window, with no relayer running:

  ```
  push  refused: Stale { timestamp_ms: 1792665200000, now_ms: 1792666106531 }
  pull  81965.1016095 at 1792666100000 ms, 5 signers
  Error: "a mode refused; see the line above"
  ```

---

## Additional information (improves doc quality)

### 5. Configuration

None beyond the feed itself. What a push read checks against, and what a pull
verification checks the payload's signers against, is the feed's
registration: its pair, decimals, `max_age_ms`, signer set and threshold. A
push consumer takes those from the aggregator's registration. A pull consumer
takes them from an account it owns and governs itself, never from the payload.

| | push | pull |
| --- | --- | --- |
| crate | `kanon-sdk` (`push`), or read the account directly | `pull-lib` (in a program), `kanon-sdk` (`pull`) off chain |
| the roster comes from | the aggregator's admin | the consumer's own authority |
| the clock | the chain's, as the transaction's timestamp window | the same |
| depends on the aggregator | yes, its price account | no; CI's `pull-independence` job holds that |

### 6. Known issues and troubleshooting

1. **`Stale` from a push read.** The relayer is not running, or its heartbeat
   is longer than the feed's `max_age_ms`. A feed must be published more often
   than its window.
2. **`UnauthorisedSigner` from a pull verification.** The payload carries a
   package from a signer outside the roster. Kanon refuses rather than skips
   it (ADR 15), so a pull roster must hold every signer the data service
   publishes from. `redstone-primary-prod` signs with five.
3. **A pull transaction that changes nothing, and cost its whole limit.** It
   landed outside its timestamp window: the payload aged past `max_age_ms`
   before the transaction did. LEZ includes it, applies nothing, and charges
   the whole declared limit, not what it ran (`COSTS.md`; QA #432, K-03). The
   same holds for a push read of a stale price. Check freshness off chain first
   (`kanon_sdk::push::read_price`, `kanon_sdk::pull::verify` against the clock
   account), fetch close to sending, and declare a limit close to what the
   transaction needs.
4. **Pull verification keeps no order.** `pull-lib` keeps no state, so any
   round inside the window verifies, any number of times and in any order, and
   whoever supplies the payload picks the round: for "settle if the price is at
   least the limit" that is the best price of the window. Register a pull window
   of tens of seconds, not the push feeds' fifteen minutes. Where order matters,
   keep the last timestamp accepted and refuse an older one (QA #432, K-07;
   `MANIPULATION-ANALYSIS.md`).

Out of scope: rosters over twelve signers. SPEL, which carried the modes as
extensions up to LEZ v0.2, had no 0.4 support while Kanon was ported (v0.8 came
after); `kanon-feeds` replaces those extensions.

### 7. Additional context

- **Existing docs or specs:** `README.md` (*Using Kanon*, step 7),
  `reference-consumers/*/src/program.rs`, `kanon-feeds/README.md`, `IDL.md`,
  `COSTS.md`, `MANIPULATION-ANALYSIS.md`, ADR M5-00:02.
- **Estimated time to complete:** minutes once `cli.md`'s chain is up.
- **Security notes:** a consumer that takes its roster or its pair from the
  transaction rather than from state it controls verifies nothing: the payload
  would vouch for itself. Neither reference consumer takes either from a
  transaction: each reads them from its own state, and accepts each internal
  message only from the actor that sends it.

## Recommended consumer pattern

The same four rules in both modes, each shown in a reference consumer that
holds a limit order and fills it only on a price it can vouch for.

1. **Verify the pair against what the order's owner signed for**, not against
   the feed's own label. A registration labelling BTC as ETH/USD verifies real
   BTC packages; only the owner's own expectation catches it.
2. **Take the window from the registration**, and state it as the
   transaction's timestamp window, so the chain refuses a stale price before
   the program acts on it.
3. **Refuse on unavailable.** No published price, an undecodable account, or a
   payload that does not verify are errors, never a zero price or a no-op.
4. **Bind what you read to where it came from.** In push, ask the aggregator's
   actor on the price account the feed derives, under the aggregator your own
   state names: on LEZ 0.4 a program cannot read another's state, so the
   aggregator asserts the price for you (`AssertPrice`), and only its actor
   could have written what it asserts about. In pull, verify against your own
   trust account's roster, in that account's own actor.
5. **In pull, decide who fetches the payload.** A pull transaction carries a
   payload fetched from a RedStone gateway just before it is sent (below). The
   signatures are checked on chain either way, so where the bytes came from
   does not change whether they verify; it changes who learns what.

### Fetching a payload for a pull transaction

The payload is what a gateway serves for the data service, filtered to the
feed and assembled into RedStone's wire format. `kanon-sdk`'s `payload`
feature does both halves, as `examples/read-a-price` does:

```rust
use kanon_sdk::payload;

let key = kanon_chain::api_key_from_file(key_file)?;   // RedStone's gateways want one
let request = client.get(payload::latest_url(gateway, "redstone-primary-prod"));
let body = kanon_chain::authorise(request, Some(&key)).send().await?.text().await?;
let served = payload::parse_latest(&body, |id| id == "BTC", |_| 8)?;
let packages = served.kept.get("BTC").ok_or("no usable package for BTC")?;
let bytes = payload::payload(packages);   // the instruction's payload
```

Send the transaction promptly: its timestamp window is the payload's age
inside the feed's `max_age_ms`, and one that lands outside it executes nothing
(*Known issues*, 3). RedStone's gateways answer 403 without an API key, which
RedStone issues; `KANON_GATEWAY_KEY_FILE` names it for `read-a-price` and the
`kanon` commands.

**Privacy caveat: the gateway sees the fetcher.** Fetching from a gateway at
read time reveals the fetcher's IP address to the gateway's operator, along
with when it asked and which data service it asked for, *before* anything
happens on chain. On a privacy-first chain that is a decision, not a default.
Fetching through a relayer, a shared cache, or a proxy moves that exposure
somewhere it may be more acceptable, and costs nothing in authenticity, since
the program checks the signatures whoever carried the bytes. Push readers do
not have this exposure: they read the price account, and only the relayer
talks to a gateway.

**Privacy caveat: the timestamp window dates the round.** A private LEZ
transaction hides its accounts and amounts, but not its timestamp validity
window, which the sequencer checks in the clear. Pull mode sets that window to
exactly the payload's fresh range, from three minutes before the round's
timestamp to `max_age_ms` after it, so anyone watching can read off the exact
round, to the millisecond, and the consumer's `max_age_ms`. RedStone publishes
every round, so whoever guesses the feed knows the price the transaction
settled at. A push read through the aggregator leaks the same about the price it
read. A window coarser than the fresh range, still inside it, would hide the
exact round; the library does not offer one yet (`AUDIT.md`, *Known
weaknesses*).

### Combining sources: the consumer owns the policy

**Cross-source policy is owned by the consumer protocol, not by this
adaptor.** Kanon answers one question -- what RedStone's authorised signers
signed, checked against a roster and a window -- and never blends, falls back
to, or arbitrates against another source. Whether a RedStone price is enough
on its own, and what to do when sources disagree, is the consumer's decision,
made in its own program.

An example policy, pairing RedStone with the on-chain TWAP tier from RFP-019:

1. Read RedStone in either mode: the aggregator's `AssertPrice` (push), or a
   payload verified with `pull-lib` (pull), or both.
2. Read the TWAP for the same pair from RFP-019's TWAP oracle.
3. Act only when the two agree within a bound the protocol sets, say 2% for a
   liquid pair; when they disagree by more, refuse the action rather than pick
   one. A large gap means either a fast market or a manipulated source, and
   the TWAP's lag is what makes it hard to manipulate in one block.
4. When RedStone is unavailable or stale, refuse, or fall back to the TWAP
   alone with a tighter limit, as the protocol's risk policy decides.

The bound, the fallback and the order of reads are illustrative; Kanon ships
no code for them, because choosing them is the policy.

Push, from `reference-consumers/aggregator-read/src/program.rs`:

```rust
let aggregator = Actor::new(
    price_account_address(&registered.aggregator, &order.feed_id),
    registered.aggregator,
);
Ok(Response::keep_state()
    .send_sync(
        aggregator,
        &AssertPrice {
            variant: ASSERT_PRICE,
            base_asset: registered.base_asset,  // the pair your authority wrote down
            quote_asset: registered.quote_asset,
            at_least_q64: order.limit_price_q64,
            max_age_ms: registered.max_age_ms,  // your window; the aggregator states it
        },
    )
    .send_sync(
        Actor::new(order_address(&program, &order_id), program),
        &Message::Fill,
    ))
```

Pull, from `reference-consumers/pull/src/program.rs`:

```rust
let AsSigned { verified, fresh } = verify_price_as_signed(
    payload,
    &config,          // from this trust account's own state
    &pull_lib::AssetPair::new(order.base_asset, order.quote_asset),
    &InProgramBackend::new(),
)
.map_err(SettleError::Verify)?;
// ... then, once the price reaches the limit:
Ok(Response::keep_state()
    .send_sync(Actor::new(order_address(&program, &order_id), program), &Message::Fill)
    .timestamp_window(
        TimestampValidityWindow::try_from(fresh)
            .expect("max_age_ms > 0, which the configuration check above holds"),
    ))
```

## Push or pull: what each costs

Gas on LEZ 0.4 is cycles, one for one. Measured, five signers, the BTC capture
(`COSTS.md`):

| operation | gas | who pays |
| --- | ---: | --- |
| a push consumer's settlement (aggregator-read) | 67,233 | the consumer, per read |
| a pull consumer's settlement (verifies five signatures) | 3,102,916 | the consumer, per read |
| a push update (the aggregator, five signers) | 3,078,677 | the relayer, per update |

A push read costs about 1/46 of a pull read, because it verifies nothing: the
aggregator verified once, when it published. Most of a pull read is signature
recovery, about 605,000 gas per signer the payload carries.

**Choose push** when many readers read one feed, when a price up to one
heartbeat old is good enough, and when trusting the aggregator's admin and its
relayer is acceptable (`CENTRALISATION.md` says what one operator controls).
Reads are cheap, and someone else pays to publish.

**Choose pull** when the program needs the newest round RedStone has signed,
or must choose its own roster rather than the aggregator's admin's, or when
there is no aggregator to depend on. Each read pays its own verification,
about 3.1M gas at five signers, so it suits occasional, high-value actions:
settling an order, not reading every block.

For a feed read R times per update, push costs the readers R × 67,233 and the
relayer 3,078,677; pull costs the readers R × 3,102,916. Pull is cheaper in
total only while R < 1.01 -- a feed read about once per update or less. The
case for pull is freshness and independence, not cost.

**Against a chain with the primitives** (`COSTS.md`, M5-07). Signature recovery
and keccak256 are 97.77% of a push update on LEZ, because LEZ has no host
primitive for either and the program computes both. On Ethereum, `ecrecover` is
a 3,000-gas precompile, and RFP-020 puts RedStone's EVM verification at 50,000
to 100,000 gas, so five recoveries alone are 30% of a 50,000-gas verification and
15% of a 100,000-gas one, keccak256 left out on that side -- cited, not measured
here. Gas on the two chains is not the same unit; only the shares compare. A
native primitive would change the choice above: at 1,000 gas a call, a pull
read falls from 3,102,916 to 102,676 (30.2x), and pull stays the cheaper mode
while R < 2.21.
