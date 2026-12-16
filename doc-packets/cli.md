# [Journey] Operate a Kanon RedStone price feed on LEZ with the `kanon` CLI and the relayer

<!--
Doc packet for logos-co/logos-docs, `resources/templates/doc-packet.md`
(M5-05, RFP-020 Supportability 6). Filed there as an issue labelled
`type:journey`; this copy is the source, kept beside the code it describes.

Every output block below was captured on 2026-10-22 against a local LEZ 0.4
sequencer (`dev` at `f6afdd28`, standalone, run as a host process), with the
CLI and relayer built from the commit under *Scope*. Hashes, nonces, blocks and
the program id are that run's; prices are RedStone's live ones at the time.
The commands, and the account ids a key signs as, are LEZ v0.4.1's: it changed
how an account derives from its key and how the wallet imports one, and
`scripts/deploy-aggregator.sh` ran this deployment on a local v0.4.1 sequencer
on 2026-12-01. The guest was
built outside the container (`KANON_GUEST_BUILD=host`), which changes only its
image id, and that appears nowhere below; step 2's command is the documented
build.

`kanon-cli/tests/operator_doc.rs` holds every `kanon` invocation here to the
binary, and the exit codes to `CLI.md`.
-->

## Minimum required information

### 1. Outcome and purpose

- **What the user achieves:** a RedStone price feed (BTC/USD here) registered on
  a LEZ chain under an admin they control, published from RedStone's own signed
  packages, and kept fresh by a relayer daemon.
- **Why it matters:** this is the push mode of Kanon, RFP-020's RedStone
  adaptor: once a feed publishes, any LEZ program can read a verified price from
  one account without verifying signatures itself.
- **Key components:**
  - **The aggregator program** verifies RedStone packages against the feed's
    registered signers and threshold, and publishes the median into an RFP-019
    price account.
  - **`kanon`**, the CLI, is the operator's and the admin's tool: it
    establishes the admin, registers, pauses, rotates and retires feeds,
    submits by hand, reads prices, and dry-runs a payload without spending.
  - **`kanon-relayer`**, the daemon, fetches RedStone's gateways on a heartbeat
    and a deviation trigger, and submits.
  - **LEZ's `wallet`** deploys the program through `program_loader`. Kanon has
    no deploy command of its own.
  - **RedStone's gateways** serve the signed packages; their signers are what a
    feed registers.
  - **Two watches** that a scheduler runs and alerts on: `kanon freshness`,
    whether each feed's price is inside its window, read from the chain alone,
    and `kanon roster`, whether the signers a gateway serves are the feed's
    roster.
  - **The operator scripts**: `fund-from-bedrock.py` funds an account, since
    LEZ's testnets have had no faucet; `fee-ledger.py` records what relaying
    costs; and `monthly-report.py` fills the monthly operating report from both
    watches and the ledger.

### 2. Scope

- **Repositories:**
  - `https://github.com/equilibriumco/kanon` at `aedf72bf5ee6`.
  - `https://github.com/logos-blockchain/logos-execution-zone` at `v0.4.1`
    (`34782113`), for the sequencer and the wallet.
- **Runtime target:** local (a standalone LEZ v0.4.1 sequencer). Against the
  public v0.4.1 testnet, where Kanon is deployed since 2026-12-02, step 2 is
  skipped and the program id comes from `TESTNET.md`.
- **Prerequisites:**
  - Linux x86_64. Docker with the compose and buildx plugins. Without Docker,
    `KANON_SEQUENCER_RUNTIME=host` runs the sequencer as a host process after
    `scripts/lez-sequencer.sh build`.
  - RISC Zero's toolchain at **3.1.0**, installed with `rzup`: cargo-risczero
    and r0vm 3.1.0, guest Rust 1.97.0. That is what the product's guests pin
    (`risc0-zkvm = "=3.1.0"`, LEZ v0.4.1's floor) and what CI installs
    (`.github/actions/risc0-toolchain`).
  - A stable Rust for the host. Its version does not affect the build.
  - git, curl, python3.
  - Disk: LEZ's checkout and build came to 6.4 GB on the machine this was
    captured on. Kanon's own build directories grow to tens of GB across its
    workspaces in debug and release; budget accordingly.
  - Outbound HTTPS to `oracle-gateway.a.redstone.finance`, and a RedStone API key
    for it in a file of its own (`chmod 600`): RedStone's gateways answer 403
    without one. Request it through the form in RedStone's pull-model
    documentation; RedStone sends the gateway URL with it (`FEEDS.md`,
    *Gateways*).

### 3. Happy path

From a clean checkout of this repository.

**1. A local LEZ sequencer, and LEZ's wallet.**

```sh
scripts/lez-sequencer.sh fetch     # or `build`; checks out LEZ at the pinned revision
scripts/lez-sequencer.sh start     # the sequencer, standalone; prints the RPC URL
LEZ=$(scripts/lez-sequencer.sh checkout)
(cd $LEZ && cargo build --release -p wallet)
```

```
[lez-sequencer] sequencer up at http://127.0.0.1:3055
```

**2. Build and deploy the aggregator.** The guest compiles in its genesis
authority, the one key that may establish the admin. Here that is the fixed
test key `11…11`, whose account is `b064…1324`; use your own.

```sh
KANON_GENESIS_ADMIN=b06417dec9d648a26929fe8f2785f6de8284f3ad2df02808ccfc816c26c41324 \
  cargo build --release --locked -p kanon-methods
# -> target/riscv-guest/kanon-methods/kanon-guest/riscv32im-risc0-zkvm-elf/docker/aggregator.bin
```

The wallet needs a home pointing at the sequencer, a funded account to pay, and
fresh accounts for the program header and its segments. On a local chain the
funded account is LEZ's debug-genesis key; on testnet it is one you have funded.
LEZ 0.4's wallet names one sequencer, and reads its password from
`LEE_WALLET_PASSWORD`:

```sh
export LEE_WALLET_HOME_DIR=$PWD/wallet-home && mkdir -p $LEE_WALLET_HOME_DIR
echo '{"sequencer":{"sequencer_addr":"http://127.0.0.1:3055"},"seq_poll_timeout":"30s","seq_tx_poll_max_blocks":15,"seq_poll_max_retries":10,"seq_block_poll_max_amount":100}' \
  > $LEE_WALLET_HOME_DIR/wallet_config.json
export LEE_WALLET_PASSWORD=<a password>
WALLET=$LEZ/target/release/wallet
$WALLET check-health
$WALLET account import public --secret <the funded key, hex>
$WALLET account import public --secret 1111111111111111111111111111111111111111111111111111111111111111
for l in header seg1 seg2 seg3 seg4 seg5; do $WALLET account new public --label kanon-$l; done
$WALLET program-loader deploy --elf aggregator.bin --header kanon-header \
  --segments kanon-seg1 kanon-seg2 kanon-seg3 kanon-seg4 kanon-seg5 \
  --payer <the funded account>     # --elf: the path step 2's build printed
```

```
✅All looks good!
Imported public account Public/7VDm7YRPvimbZgCzuFqCGf6RwPsTV3XY5W9DzT71oain
Imported public account Public/CsZH7SmHGso4iYFhcejYuYSPHGpUSFtGJg6R89CDTA43
...
Transaction is included in block 17
Program deployed. Header account id: 7iQrWbBTrhgsk9mE3XNuMWkSFZreQ2LvbDTSLKKKvbaP
```

The deploy took three minutes and six transactions here, and prints every
transaction in full: a megabyte of bytecode. The header account is the program
id. `kanon` takes it in hex: `7iQr…vbaP` is `63c1e7f6…f9e600`.

Fund the admin, which pays for everything from here:

```sh
$WALLET auth-transfer send --from <the funded account> \
  --to Public/CsZH7SmHGso4iYFhcejYuYSPHGpUSFtGJg6R89CDTA43 --amount 100000000000
```

```
Transaction is included in block 19
```

**3. Establish the admin.**

```sh
export KANON_SEQUENCER_URL=http://127.0.0.1:3055
export KANON_PROGRAM_ID=63c1e7f6b55e8c1d37c1ec088c73ffe49b1306d732a601f3a3f8dff7d9f9e600
export KANON_KEY_FILE=$PWD/admin.key      # 64 hex characters, chmod 600
kanon init
```

```
established
signer     b06417dec9d648a26929fe8f2785f6de8284f3ad2df02808ccfc816c26c41324
nonce      0
hash       47d7fef9b362a9ee7112dfbe79b0475382f91ff77e91bf1b68ca6e31f3c512e6

Queued, not executed. `kanon query` after the next block to see the effect.
```

Every writing command ends that way: the hash means queued. Running `init`
again after the next block is a check that it took. It is refused before
anything is sent, naming the admin:

```
$ kanon init
kanon: this deployment's authority is already established (admin b06417dec9d648a26929fe8f2785f6de8284f3ad2df02808ccfc816c26c41324); `init` runs once
```

**4. Register BTC** with RedStone's five signers on `redstone-primary-prod`,
three of five, with a fifteen-minute window. The asset ids are LEZ account ids
naming the two assets; here, `BTC` and `USD` padded to 32 bytes.

```sh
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

```
feed       BTC (5 signers, threshold 3)
registered
signer     b06417dec9d648a26929fe8f2785f6de8284f3ad2df02808ccfc816c26c41324
nonce      1
hash       91998fe3d3d2f5fb72572b6d7fd683287a3aa653e1f75cd243c793c345670752

Queued, not executed. `kanon query` after the next block to see the effect.
```

**5. Push a price by hand**, from RedStone's live gateway:

```sh
kanon submit BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file ~/.config/kanon/redstone.key
```

```
feed       BTC (5 packages, 8 decimals as registered)
submitted
signer     b06417dec9d648a26929fe8f2785f6de8284f3ad2df02808ccfc816c26c41324
nonce      2
hash       c12d30dbb221b05fa7da859c376d5c8180ceaffd132b44c95f479e8676873ce0

Queued, not executed. `kanon query` after the next block to see the effect.
```

**6. Read it back** after the next block:

```sh
kanon query BTC
```

```
feed       BTC
account    d53bcba6a98c1abe57b7f6d3291634ba18a658b9fc4d2cc06120ee5a46a4d54e
price      81823.36568574 (8 decimals)
           81823.365685739999999999 (exact)
           1509374686054393826967895 (Q64.64)
observed   1792662980000 ms
```

**7. Check a payload without spending anything.** `dry-run` verifies what the
gateway serves now against the feed as registered, and answers as a submission
would, without sending one:

```sh
kanon dry-run BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file ~/.config/kanon/redstone.key
```

```
feed       BTC
verified   yes
price      81830.0684372
           81830.068437199999999999 (exact)
           1509498329995166130012605 (Q64.64)
observed   1792663000000 ms
signers    5 of 5 authorised, threshold 3
```

**8. Keep it fresh with the relayer.** A configuration naming the chain, the
feed, a heartbeat and the signing key (`kanon-relayer/relayer.example.toml` is
the documented one):

```toml
[data_service]
name = "redstone-primary-prod"
gateways = [
  { url = "https://oracle-gateway.a.redstone.finance", api_key_file = "/etc/kanon/redstone-gateway-1.key" },
  { url = "https://oracle-gateway.a.redstone.finance", api_key_file = "/etc/kanon/redstone-gateway-2.key" },
]

[chain]
sequencer_url = "http://127.0.0.1:3055"
program_id = "63c1e7f6b55e8c1d37c1ec088c73ffe49b1306d732a601f3a3f8dff7d9f9e600"

[triggers]
heartbeat_ms = 120000
deviation_bps = 50

[[feed]]
id = "BTC"

[signer]
key_file = "/path/to/admin.key"
```

```sh
cargo build --release --manifest-path kanon-relayer/Cargo.toml
kanon-relayer/target/release/kanon-relayer relayer.toml     # Ctrl-C to stop
```

```
WARN kanon_relayer::wallet: wallet monitoring is off: no [wallet] thresholds are configured. Every submission pays its fee from the signing key, and nothing will warn before that balance runs out and submissions stop reason="no_wallet_thresholds"
INFO kanon_relayer: relayer started data_service=redstone-primary-prod gateways=2 feeds=1 heartbeat_ms=120000 deviation_bps=50
INFO kanon_relayer: holding feed=BTC decision="hold"
INFO kanon_relayer: holding feed=BTC decision="hold"
INFO kanon_relayer: submission accepted into the mempool; whether it executed is the next round's read feed=BTC decision="heartbeat" packages=5 nonce=3 hash=3859009b9b0c3150e958cf13015e0e88c33c1dc46da84ee60418164952e56106
INFO kanon_relayer: holding feed=BTC decision="hold"
INFO kanon_relayer: stop requested signal="SIGINT"
INFO kanon_relayer: shutdown requested, stopping ticks=4
INFO kanon_relayer: relayer stopped ticks=4 stopped_on_request=true signal_registered=true failures=0
```

The price step 5 published was under two minutes old, so the relayer held
until the heartbeat came due, submitted, and held again.

**9. Pause and resume a feed** without changing what it means:

```sh
kanon pause BTC
kanon unpause BTC
```

```
feed       BTC
paused
signer     b06417dec9d648a26929fe8f2785f6de8284f3ad2df02808ccfc816c26c41324
nonce      4
hash       60292b3e544b6febe87c849e7ba5ad0a16d2e76d74d993f91a4a4f3fd67a06de

Queued, not executed. `kanon query` after the next block to see the effect.

feed       BTC
unpaused
signer     b06417dec9d648a26929fe8f2785f6de8284f3ad2df02808ccfc816c26c41324
nonce      5
hash       e176de4e0c128bfbd87c40197fc07d1c0d0b8ff3c7899a141733334278ad03c2

Queued, not executed. `kanon query` after the next block to see the effect.
```

Each refuses a lever already where it was asked to go. `kanon pause` on a
paused feed exits 2 before signing anything:

```
$ kanon pause BTC
kanon: BTC is already paused
```

**10. Watch it.** Two read-only checks a scheduler runs and alerts on. Neither
needs a key.

```sh
kanon freshness BTC
kanon roster BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file ~/.config/kanon/redstone.key
```

```
BTC    fresh           age 100.7 s, 799.2 s of its 900.0 s window left

feed       BTC
roster     5 signers, threshold 3
rounds     3 watched, the newest 10.1 s old when fetched
on roster  at least 5 per round
strangers  none
silent     none
```

`kanon freshness` judges the published price against the feed's registered
window on the chain's own clock, so it reports a dead relayer as well as a live
one. It prints each feed's age and the time it has left, and exits 0 when every
feed is fresh, or 7 when one is going stale, stale, or never published. Run it
every minute.

`kanon roster` watches a few rounds on one gateway and compares the signers it
recovers with the feed's roster. It exits 6 if the gateway serves a signer the
roster lacks (*strangers*: RedStone added one), or a roster signer is absent
from every round (*silent*: a signer down, or removed upstream, whose key still
votes here). Run it against each gateway the relayer uses, every quarter of an
hour. `RUNBOOK.md` says what to do when either fires.

### 4. Verification

- **Success command:** `kanon query BTC`
- **Expected result:** exit 0, a `price` line at the feed's decimals, and an
  `observed` timestamp within the feed's `max-age-ms` of now. Exit 3 means the
  feed is registered and nothing has published yet.
- **Or, as a monitor would:** `kanon freshness BTC` exits 0 with the feed
  `fresh`.

---

## Additional information (improves doc quality)

### 5. Configuration

| name | where | purpose | example |
| --- | --- | --- | --- |
| `KANON_SEQUENCER_URL` | `kanon` | the sequencer's JSON-RPC; https, or http on loopback only | `http://127.0.0.1:3055` |
| `KANON_PROGRAM_ID` | `kanon` | the aggregator's program id: its header account, hex | `63c1e7f6…f9e600` |
| `KANON_KEY_FILE` | `kanon` | the signing key, 64 hex, readable by its owner only | `./admin.key` |
| `KANON_GAS_LIMIT` | `kanon` | overrides the gas a command declares | unset |
| `KANON_SEQUENCER_RUNTIME` | `scripts/lez-sequencer.sh` | `container` (default) runs the sequencer from its image; `host` runs it as a host process, where there is no Docker, after `build` | `host` |
| `KANON_SEQUENCER_MODE` | `scripts/lez-sequencer.sh` | `standalone` (default): the sequencer alone; `indexed`: with LEZ's single-node Bedrock and indexer, for reading events back | `standalone` |
| `KANON_GENESIS_ADMIN` | the guest build | the account id that may run `kanon init` | `b064…1324` |
| `LEE_WALLET_HOME_DIR` | LEZ `wallet` | the wallet's config and keys | `./wallet-home` |
| `LEE_WALLET_PASSWORD` | LEZ `wallet` | the password its key store is encrypted with; read from here or a TTY | |
| `[chain]`, `[triggers]`, `[[feed]]`, `[signer]` | `relayer.toml` | as in step 8; `RELAYER.md` documents every key | |
| `KANON_GATEWAY` | `kanon roster`, `submit`, `dry-run` | the RedStone gateway to fetch | `https://oracle-gateway.a.redstone.finance` |
| `KANON_GATEWAY_KEY_FILE` | `kanon roster`, `submit`, `dry-run`, `read-a-price` | the file holding that gateway's API key, `chmod 600` | `~/.config/kanon/redstone.key` |
| `KANON_LEDGER` | `fee-ledger.py` | the fee ledger file | `~/.local/share/kanon/ledger.jsonl` |

Ports: the sequencer's RPC on 3055; with `KANON_SEQUENCER_MODE=indexed`, Bedrock
on 18080 and LEZ's indexer on 8779. Exit codes, the same for
every `kanon` command: 0 done, 1 the chain or network (retry), 2 the arguments
or key (do not retry), 3 nothing there, 4 a bug in `kanon`, 5 a dry run that
verified to "no", 6 a roster watch that found drift, 7 a freshness check that
found a feed not fresh (`CLI.md`). A scheduler alerts on 6 and 7, and retries
on 1.

### 6. Known issues and troubleshooting

1. **A command printed a hash and nothing changed.** The hash means the
   transaction was queued, not that it executed. A refused one is still
   included and charged what it ran; the reason is the `kanon:<code>` line in
   the sequencer's log (`scripts/lez-sequencer.sh logs`). One that landed
   after its round went stale is not a refusal: LEZ reports it outside its
   validity window and charges the whole declared limit (`COSTS.md`). The codes are defined
   beside each refusal in `aggregator-program/src/`; `kanon dry-run` reports
   the same ones for a payload.
2. **`kanon init` is refused on chain with 806.** The signing key is not the
   genesis key the deployed guest was built with (`KANON_GENESIS_ADMIN`).
   Rebuild with the right one and deploy again.
3. **`wallet program-loader deploy` refuses the segment count.** It needs one
   segment account per 96 KiB of the program, and says how many when it is
   wrong.
4. **On the testnet, an account has nothing to pay with.** LEZ's testnets
   have had no faucet. Mine on a Bedrock node, then deposit into the LEZ channel with
   `scripts/fund-from-bedrock.py`; one Bedrock unit becomes one LEZ base unit
   (`RUNBOOK.md`, *Fund the relayer*).
5. **`kanon freshness` exits 7.** In order: is the relayer running, is its
   wallet funded, is the feed paused, does the gateway still serve it
   (`RUNBOOK.md`, *A feed is stale*).
6. **`kanon roster` exits 6.** Strangers are harmless meanwhile: the relayer
   leaves their packages out. A signer silent watch after watch is the one to
   act on: confirm with RedStone and rotate it out (*A roster has drifted*). A
   non-zero `dropped` beside a silent signer may be a scale or format problem
   rather than a removal.

Out of scope for this release: relaying RedStone's prices on the public testnet.
Kanon is deployed there since 2026-12-02 (`TESTNET.md`), and the relayer runs once
a RedStone API key is arranged. The IDL-driven CLI, `kanon-idl`, builds any call from the program's
IDL without signing it; `IDL.md` documents it. A service
that signs with more than twelve is served by registering twelve of them:
`submit` sends only the roster's packages.

### 7. Additional context

- **Existing docs or specs:** `README.md` (*Using Kanon*), `CLI.md`,
  `RELAYER.md`, `RUNBOOK.md` (routine operations, monitoring and incidents),
  `FEEDS.md`, `COSTS.md`, `CENTRALISATION.md`, and
  `ops/monthly-operating-report.md`.
- **Hardware requirements:** the relayer is light -- one 1.8 MB gateway fetch
  per poll. Building LEZ and the guests is what needs the disk above.
- **Estimated time to complete:** about 15 minutes once the builds are done, of
  which the deploy is three. A cold LEZ build adds most of an hour.
- **Security notes:**
  - The admin key controls every feed; keep it apart from the program header's
    key, which can replace the program until the header is frozen
    (`CENTRALISATION.md`).
  - `kanon revoke --permanently` cannot be undone: nobody can administer the
    deployment afterwards.
  - The `11…11` key in this packet is published in the repository: use it on a
    local chain only.
  - Key files must be `chmod 600`; both tools refuse anything wider.
