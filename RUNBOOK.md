# Runbook

What to do, for the operator of a Kanon deployment: the routine operations, and
what to check when something goes wrong. It assumes the other documents and does
not repeat them -- `RELAYER.md` is the daemon (configuration, every log code,
exit codes, paying for submissions), `CLI.md` is every `kanon` command,
`CENTRALISATION.md` is what each key controls. Every `kanon` invocation here is
held to the binary by `kanon-cli/tests/operator_doc.rs`.

The operator is whoever chooses to run a deployment; running one is outside the
scope of the work delivered here. The code is unaudited and not for production
use (README, *Status and disclaimer*); what follows describes the operations a
deployment needs, on a test network, rather than a service provided here.

Throughout:

```sh
export KANON_SEQUENCER_URL=https://testnet.lez.logos.co
export KANON_PROGRAM_ID=<the program: its header account, hex>
export KANON_KEY_FILE=<the admin key, chmod 600>      # for admin commands
```

## The keys

| key | signs | if lost | if stolen |
| --- | --- | --- | --- |
| **admin** | every feed change and authority move | nobody can register, rotate, pause or retire a feed again; feeds already registered keep publishing | the thief controls every feed's roster; see *Incidents* |
| **header** | replacing the program, and freezing it | the program can never be updated or frozen; it keeps running as it is | the thief can replace the program, until it is frozen |
| **relayer** | submissions, and pays their fees | submissions stop until a new key is configured and funded | the thief can transfer its balance away; it cannot publish a price RedStone did not sign |
| **payer** (deploy only) | the deployment's fees | nothing; it is used once | its balance |

Keep each in its own file, `chmod 600`, never in the repository, and the admin
and header keys apart (`CENTRALISATION.md`, claim 8). There is no recovery for a
lost key: back each one up where it is lost independently of the others.

## Routine

### Deploy

`scripts/deploy-aggregator.sh deploy`; its header lists what it needs. Build the
guest in the container first, with `KANON_GENESIS_ADMIN` set to the admin key's
account (`scripts/deploy-aggregator.sh account <admin key>`). The script records
the addresses for `TESTNET.md`.

### Verify a deployment

```sh
kanon program        # the image id, and whether it is frozen
kanon dry-run BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file ~/.config/kanon/redstone.key
```

`kanon program`'s image id must equal `AGGREGATOR_ID` from a container build of
the same commit and genesis key. `kanon dry-run` must say `verified yes` with the
registered roster, for each feed.

### Watch freshness

Whether every feed's price is inside its window, read from the chain alone, so it
does not depend on the relayer being up to report that the relayer is down. On a
schedule, alerting on exit 7:

```sh
kanon freshness BTC ETH SOL XMR ZEC
```

Every minute is reasonable: a missed heartbeat leaves about half a minute before
the price goes stale under the default configuration, and this is what notices
it. Exit 7 names each feed that is stale, going stale, or never published; a
paused feed is reported and not alerted on. What to do is *A feed is stale*.

### Watch the roster

The roster a feed is registered with is a copy of RedStone's, and nothing
updates it but an admin. Watch every feed against every gateway the relayer
uses, on a schedule, and alert on exit 6:

```sh
kanon roster BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file /etc/kanon/redstone-gateway-1.key --rounds 3
kanon roster BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file /etc/kanon/redstone-gateway-2.key --rounds 3
```

Every quarter of an hour is plenty: the roster turns over on a scale of years
(`FEEDS.md`), and what matters is noticing within a day, not a minute. Exit 1
means that gateway did not serve new rounds in time: retry, and if it persists
the relayer is relying on the other one. `--json` gives the report as an object
for a monitor.

### Rotate a feed's signer set

When RedStone's roster changes. The relayer and `kanon submit` leave a
stranger's packages out, so an added signer costs nothing and shows only as
`package_from_unregistered_signer` in the relayer's log and as `kanon roster`
exiting 6 (*Watch the roster*, below). A removed one shows as a roster signer
`kanon roster` reports silent. Either is the cue; *A roster has drifted* says
which to do.

1. Capture the roster the service now signs with: `python3
   scripts/capture-signer-sets.py --minutes 5` (`FEEDS.md` says what it does and
   does not establish).
2. Replace it. This prints the set it is about to replace:

   ```sh
   kanon signers BTC --threshold 3 \
     --signer 0x51ce04be4b3e32572c4ec9135221d0691ba7d202 \
     --signer 0x8bb8f32df04c8b654987daaed53d6b6091e3b774 \
     --signer 0x9c5ae89c4af6aa32ce58588dbaf90d18a855b6de \
     --signer 0xdd682daec5a90dd295d14da4b0bec9281017b5be \
     --signer 0xdeb22f54738d54976c4c0fe5ce6d408e40d88499
   ```

3. After the next block, `kanon dry-run BTC --gateway ...` says `verified yes`.

A submission in flight during the rotation is verified against the new roster
when it executes: it lands if its packages satisfy that roster, and is otherwise
refused (601 or 602) and charged what it ran. The relayer reads the new
registration next round.

### Pause and resume a feed

```sh
kanon pause BTC       # nothing else about the feed changes
kanon unpause BTC
```

The relayer skips a paused feed. Consumers see its price age past its window.

### Fund the relayer

The relayer's key pays every submission, and the deploy's payer pays for the
deploy. Watch the relayer's with `[wallet]` (`RELAYER.md`); what a day costs is in
`COSTS.md`'s summary.

On LEZ there is no faucet. Native balance comes from Bedrock: mine on a
Bedrock node (`logosctl call blockchain_module pow_start_mining`), whose rewards
are claimed to that node's key, then deposit them into the LEZ channel. The LEZ
sequencer mints the same amount to the account the deposit names once it is
final on Bedrock, one Bedrock unit to one base unit.

```sh
python3 scripts/fund-from-bedrock.py \
  --bedrock http://127.0.0.1:18080 --bedrock-key <the mining node's public key> \
  --sequencer https://testnet.lez.logos.co \
  --to <the account to fund, 64 hex> --amount <base units> --dry-run
```

Drop `--dry-run` to send. The channel comes from the sequencer itself
(`getChannelId`; the testnet's is `0303…03`), so it cannot be mistyped. The
script spends one note of exactly the amount, splitting one off if there is
none, and reports success only when the LEZ balance has risen by the amount.
Exit 1 after a deposit means the mint had not arrived in time: read the balance
before depositing again, because the first deposit can still land.

Rehearsed on a local Bedrock and sequencer on 2026-10-06: 1,000,000 and 250,000,
each minted exactly, in 15 to 20 seconds. LEZ's own end-to-end test of this path
is disabled at v0.3.0, so this rehearsal is the evidence it works there.


### Keep the fee ledger

LEZ records no fee per transaction, only balances, so what the relayer spends is
measured by sampling its account. Hourly is plenty:

```sh
python3 scripts/fee-ledger.py snapshot --sequencer https://testnet.lez.logos.co \
  --account <the relayer's account, 64 hex>
```

Add `--ledger <file>` to `fund-from-bedrock.py` and each deposit is recorded as
it lands; record any other funding with `fee-ledger.py deposit --amount <n>`, or
the month's spend comes out short by it. `fee-ledger.py report --month YYYY-MM`
gives the spend, the transactions signed, the cost of each against what
`COSTS.md` expects of a submission, and how many days the balance lasts at that
rate. A cost per transaction well above the expected one is a rising base fee,
refused submissions, or something else spending from the relayer's key.

### Write the monthly report

The watches' output is the report's source: append every scheduled run's
`--json` report to a log, one file for the freshness check and one for the
roster watch. Then, at the start of each month:

```sh
python3 scripts/monthly-report.py --month 2026-10 --network "the LEZ testnet" \
  --freshness-log freshness.jsonl --roster-log roster.jsonl --ledger ledger.jsonl \
  > report-2026-10.md
```

It fills the measured sections of `ops/monthly-operating-report.md`:
availability per feed, the roster watches per gateway with every stranger or
silent signer seen, and the ledger's figures. Incidents, changes and next month
are left for you to write; "none" is an answer.
### Hand the admin authority over

```sh
kanon nominate <the successor's account, hex>                # the current admin
KANON_KEY_FILE=<successor's key> kanon accept                 # the successor
```

Nothing moves until the successor accepts. Check with `kanon init`, which
refuses and names the admin it finds.

### Replace the program

The header's key can point the program at new bytecode while it is unfrozen.
Every derived address -- feeds, prices, the admin config -- stays where it is,
because they derive from the program id, which is the header.

```sh
wallet program-loader update --elf aggregator.bin --header <header account> \
  --segments <fresh accounts, as many as the wallet asks for> --payer <funded account>
kanon program        # the new image id
```

### Freeze the program

**Irreversible.** Afterwards the loader refuses every update, so a bug is fixed
only by deploying a new program at a new id and moving consumers to it. Do it
once the code is audited, or at mainnet (ADR M5-00:01, decision 9).

```sh
kanon program        # note the `segment` line: the first segment, base58
wallet program-loader update-header --header <header account> \
  --first-segment <that segment> --immutable --payer <funded account>
kanon program        # frozen: yes
```

The wallet's own help calls `--immutable` "not protocol-enforced". The loader
does enforce it: `program_loader` refuses an update to an immutable header, and
LEZ documents the flag as "once true, this header can never be updated again".

## Incidents

### A feed is stale

`kanon freshness` exits 7, `kanon query BTC` shows an `observed` time older
than the feed's window, or consumers refuse its price as stale. In order:

| check | how | if so |
| --- | --- | --- |
| is the relayer running? | its process; its last log line | it exited: act on its exit code (`RELAYER.md`, *Exit codes*); restart only on 1 |
| is the feed paused? | the relayer logs `feed_paused` | `kanon unpause BTC`, if the pause was not meant |
| is the wallet empty? | the relayer's `wallet balance` line | fund it |
| does the gateway serve the feed? | the relayer logs `feed_not_served`; `kanon dry-run` exits 3 | RedStone's side; check the feed id against `FEEDS.md` |
| does the payload still verify? | the same `dry-run` | refused with 602: too few of the roster's signers are served; `kanon roster` says which are silent (*A roster has drifted*) |
| are submissions being refused on chain? | the sequencer's log, `kanon:<code>` | see the codes below |

### A submission was accepted and nothing changed

`sendTransaction` returning a hash means queued, not executed. A refused
transaction is still included and charged, and its reason is only in the
sequencer's log, as `kanon:<code> <cause>`:

| code | means | do |
| --- | --- | --- |
| 103 | the feed is paused | nothing, or unpause |
| 106 | the feed is retired | remove it from the relayer, or register it again |
| 601 | a package from a signer the feed does not know | rotate the roster |
| 602 | fewer signers than the threshold | RedStone published too few this round; it recovers |
| 703 | not newer than the published price | nothing: another submission landed first |
| 804 | the key is not the admin | check `KANON_KEY_FILE` |
| 806 | `init` by a key that is not the build's genesis key | rebuild with the right `KANON_GENESIS_ADMIN` |

Every code is defined beside its refusal in `aggregator-program/src/`.

### A roster has drifted

`kanon roster` exited 6, or the relayer logs `package_from_unregistered_signer`
or `roster_short_of_threshold`.

| it reports | means | do |
| --- | --- | --- |
| strangers | the gateway serves signers the roster lacks: RedStone added one, or the roster is a subset on purpose | if it was not on purpose, confirm with `scripts/capture-signer-sets.py` and add the signer (*Rotate a feed's signer set*). Nothing is refused meanwhile; the relayer leaves its packages out |
| silent, in one watch | a roster signer did not sign in the rounds watched | watch again; a signer misses rounds |
| silent, watch after watch | the signer is down, or RedStone removed it | ask RedStone which. If it was removed, rotate it out at once: until then its key still holds a vote here, and a leaked key is why signers are removed (`MANIPULATION-ANALYSIS.md`, *Signer-set update delays*) |
| fewer on the roster per round than the threshold | the feed cannot publish | rotate, or lower the threshold if the roster is shrinking for good; the relayer sends nothing meanwhile and logs `roster_short_of_threshold` |

### A key is stolen

| key | do, at once |
| --- | --- |
| admin | if you still hold it: `kanon nominate` a fresh key and `kanon accept` with it, before the thief does the same. If the thief has moved the authority, the feeds are theirs: deploy a new program and tell consumers to follow it |
| header | if the program as it stands is the one you want, freeze it now -- you hold the key too, and a frozen header cannot be replaced. If the thief replaced it first, deploy a new program and tell consumers to follow it |
| relayer | stop the relayer, configure a fresh key, fund it, and move what is left off the old one; prices are safe, since only RedStone's signatures verify |

`revoke --permanently` ends the authority for good; use it only when holding it
is worse than nobody holding it.
