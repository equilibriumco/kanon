# Where the adaptor is deployed

What is deployed, where, and how to check it without trusting this file.

Every deployment recorded here is on a test network -- a local sequencer or a
public testnet -- and is a demonstration, not a service. The code is unaudited
(README, *Status and disclaimer*), none of these is a production deployment, and
operating one is outside the scope of the work delivered here.

## M5: LEZ v0.4.1, on the public testnet

Recorded 2026-12-02 against `https://testnet.lez.logos.co`, which runs LEZ
v0.4.1, the release the product lockfiles pin. This is the current deployment,
and what satisfies **F7** and the M5 half of **S1**: the M5-01 deployment made
on a public chain.

`scripts/deploy-aggregator.sh deploy`, from `d2aae86`: the guest up through
`program_loader`, the admin funded and established, and F7's five feeds
registered against `FEEDS.md`'s roster -- five signers, threshold three, a
900,000 ms window. Every step paid fees. The admin and header keys are M5-01's, held apart
(ADR M5-00:01, decision 9) and not in this repository; the program is not
frozen, so the header key can still replace it.

| | |
| --- | --- |
| sequencer | `https://testnet.lez.logos.co`, LEZ v0.4.1 |
| program (header account) | `b0af31cbb9a97ec6ee829fcce6da0bac1de59a6f1d503635d43524c050748d43` (base58 `CthhU991AWx3Yapv92Lw4TvQ87gtXeRBq5qa7JgfkC9p`) |
| image id | `b5bf26beac8a4234c2e4cb2cbd375834d7bd5beaafe4eec0074e25918eba7d48` |
| guest sha256 | `80891bb20d98c53309025fd2f983d802286fd21f67f0e9f1d41548a99f6e3cf9` |
| admin | `5fdb5d61d6cf8a1b719da5e7d85791a124a6ee805df90ebc15c58f664c77110a` |
| payer | `b5ce136db30caec8ba6deb2611d900e1a81623636500d52354274e32edeb9256` |

| feed | price account |
| --- | --- |
| BTC | `dd1f53f48adc27aa79c253966f5c3256a7177b2aeb458c951ee88ee4b18e55ec` |
| ETH | `d958898ef07d1c722bc7e82f977c9578292e0af8d8d111101783dcfd3fd7c17b` |
| SOL | `68db32f121e642ebb4d7644979f8ef78cd6f901f424f416fb37c33ff1c139542` |
| XMR | `1defd2438aeef565eb6b1d3df04c6144abdbb4fa108866e61c5f93110015e515` |
| ZEC | `4cb575a18d7c1bea92fa1dd5abf52f1d0309f4e9551f224af70e3c9687a9b028` |

**No RedStone price is published on these five yet.** RedStone's gateways now
refuse requests without an API key, and the relayer runs once a key is arranged.
Until then each price account is unwritten, which `kanon query` reports as such.

### Test feeds, and the first prices on the public chain

To show submission working on the public chain while the key is arranged, five
more feeds were registered on 2026-12-14 on the same program, with **test
signers**: the keys `verifier_core::test_support::signing_key` derives from
seeds 1 to 5, which anyone can derive. They carry test data and nothing else, and
the `TEST-` prefix says so. Prices were then submitted through
`kanon-test-gateway` (`test-gateway/README.md`), which answers as a RedStone
gateway does, with CoinGecko prices signed by those keys. The five feeds above
refuse these packages: their rosters are RedStone's.

Each is registered with threshold 3, 8 decimals, quote USD, the feed id in ASCII
as the base asset, and a 900,000 ms window. The signers are
`0x1a642f0e3c3af545e7acbd38b07251b3990914f1`,
`0x5050a4f4b3f9338c3472dcc01a87c76a144b3c9c`,
`0x3325a78425f17a7e487eb5666b2bfd93abb06c70`,
`0xc48b812bb43401392c037381aca934f4069c0517` and
`0xd09ad14080d4b257a819a4f579b8485be88f086c` (`kanon-test-gateway --roster`).

| feed | price account | registered (admin) | first price, submitted (payer) | price | readable after |
| --- | --- | --- | --- | ---: | ---: |
| TEST-BTC | `93c9a7bd20d3ecfe185729ef41ae6ee2eccc2ee7f59ff1613ec9f8ad43d5124e` | `8ef81720d4e28dfd3d3c8b9654707c274b7b83b74ee7ae0b0864f798da03a75c` | `e8fe663256409ab4f266eea4e6265d27faf56ca1354b7c3f5a366a76b10cbe04` | 46,793 | 70 s |
| TEST-ETH | `94b77fccad064d04771466ec79b7bee78970c894e2f8cec4125652c4caf39ca4` | `5d597f4d586d5c3278d375da702cdb19cdf09a2bbd5f666fa257fbf1b84bedd8` | `e3a50df28e0c03779a4d4150290f73ba842111f379eae042bd3f584cb64e35fe` | 1,453.28 | 120 s |
| TEST-SOL | `11171efece72f929e5978f8510eef4309e4b446313b339cca48fa60285340b8c` | `88c80510459f3d3e32e8c59c516c951c8c6167cca7895ab144521391e4e2c03a` | `8c533901084f2ae6cf496aad4f20d1831f211ba7918a03acc5abf6594539d1ba` | 57.31 | 99 s |
| TEST-XMR | `6de91ba6296268575bb67cc1ee781a7567d02c9b8f3b3738880540e8975edc7c` | `83f0e853b69b5fd885c64165fda22956b8fbeac905fe95620923e2c660b4cf2e` | `2be1cd0733b7a7971c7b977174decfdc5ffc8e29689252c4081d944b2a1c1c09` | 346.18 | 179 s |
| TEST-ZEC | `ceaf5b1cd03bf2e35e270a0c091c62877787143857845a82b2edc70be6e2e5e5` | `db0e9405e845b8bb8981171542f682b880251800cd8c0ba1965c339a0815411f` | `9eff7ee91db183f71690d4b9bd899ce57e7f9f848f99f7103aeca079cebfb1d2` | 706.06 | 126 s |

What the run showed:

- **Every submission executed**, each with all five packages verified, and each
  price reads back with the signed value and the package's time.
- **Latency is the block cadence.** From submission to a readable price took 70
  to 179 s, polled every 10 s, against 15 s on the local deployment. The
  registrations took 75 to 240 s.
- **The clock can stand still.** The chain's clock is its last block's time, and
  during the session it did not move for about six minutes (12:01:36 to
  12:07:42 UTC), so a package signed *now* was more than `MAX_AHEAD_MS` (three
  minutes) ahead of it and refused off chain (606) until the next block. The
  gateway therefore dated its packages four minutes back (`--behind-secs 240`),
  which the 900,000 ms window leaves room for. A RedStone payload cannot be
  back-dated, so on this chain a real feed would be refused during such a gap
  until the next block; the relayer retries on its next tick.
- **Fees match the model.** The payer paid 24,410,304 base units for TEST-BTC
  and 24,518,164 on average for the other four, against `COSTS.md`'s 24,635,248
  for the captured BTC payload at the minimum base fee: under 1% apart.
- **Refusals were shown off chain**, with `kanon dry-run` against the chain's
  clock and registration: signed by seeds 1 and 2 only, refused for the
  threshold (602); signed by seeds 4, 6 and 7, the two outside the roster named
  and left out, then 602.

Anyone can repeat this with a funded key, which is the point of the test
signers: `kanon-test-gateway`, then `kanon submit TEST-BTC --gateway
http://127.0.0.1:8090 --key-file <key>`.

### Checking it

The image id is the guest built in the pinned container with
`KANON_GENESIS_ADMIN` set to the admin above, so it is reproducible from
`d2aae86`. Against the chain:

```sh
export KANON_SEQUENCER_URL=https://testnet.lez.logos.co
export KANON_PROGRAM_ID=b0af31cbb9a97ec6ee829fcce6da0bac1de59a6f1d503635d43524c050748d43
kanon program          # prints the image id above, and whether it is frozen
kanon query BTC        # names the price account; exit 3 until a price is published
kanon query TEST-BTC   # the test feed's latest price, its time and its account
```

## M5: LEZ 0.4, on a local sequencer

> **Superseded by the public deployment above.** It records the same steps,
> and a relayer run, against a local chain.

The deployment recorded below was made at `dev` `f6afdd28`, against a local
standalone sequencer built from it (`scripts/lez-sequencer.sh`). The product
lockfiles have since moved to the release `v0.4.1` (`34782113`), by way of
`v0.4.0-rc3` (`bafd07be`); those moves changed the clock account, how accounts
are derived from their keys, and the guests' LEZ and RISC Zero dependencies
(ADR M5-00:02). What is recorded here is the M5-01 deployment and the M5-02
relayer, run against the local chain on 2026-10-20 from `03f9906`.

### The deployment

`scripts/deploy-aggregator.sh deploy`, in 5 minutes: the guest up through
`program_loader` in five segments, the admin funded and established, and F7's
five feeds registered against `FEEDS.md`'s roster -- five signers, threshold
three, a 900,000 ms window. Every step paid fees. The admin and header keys are
M5-01's, as on v0.3 and held apart (ADR M5-00:01, decision 9); the payer is the
key LEZ's debug configuration funds at genesis (`scripts/lez-sequencer.sh`'s
funding key), which only a local chain funds. The header key and the seeds are
unchanged, so the program and every price account are at the same addresses as
the v0.3.0 deployment below.

| | |
| --- | --- |
| sequencer | local, LEZ 0.4 (`dev`, `f6afdd28`), standalone |
| program (header account) | `8c755e2d1068c125dbdbca77b178185ea098076590a46217f5172fd786704f92` |
| image id | `7e98000126191908ba89c3ee15e69997639b052c4ec180e51789bff237e3d224` |
| guest sha256 | `97040475df9a317ada5a35c9fd2fd91489bbb8b498b9c4053648b0d8a4e2cb5a` |
| admin | `28c88a8d070b4031fe142cc00b6d14b1b44dc6916cd80374275c0bfe9a89ca9f` |
| payer and relayer signer (debug genesis) | `54d662b664519cb8aef608ae84a63e041cc16019e4a07c34828311996f0c817a` |

| feed | price account |
| --- | --- |
| BTC | `f5213cd2c2b6e709d95a6a73e97ae8166112b4a06353d031b2cb09f6c3f59f1d` |
| ETH | `e5ce058aced5b345cae9ac10c475a96309fc2cc7c9fbb90e73f7cb098604e250` |
| SOL | `d1923300e159d6f4a28c30aca4168ddf02116e67a57a47a84610e94aec28d96c` |
| XMR | `0df53217efdda9fb001c82594650feb2c18c4af351b3196b3a2787c9ef07f0bc` |
| ZEC | `87066df686309e9c5873346b7ec4182a547b9490ad7f975b99949b550feb0ecf` |

The image id is the guest built in the pinned container with
`KANON_GENESIS_ADMIN` set to the admin above, so it is reproducible from this
commit; `kanon program` read the same id back from the chain.

### Operating it

Before the relayer ran, one `kanon submit` per feed, each sent once the last had
landed, was timed from submission to a price `kanon query` reads back, to the
tenth of a second: BTC 6.0 s, landing just before a block, and ETH, SOL, XMR
and ZEC 15.0 s each, one block. That is the local chain's 15-second block
cadence, not a figure for the testnet (SEC3).

`kanon-relayer` then ran against the deployment for eleven minutes, polling both
RedStone gateways every 30 s with a two-minute heartbeat and a 50 bps
deviation threshold. Each feed came due on its own two minutes, since the
submissions above had published them at different moments: 27 submissions in
all, every one a heartbeat, five or six per feed, with consecutive nonces, and
83 holds in between. Nothing was dropped, warned about or refused, and the
signing account's nonce moved from 12 to 39, so every submission executed. Its
balance watch read the account on each of the 22 polls, and the run spent
663,148,008 base units: 24,561,037 a submission on average, 63,315 under the
24,624,352 `COSTS.md` published at `03f9906` for a five-signer update at the
minimum base fee. That figure is one payload's, the captured BTC one, and not a
floor: signature recovery, most of a submission, costs what the signatures make
it, and the other captured feeds' five-signer recovery measures 26,637 fewer to
2,333 more cycles than BTC's (`methods/tests/cost.rs`,
`the_table_is_not_particular_to_one_feed`). The run's average is 7,914 cycles a
submission under BTC's at a base fee of 8, inside that spread; the base fee
itself was not recorded during the run. Afterwards
`kanon freshness BTC ETH SOL XMR ZEC` reported all five fresh. `kanon dry-run`
was not run against the live payload this time, as it was before the v0.3.0
relayer run; each of the 27 executed submissions is the program verifying a live
payload against the registered roster.

### Repeating it

The chain is local, so it cannot be checked from here; it can be rebuilt. With
a sequencer up (`scripts/lez-sequencer.sh start`), a guest built for your admin
key, and LEZ's `wallet` built at the pinned revision,
`scripts/deploy-aggregator.sh deploy` does the deployment and writes the record
this section was assembled from, and the relayer runs from
`kanon-relayer/relayer.example.toml` with `[chain]` pointed at the result.

## M5 on LEZ v0.3.0, before the 0.4 port

> **Superseded by the 0.4 deployment above.** It records the same steps on
> v0.3.0, the version the product pinned until 2026-10-19.

M5 ran on LEZ v0.3.0, then the version every product lockfile pinned, against
a local sequencer built from that revision (`scripts/lez-sequencer.sh`). The
public testnet now runs v0.3.1, which is marked experimental, with v0.4 as the
target for the end of November 2026; v0.4 replaces the programming model, so the
public deployment moves to the milestone that ports Kanon to it. What is
recorded here is the M5-01 deployment and the M5-02 relayer, run against the
local chain on 2026-10-14 from `4ff97e6`.

### The deployment

`scripts/deploy-aggregator.sh deploy`, in 4 minutes 53 seconds: the guest up
through `program_loader` in five segments, the admin funded and established,
and F7's five feeds registered against `FEEDS.md`'s roster -- five signers,
threshold three, a 900,000 ms window. Every step paid fees. The header key is
held apart from the admin key (ADR M5-00:01, decision 9), and both are the keys
made for M5-01, held privately and not in this repository, unlike the M2
run's published key below; the payer is LEZ's debug-genesis account, whose key
LEZ publishes and which only a local chain funds.

| | |
| --- | --- |
| sequencer | local, LEZ v0.3.0 (`db66590`) |
| program (header account) | `8c755e2d1068c125dbdbca77b178185ea098076590a46217f5172fd786704f92` |
| image id | `20c17d50a86128de667f259857028c822bc485e5eb78007a585fca844befed19` |
| guest sha256 | `8780eeb4c6fab8c4503cbc19fc9778d4f2f8992cda5c63cfeae422b3bb6ecd88` |
| admin | `28c88a8d070b4031fe142cc00b6d14b1b44dc6916cd80374275c0bfe9a89ca9f` |
| payer and relayer signer (debug genesis) | `54d662b664519cb8aef608ae84a63e041cc16019e4a07c34828311996f0c817a` |

| feed | price account |
| --- | --- |
| BTC | `f5213cd2c2b6e709d95a6a73e97ae8166112b4a06353d031b2cb09f6c3f59f1d` |
| ETH | `e5ce058aced5b345cae9ac10c475a96309fc2cc7c9fbb90e73f7cb098604e250` |
| SOL | `d1923300e159d6f4a28c30aca4168ddf02116e67a57a47a84610e94aec28d96c` |
| XMR | `0df53217efdda9fb001c82594650feb2c18c4af351b3196b3a2787c9ef07f0bc` |
| ZEC | `87066df686309e9c5873346b7ec4182a547b9490ad7f975b99949b550feb0ecf` |

The image id is a hash of the guest built with `KANON_GENESIS_ADMIN` set to
the admin above, in the pinned container, so it is reproducible from this
commit; `kanon program` reads it back from the chain.

### Operating it

`kanon-relayer` ran against the deployment for eleven minutes, polling both
RedStone gateways every 30 s with a two-minute heartbeat and a 50 bps
deviation threshold. It made six heartbeat rounds, each submitting all five
feeds with consecutive nonces, 30 submissions in all, and held every feed on
the 16 polls in between; nothing was dropped, warned about or refused, and the signing
account's nonce moved from 7 to 37. Its balance watch read the account every
poll, and each round cost between 129,275,948 and 129,616,739 base units: about
25.9 million a submission, against the 24,736,840 `COSTS.md` published on v0.3 for BTC at the
minimum base fee. Afterwards `kanon freshness BTC ETH SOL XMR ZEC` reported all
five fresh; `kanon dry-run BTC` had verified the live payload against the
registered roster with 5 of 5 signers before it started.

Before the relayer ran, one `kanon submit` per feed, each sent once the last
had landed, took 14.5 to 15.5 s from submission to a price `kanon query` reads
back, and 2.4 s for one that landed just before a block: the local chain's block cadence,
not a figure for the testnet (SEC3).

### Repeating it

The chain is local, so it cannot be checked from here; it can be rebuilt.
`doc-packets/cli.md` walks the same steps by hand. With a sequencer up
(`scripts/lez-sequencer.sh start`), a guest built for your admin key, and LEZ's
`wallet` built at the pinned revision, `scripts/deploy-aggregator.sh deploy`
does the deployment and writes the record this section was assembled from, and the relayer runs from
`kanon-relayer/relayer.example.toml` with `[chain]` pointed at the result.

## M2: LEZ v0.2, on the public testnet

> **Nothing below exists on the testnet any more.** It records the 2026-09-11
> deployment to the LEZ v0.2 testnet. On 2026-09-30 the testnet restarted as a
> fresh LEZ v0.3 chain, so the program, the config and the five feed accounts
> are gone.

Recorded 2026-09-11 against `https://testnet.lez.logos.co`. This is what satisfies
**F7** ("BTC/USD, ETH/USD, SOL/USD, XMR/USD and ZEC/USD registered on LEZ
devnet/testnet") and the M2 half of **S1**.

### Addresses

| | |
| --- | --- |
| sequencer | `https://testnet.lez.logos.co` |
| program (guest image id) | `9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7` |
| admin account | `5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392` |
| admin config account | `c3e2ad897ea90ef96e3fa70d910d92f4ff7926e46dcb55525b45808ed8872d79` |

| feed | account |
| --- | --- |
| BTC | `f220052b5da9777fb92b7ddd3245772c476471561f7798a944eaabbb081ef104` |
| ETH | `deae44be6a51031e6433fdc78c825017f990b7bc9e5b207170f6bc05cc052867` |
| SOL | `9c07972fac85745fcd897d2cd1c9151ee27ee7fbfe3b931574619e89b7fa5cd8` |
| XMR | `3f67b44f9347dc4a6833cafdc3609cb65545f3ff107f6a9f82d4f8cc7fe0a640` |
| ZEC | `ef42db169602b2938cb98eb2c3391761a2d32e891bcde4367f8088cd2d67fc61` |

Each was read back after registration and decodes completely (211 of 211 bytes) as
a `FeedAccount` holding its own feed id, eight decimals, a 300 000 ms `max_age`,
five signers at a threshold of three, unpaused. All five are distinct accounts.
The config account decodes as `AdminAccount { admin: Some(<the admin above>),
pending: None }`.

### Confirming it

The program id is the guest's image id — a hash of the compiled ELF — and the
guest builds in a pinned container, so it is reproducible from source. Every
account above is a PDA of it. From this commit:

```sh
KANON_GENESIS_ADMIN=5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392 \
  cargo test --manifest-path e2e/Cargo.toml --no-run
```

and compare the built `kanon_methods::AGGREGATOR_ID` with the program id above. A
match means the program answering on that chain is the one in this repository; a
mismatch means the source and the deployment disagree.

The accounts can then be read with any JSON-RPC client — account ids go in as
base58:

```sh
curl -s -X POST https://testnet.lez.logos.co/ -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getAccount","params":["<base58 account id>"]}'
```

`program_owner` on each feed account is the program id above.

The balance the relayer watches (M4-07) comes from a method of its own, with the
same envelope and the same base58 parameter:

```sh
curl -s -X POST https://testnet.lez.logos.co/ -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getAccountBalance","params":["<base58 account id>"]}'
```

It answers `{"jsonrpc":"2.0","id":1,"result":0}` for every account here, and will
keep answering zero until LEZ ships fees: `FeeDeclaration` exists at v0.2.5-rc1
and in no released version, so nothing on this chain spends a balance yet.
Documented because `kanon-relayer/src/chain.rs` hand-rolls exactly this call and
points here for the shape -- @diogofriggo on #81 noted the module claimed that
before it was true.

### Re-running it

`the_five_feeds_register_on_the_public_testnet` in `e2e/tests/sequencer_e2e.rs`:

```sh
KANON_GENESIS_ADMIN=5b0e4f6dddea8b9ef3118d6002a25c09ab379653ffb60586f4604f1fa6a0b392 \
KANON_SEQUENCER_URL=https://testnet.lez.logos.co \
  cargo test --manifest-path e2e/Cargo.toml --test sequencer_e2e \
  the_five_feeds_register_on_the_public_testnet -- --ignored --nocapture
```

It is `#[ignore]`d and asserts `KANON_SEQUENCER_URL` rather than defaulting,
because it writes to a chain other people share and cannot be reset. **CI does not
run it.** Every step is idempotent, so a re-run continues rather than repeats.

### What this is not

**The authority is a published key.** The admin account is derived from
`TEST_ADMIN_KEY`, `[0x11; 32]`, which is in this repository. `NominateAdmin` and
`AcceptAdmin` exist, so anyone reading this can take the authority permanently,
and `PauseFeed` and `DeregisterFeed` are reachable the same way. This registration
is therefore **reproducible rather than custodial**: it demonstrates that the
adaptor deploys, proves and executes on a chain we do not control. It is not a
production registration, and the deployment exercised end to end is M5's
(S1, M5-01, M5-02).

Replacing the key is a **redeploy, not a migration**: the guest compiles the admin
account id in as `KANON_GENESIS_ADMIN`, so a different key means a different image
id, a different program, and different feed addresses.

**No prices are published here.** The deliverable says *registered*. Publishing is
M2-12, closed against a standalone sequencer by
`the_push_path_verifies_and_publishes_across_a_real_sequencer`, which also covers
the update path.

**The assets are placeholders.** `base_asset` and `quote_asset` carry the test's
mnemonic fill rather than LEZ account ids for real assets. The five are the USD
pairs by name — `FEEDS.md` records M2-00 confirming all five on
`redstone-primary-prod`. What 32 bytes should identify USD on LEZ is an open
question for the client; the `twap_oracle` deployed on this same testnet uses genuine
token-definition accounts for its own pair.
