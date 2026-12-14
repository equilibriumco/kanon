# kanon-test-gateway

A gateway that answers like a RedStone gateway, but serves recent market prices
signed by **test keys**. It is for showing the adaptor working on a public chain
while RedStone's own signatures are unavailable: their gateways now need an API
key, and a captured payload can't be submitted again once it is older than the
feed's window.

It is not a price source. The keys come from one-byte seeds and anyone can
derive them, so anyone can sign anything with them. A feed registered with them
carries test data and nothing else. The five feeds registered against RedStone's
signers refuse these packages, which is the check working.

## What it serves

`GET /data-packages/latest/{data_service}`, in the shape RedStone's gateways
use. Values are rendered as decimal numbers, and clients recover the signed
integer from them as they do from a real gateway. `kanon-relayer` and
`kanon submit` use it unchanged.

- Every answer is signed when it is served, at the current time rounded down to
  a ten-second round.
- Prices come from CoinGecko's free API, one request a minute for every feed.
  The last good price is kept if a request fails, so a feed's price may be a
  minute or two old. That's fine for test data.
- By default it serves `TEST-BTC`, `TEST-ETH`, `TEST-SOL`, `TEST-XMR` and
  `TEST-ZEC` at 8 decimals, signed by seeds 1 to 5, dated four minutes back
  (`--behind-secs`, below).
- `--feed ID=SOURCE[:DECIMALS]` serves others. The decimals must be the ones the
  feed was registered with (`kanon register --decimals`, 8 unless given): at any
  other scale no signature verifies and the client drops every package, with
  nothing saying why.
- `--api-key` makes it answer 403 to a request without that key in `x-api-key`,
  as RedStone's gateways do, so the clients' key handling is exercised too
  (`KANON_GATEWAY_KEY_FILE`).

## Use

```sh
cargo run --release -- --roster          # the five signer addresses, to register
cargo run --release                      # serve on 127.0.0.1:8090
```

Register a feed with those signers and a threshold of 3, then point any client
at `http://127.0.0.1:8090`:

```sh
export KANON_SEQUENCER_URL=https://testnet.lez.logos.co KANON_PROGRAM_ID=<program>
kanon dry-run TEST-BTC --gateway http://127.0.0.1:8090
kanon submit TEST-BTC --gateway http://127.0.0.1:8090 --key-file <your funded key>
kanon query TEST-BTC
```

To watch the chain refuse, change who signs:

| `--seeds` | what happens |
| --- | --- |
| `1,2,3,4,5` | verifies: five authorised signers, threshold 3 |
| `1,2` | refused, 602: two of the three required signers |
| `4,6,7` | the two signers outside the roster are named and left out, then 602 |

A seed named twice is refused at start-up: its two packages would be identical,
and a client keeps one, so the answer would claim more signers than it has.

### `--behind-secs`

The chain's clock is the time of its last block. A package dated more than three
minutes ahead of that clock is refused (`MAX_AHEAD_MS`, RedStone's own default).
On a chain whose blocks can be minutes apart, the v0.4.1 testnet once went about
six minutes without one, so a package signed *now* is refused until the next
block. `--behind-secs 240`, the default, dates every package four minutes back,
so it stays behind the last block; `--behind-secs 0` dates them now, which suits
a local chain producing blocks steadily. Register the feed with a window
comfortably wider than that plus the longest block gap: the maximum, 900,000 ms,
leaves room for a ten-minute gap.
