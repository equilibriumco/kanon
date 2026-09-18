# Running the relayer

M4-09. What an operator does, what healthy looks like, and what every line it
logs means.

## What it does, and what it does not

**It fetches signed RedStone packages from the DDL gateways and reconstructs the
exact integers their signatures cover. It does not submit them, and it does not
decide whether to.**

That is not a caveat hidden at the end. Deciding needs two chain reads the daemon
cannot make — the feed account, for the signer set and threshold, and the price
account, for what is already published — and submitting needs a transaction that
no task in the plan defines. A round therefore ends at a reconstructed package
and a log line saying so. Run this today and prices do not update.

What it *is* today: the whole pipeline up to that point, running headless, with
the operational behaviour the SLA needs — validated configuration, structured
logs, retry with back-off, wallet monitoring, and a shutdown that does not lose
work.

## Start it

```sh
cargo build --release --manifest-path kanon-relayer/Cargo.toml
cp kanon-relayer/relayer.example.toml /etc/kanon/relayer.toml   # then edit it
./target/release/kanon-relayer /etc/kanon/relayer.toml
```

The example is a working starting point with the reasoning for every value, and
`tests/example_config.rs` parses it, so it cannot drift from what the daemon
accepts.

Two environment variables, both optional:

| variable | effect |
| --- | --- |
| `KANON_RELAYER_LOG` | `tracing` filter, e.g. `info,kanon_relayer::gateway=debug`. Default `info`. |
| `KANON_RELAYER_LOG_JSON` | set to anything for one JSON object per line instead of text. |

## What healthy looks like

Against the two live gateways with F7's five feeds, captured from the release
build:

```
INFO relayer started data_service=redstone-primary-prod gateways=2 feeds=5 heartbeat_ms=60000 deviation_bps=50
INFO reconstructed a round; deciding needs the feed and price accounts feed=BTC packages=5 decimals=8
INFO reconstructed a round; deciding needs the feed and price accounts feed=ETH packages=5 decimals=8
...
```

One `relayer started` line, then one line per configured feed per round. A round
took **0.30 s to 0.46 s** end to end over three samples, most of it the 1.8 MB
each gateway serves.

Silence between rounds is correct: the loop sleeps until the next heartbeat.

## Exit codes

| code | meaning | restart? |
| --- | --- | --- |
| 0 | An operator asked it to stop, and it stopped cleanly. | no |
| 1 | It stopped without being asked, or could not register its signal handlers. | **yes** |
| 2 | The configuration file was refused, or could not be read. | no |
| 3 | Every gateway refused, for three consecutive rounds, for a reason no retry can change. | no |

**A supervisor should restart on 1 and on nothing else.** The daemon
distinguishes these deliberately: a configuration error is not something a
restart fixes, and reporting it as one produces a crash loop that hides the
message.

2 and 3 are both configuration errors and are kept apart because an operator can
act on the difference at three in the morning: 2 is a file that will not load, 3
is a file that loaded and named endpoints that will not serve. An earlier version
of this document described 3's condition correctly and the daemon exited **1** for
it, so a supervisor would restart into the same refusal three rounds later,
forever — @diogofriggo caught that on #83.

## When it stops by itself

Only one thing ends the run on purpose: **three consecutive rounds in which every
gateway refused for a reason no retry can change** — a 404, a 403, a redirect
into a captive portal. That is a wrong URL or a revoked credential, and stopping
is what surfaces it.

Three rather than one because the back-off doubles between them. The shipped
example points at two gateways behind one provider, so a single bot-challenge 403
reaches both at once; on the first round that is indistinguishable from a
misconfiguration, and exiting there would mean the supervisor restarts into the
same 403 and prices stop.

**Unusable data never stops it.** A package no candidate verifies, or a value the
scaler cannot read, is a property of what the service published this minute — the
live service already serves `1e-7` for some feeds, which is refused — and the
next round is new data.

**Nor does a mixture.** A gateway that was reached and served bytes this round is
evidence the endpoints are reachable, whatever was wrong with the bytes. So one
gateway serving an unreadable body beside another returning 403 — a WAF's
interstitial on one host and its refusal on the other, which is one event — is
weather, not a wrong URL. It was not, until @diogofriggo reproduced it on #82.

## Every reason a line can carry

`reason` is a stable field. Prose in `detail` may be reworded freely; these
strings may not, because alerts match on them. `tests/operator_doc.rs` checks
this table against the source, so a code added or renamed without a row here
fails the build.

### The round

| code | what happened | what to do |
| --- | --- | --- |
| `feed_not_served` | A configured feed had no usable package this round. | Nothing, unless it persists. Check the feed id against `FEEDS.md`. |
| `gateway_body_malformed` | A gateway's response was not the documented shape. | Nothing immediately; the round tries the others. Persistent means their API moved. |
| `gateway_served_no_usable_feed` | A gateway parsed but carried nothing for any configured feed. | As above. |
| `no_gateway_served_a_usable_body` | Every gateway failed or served something unreadable. | Check `verdict` on the same line before acting. |
| `round_deadline_exhausted` | The round spent its whole timeout before any gateway served something usable. | Raise `timeout_ms`, or find out why the gateways are slow. |
| `round_permanently_failing` | Three consecutive rounds of endpoint refusals. The daemon is stopping, with exit code 3. | Check the gateway URLs. This is the one that means "your configuration is wrong". |

### Why a round failed

`verdict` sits beside the round's other fields and decides what happens next.

| code | meaning | consequence |
| --- | --- | --- |
| `weather` | Something that retrying may clear. | Back off and try again. |
| `data_unusable` | This round's bytes cannot be used. | Back off and try again; the next round is new data. |
| `endpoint_refused` | The endpoint refused for a reason no retry changes. | Three in a row ends the run. |

### Fetching

| code | what happened |
| --- | --- |
| `gateway_unreachable` | The connection could not be established. |
| `gateway_timeout` | The gateway accepted the connection and then went quiet. |
| `gateway_rejected` | A status that means "later": 408 or 429. |
| `gateway_refused` | A status that does not: most 4xx, and 1xx/3xx. |
| `fetch_internal` | The fetch task itself did not run to completion. A bug here, not there. |

### A package the gateway served

| code | what happened |
| --- | --- |
| `package_signature_malformed` | Not base64, or not 65 bytes. |
| `package_signer_malformed` | The signer address was not 20 hex bytes. |
| `package_value_malformed` | The value was not a decimal the scaler can read, or did not fit 32 bytes. Exponent notation lands here. |
| `package_unverifiable` | No candidate value the gateway's rendering could stand for produces a signature by the address it reported. |

### The wallet

Off unless `[wallet]` is configured. See **A balance nothing spends** below.

| code | what happened | what to do |
| --- | --- | --- |
| `no_wallet_thresholds` | No `[wallet]` section, so monitoring is off. Said once at startup. | Nothing. This is the default and it is deliberate. |
| `wallet_account_malformed` | The configured account is not 32 bytes of hex. | Unreachable through the config loader; if you see it, a caller built a config without validating it. |
| `sequencer_unreachable` | The connection to the sequencer could not be established. | Check `sequencer_url`. |
| `sequencer_timeout` | The sequencer accepted the connection and went quiet. | Check the sequencer's health. |
| `sequencer_transport_failed` | Neither of the above — a TLS handshake, or a body that would not decode. | Check the endpoint is a sequencer. |
| `sequencer_status` | The sequencer answered a non-success status. | Check the URL and the sequencer's health. |
| `sequencer_answer_malformed` | The answer was not a JSON-RPC result carrying a balance, or exceeded 64 KiB. | Check the URL points at a sequencer and not at a proxy. |
| `sequencer_refused_the_call` | The sequencer refused `getAccountBalance`. | Check the account exists on that chain. |

A balance that cannot be read is a **warning and nothing more**. The sequencer is
not the price path, and an unreadable balance is not an empty one.

### The balance itself

`level` on the `wallet balance` line, at a severity matching it.

| code | severity | meaning |
| --- | --- | --- |
| `ample` | info | Above every threshold. |
| `low` | warn | Below `warn_below`. Top up when convenient. |
| `critical` | error | Below `critical_below`. Top up now. |
| `empty` | error | Nothing left at all. |

Three severities for four levels, and `low` warns rather than informs on purpose:
a pipeline filtered to warnings and above — which is most of them — would
otherwise drop the only notice between "fine" and "wake up".

## A balance nothing spends

**Leave `[wallet]` commented out.** It is off by default, and today that is the
right setting.

Nothing spends the balance at the pinned LEZ. `FeeDeclaration` exists at
v0.2.5-rc1 and in no released version, the public testnet answers no
`getFeeState`, and every account on it reads zero. Enable thresholds today and
the daemon reports `empty` at error level on every tick, for a balance that
cannot fall because nothing draws on it. That is an alert that trains an operator
to ignore the alert.

Configure it when fees land. The daemon says at startup that monitoring is off,
rather than staying quiet and looking content.

## Upgrading

**`sequencer_url` is now validated, and this can refuse a configuration that
started yesterday.** As of M4-07 it is held to the same transport rule as the
gateways — https anywhere, or http on loopback only — because the daemon now
sends the watched account to it. A plaintext sequencer on a non-loopback host is
refused at load, with exit code 2.

**A URL carrying credentials is refused too**, under either scheme and for both
the gateways and the sequencer: `https://user:pass@host` will not load. The DDL
gateways are public and take none, and a credential in a configuration file
reaches logs and process listings. If an authenticated endpoint is ever needed,
the answer is a header from a secret rather than a URL.

Both are load-time failures with a message naming the offending URL, not
surprises at the first tick.

## What this does not cover

Who may submit, what the relayer is trusted for, and what depends on RedStone
rather than on this code: [`CENTRALISATION.md`](CENTRALISATION.md).
