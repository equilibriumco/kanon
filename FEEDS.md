# The five feeds, their signers, and how often they publish

F7 names five feeds: BTC/USD, ETH/USD, SOL/USD, XMR/USD and ZEC/USD. Three of them are
safe to assume. The two privacy assets are not, so M2-00 went and looked before M2-11
registers anything.

All five are published on `redstone-primary-prod`, the data service the conformance
vectors were captured from. Each is signed by the same five signers, and a new round
lands about every ten seconds.

The figures below come from one five-minute sample on 2026-08-26, 112 polls two seconds
apart. Regenerate with:

```sh
python3 scripts/capture-signer-sets.py --minutes 5
```

It reports a feed as published only for rounds it actually saw, and exits non-zero
if any of the five produced none or if no request was answered. A capture that
cannot reach the gateway therefore fails rather than reporting five feeds it never
observed.

## Gateways

The figures in this file were captured from RedStone's open gateways,
`oracle-gateway-1.a.redstone.finance` and `-2.a`, which took no credentials. By
2026-11-23 those names, and `oracle-gateway-2.b`, no longer resolved: RedStone
retired the open gateways. Its SDK (`@redstone-finance/sdk` 1.0.0) fetches only
from *authenticated* gateways, `oracle-gateway.a.redstone.finance` for
`redstone-primary-prod`, which answer 403 to a request without an `x-api-key`
header. RedStone's pull-model documentation says to request a key through a form,
and that RedStone sends the gateway URL with it: two (gateway, key) pairs, the
second a fallback, at one request a second per key. The last fetch from an open
gateway recorded here is the M5-02 relayer run on 2026-10-20 (`TESTNET.md`).

So every fetch in this repository can send a key. The relayer's configuration
names a key file per gateway (`kanon-relayer/relayer.example.toml`); `kanon
submit`, `dry-run` and `roster` take `--gateway-key-file`, or
`KANON_GATEWAY_KEY_FILE`; the module's dry run sends the key its relayer
configuration gives that gateway. A key file is its owner's alone, as a signing
key is, and the key is never printed. The capture scripts below were written
against the open gateways and fetch without a key, so rerunning one needs a key
added to its request first.

Whether the signer set below changed with the move is not yet checked: the first
fetch with a key is what will tell, and `kanon roster` is the command that
compares what a gateway serves with what a feed is registered against.

## The signer set

The same five addresses sign all five feeds:

| |
|---|
| `0x51ce04be4b3e32572c4ec9135221d0691ba7d202` |
| `0x8bb8f32df04c8b654987daaed53d6b6091e3b774` |
| `0x9c5ae89c4af6aa32ce58588dbaf90d18a855b6de` |
| `0xdd682daec5a90dd295d14da4b0bec9281017b5be` |
| `0xdeb22f54738d54976c4c0fe5ce6d408e40d88499` |

Every address here was recovered from the signature over the reconstructed package and
compared against the address the gateway served beside it. Across 2,800 packages the two
agreed every time, and every package reconstructed. The recovery is the point: the roster
is the security parameter a feed is registered with, and read off the gateway's own label
it would be a claim by whoever answered the request — a wrong roster either locks a feed
out or lets a stranger in.

The five feeds are not a special case. Sweeping every feed the data service serves — 878
of them — found exactly one roster, these same five addresses, with no exception anywhere.
So sharing a roster is a property of `redstone-primary-prod` and not something F7's five
happen to have in common.

That is still an observation and not a guarantee, and the feed config stays per feed as
`verifier-core` already has it. [ADR
30](adr/0030-the-signer-set-stays-per-feed.md) records why the identical sets are stored
per feed instead of collapsed into one, and the reason is not doubt about the
measurement.

### What this does not establish

A five-minute sample shows which signers *did* sign, which is not the same as which
signers *may*. Nothing here reads a roster endpoint — the set above is the set that
actually produced packages, so a signer authorised upstream but silent through the window
would not appear in it. Registering these five registers the signers observed to be live,
and M2-08's `update_signer_set` is the path for whatever the observation missed.

The 878-feed sweep is weaker evidence than the five-feed capture, deliberately. Recovering
an address from every package the service serves is several thousand recoveries a poll, so
the sweep reads the address the gateway labels each package with. It is answering a weaker
question — whether a differing roster exists anywhere — where a gateway with no motive to
invent one is good enough. The five addresses being registered do not rest on it: those
are recovered.

The rotation rate is the other half, and it is slow. These are the same five addresses the
conformance capture recorded on 2026-08-14, twelve days earlier. Against that, the older
of the two vector sources behind the conformance suite — about two and a half years back —
was signed by five addresses with no overlap at all. So the roster turns over on a scale of
years rather than weeks, which is what makes the lag between an upstream rotation and an
admin transaction a real exposure rather than a routine event: it is rare enough that
nothing exercises the path.

## The asset ids

A feed's registration names two LEZ accounts, the asset priced and the asset it
is priced in, and the price account carries them so a consumer can check the
pair. No LEZ token stands for BTC, ETH, SOL, XMR, ZEC or USD, so a deployment
picks the ids, and this is the convention Kanon's deployments use: **the
symbol in ASCII, zero-padded to 32 bytes**.

| asset | account id |
| --- | --- |
| BTC | `4254430000000000000000000000000000000000000000000000000000000000` |
| ETH | `4554480000000000000000000000000000000000000000000000000000000000` |
| SOL | `534f4c0000000000000000000000000000000000000000000000000000000000` |
| XMR | `584d520000000000000000000000000000000000000000000000000000000000` |
| ZEC | `5a45430000000000000000000000000000000000000000000000000000000000` |
| USD | `5553440000000000000000000000000000000000000000000000000000000000` |

Each feed is its asset against USD. `scripts/deploy-aggregator.sh` registers
them with exactly these, and its record lists them; a consumer opening an order
names the same two ids, or the pair check refuses it. If LEZ gains token
accounts for any of these assets, a deployment should move to those, which
means registering again: a feed's pair cannot change once it has published.

## The publish interval

Read from each round's own timestamp rather than from the observer's clock:

| | |
|---|---|
| rounds observed | 27 |
| intervals between them | 26 |
| nominal interval | 10,000 ms — 23 of 26 |
| intervals of 20,000 ms | 3 |
| worst observed | 20,000 ms |
| mean | 11,154 ms |

The nominal cadence is ten seconds, and it is not the number a staleness window has to
survive: three of the twenty-six intervals were double it, a round skipped each time.
These are what `oracle-gateway-1` served; the capture asked no other gateway. Whether
the skips are upstream's or that gateway's is the next section's finding. A
`maxAge` floor derived from the cadence alone would reject a feed that is behaving
normally.

What the sample bounds is weaker than it looks. An earlier sample the same morning, 280
seconds long, contained a 30,000 ms interval — two consecutive rounds skipped — which this
one did not. Five minutes establishes that the worst gap is at least twenty seconds, and a
longer sample finds a longer one. Any floor built on this number needs the margin to say
so.

All five feeds advance together. Every round carried the identical timestamp on all five,
and the interval sequence was the same for each, so there is one upstream publishing cycle
here and not five.

Within a round the five packages also carried one identical timestamp, in every round of
every sample — the round's, not each signer's own. The vector capture guards against the
other case anyway, skipping a feed whose packages disagree about the moment, because a
guard that has never fired is cheaper to keep than to reason about losing.

## How old a round is when it is served

A relayer can submit a round only once a gateway serves it, so what a `maxAge` floor
has to clear starts before submission: the round is already some seconds old when it
first appears. `scripts/capture-round-lag.py` measures that age: it polls a gateway
every half second around each expected round, and takes the moment a new round first
appears against the slot the round is stamped with. The local clock is checked against
three servers' `Date` headers before and after. Every reading with an error bar under
0.2 s was 31 to 139 ms; every other reading carried an error bar wider than itself,
which is noise in reading a `Date` tick rather than drift, and the median offsets
applied were 0.13 s and 0.07 s. A round is seen on the first poll at or after it
appears, so each age is overstated by up to the half-second poll and never
understated: for a floor, the safe direction to be wrong in. Thirty minutes on 2026-10-06, both gateways at once; the captures are
`scripts/captures/round-lag-gateway-1.json` and `-2.json`.

| | `oracle-gateway-1` | `oracle-gateway-2` | the first to serve it |
|---|---:|---:|---:|
| rounds served | 163 of 179 | 180 of 180 | 180 of 180 |
| median age when first served | 12.3 s | 6.0 s | 6.0 s |
| 95th percentile | 16.5 s | 8.1 s | 8.0 s |
| oldest | 17.3 s | 10.1 s | 10.1 s |

Three things follow.

- **The relayer's figure is the right column.** It asks every configured gateway and
  takes the first usable answer, so a round reaches it when the faster gateway serves
  it: about six seconds after its slot, ten at the worst seen.
- **The gateways are not equal.** The first serves a round about six seconds after the
  second, and in this sample it never served sixteen rounds the second did. The skipped
  rounds in the previous section were measured through it alone, so at least some of
  what read as rounds RedStone skipped are rounds that gateway skipped. Running the
  relayer against one gateway costs freshness, not only redundancy.
- **Per-signer clock skew is not observable here, and does not need to be.** Every
  package in a round carries the round's slot, so no signer's own clock shows. The age
  when served already contains whatever the signers' clocks contribute, which is what
  the floor needs.

Thirty minutes bounds the oldest from below, as with the interval: a longer sample can
find an older round.

