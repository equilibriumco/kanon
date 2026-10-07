# [Journey] Operate a Kanon RedStone price feed on LEZ with the `kanon` CLI and the relayer

<!--
Doc packet for logos-co/logos-docs, `resources/templates/doc-packet.md`
(M5-05, RFP-020 Supportability 6). Filed there as an issue labelled
`type:journey`; this copy is the source, kept beside the code it describes.

Every output block below was captured on 2026-10-01 against a local LEZ v0.3
sequencer, with the CLI and relayer built from this branch. Hashes, nonces and
account ids are that run's; prices are RedStone's live ones at the time.

The repository commit under *Scope* is the code the commands were checked
against (`kanon-cli/tests/operator_doc.rs` holds them to the binary); the
outputs were captured on its ancestors the same day.

Step 10 and the operating notes after it were added on 2026-10-07, for
commands written after that capture. Their results are described in prose, not
captured, until the next capture against a deployed feed.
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
    LEZ v0.3 has no faucet; `fee-ledger.py` records what relaying costs; and
    `monthly-report.py` fills the monthly operating report from both watches
    and the ledger.

### 2. Scope

- **Repositories:**
  - `https://github.com/equilibriumco/logos-kanon-dev` at `70478204aeb7` -- **private
    today**: the docs team needs access, or this packet waits for the public
    delivery repository.
  - `https://github.com/logos-blockchain/logos-execution-zone` at `v0.3.0`
    (`db66590`), for the sequencer and the wallet.
- **Runtime target:** local (a standalone LEZ v0.3 sequencer). The testnet v0.3
  deployment is not done yet; when it is, step 2 is skipped and the program id
  comes from `TESTNET.md`.
- **Prerequisites:**
  - Linux x86_64. Docker with the compose and buildx plugins.
  - RISC Zero's toolchain at **3.0.5**, installed with `rzup`: cargo-risczero
    and r0vm 3.0.5, guest Rust 1.97.0. That is what the product's guests pin
    (`risc0-zkvm = "=3.0.5"`) and what CI installs
    (`.github/actions/risc0-toolchain`).
  - A stable Rust for the host. Its version does not affect the build.
  - git, curl, python3.
  - Disk: LEZ's checkout and build came to 6.4 GB on the machine this was
    captured on. Kanon's own build directories grow to tens of GB across its
    workspaces in debug and release; budget accordingly.
  - Outbound HTTPS to `oracle-gateway-1.a.redstone.finance`.

### 3. Happy path

From a clean checkout of this repository.

**1. A local LEZ sequencer, and LEZ's wallet.**

```sh
scripts/lez-sequencer.sh fetch     # or `build`; checks out LEZ at the pinned revision
scripts/lez-sequencer.sh start     # Bedrock and the sequencer; prints the RPC URL
LEZ=~/.cache/kanon-lez/db66590ab821a4e142c211017a3866d007f6fa77
(cd $LEZ && cargo build --release -p wallet)
```

```
[lez-sequencer] bedrock up on :18080, producing blocks
[lez-sequencer] sequencer up at http://127.0.0.1:3055
```

**2. Build and deploy the aggregator.** The guest compiles in its genesis
authority, the one key that may establish the admin. Here that is the fixed
test key `11…11`, whose account is `5b0e…b392`; use your own.

```sh
KANON_GENESIS_ADMIN=5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392 \
  cargo build --release --locked -p kanon-methods
# -> target/riscv-guest/kanon-methods/kanon-guest/riscv32im-risc0-zkvm-elf/docker/aggregator.bin
```

The wallet needs a home pointing at the sequencer, a funded account to pay, and
fresh accounts for the program header and its segments. On a local chain the
funded account is a debug-genesis key; on testnet it is one you have funded.

```sh
export LEE_WALLET_HOME_DIR=$PWD/wallet-home && mkdir -p $LEE_WALLET_HOME_DIR
sed 's#127.0.0.1:3040#127.0.0.1:3055#' $LEZ/lez/wallet/configs/debug/wallet_config.json \
  > $LEE_WALLET_HOME_DIR/wallet_config.json
WALLET=$LEZ/target/release/wallet
echo "<a password>" | $WALLET check-health
$WALLET account import public --private-key <the funded key, hex>
$WALLET account import public --private-key 1111111111111111111111111111111111111111111111111111111111111111
for l in header seg1 seg2 seg3 seg4 seg5; do $WALLET account new public --label kanon-$l; done
$WALLET program-loader deploy --elf aggregator.bin --header kanon-header \
  --segments kanon-seg1 kanon-seg2 kanon-seg3 kanon-seg4 kanon-seg5 \
  --payer <the funded account>     # --elf: the path step 2's build printed
```

```
Imported public account Public/6iArKUXxhUJqS7kCaPNhwMWt3ro71PDyBj7jwAyE2VQV
Imported public account Public/78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG5
...
Transaction is included in block 22
Program deployed. Header account id: D9bVoyvuko6fw2PzapSiipNCdwsDWDmkDBQ7dhRApdZp
```

The deploy took three minutes and several blocks here, and prints every
transaction in full: a megabyte of bytecode. The header account is the program
id. `kanon` takes it in hex: `D9bV…dZp` is `b47fe529…d29267`.

Fund the admin, which pays for everything from here:

```sh
$WALLET auth-transfer send --from <the funded account> \
  --to Public/78Skt7EQTvVwfWVYnA1XMjghv3aUR1V5wgQAfVLKJZG5 --amount 100000000000
```

```
Transaction is included in block 26
```

**3. Establish the admin.**

```sh
export KANON_SEQUENCER_URL=http://127.0.0.1:3055
export KANON_PROGRAM_ID=b47fe5292f5684d3808dcd9729d8fc439a4061be3b41571f0c7b3e6c31d29267
export KANON_KEY_FILE=$PWD/admin.key      # 64 hex characters, chmod 600
kanon init
```

```
established
signer     5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392
nonce      0
hash       e1ab5f801158b05b791a8da60e59ce31734a4db26e61a75077df6d7db1104d53

Queued, not executed. `kanon query` after the next block to see the effect.
```

Every writing command ends that way: the hash means queued. Running `init`
again after the next block is a check that it took. It is refused before
anything is sent, naming the admin:

```
$ kanon init
kanon: this deployment's authority is already established (admin 5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392); `init` runs once
```

**4. Register BTC** with RedStone's five signers on `redstone-primary-prod`,
three of five, with a fifteen-minute window. The asset ids are LEZ account ids
naming the two assets; here, `BTC` and `USD` padded to 32 bytes. (The capture
below ran with `--max-age-ms 180000`; the default has since moved to 900000,
so the relayer's fourteen-minute heartbeat fits inside it. Nothing in the
output depends on it.)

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
signer     5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392
nonce      1
hash       2b80c74199f1a459d5b0852d6854645a0c9f3c286a4614437930892370315db2
```

**5. Push a price by hand**, from RedStone's live gateway:

```sh
kanon submit BTC --gateway https://oracle-gateway-1.a.redstone.finance
```

```
feed       BTC (5 packages, 8 decimals as registered)
submitted
signer     5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392
nonce      2
hash       415977cf3f3a334ba03ddc6ace2f5944f0c1725336f7fb0fa5c221a63e961296
```

**6. Read it back** after the next block:

```sh
kanon query BTC
```

```
feed       BTC
account    9a3e665be4e9d90485d20bbcf41535a7e0e087c3ae8fe7173012e553bc892b99
price      83743.42877503 (8 decimals)
           83743.428775029999999999 (exact)
           1544793598467902588113893 (Q64.64)
observed   1790850770000 ms
```

**7. Check a payload without spending anything.** `dry-run` verifies what the
gateway serves now against the feed as registered, and answers as a submission
would, without sending one:

```sh
kanon dry-run BTC --gateway https://oracle-gateway-1.a.redstone.finance
```

```
feed       BTC
verified   yes
price      83742.16883832
           83742.168838319999999999 (exact)
           1544770356737864146503934 (Q64.64)
observed   1790850810000 ms
signers    5 of 5 authorised, threshold 3
```

**8. Keep it fresh with the relayer.** A configuration naming the chain, the
feed, a heartbeat and the signing key (`kanon-relayer/relayer.example.toml` is
the documented one):

```toml
[data_service]
name = "redstone-primary-prod"
gateways = [
  "https://oracle-gateway-1.a.redstone.finance",
  "https://oracle-gateway-2.a.redstone.finance",
]

[chain]
sequencer_url = "http://127.0.0.1:3055"
program_id = "b47fe5292f5684d3808dcd9729d8fc439a4061be3b41571f0c7b3e6c31d29267"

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
INFO kanon_relayer: submission accepted into the mempool; whether it executed is the next round's read feed=BTC decision="heartbeat" packages=5 nonce=28 hash=bdb188b72800b81b370d4e3e3f7b85971ee62066bac857b29829ae093c901ac2
INFO kanon_relayer: holding feed=BTC decision="hold"
INFO kanon_relayer: stop requested signal="SIGINT"
INFO kanon_relayer: relayer stopped ticks=2 stopped_on_request=true signal_registered=true failures=0
```

**9. Pause and resume a feed** without changing what it means:

```sh
kanon pause BTC
kanon unpause BTC
```

```
feed       BTC
paused
signer     5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392
nonce      3
hash       cfbf6b3b4d1c9c1368081aca5cf5e950ea6f397301730eea5b789ba773f7aa38

Queued, not executed. `kanon query` after the next block to see the effect.

feed       BTC
unpaused
signer     5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392
nonce      4
hash       10292e953e1606bf89b67ba0aa4151535e1889bbfca1f4b84f1fdbf921ca0375

Queued, not executed. `kanon query` after the next block to see the effect.
```

Each refuses a lever already where it was asked to go -- `kanon pause` on a
paused feed exits 2 before signing anything.

**10. Watch it.** Two read-only checks a scheduler runs and alerts on. Neither
needs a key.

```sh
kanon freshness BTC
kanon roster BTC --gateway https://oracle-gateway-1.a.redstone.finance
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
| `KANON_PROGRAM_ID` | `kanon` | the aggregator's program id: its header account, hex | `b47fe529…d29267` |
| `KANON_KEY_FILE` | `kanon` | the signing key, 64 hex, readable by its owner only | `./admin.key` |
| `KANON_GAS_LIMIT` | `kanon` | overrides the gas a command declares | unset |
| `KANON_GENESIS_ADMIN` | the guest build | the account id that may run `kanon init` | `5b0e…b392` |
| `LEE_WALLET_HOME_DIR` | LEZ `wallet` | the wallet's config and keys | `./wallet-home` |
| `[chain]`, `[triggers]`, `[[feed]]`, `[signer]` | `relayer.toml` | as in step 8; `RELAYER.md` documents every key | |
| `KANON_GATEWAY` | `kanon roster`, `submit`, `dry-run` | the RedStone gateway to fetch | `https://oracle-gateway-1.a.redstone.finance` |
| `KANON_LEDGER` | `fee-ledger.py` | the fee ledger file | `~/.local/share/kanon/ledger.jsonl` |

Ports: the sequencer's RPC on 3055, Bedrock on 18080. Exit codes, the same for
every `kanon` command: 0 done, 1 the chain or network (retry), 2 the arguments
or key (do not retry), 3 nothing there, 4 a bug in `kanon`, 5 a dry run that
verified to "no", 6 a roster watch that found drift, 7 a freshness check that
found a feed not fresh (`CLI.md`). A scheduler alerts on 6 and 7, and retries
on 1.

### 6. Known issues and troubleshooting

1. **A command printed a hash and nothing changed.** The hash means the
   transaction was queued, not that it executed. A refused one is still
   included and charged what it ran; the reason is the `kanon:<code>` line in
   the sequencer's log (`scripts/lez-sequencer.sh logs`). The codes are defined
   beside each refusal in `aggregator-program/src/`; `kanon dry-run` reports
   the same ones for a payload.
2. **`kanon init` is refused on chain with 806.** The signing key is not the
   genesis key the deployed guest was built with (`KANON_GENESIS_ADMIN`).
   Rebuild with the right one and deploy again.
3. **`wallet program-loader deploy` refuses the segment count.** It needs one
   segment account per 96 KiB of the program, and says how many when it is
   wrong.
4. **On the testnet, an account has nothing to pay with.** LEZ v0.3 has no
   faucet. Mine on a Bedrock node, then deposit into the LEZ channel with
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

Out of scope for this release: a testnet deployment (pending), and the
IDL-generated `spel` CLI, which waits for SPEL to support LEZ v0.3. A service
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
