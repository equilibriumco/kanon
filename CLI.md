# `kanon`

One tool for both of Kanon's audiences: an operator running a feed, and a
consumer asking what a feed says. Five commands, one exit-code scheme, and a
`--json` mode for the caller that is a script rather than a person.

Built from `kanon-cli/`, which is its own workspace. `cargo build --release
--manifest-path kanon-cli/Cargo.toml` leaves the binary at
`kanon-cli/target/release/kanon`.

## Two things every command needs

| flag | environment | what it is |
| --- | --- | --- |
| `--sequencer` | `KANON_SEQUENCER_URL` | The LEZ sequencer's JSON-RPC endpoint. |
| `--program` | `KANON_PROGRAM_ID` | The deployed aggregator, hex, as `TESTNET.md` publishes it. |

Both are global: they may appear before or after the subcommand. Setting them in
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
price      65000
           1199040364791869440000 (Q64.64)
observed   1789384820000 ms
```

The price is rendered digit by digit from the stored `Q64.64` rather than through
a float, so what is printed is the value on the account. A tenth comes out as
`0.099999999999999999`, which is what it is.

Needs no key and signs nothing.

## Writing

All four writing commands need a key, and three of them need the **admin's** key.

| flag | environment | what it is |
| --- | --- | --- |
| `--key-file` | `KANON_KEY_FILE` | A file holding the signing key as 64 hex characters. |

The file must be readable by nobody but its owner — `chmod 600` — and the command
refuses to run otherwise, before it touches the network. A trailing newline is
fine, which is how a file written by `echo` arrives.

Every one of these prints the account it signed as. That is the field to compare
against the admin config when a transaction is accepted and nothing happens: the
aggregator checks the signature against the admin it stores, and a wrong key is
refused on chain rather than here.

> **`sendTransaction` returning a hash means queued, not executed.** Every
> writing command says so and stops there. `kanon query` after the next block is
> what shows whether it took.

### `kanon submit <feed> --gateway <url>`

Fetch a RedStone gateway, recover the exact signed values, and push one price.

```
$ kanon submit BTC --gateway https://oracle-gateway-1.a.redstone.finance
feed       BTC (5 packages)
submitted
signer     645e00b6de254b082aff89ed5ecb2447d010df94e8404b12ece11ea5f44264ba
nonce      7
hash       0x9f2c...
```

| flag | default | what it is |
| --- | --- | --- |
| `--gateway` (`KANON_GATEWAY`) | — | A RedStone DDL gateway. |
| `--data-service` | `redstone-primary-prod` | The service the gateway serves. |
| `--decimals` | `8` | The scale this feed is published at. |

This is the relayer's round, once, by hand: one gateway, one request, no retry,
no heartbeat and no deviation. It is for a feed that has just been registered and
has nothing on its account yet, a chain being brought up, or an operator checking
that a key and a program id work before pointing a daemon at them. Keeping a feed
fresh is `kanon-relayer`'s job — see `RELAYER.md`.

`--decimals` matters and is easy to get wrong. The gateway renders each value as
a JSON number and the signature covers an *integer* at the feed's scale, so the
integer is recovered rather than read. At the wrong scale no candidate verifies,
every package is dropped, and the command exits 3 saying the gateway served
nothing usable. `FEEDS.md` records what the service publishes at.

### `kanon register <feed>` — admin only

Bring a feed into existence.

```
$ kanon register BTC \
    --base  <32 bytes of hex> \
    --quote <32 bytes of hex> \
    --decimals 8 \
    --max-age-ms 180000 \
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

## What the exit codes mean

Borrowed from the relayer's, because an operator running both should not have to
learn two schemes.

| code | meaning |
| --- | --- |
| 0 | it worked |
| 1 | the chain or the network would not cooperate; retrying may help |
| 2 | the arguments or the key were wrong; retrying will not help |
| 3 | the chain answered and there is nothing there |
| 4 | a bug in `kanon`: it produced an answer it could not render |

3 is separate from 2 because the two are not alike to a caller. A feed that has
never published is a true answer to the question asked — and a feed registered an
hour ago will publish later, so telling a script "retrying will not help" would be
wrong. It is not 0 either: a script asking for a price must not read "no price" as
success.

4 exists so the other three stay true. No input reaches it.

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

Answers go to stdout and failures to stderr, so a script redirecting stdout still
gets the answer on the channel it expects. The exit code is the machine-readable
part either way: a script that only checks status never has to parse anything.
