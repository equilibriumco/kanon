# Kanon: RedStone oracle adaptor for LEZ

Dual licensed MIT and Apache-2.0. **Unaudited; not for production use** -- see
*Status and disclaimer* below.

Two ways for a LEZ program to use a RedStone price:

- **Push.** A relayer fetches signed packages from RedStone's gateways and
  submits them to the aggregator, `aggregator-program`, which verifies the
  signatures against the feed's registered roster and publishes the price into
  an RFP-019 price account. A consumer reads that account.
- **Pull.** A consumer carries the signed payload in its own transaction and
  verifies it inline with `pull-lib`, against a roster it keeps itself. No
  aggregator is involved.

Both modes verify with one implementation, `verifier-core`. Kanon runs on **LEZ
0.4** (`v0.4.1`, `34782113`); how the port changed the
programs is ADR M5-00:02 (and M5-00:01 for v0.3 before it), and what each
operation costs is `COSTS.md`. `TRACEABILITY.md` maps every RFP-020 requirement
to the code and the tests behind it.

The M0 measurement report is `m0/M0-report.pdf`, with its harnesses under `m0/`.

## Status and disclaimer

**Unaudited software -- not for production use.** Developed by Equilibrium
under the Logos RFP Program (RFP-020). This adaptor is provided as open-source
software under the MIT and Apache-2.0 licences, WITHOUT WARRANTY OF ANY KIND.
It has not undergone an independent security audit. Do not deploy it on any
mainnet or production network, or use it with assets of value, without your own
independent security audit and testing.

Anyone who deploys, hosts, operates or uses this software, or any service based
on it, does so entirely at their own risk and on their own legal and regulatory
responsibility. This project is developed and published independently by
Equilibrium Engineering Oy. It is not developed, operated, endorsed, audited or
certified by Logos Collective Association, which assumes no responsibility for
it. Operating the RedStone relayer requires acceptance of the RedStone Terms of
Use by the party running the relayer.

The work delivered here is development and testnet work, and operating a
deployment is outside its scope. Every chain this repository runs against is a
local or public test network, `TESTNET.md` records which, and `kanon-relayer` is
a program it builds and tests rather than a service it provides. Whoever runs
one is its operator; where RFP-020's *Servicing and SLA* section is referred to,
it describes what such an operator would undertake, not something undertaken
here.

`SECURITY.md` is how to report a vulnerability, and `AUDIT.md` is where an
auditor starts: the on-chain scope, the invariants and the tests behind them,
and the weaknesses listed as accepted.

## Using Kanon

What follows is the operator's and the integrator's path, in order. The build
and every `kanon` command here are ones this repository's tests run. The deploy
step uses LEZ's own wallet, which nothing here runs: `e2e/` deploys with a
helper that sends the same `program_loader` instructions. Where a step has no
tool yet, it says so.

### 1. Build the aggregator

The guest compiles its genesis authority in -- the one key that may establish
the admin -- so it is a build input:

```sh
KANON_GENESIS_ADMIN=<the genesis key's account id, 64 hex> \
  cargo build --release --locked -p kanon-methods
# -> target/riscv-guest/kanon-methods/kanon-guest/riscv32im-risc0-zkvm-elf/docker/aggregator.bin
```

The guests build in RISC Zero's builder container, so the same source gives the
same ELF in any directory (see *A program is checked by its source* below).
That needs docker with buildx.

### 2. Deploy it

Since LEZ v0.3 a program is a header account pointing at a chain of write-once
segments, deployed through `program_loader`. **The header account is the
program's id** -- the `--program` every `kanon` command takes. LEZ's wallet
does the upload:

```sh
wallet program-loader deploy \
  --elf aggregator.bin \
  --header <a fresh account: the program id> \
  --segments <fresh accounts, as many as the wallet asks for> \
  --payer <a funded account>
```

`scripts/deploy-aggregator.sh deploy` does this step and the next two in one
run -- the deploy, `kanon init`, and the five registrations, each waited on
before the next -- and writes a record of the addresses. Its header lists what
it reads; it refuses to start when the guest was built for another admin than
the key it is given, since that `init` would be refused and charged.

Leave `--immutable` off. The header stays mutable until it is frozen with
`UpdateHeader { immutable: true }`, so a fix can ship without moving any
derived address, and the header's key can replace the program until then
(ADR M5-00:01, decision 9; `CENTRALISATION.md`, claim 8). Keep the header key
apart from the admin key. Every transaction pays a fee, so the payer needs
funds.

### 3. Establish the admin authority

Once, with the genesis key the guest was built with:

```sh
KANON_KEY_FILE=<the genesis key> kanon init
```

From then on that account is the admin, and it gates every administrative
command. It hands over in two steps, `kanon nominate <account>` then `kanon
accept` with the successor's key, and `kanon revoke --permanently` gives it up
for good (`[M2-06:01]`). Each reads the stored config first and refuses
locally when the chain would refuse, since a refusal is still charged.
`CLI.md` has all four.

### 4. Register the day-one feeds

F7's five feeds -- BTC, ETH, SOL, XMR and ZEC against USD -- are signed by one
roster of five on `redstone-primary-prod` (`FEEDS.md`). Register each with the
admin's key, three of five, at eight decimals:

```sh
export KANON_SEQUENCER_URL=https://testnet.lez.logos.co
export KANON_PROGRAM_ID=<the header account from step 2>
export KANON_KEY_FILE=<the admin's key, chmod 600>

kanon register BTC \
  --base 4254430000000000000000000000000000000000000000000000000000000000 \
  --quote 5553440000000000000000000000000000000000000000000000000000000000 \
  --decimals 8 --max-age-ms 900000 --threshold 3 \
  --signer 0x51ce04be4b3e32572c4ec9135221d0691ba7d202 \
  --signer 0x8bb8f32df04c8b654987daaed53d6b6091e3b774 \
  --signer 0x9c5ae89c4af6aa32ce58588dbaf90d18a855b6de \
  --signer 0xdd682daec5a90dd295d14da4b0bec9281017b5be \
  --signer 0xdeb22f54738d54976c4c0fe5ce6d408e40d88499
```

and the same for ETH, SOL, XMR and ZEC. The asset ids are 32-byte LEZ account
ids naming the assets; no LEZ token stands for these, so Kanon's convention is
the symbol in ASCII, zero-padded, and `FEEDS.md` lists all six. A feed may
register at most twelve signers (ADR M5-00:01, decision 10).

The window, `--max-age-ms`, is fifteen minutes by default: the longest a feed
may, and RedStone's own fallback. The relayer's heartbeat has to sit inside it
with time for a submission to land -- the example configuration's is fourteen
minutes -- or the price goes stale between publications. A shorter window gives
consumers fresher prices and costs more submissions: three minutes, the
shortest anyone has used here, is about 5.6 times as many (`COSTS.md`).
`MANIPULATION-ANALYSIS.md` sets the floor at 120,000 ms. Both can be changed
later: `kanon register` again with a new window, and the heartbeat with it.

### 5. Push prices

The relayer is the daemon that keeps them fresh: a heartbeat and a deviation
trigger per feed, parallel gateways, back-off, and structured logs.
`RELAYER.md` is its whole operator manual; `kanon-relayer/relayer.example.toml`
is a working configuration.

```sh
cargo run --release --manifest-path kanon-relayer/Cargo.toml -- relayer.toml
```

It also runs as a Logos Core module, `kanon-module/`. For one submission by
hand, `kanon submit BTC --gateway <url>` does a single round. `kanon pause BTC`
stops a feed without changing what it means, and `kanon unpause BTC` resumes
it; the relayer skips a paused feed.

### 6. Read a price

```sh
kanon query BTC          # the published price, its age and its pair
kanon query BTC --json   # the same, for a script
```

Or in the Basecamp mini-app, `kanon-app/`: install the two packages
(`nix build ./kanon-app#lgx` and the `kanon_relayer` module's), open *Kanon
Feeds* from the sidebar, and point its *Connection* page at the sequencer and
the header account from step 2. Its dashboard shows each feed's price, its age against the
window, its quorum and the verdict a consumer would get; *Pull dry run* fetches
a gateway payload and verifies it as a pull consumer would.
`kanon-app/README.md` has the rest, including `nix run ./kanon-app` to run it
outside Basecamp.

On LEZ 0.4 a program cannot read another program's state, so a consumer
program asks the aggregator instead: it sends the feed's price account an
`AssertPrice` -- the pair it believes the feed prices, the least price it will
act on, and how old a price it accepts -- and the aggregator refuses, failing
the consumer's transaction, unless the published price meets all three, and
states the consumer's window as the transaction's timestamp window.
`reference-consumers/aggregator-read/` is the reference: its source names the
aggregator and the pair, and a settlement asserts the price before it fills
(ADR M5-00:02, decision 9).

### 7. Or verify inline: pull mode

A pull consumer depends on `pull-lib` alone -- CI's `pull-independence` job
holds it off every aggregator crate -- and verifies in the actor that holds
the roster it stores and governs itself. From `reference-consumers/pull/`, the
consumer of reference:

```rust
let AsSigned { verified, fresh } = verify_price_as_signed(
    payload,
    &config,
    &pull_lib::AssetPair::new(order.base_asset, order.quote_asset),
    &InProgramBackend::new(),
)
.map_err(SettleError::Verify)?;
// ... act on `verified.price` ...
Ok(Response::keep_state()
    .send_sync(Actor::new(order_address(&program, &order_id), program), &Message::Fill)
    .timestamp_window(
        TimestampValidityWindow::try_from(fresh)
            .expect("max_age_ms > 0, which the configuration check above holds"),
    ))
```

The chain enforces freshness: `fresh` is the window in which the payload is
still young enough, and a transaction outside it does not execute. `kanon
dry-run <feed>` runs the same verification off chain, against the roster the
aggregator has registered for the feed, and reports the code a refusal would
carry.

**Fetching the payload.** The `payload` the consumer's transaction carries is
what a RedStone gateway serves for the data service, filtered to the feed and
put in RedStone's wire format. The gateway's endpoint is
`<gateway>/data-packages/latest/redstone-primary-prod`; `kanon-sdk`'s `payload`
feature builds the URL, parses the answer and assembles the bytes
(`payload::latest_url`, `payload::parse_latest`, `payload::payload`), and
`examples/read-a-price` does it end to end. Fetch just before sending: the
payload's age counts against the window. RedStone's gateways answer 403
without an API key, sent as the `x-api-key` header; `kanon_chain::authorise`
attaches one read from a key file (`FEEDS.md`, *Gateways*).

**The gateway sees who fetches.** A fetch reveals the fetcher's IP address,
the time, and the data service to the gateway's operator before anything
happens on chain. Fetching through a relayer, a cache or a proxy moves that
exposure elsewhere at no cost to authenticity, since the program checks the
signatures whoever carried the bytes. `doc-packets/sdk.md` has the longer
version, and a pattern for combining RedStone with other sources.

**Handling a refusal.** A settlement that does not verify fails the
transaction with a code; `reference-consumers/pull/src/lib.rs` maps every
`VerifyError` to one. What each means and what to do:

| code | `VerifyError` | cause | what to do |
| --- | --- | --- | --- |
| 1604 | `StalePackage` | the payload is older than the window | fetch again and send promptly |
| 1605 | `FuturePackage` | packages dated ahead of the chain | a signer's clock or this node's is wrong, or the chain has produced no block for over three minutes; retry later |
| 1602 | `ThresholdNotMet` | fewer authorised signers than the threshold | fetch again, or from another gateway; check the roster with `kanon roster` |
| 1601 | `UnauthorisedSigner` | a signer outside the roster | the data service's roster changed: rotate the consumer's roster |
| 1603 | `AssetMismatch` | the registration prices another pair than expected | a configuration error: fix the registration or the expectation |
| 1606 | `ValueOutOfRange` | zero, negative or unrepresentable value | do not act; the source is broken for this feed |
| 1607 | `ScalingOutOfRange` | the price does not fit the account's scale | check the feed's decimals |
| 1608, 1609 | `TimestampMismatch`, `TooManyPackages` | a payload mixing rounds, or padded | rebuild it from one gateway answer |
| 17xx | `Malformed` | the bytes are not a RedStone payload | rebuild it; nine codes name the decoder fault |
| 18xx | `InvalidSignature` | a signature does not recover | fetch again; a corrupted payload |
| 15xx | `InvalidConfig` | the consumer's own feed configuration is invalid | fix the registration |

A transaction that lands outside its timestamp window is not a code: LEZ
includes it, charges for it and applies nothing. Fetch closer to sending.

### Where it is deployed

On the public LEZ v0.4.1 testnet since 2026-12-02: `TESTNET.md` records the
deployment and its addresses, with F7's five feeds registered and no RedStone
price published yet, and five test feeds, signed by public test keys, that carry
prices. It also keeps the local 0.4 and v0.3.0 deployments, with the
relayer runs made against them, and the 2026-09-11 deployment on the v0.2
testnet, which no longer exists there.

Every one of them is a test deployment on a test network, made to demonstrate
the adaptor and then left where it stands. None is operated as a service, and
running a relayer or any other infrastructure is outside the scope of the work
delivered here.

## Layout

| | |
|---|---|
| `verifier-core/` | the one verification implementation. Both modes call it and it depends on neither |
| `methods/` | the RISC Zero guest build for product code; `methods/guest/` is the guest workspace |
| `pull-lib/` | public-mode pull: inline verification inside a consumer program |
| `aggregator-program/` | push mode: the program that verifies and publishes |
| `kanon-idl/` | the RFP-019 price account (a conformance-tested copy until upstream's LEZ 0.4 crate is released; `IDL.md`), and the aggregator's IDL |
| `kanon-idl-cli/` | `kanon-idl`: reads a program's IDL and builds its calls, decodes its state and events; and the tests that hold each IDL to its program |
| `kanon-clock/` | reading LEZ's clock account off chain |
| `kanon-sdk/` | the SDK over both modes |
| `kanon-relayer/` | the headless relayer daemon |
| `kanon-module/` | the relayer as a Logos Core module, with the reads the dashboard uses |
| `kanon-chain/` | the sequencer transport and the signed transaction, shared by the relayer and the CLI |
| `kanon-cli/` | `kanon`: the operator and user command line |
| `kanon-app/` | the Basecamp mini-app dashboard. Not a cargo crate |
| `reference-consumers/` | the two reference consumers, one per mode |
| `kanon-feeds/` | both modes as libraries any LEZ 0.4 program hooks in (U5), and a sample program built on them; `kanon-feeds/README.md` says how |
| `examples/` | runnable examples for the documented developer journeys |
| `traceability/` | the RFP-020 requirement matrix and the check that keeps it true |
| `e2e/` | the end-to-end tests against a standalone sequencer. A workspace of its own, see below |
| `test-gateway/` | `kanon-test-gateway`: a RedStone-shaped gateway serving recent prices signed by public test keys, for demonstrating on a public chain. Test data only. A workspace of its own, see below |
| `ops/` | the monthly operating report's template, which `scripts/monthly-report.py` fills |
| `adr/` | the architecture decision records: why the repository is shaped the way it is |
| `scripts/` | `lez-sequencer.sh` for integration tests, `deploy-aggregator.sh` for a deployment, `audit-bundle.sh` for the audit bundle, `fund-from-bedrock.py` to fund a LEZ account from Bedrock, `fee-ledger.py` and `monthly-report.py` for the fee ledger and the monthly operating report, `lez.py` for the URL and account-id rules those scripts share, and three by-hand captures: the committed vectors, `FEEDS.md`'s roster and round gap, and how old a round is when a gateway first serves it (`capture-round-lag.py`, into `captures/`) |
| `m0/` | M0's measurement harnesses, report and pinned versions. Delivered; a workspace of its own, see below |
| `COSTS.md` | what an update costs, component by component, generated by the tests that assert it |
| `FEEDS.md` | the five feeds F7 names, who signs them, and how often a round lands |
| `TESTNET.md` | the deployments, newest first, and how to check each: today M5 on the public LEZ v0.4.1 testnet, with its test feeds, then the local 0.4 and v0.3.0 deployments, then the v0.2 public-testnet rehearsal |
| `RELAYER.md` | running the daemon: configuration, every code it logs, and what to do about each |
| `IDL.md` | the IDLs of the aggregator and both consumers, in Kanon's LEZ 0.4 format, since SPEL had no 0.4 support while Kanon was ported: what they say, what keeps them true, and the `kanon-idl` CLI |
| `CLI.md` | every `kanon` command, the exit codes they use, and what `--json` promises |
| `CENTRALISATION.md` | what one operator, one key or one data provider controls, and where to check each claim |
| `MANIPULATION-ANALYSIS.md` | the `maxAge` recommendation for both modes, and what signer compromise, replay and roster lag can and cannot do |
| `AUDIT.md` | where an audit starts: the on-chain scope, what must hold and the tests that hold it, the weaknesses already accepted, and the bundle |
| `SECURITY.md` | the security policy: how to report a vulnerability privately, and what this repository does and does not undertake about one |
| `deny.toml` | the licence gate: an allowlist, enforced in CI over every workspace |
| `scaffold.toml` | what the `lgs` toolchain needs to see a project here; the pins are checked against `Cargo.lock` in CI |
| `shell.nix` | dev shell: host Rust toolchain and the build prerequisites |

Which milestone fills which crate is in `TRACEABILITY.md` and in each crate's own doc
comment.

### Workspaces

Seven, plus the guests and the two below the table. Each split is there for a
reason rather than for tidiness, and the reason differs in each case.

| workspace | lockfile | what it is for |
|---|---|---|
| the repository root | `Cargo.lock` | the product crates. Pins move here, as ordinary upgrades |
| `m0/` | `m0/Cargo.lock` | the measurement harnesses. Pins are frozen to the toolchain the published figures were measured on |
| `e2e/` | `e2e/Cargo.lock` | the end-to-end tests, which also link the relayer and the LEZ crates a deployment needs |
| `kanon-chain/` | its own | the sequencer transport: `reqwest` and `lee`, neither reachable from anything Kanon ships on chain |
| `kanon-relayer/` | its own | the daemon. An async runtime and a TLS stack, for the same reason |
| `kanon-cli/` | its own | the command line. Reaches a sequencer through `kanon-chain`, so it inherits that boundary |
| `test-gateway/` | its own | the test gateway. `reqwest` and an async runtime, and `verifier-core`'s `test-fixtures` on a normal edge, none of which anything shipped should resolve against |
| each `*/guest/` | its own | cross-compiles to `riscv32im-risc0-zkvm-elf`, with its own `[patch.crates-io]` |

M0's figures are a property of an exact toolchain, so one shared lockfile would mean
an ordinary product upgrade could move a number in a delivered report, silently, in a
green build. `e2e/` is separate for a different reason: what it needs to talk to a
sequencer was a whole third-party node, which would have doubled the lockfile of
everything that ships and brought git sources the licence gate does not allow a
deliverable (`[M2-19:01]`). Since v0.3 it reaches the chain through `kanon-chain`
instead, but it still links the relayer and the program loader, which nothing
on chain needs. `kanon-chain`, the relayer and the CLI are separate for a third:
reaching a sequencer at all needs an HTTP stack and `lee`, and nothing Kanon puts on
chain can see either. `test-gateway/` reaches a price API rather than a sequencer,
but the reason is the same, and its lockfile still resolves LEZ through
`verifier-core`, so a LEZ pin move updates it too (`traceability/tests/one_lez.rs`
names any lockfile left behind). Two more carry lockfiles for the same reason:
`examples/read-a-price/`, built as an integrator would build it, and
`kanon-module/rust-lib/`, the module's Rust half, which the Logos builder compiles.
Separate lockfiles let each side move on its own terms. The cost is that `cargo test
--workspace` no longer runs everything: `ci.yml` covers the product, `e2e/`, the
three beside it, `test-gateway/` and the two below the table, `guardrails.yml`
covers `m0/`.

The LEZ revision cannot drift between the product and `e2e/`:
`scripts/lez-sequencer.sh` reads it out of every non-`m0` `Cargo.lock` and refuses to
run when they disagree.

### `m0/`

| | |
|---|---|
| `M0-report.pdf` | the report, and the place to start |
| `versions.md` | what to install for the figures to reproduce, and the open version questions |
| `cost-baseline/` | the two primitives on bare RISC Zero, no LEZ dependency at all |
| `lez-probe/` | the same workload inside a real LEZ program, via `lee_core` |

Two harnesses rather than one, deliberately. `cost-baseline/` isolates the primitives
from any framework, which is where the accelerator comparison is made. `lez-probe/`
puts them in a real program, which is what makes the figures comparable to LEZ's
budget. Each README covers its own method in full.

## Reproducing the figures

From this directory, inside `nix-shell` on NixOS:

```sh
cd m0
cargo test --release --locked --workspace              # every published figure, seconds
cargo test --release --locked --workspace -- --ignored # the proving figures, minutes
```

and, from the repository root, the per-component table on product code:

```sh
cargo test --release --locked -p kanon-methods                                # assert
cargo test --release --locked -p kanon-methods -- --nocapture the_cost_table  # regenerate
```

Every number in the report is asserted by exact equality in one of the two guardrail
suites, and both run in CI on x86_64. A guardrail failure is a prompt to
re-measure and re-tag deliberately, not necessarily a defect: cycle counts are a
deterministic function of the guest ELF and its input, so any toolchain or dependency
change is meant to fail there rather than pass quietly.

Guest code cross-compiles to `riscv32im-risc0-zkvm-elf` with RISC Zero's own Rust
toolchain, managed by `rzup` outside Nix. On NixOS that needs
`programs.nix-ld.enable = true`, because rzup ships prebuilt dynamically linked
binaries. `m0/cost-baseline/README.md` has the full setup for both NixOS and
non-NixOS. The rzup toolchain is required even though the guests build in a
container, because `risc0-build` reads its version to compute the guest's rustflags.

### A program is checked by its source

**Building the guests needs a docker daemon with the buildx plugin.** `risc0-build` runs
`docker build --output`, which only BuildKit provides; the legacy builder rejects it with
a message about the flag rather than about the cause, so `build.rs` checks for buildx up
front and says which. They compile inside RISC Zero's builder image, pinned by digest,
and not for isolation: outside a container the guest's image id depends on the
absolute path the repository happens to sit at. Cargo derives `-C metadata` from a
package id whose source id, for a path dependency, is that path, and the hash reaches
the ELF through every mangled symbol name; two checkouts of one commit at two
directories produced three different ids (`[M3-08:02]`).

Since LEZ v0.3 the program's id is its header account, not its image id, so the
addresses no longer depend on the build. The image id still matters: it is what
the header's segment chain hashes to, and so what anyone compares to check that
what is deployed is this source.

```sh
cargo build --release --locked -p kanon-methods   # any directory, same image ids
```

`KANON_GUEST_BUILD=host` builds on the host instead, for architectures the builder image
cannot serve, the way `KANON_SEQUENCER_RUNTIME=host` does for the sequencer. It warns,
and its image ids are path-dependent and must not be published. Cycle figures are the
same either way, so the guardrail suites pass under both.

## CI

Three workflows, split so that a red tick means one thing rather than two.

`guardrails.yml` asks whether the measured cycle counts moved, on x86_64. A failure
there is a prompt to re-measure. It runs two jobs: `cycles` for M0's published figures,
and `product-costs` for the per-component table in `COSTS.md`. M0-11 established that the
figures are architecture independent, across three machines and two architectures, and the
report records it; ARM64 is not a delivery target, so that finding is not re-confirmed on
every push.

`lgs-build.yml` asks whether the Logos toolchain still recognises this repository as a
project. It runs `lgs build` and nothing else, and it is triggered by pushes that touch a
manifest, the lockfile or `scaffold.toml` rather than by every push: layout compatibility
can only break when one of those changes, and `lgs build` first builds LEZ's sequencer,
wallet and SPEL from source, none of which it then uses. `adr/0028` has the reasoning.

`ci.yml` is everything else, and a failure there means the code is wrong:

| job | what it gates |
|---|---|
| `lint` | `cargo fmt` and `cargo clippy -D warnings` over the whole workspace |
| `build-test` | the product crates build and their tests pass, `kanon-methods` excepted: its tests need real guest ELFs, so `guardrails.yml` runs them |
| `no-std` | `verifier-core`, `pull-lib` and `kanon-clock` build for `riscv32im-unknown-none-elf` |
| `guest` | product code cross-compiles to a real guest ELF with the pinned rzup toolchain |
| `licenses` | `cargo deny`, on the product workspace, `m0/`, `e2e/`, and each of the six guest workspaces |
| `traceability` | every requirement has a row, and every row's evidence exists |
| `pull-independence` | nothing a pull consumer builds can reach an aggregator crate |
| `sequencer` | a standalone LEZ sequencer comes up from a prebuilt image, and both modes, the relayer and the CLI run across it (`e2e/`) |
| `module` | the relayer loads, runs and unloads as a Logos Core module in a headless host |
| `mini-app` | the dashboard's tests, and the app in the builder's host and in Basecamp |

`build-test` is the one job whose inputs are not fixed. `verifier-core/src/properties.rs`
generates them: the threshold, the payload framing and the scale conversion are claims
about every input rather than about a case, and a fresh seed per run is where the value
is (ADR 21). A failing case is written to `verifier-core/proptest-regressions/` and
committed, so it becomes a permanent test rather than a seed nobody can reproduce.

```sh
cargo test --release -p verifier-core properties           # half a second
PROPTEST_CASES=20000 cargo test --release -p verifier-core properties  # a soak, ~40s
```

## Licensing

Dual MIT and Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`), with third-party
components and the RedStone boundary recorded in `NOTICE`. Both licences
disclaim warranty, and *Status and disclaimer* above says what that means for a
deployment: the code is unaudited and is not for production use.

RFP-020's open-source requirement makes this a constraint rather than a preference,
so it is enforced rather than asserted: `deny.toml` is an allowlist and
`cargo deny check licenses` runs in CI over the product workspace, `m0/`, `e2e/` and
every guest workspace, transitive dependencies included. A licence that is not on the list fails
the build, which is the intended behaviour. BUSL-1.1 and the GPL family are
denied, which is also what enforces the RedStone boundary, since the RedStone
Rust SDK sits in a monorepo alongside BUSL packages.

Every exception is per-crate and commented in `deny.toml`. All of them are RISC Zero
host or build-time crates reached through LEZ's own SDK; none is reachable from a
guest. The LGPL ones are confined to the measurement workspace's proving path and are
absent from the product lockfile, and they remain an open question with the client rather
than a chosen position. See *Open: the LGPL-3.0 dependency* in `m0/versions.md`.

```sh
cargo deny check licenses bans sources
```

## Requirement traceability

`TRACEABILITY.md` maps every RFP-020 requirement to the tasks that implement it and
the evidence that verifies it. It is generated, and the generator is not the point:

```sh
cargo test -p traceability                                  # the gate
cargo run -p traceability --bin render-traceability         # regenerate the document
```

The check fails if a requirement has no row, if a row names a test function, CI job or
document that does not exist, or if the rendered file has drifted from its sources. A
row cannot claim `verified` on the strength of a document alone. That is what makes
Supportability 3 (at least one test per hard requirement) a fact about the repository
rather than a claim in a table.

## Integration tests against a LEZ sequencer

RFP-020 Supportability 2 asks for end-to-end tests against a LEZ sequencer in
standalone mode, in CI. `scripts/lez-sequencer.sh` is that sequencer:

```sh
scripts/lez-sequencer.sh pin      # the LEZ revision the product resolves
scripts/lez-sequencer.sh build    # clone it and build sequencer_service (minutes, cached)
scripts/lez-sequencer.sh fetch    # or pull a prebuilt one, which is what CI does
scripts/lez-sequencer.sh start    # bedrock and the sequencer, both in docker; prints the RPC URL
scripts/lez-sequencer.sh smoke    # assert it serves RPC and is producing blocks
scripts/lez-sequencer.sh stop
```

Needs a docker daemon with the compose plugin, plus git and curl; `nix-shell` covers
everything but docker itself. `start` needs a checkout either way, because Bedrock's
compose file is LEZ's own and is read from the host — so `fetch` or `build` comes first.

Both services run as containers (ADR 34). The sequencer's uses `--network host`, which
is what lets LEZ's committed debug config be used exactly as it ships: its
`bedrock_config.node_url` is `http://localhost:18080`, and on a bridge network
`localhost` would be the container itself. That is free on linux. On Docker Desktop it
needs 4.34 or later with host networking switched on in *Settings → Resources →
Network*, which is off by default — supported, but untested here.

On a host the published image cannot serve at all — NixOS, a non-x86_64 machine — run
the binary directly instead:

```sh
scripts/lez-sequencer.sh build
KANON_SEQUENCER_RUNTIME=host scripts/lez-sequencer.sh start
```

The tests that use it live in `e2e/`, which is a workspace of its own (see
*Workspaces*). With a sequencer running:

```sh
cargo build --manifest-path kanon-cli/Cargo.toml     # the CLI half drives the binary
KANON_GENESIS_ADMIN=b06417dec9d648a26929fe8f2785f6de8284f3ad2df02808ccfc816c26c41324 \
KANON_PULL_GENESIS_AUTHORITY=ef5802a1211efdae4415bd31b61e22b95494ce4a8cbd63ee8f9a8d773d91a5be \
KANON_BIN=$PWD/kanon-cli/target/debug/kanon \
  cargo test --manifest-path e2e/Cargo.toml
```

`KANON_GENESIS_ADMIN` is required rather than convenient. The guest compiles its
genesis authority in, a build carrying none cannot be initialised by anyone
(`[M2-06:01]`), and the value above is the account id of the fixed test key the
test signs with -- it derives that id and refuses to run if the two disagree.
`KANON_PULL_GENESIS_AUTHORITY` is the same for the pull reference consumer, and
`KANON_BIN` the CLI the test drives; the test refuses to skip without it.

`KANON_SEQUENCER_PORT` overrides the port if `start` chose another one.

These tests fail rather than skip when nothing is listening, because a skipped
end-to-end test reports the same green as a passing one. They assert account state
read back from the chain and never the result of `sendTransaction`: that call
answers `Ok` for a transaction that was accepted and never executed, and the
reason appears only in `scripts/lez-sequencer.sh logs`.

CI does not build LEZ. A cold build ran past 90 minutes on a standard runner, and
because a timeout cancels the job before `actions/cache` saves, the cache could never
warm up: every run was cold and every run was killed. So the sequencer is treated the
way Bedrock already is, as an image to pull. `lez-sequencer-image.yml` builds it once
per LEZ revision and image format and publishes
`ghcr.io/equilibriumco/kanon-lez-sequencer:<rev>-f<format>` (`scripts/lez-sequencer.sh
tag`); `start` runs that image, and `fetch` unpacks it into the layout `build` would have
produced for the host runtime. The image carries both sequencers and LEZ's indexer, so
`KANON_SEQUENCER_MODE=indexed` runs Bedrock, a sequencer settling to it and the indexer
the aggregator's events are read back from. **Run that workflow after a pin bump** — CI
fails naming it rather than starting an hour-long build.

The revision is read from the product lockfiles, so the sequencer is always built from
the same LEZ commit the product's `lee_core` resolves to. `m0/` is skipped on purpose:
it pins the LEZ its published figures were measured against, which is no longer the one
the product tracks. That is deliberate, and it is why the sequencer
here is not `lgs test-node`: `lgs` pins its own LEZ version, and at the revision this
repository is built against `test-node` will not start one. That is a limit of
`test-node` alone -- `lgs build` runs green in CI, see `lgs-build.yml` and `adr/0028`. The script's header
and `m0/versions.md` have the details.
