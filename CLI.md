# `kanon`

One tool for both of Kanon's audiences: an operator running a feed, and a
consumer asking what a feed says. Six commands, one exit-code scheme, and a
`--json` mode for the caller that is a script rather than a person.

One of them, `dry-run`, needs neither a key nor a chain write: it answers whether
a payload *would* be accepted, and it is the one place the pull half of Kanon is
reachable without writing a consumer program.

Built from `kanon-cli/`, which is its own workspace. `cargo build --release
--manifest-path kanon-cli/Cargo.toml` leaves the binary at
`kanon-cli/target/release/kanon`.

## Two things every command needs

| flag | environment | what it is |
| --- | --- | --- |
| `--sequencer` | `KANON_SEQUENCER_URL` | The LEZ sequencer's JSON-RPC endpoint. |
| `--program` | `KANON_PROGRAM_ID` | The deployed aggregator's program account, hex, as `TESTNET.md` publishes it. On LEZ that is the account its program header lives in, not its image id. |
| `--zone` | `KANON_ZONE_ID` | Optional: the zone a command that signs may sign for, hex, as the sequencer's `getZoneId` answers it. Each signature is valid on the chain its zone names, and the zone is asked of the sequencer, so with this set a command refuses (exit 2) and signs nothing when the sequencer answers another zone. |
| `--gas-limit` | `KANON_GAS_LIMIT` | The most cycles a signed transaction may run, overriding the default. Unset, `submit` declares 320,000 plus 650,000 for each signer the feed registers (3,570,000 for five), and every other command 1,000,000. LEZ charges gas as cycles and refuses a transaction without a limit; the limit is also what a block reserves for the transaction, and running out of gas is charged all of it. The signing key pays. |

All four are global: they may appear before or after the subcommand. Setting them in
the environment once is the expected way to use this.

The sequencer is held to the same transport rule the relayer holds its own to:
**https anywhere, or http on loopback only**, and credentials in the URL are
refused under either scheme. An account id on the wire says which feed is being
asked about — or written — to whoever is on the path. `RELAYER.md` carries the
full argument; it is the same rule and the same code.

## Reading

### `kanon query <feed>`

What the chain currently publishes for a feed.

```
$ kanon query BTC
feed       BTC
account    645e00b6de254b082aff89ed5ecb2447d010df94e8404b12ece11ea5f44264ba
price      65000 (8 decimals)
           65000 (exact)
           1199038364791120855040000 (Q64.64)
observed   1789384820000 ms
```

`price` is the stored `Q64.64` rounded to the feed's registered decimals, halves
up, which is the number that was signed, and what the dashboard shows. `(exact)`
is the stored value rendered digit by digit rather than through a float, so it
is the value on the account: a tenth comes out as `0.099999999999999999`,
because a tenth has no exact binary form. `query` reads the feed account for the
decimals; if the registration cannot be read, `price` is the exact rendering and
says so. `--json` carries all three as `price`, `price_exact` and
`price_q64_64`, with `decimals` (`null` when there was no registration to read).

Needs no key and signs nothing.

### `kanon program`

What the deployed program is. On LEZ the program id is a header account, held
in `program_loader`'s actor state on it, and the header holds the bytecode's image id --
recomputed by the loader from the segments, never supplied by the deployer --
the first segment, and whether it is frozen.

```
$ kanon program
program    8c755e2d1068c125dbdbca77b178185ea098076590a46217f5172fd786704f92
image id   [999288028, 1671278011, 2255067901, 3549826966, 2384047614, 3457096032, 634601387, 1261833136]
           dcec8f3bbbad9d63fd9a6986960f96d3fead198e60190fceab3fd325b00b364b
segment    cd5280d73011013507ca96e265ac673dc88715cec0cb1afda5076877db23ee14 (EpVYaEoHrygNUTkjScxQZJawKF1Gf3TtbV7MSQzxMBnB)
frozen     no: the header's key can still replace the program
```

The image id is the check that what is deployed is this source: a
reproducible build (`cargo build --release --locked -p kanon-methods`, in the
container) prints the same eight words as `AGGREGATOR_ID`, given the same
`KANON_GENESIS_ADMIN`. The segment is what freezing the header needs. Exit 3
when no program is deployed at `--program`.

## Writing

Every writing command needs a key, and all but `submit` need the **admin's** key -- or, for `init` and `accept`, the genesis key's and the nominee's.

| flag | environment | what it is |
| --- | --- | --- |
| `--key-file` | `KANON_KEY_FILE` | A file holding the signing key as 64 hex characters. |

The file must be readable by nobody but its owner — `chmod 600` — and the command
refuses to run otherwise, before it touches the network. A trailing newline is
fine, which is how a file written by `echo` arrives.

Every one of these prints the account it signed as. The admin commands also
read the stored admin config first, and refuse here, exit 2, when the key is not
the admin's -- on LEZ a refusal on chain is still charged. `pause` and
`unpause` read the feed too, and refuse a lever already in the position asked
for. If a read fails, the command says so and sends anyway.

> **`sendTransaction` returning a hash means queued, not executed.** Every
> writing command says so and stops there. `kanon query` after the next block is
> what shows whether it took.

### `kanon submit <feed> --gateway <url>`

Fetch a RedStone gateway, recover the exact signed values, and push one price.

```
$ kanon submit BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file ~/.config/kanon/redstone.key
feed       BTC (5 packages, 8 decimals as registered)
submitted
signer     645e00b6de254b082aff89ed5ecb2447d010df94e8404b12ece11ea5f44264ba
nonce      7
hash       0x9f2c...
```

| flag | default | what it is |
| --- | --- | --- |
| `--gateway` (`KANON_GATEWAY`) | — | A RedStone DDL gateway. |
| `--data-service` | `redstone-primary-prod` | The service the gateway serves. |
| `--gateway-key-file` (`KANON_GATEWAY_KEY_FILE`) | — | A file holding the gateway's API key, its owner's alone (`chmod 600`). RedStone's gateways answer 403 without one (`FEEDS.md`, *Gateways*); the key is sent as `x-api-key` and never printed. |

**The scale is not a flag.** It is read from the feed account, where `register`
wrote it. It was a flag once, defaulting to 8, and a feed registered at 6 then
failed as "the gateway served no usable package" — indistinguishable from the
gateway being down until you read the hint. Reading it also means submitting
to an unregistered feed stops with exit 3 and the reason, rather than after a
1.8 MB fetch and a refusal on chain.

**Only the roster's packages are sent.** The gateway serves every signer the
data service has, and the program refuses a whole payload over one package from
a signer the feed's roster lacks, and charges for the refusal. So each package
from outside the roster is left out and named on stderr (`left out a package
from 0x…`); a signer named there is a roster that has drifted from RedStone's
(`RUNBOOK.md`, *Rotate a feed's signer set*). If what is left is short of the
threshold, nothing is sent and the exit is 1: the next round may serve enough.

**What is sent is verified first**, as `dry-run` verifies it: against the
registration and the chain's clock. A package past the feed's window, or a
payload that would not verify for any other reason, is refused with its cause
and the chain's code, exit 5, and nothing is sent. The chain would refuse it
too, and charge for the refusal, while this command, which sees only that the
send was queued, would have reported it submitted.

This is the relayer's round, once, by hand: one gateway, one request, no retry,
no heartbeat and no deviation. It is for a feed that has just been registered and
has nothing on its account yet, a chain being brought up, or an operator checking
that a key and a program id work before pointing a daemon at them. Keeping a feed
fresh is `kanon-relayer`'s job — see `RELAYER.md`.

The scale matters and is why it is read rather than asked for. The gateway
renders each value as a JSON number and the signature covers an *integer* at the
feed's scale, so the integer is recovered rather than read. At the wrong scale no
candidate verifies, every package is dropped, and the command exits 3 saying the
gateway served nothing usable. `FEEDS.md` records what the service publishes at,
and `register` is where it is set.

A gateway that answers with a status rather than a body is sorted by whether
retrying could help, using the same table `kanon-relayer` backs off with: 5xx,
408 and 429 are exit 1; every other 4xx, and anything else that is not a success,
is exit 2. A 404 from a mistyped `--data-service` is not something a retry fixes.

### `kanon register <feed>` — admin only

Bring a feed into existence.

```
$ kanon register BTC \
    --base  <32 bytes of hex> \
    --quote <32 bytes of hex> \
    --decimals 8 \
    --max-age-ms 900000 \
    --signer 0xDD682daEC5A90dD295d14DA4b0bec9281017b5bE \
    --signer 0x8BB8F32Df04c8b654987DAaeD53D6B6091e3B774 \
    --threshold 2
```

| flag | what it is |
| --- | --- |
| `--base` | The asset being priced, as a 32-byte account id in hex. |
| `--quote` | The asset the price is denominated in, same. |
| `--decimals` | The power of ten the signers scale values by. |
| `--max-age-ms` | How old the oldest package behind a price may be. |
| `--signer` | An authorised signer's Ethereum address. Repeat, once per address. |
| `--threshold` | How many of them must agree. |

`--max-age-ms` is what a consumer later checks a price's timestamp against, so it
is a property of the feed rather than of whoever reads it. Too small and a price
is stale before anything can use it; too large and a consumer accepts one from
before an outage.

Two things are refused here rather than on chain, because both produce a feed
that looks registered and then accepts no price at all: a threshold larger than
the roster, and a threshold of zero. A repeated `--signer` is refused too, rather
than deduplicated — `--threshold 2` with one address given twice is either a typo
or a belief that one signer can meet a quorum of two, and only you know which.

`--base` and `--quote` are adjacent and identically typed. Getting them the wrong
way round registers cleanly and fails much later, in a consumer, as an asset
mismatch. The order is the pair's: what is being priced, then what the price is
denominated in.

### `kanon deregister <feed>` — admin only

Retire a feed.

### `kanon signers <feed> --signer ... --threshold N` — admin only

Replace a feed's signer set and threshold.

**Replace**, not add to. Passing one address leaves that address as the only
authorised signer for the feed.

Before it replaces anything it reads the current set and prints it, because this
is the highest blast radius of the feed commands and a sentence in `--help` is
not where the mistake happens:

```
$ kanon signers BTC --signer 0xDD68... --threshold 1
replacing  5 signers, threshold 3
           0xdd682daec5a90dd295d14da4b0bec9281017b5be
           ...
```

### `kanon pause <feed>` — admin only

Stop a feed accepting submissions, reversibly. Nothing else about the feed
moves -- its roster, threshold, window and pair stay as they were -- so
`kanon unpause` restores exactly the feed that was paused. The price account
keeps its last price, which consumers then see age. The relayer reads the
registration before it submits and skips a paused feed rather than paying for
the refusal.

### `kanon unpause <feed>` — admin only

Let a paused feed accept submissions again.

## The admin authority

One account holds the authority, in the aggregator's config, and every admin
command above is checked against it. It is established once and moves in two
steps, because a one-step transfer would make a mistyped key the admin at once,
and that cannot be undone (`[M2-06:01]`).

Each of these reads the stored config first and refuses here, exit 2, when the
chain would certainly refuse: an authority already established, a signer that
is not the admin, a signer that is not the nominee. On LEZ a refused
transaction is still charged, so this saves paying to be told no. If the config
cannot be read, the command says so and sends anyway. With no authority
established, `nominate`, `accept` and `revoke` exit 3.

### `kanon init` — genesis key only

Establish the authority, once, as the signing key. The key must be the genesis
key the deployed guest was built with (`KANON_GENESIS_ADMIN`); that is
compiled in and only the program can check it, so a wrong key is refused on
chain (806) rather than here.

### `kanon nominate <account>` — admin only

Nominate a successor, as 32 bytes of hex. Nothing moves until they accept: the
current admin stays the admin, and a second nomination replaces the first.
The zero account is refused, since nobody could ever accept for it.

### `kanon accept` — the nominee only

Accept a nomination, signing with the nominee's own `--key-file`. That
signature is the point of the two steps: a key nobody holds cannot accept.

### `kanon revoke --permanently` — admin only

Give the authority up for good. Afterwards nobody can register, rotate, pause
or retire a feed on this deployment, and no instruction can establish an
authority again. Submissions and reads carry on against the feeds as they
stand. It also cancels a pending nomination, so a nominee cannot accept an
authority its holder gave up. Without `--permanently` it refuses.

## Checking

### `kanon dry-run <feed>`

Verify a payload off chain, the way a pull consumer would — before spending a
transaction to find out it would be rejected.

```
$ kanon dry-run BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file ~/.config/kanon/redstone.key
feed       BTC
verified   yes
price      77772.695
           77772.694999999999999999 (exact)
           1434653000587670476417925 (Q64.64)
observed   1789384820000 ms
signers    5 of 5 authorised, threshold 3
```

and when it would not:

```
$ kanon dry-run BTC --payload ./captured.bin ; echo "exit $?"
kanon: the payload did not verify: only 2 of the 3 required authorised signers signed; fetch again or from another gateway, and check the roster if it persists (chain code 602)
exit 5
```

| flag | default | what it is |
| --- | --- | --- |
| `--gateway` (`KANON_GATEWAY`) | — | Fetch a fresh payload from this gateway. |
| `--payload` | — | Check a payload already on disk instead. |
| `--data-service` | `redstone-primary-prod` | The service the gateway serves. |
| `--gateway-key-file` (`KANON_GATEWAY_KEY_FILE`) | — | A file holding the gateway's API key, its owner's alone (`chmod 600`). RedStone's gateways answer 403 without one (`FEEDS.md`, *Gateways*); the key is sent as `x-api-key` and never printed. |
| `--base`, `--quote` | the registration's | The pair the consumer expects, hex. When it is not the feed's, the answer is `AssetMismatch` (607). |
| `--max-age-ms` | the registration's | The consumer's window. |
| `--signer` (repeat), `--threshold` | the registration's | The consumer's own roster, in place of the registered one. |
| `--decimals` | the registration's, else 8 | The scale, with `--signer`. |

The scale a fetched payload is reconstructed at is read from the feed account,
the same way `submit` reads it, and a fetched payload is the one `submit` would
send: the roster's packages, each stranger named on stderr. A `--payload` file is
checked as it is.

One of `--gateway` and `--payload`. Use the first to ask "would a fresh
payload be accepted right now", and the second to ask "why was *this* one
rejected". Both given as flags is refused. With `--payload` nothing is fetched,
so an exported `KANON_GATEWAY` and `KANON_GATEWAY_KEY_FILE` are left unused
rather than refused.

**The number in brackets is the chain's.** It comes from the aggregator's own
`SubmitError::code`, not from a second table kept here — so a code means the same
thing in a dry run and in a rejected submission. The blocks are by origin: 2xx
the clock, 3xx the configuration, 4xx the decoder, 5xx the signature primitives,
6xx verification's own answers. A malformed payload answers with the decoder's
number and a bad signature with the primitives', exactly as a rejected submission
would.

**The feed's configuration is the registration's, unless the consumer's own
terms are given.** By default the signer set, the threshold, `maxAge` and the
pair are read from the feed account as registered, which answers whether a
payload would be accepted by the aggregator. A pull consumer needs no
registration and holds its own (F9), so the flags above put its terms in their
place: `--base`/`--quote` for the pair its records name, `--max-age-ms` for its
window, `--signer`/`--threshold`/`--decimals` for its roster. A feed that is not
registered needs all of them; without a roster it is exit 3, not a verification
failure blamed on the payload.

```
$ kanon dry-run BTC --payload ./captured.bin --base <hex> --quote <hex> \
    --max-age-ms 120000 --signer 0x51ce… --signer 0x8bb8… --signer 0x9c5a… \
    --signer 0xdd68… --signer 0xdeb2… --threshold 3
```

One thing this does **not** take as an argument, on purpose:

- **The time** — the clock account is read from the chain, not taken from this
  machine. `pull-lib` refuses to verify without a trustworthy clock because
  verifying without one means accepting a package of any age, and a dry run
  against local wall-clock time would answer a different question from the one
  the chain answers.

Needs no key and signs nothing.

### `kanon roster <feed> --gateway <url>`

Watch a gateway for a few rounds and say whether the signers it serves are the
feed's roster: the signer-roster tracking `MANIPULATION-ANALYSIS.md` recommends,
as a command a scheduler runs and alerts on.

```
$ kanon roster BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file ~/.config/kanon/redstone.key
feed       BTC
roster     5 signers, threshold 3
rounds     3 watched, the newest 6.1 s old when fetched
on roster  at least 5 per round
strangers  none
silent     none
```

| flag | default | what it is |
| --- | --- | --- |
| `--gateway` (`KANON_GATEWAY`) | — | The RedStone DDL gateway to watch. |
| `--data-service` | `redstone-primary-prod` | The service the gateway serves. |
| `--gateway-key-file` (`KANON_GATEWAY_KEY_FILE`) | — | A file holding the gateway's API key, its owner's alone (`chmod 600`). RedStone's gateways answer 403 without one (`FEEDS.md`, *Gateways*); the key is sent as `x-api-key` and never printed. |
| `--rounds` | 3 | How many distinct rounds to watch before concluding. |
| `--timeout-s` | 90 | How long to wait for them. |

- **strangers** are signers the gateway serves that the roster does not hold: a
  signer RedStone added, or a roster that is deliberately a subset. The relayer
  already leaves their packages out.
- **silent** are roster signers absent from every round watched: a signer that is
  down, or one RedStone removed, possibly because its key leaked, in which case it
  still holds a vote here. This is the direction that matters.

Either one exits 6, after the report. A gateway that serves fewer new rounds than
`--rounds` within `--timeout-s` exits 1: RedStone publishes every ten seconds, so
that gateway is not keeping up. Run it against each configured gateway, since they
do not serve the same rounds (`FEEDS.md`). What to do when it fires is
`RUNBOOK.md`, *A roster has drifted*.

The signers are the ones recovered from each package's signature, not the
addresses the gateway labels them with. A package that does not reconstruct is
dropped and said on stderr, and the report's `dropped` counts them: its signer
is missing from the round, so a silent signer beside a non-zero `dropped` may be
a scale or format problem rather than a removal. Needs no key and signs nothing.

### `kanon freshness <feed>...`

Whether each feed's published price is inside its window, by the chain's own
clock. It reads only the chain, so it says the same whether the relayer is
running or not: a scheduler alerting on it catches the relayer stopping,
running dry, or being refused, which the relayer's own log cannot report about
itself.

```
$ kanon freshness BTC ETH SOL XMR ZEC
BTC    fresh           age 412.3 s, 487.6 s of its 900.0 s window left
ETH    fresh           age 412.3 s, 487.6 s of its 900.0 s window left
SOL    going stale     age 875.1 s, 24.8 s of its 900.0 s window left
XMR    STALE           age 1203.0 s, 0.0 s of its 900.0 s window left
ZEC    paused          age 3600.0 s, 0.0 s of its 900.0 s window left
```

| flag | default | what it is |
| --- | --- | --- |
| `--warn-ms` | 30000 | Call a feed going stale when less than this is left of its window. |

A feed is judged against the window it is registered with, the one its
submissions are verified against. *going stale* has less than `--warn-ms` left:
by default the time a submission is allowed to land, so with less than that
remaining the next heartbeat can no longer arrive in time. Under the defaults, a
15-minute window, a 14-minute heartbeat and a poll of a quarter of it, a healthy
feed bottoms out at about 35 to 50 s left: the heartbeat falls due on a poll, and
the round it publishes is already some 6 to 20 s old before it lands: a round is
first served about 6 s after its slot and stays the newest for the next 10
(`FEEDS.md`). The
default does not fire on that; it fires once a heartbeat has been missed.

Any feed stale, going stale, or never published exits 7, after the report. A
paused feed is reported and not alerted on: it goes stale because someone paused
it. `--json` gives each feed's `state`, `window_ms`, `observed_ms`, `age_ms` and
`remaining_ms`, and the chain's `now_ms`. Needs no key and signs nothing.

## What the exit codes mean

Borrowed from the relayer's, because an operator running both should not have to
learn two schemes.

| code | meaning |
| --- | --- |
| 0 | it worked |
| 1 | the chain or the network would not cooperate; retrying may help |
| 2 | the arguments, the key, or what the endpoint answered were wrong; retrying will not help |
| 3 | the chain answered and there is nothing there |
| 4 | a bug in `kanon`: it produced an answer it could not render |
| 5 | `kanon dry-run`, or `kanon submit` before sending: the payload did not verify |
| 6 | `kanon roster` only: the gateway serves signers the roster does not hold, or a roster signer is silent |
| 7 | `kanon freshness` only: a feed is stale, going stale, or never published |

3 is separate from 2 because the two are not alike to a caller. A feed that has
never published is a true answer to the question asked — and a feed registered an
hour ago will publish later, so telling a script "retrying will not help" would be
wrong. It is not 0 either: a script asking for a price must not read "no price" as
success.

4 exists so the other three stay true. No input reaches it.

5 is not a failure of the command — the dry run ran, and the answer is no. It is
a code of its own because the exit status is the machine-readable part: a script
that only checks status must be able to tell "this would be accepted" from "this
would be rejected", and 0 for both makes that impossible. Which of the twenty-odd
reasons it was is the chain code beside it.

6 is the same kind of answer for `kanon roster`: the watch ran, and what it found
is drift. A scheduler alerts on 6 and retries on 1.

7 is the same kind of answer for `kanon freshness`: the check ran, and a feed is
not fresh. A scheduler alerts on 7 and retries on 1.

## `--json`

Every command prints a JSON object under `--json` instead of the human rendering,
and **failures are objects too**:

```
$ kanon query NOTAFEED --json ; echo "exit $?"
{
  "error": "nothing is published for NOTAFEED: the price account ... has no data, ...",
  "code": 3
}
exit 3
```

A rejected dry run carries the chain's code as a field of its own:

```
$ kanon dry-run BTC --payload ./captured.bin --json
{
  "error": "the payload did not verify: only 2 of the 3 required authorised signers signed; fetch again or from another gateway, and check the roster if it persists (chain code 602)",
  "code": 5,
  "chain_code": 602
}
```

Answers go to stdout and failures to stderr, so a script redirecting stdout still
gets the answer on the channel it expects. The exit code is the machine-readable
part either way: a script that only checks status never has to parse anything.
