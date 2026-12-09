# Running the relayer

M4-09. What an operator does, what healthy looks like, and what every line it
logs means.

This repository builds and tests the daemon; running one is outside the scope of
the work delivered here. Whoever runs it is its operator, at their own risk and
on their own legal and regulatory responsibility, and accepts the RedStone Terms
of Use by consuming RedStone's gateways through it. The code is unaudited and
not for production use -- README, *Status and disclaimer*.

## What it does, and what it does not

**It fetches signed RedStone packages from the DDL gateways, reconstructs the
exact integers their signatures cover, decides per feed whether a submission is
due, and — when `[signer]` is configured — submits.**

Submission is **off by default**, and stays off until a key file is named. See
**Submitting, and how to turn it on**. Without one the daemon does everything but
the send, and says so per feed.

A round is: fetch the gateways in parallel and take the first usable answer, read
the chain's clock and each feed's price account, decide against the heartbeat and
deviation thresholds, and submit what is due. The operational behaviour around
that is the rest of this page — validated configuration, structured logs, retry
with back-off, wallet monitoring, and a shutdown that does not lose work.

## Looking versus publishing

`heartbeat_ms` is how often a price **must** be published. `poll_ms` is how often
the daemon **looks**, and it is what paces the loop. Two numbers on purpose:
`deviation_bps` can only fire if the daemon looks between publications, because
`decide` tests the heartbeat first and a heartbeat that has already elapsed wins.
While the two were one value, the deviation threshold was configuration the code
could not act on.

A poll shorter than the time a submission takes to land in a block, about two
blocks, sends some submissions twice: the daemon remembers nothing between
rounds, so a round that runs before the last submission landed reads the old
price, finds the heartbeat still due, and submits again. The second carries the
same nonce as the first, so it fails settlement and is dropped unexecuted, at
no charge; what it costs is the round's gateway fetch, and one "failed
settlement" line in the sequencer's log. Measured on a v0.3 sequencer at a
7.5-second poll.

The same overlap defers more than duplicates. The nonce is re-read at the top
of every round, so anything a round sends while an earlier submission is still
pending reuses a nonce and is dropped the same way -- including a feed that has
only just become due, on a deviation. It goes out one poll later, once the
nonce has moved, and nothing in the daemon's own log says it was dropped: the
trace is the sequencer's "failed settlement" line. The default poll, a quarter
of the heartbeat, is well clear of this; a poll set near the block time is not.
@diogofriggo on #101.

Omit `poll_ms` and it is a quarter of the heartbeat. That costs four times the
bandwidth — each poll is the 1.8 MB every gateway serves, whatever you asked for
— and it is the price of the deviation threshold doing anything at all. Set it
equal to `heartbeat_ms` to opt out and publish on the heartbeat alone.

Every other timing derives from the poll rather than the heartbeat, because a
round has to finish before the next one is due: the fetch timeout is half of it,
the back-off ceiling a quarter, and a configuration whose timeout plus back-off
could outlast it is refused at load.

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

## Or run it as a Logos module

The same relayer runs inside a Logos Core host as the `kanon_relayer` module
(`kanon-module/`), driven by `logosctl` rather than as its own process. The
configuration is the same TOML, in a file the host's environment names:
`KANON_RELAYER_CONFIG`, else `$XDG_CONFIG_HOME/kanon/relayer.toml`, else
`~/.config/kanon/relayer.toml`. `start` and `validate_config` take no
arguments. A configuration names key files and the hosts keys are sent to, and
the host does not limit which module may call another, so the module never
takes one from a caller. That holds because a Logos host runs each module in a
process of its own (`kanon-module/host-check.sh` sees one `logos_host` per
load): the environment the module reads is the operator's, and another module
cannot set it. A host that loaded modules into one process would share the
environment, and this would no longer hold. @diogofriggo on #147. The module's
reads for the dashboard (`feed_status`, `dry_run`) go only to the sequencer
and gateways this file names.

```sh
nix build ./kanon-module#lgx                       # the package; result/ holds the .lgx
export KANON_RELAYER_CONFIG=$PWD/relayer.toml      # before the host starts: its modules inherit it
logosctl daemon start --detach                     # a headless Logos Core host
logosctl package install --file "$(find result/ -name '*.lgx')" -y
logosctl module load kanon_relayer

logosctl call kanon_relayer validate_config --json # answers the path it read
logosctl call kanon_relayer start --json
logosctl call kanon_relayer status --json          # running, ticks, last verdict
logosctl call kanon_relayer stop --json            # status then says stopped: requested

logosctl module unload kanon_relayer               # stops a running relayer first
logosctl daemon stop
```

A local build is unsigned, so the daemon installs it only with
`signature_policy: none` in `<config dir>/daemon/config.yaml`, written before
the daemon starts.

`status` is the module's monitor: `running`, the rounds completed as `ticks`,
the last round's verdict, and, once it has ended, `stopped` with the reason
(`requested`, or the reason it stopped itself, as under *When it stops by
itself*). A second `start` while one runs is refused. The logs are the
daemon's own lines, as below, written to the host's stderr.
`kanon-module/host-check.sh` runs the same steps against the built
package, and `nix run ./kanon-module#host-check` runs it; the module's
interface is `kanon-module/rust-lib/kanon_relayer.lidl`.

## What healthy looks like

With F7's five feeds and a signer configured, the lines a healthy run logs:

```
INFO relayer started data_service=redstone-primary-prod gateways=2 feeds=5 heartbeat_ms=840000 deviation_bps=50
INFO holding feed=BTC decision=hold
INFO submission accepted into the mempool; whether it executed is the next round's read feed=ETH decision=heartbeat packages=5 nonce=12 hash=...
...
```

One `relayer started` line, then one line per configured feed per round: `holding`
when nothing is due, a submission line when a heartbeat or deviation fires.
Without `[signer]`, a due feed logs `no_signer_configured` instead. A round
took **0.30 s to 0.46 s** end to end over three samples, most of it the 1.8 MB
each gateway serves.

Silence between rounds is correct: the loop sleeps until the next poll.

## Exit codes

| code | meaning | restart? |
| --- | --- | --- |
| 0 | An operator asked it to stop, and it stopped cleanly. | no |
| 1 | It stopped without being asked, or could not register its signal handlers. | **yes** |
| 2 | The configuration file was refused, or could not be read. | no |
| 3 | Every gateway refused, or the sequencer answered a zone other than `[chain] zone_id`, for at least a heartbeat and three consecutive rounds: a reason no retry can change. | no |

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

Only one thing ends the run on purpose: **every gateway refusing, for a reason
no retry can change, for at least the shortest heartbeat and at least three
consecutive rounds** — a 401 or a 403, which is a
key missing or not accepted (RedStone's gateways answer 403 to both), or a
redirect into a captive portal. Stopping is what
surfaces it. Each gateway in `gateways` takes `{ url, api_key_file }`, as
`relayer.example.toml` shows, and the key is sent as `x-api-key`. A key file that
cannot be read, or that anyone else can read, stops the daemon at startup with
exit code 2. Each round reads the files again, so a rotated key is picked up
without a restart; if one cannot be read later (mid-rotation, or emptied by a
rewrite), that gateway keeps the key last read from it for up to a poll,
and never more than 30 s, and the round logs `gateway_key_unusable`. That is
the round that caught the rewrite; by the next, a rotation is done. Past it the
gateway is left out: a file removed to retire its key stops being sent within
the poll (15 s on the shipped example, 30 s at most on any). A file that becomes
readable by anyone else is never fallen back on: its key may have been read, so
it is forgotten and the gateway left out at once. Only a round in which no
gateway has a usable key fails for it and counts toward this stop. The same URL
may be listed twice with two keys: each entry is tried on its own, by the
rounds and by the Logos Core module's dry run alike, and log lines name the key
file.

A heartbeat rather than a round count alone, because the back-off is short: on
a 60 s heartbeat it starts at 375 ms and is capped at 3.75 s, so three rounds
take about a second. A WAF's bot-challenge 403 is caught by the same rule as a
refused key, and a challenge that clears within a heartbeat costs at most one
late heartbeat while the daemon keeps running. A key the gateway will never
accept stops it a heartbeat after starting: a minute on the shipped example.
Each refused round before then logs `gateway_refused` at error level, and the
back-off line carries `refused_for_ms`. A key file removed with no other
gateway configured takes longer: the fallback first (a poll, 30 s at most),
then a heartbeat of rounds with nothing left to ask, so about a heartbeat and
the fallback before exit code 3 -- 75 s on the shipped example, 15.5 minutes
on a fifteen-minute heartbeat.

When a gateway that was sent no key answers 403, the line says so and names the
fix: give it an `api_key_file`.

**Any other refusing 4xx is retried, as an error.** A 404 or a 451 can be this
daemon's mistake or the provider's passing state: a path mid-migration, a block
for one region. The shipped example points at two gateways behind one provider,
so one such answer reaches both at once, and a daemon that exited on it would be
gone when the gateways recovered (R.4). So each such round logs `gateway_denied`
at error level, which is what to alert on, and backs off; once a gateway answers
again, the next round publishes. A mistyped URL also lands here and is retried
until someone acts on that error line.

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
| `feed_id_too_long` | A feed id is longer than the 32 bytes it is padded into on chain, so no account derives from it. | Unreachable through the config loader, which refuses it as `FeedIdTooLong`; if you see it, a caller built a config without validating it. |
| `gateway_body_malformed` | A gateway's response was not the documented shape. | Nothing immediately; the round tries the others. Persistent means their API moved. |
| `gateway_served_no_usable_feed` | A gateway parsed but carried nothing for any configured feed. | As above. |
| `no_gateway_served_a_usable_body` | Every gateway failed or served something unreadable. | Check `verdict` on the same line before acting. |
| `round_deadline_exhausted` | The gateway phase spent its share of the round -- three quarters of `timeout_ms` -- before any gateway served something usable; or the chain phase ran out of the remaining quarter before a submission could be sent. | Raise `timeout_ms`, or find out why the gateways are slow. The `untried` field on the same line says whether any gateway was left. |
| `round_permanently_failing` | Endpoint refusals, or `zone_mismatch`, for at least a heartbeat (`refused_for_ms`) and three consecutive rounds. The daemon is stopping, with exit code 3. | Check the gateway URLs, or `zone_id` against the chain. This is the one that means "your configuration is wrong". |

### The decision, per feed

`decision` says why a feed published when it did. A round reads the chain's own
clock and the feed's price account, then compares.

| code | meaning |
| --- | --- |
| `first_publication` | Nothing is published yet, so the first observation is worth publishing. |
| `heartbeat` | The heartbeat elapsed. Due whatever the price did. |
| `deviation` | The price moved past `deviation_bps` before the heartbeat came round. |
| `hold` | Neither. The line carries both numbers, so you can see how close it came. |

**A gateway can hold back a deviation, not a heartbeat** (QA #432). The price a
round compares is the median of every package the gateway served for the feed,
whatever signed it: deciding `hold` reads no registration, so the daemon cannot
tell the roster's packages from a stranger's until a feed is due. A gateway
that adds packages at the published price can keep that median still and the
`deviation` trigger quiet until the heartbeat, which publishes on time whatever
it serves. The `package_from_unregistered_signer` line is logged only once a
feed is due, so a feed held this way logs nothing but `hold`. The heartbeat is
the bound; configure gateways you trust, and a heartbeat you can live with as
the slowest a price follows the market.

### Deciding, and what stops it

| code | what happened | what to do |
| --- | --- | --- |
| `no_candidate_price` | The packages carried no value for this feed that converts to a price. | Check `decimals` for the feed. |
| `clock_account_undecodable` | The clock program's state on the clock account did not decode, so there is no chain time to measure a heartbeat against. | Check the sequencer is a LEZ sequencer at the pinned version. |
| `price_account_undecodable` | The price account exists and holds bytes that are not a price account. | Check `program_id`: an address that decodes as somebody else's account is usually the wrong program. Not the same as an unwritten account, which is a first publication. |
| `program_id_malformed` | `[chain] program_id` is not 32 bytes of hex, so no account derives from it. On LEZ it is the aggregator's program account: the account its program header lives in. | Refused at load with exit code 2. If you see this line rather than that refusal, a caller built a config without validating it. |

### Submitting

Off unless `[signer]` is configured. See **Submitting, and how to turn it on**.

| code | what happened | what to do |
| --- | --- | --- |
| `no_signer_configured` | A submission was due and no `[signer]` is configured, so nothing was sent. | Nothing. This is the default. |
| `no_nonce_this_round` | A submission was due and the signer's nonce could not be read, so nothing was sent. | Check the sequencer. The round logs the read's own reason beside this. |
| `no_zone_this_round` | A submission was due and the chain's zone (`getZoneId`) could not be read, so nothing was signed or sent. Every signature is bound to the zone, so no submission can go out until it is. | Check that `sequencer_url` is a LEZ v0.4.1 sequencer: an older one does not answer `getZoneId`. The round logs the read's own reason beside this. |
| `zone_mismatch` | A submission was due and the sequencer answered a zone other than `[chain] zone_id`, so nothing was signed or sent. Logged at error with `served` and `configured`. The round counts as failed: the daemon backs off, and stops with `round_permanently_failing` and exit code 3 if it persists. | Check that `sequencer_url` is the chain you meant. If the chain was reset, it is a new zone: set `zone_id` to what `getZoneId` now answers. |
| `signer_key_unusable` | The key file could not be read, or is readable by somebody other than its owner. | Rotate the key, then `chmod 600`. |
| `gateway_key_unusable` | A gateway's `api_key_file` could not be read, is readable by somebody other than its owner, or holds no key. The gateway keeps the key last read from the file for up to a poll, 30 s at most (`unusable_for_ms` says how long so far), never for an exposed file; one with no key to use is not asked. Only when no gateway is left does the round fetch nothing, and a heartbeat of such rounds then stops the daemon: about a heartbeat and the fallback after the file went. | Restore the file, or rotate the key if anyone else could read it, then `chmod 600`. |
| `submission_key_invalid` | The key file's 32 bytes are not a key. Since LEZ v0.4.1 any 32 bytes are an account secret, so this is not expected; it stays so a refusal later is not a new code. | Generate a real key. |
| `submission_instruction_malformed` | The instruction would not encode. | A bug here, not a configuration error. |
| `submission_envelope_malformed` | The transaction would not encode. | As above. |
| `feed_paused` | A submission was due and the feed is paused on chain, so nothing was sent. | Nothing, unless the pause is a mistake: the admin runs `kanon unpause <feed>`. Not sent because the program would refuse it and LEZ charges for a refused transaction. |
| `heartbeat_outlasts_window` | A submission is due for a feed whose registered `max_age_ms` is shorter than the oldest its price can get before the replacement lands. The heartbeat runs from the round's own slot, which is up to 20 seconds old when published (`round_age_ms`); the relayer looks every `poll_ms`, so the replacement goes out at the first poll after it falls due; and it takes up to 30 seconds to land. The line carries `poll_ms`, `round_age_ms` and `worst_price_age_ms`. Its published price goes stale between publications, and consumers refuse it for part of every heartbeat. The submission is still sent. | Lower `heartbeat_ms` below the feed's window, less the 30 seconds, or set a `poll_ms` that divides it. |
| `feed_not_registered` | A submission was due and the feed account holds no registration. | `kanon register` the feed, or check `program_id`. |
| `feed_retired` | A submission was due and the feed was deregistered. | Register it again, or remove it from the configuration. |
| `feed_account_undecodable` | The aggregator's state on the feed account holds bytes that are not a registration. | Check `program_id`. |
| `package_from_unregistered_signer` | The gateway served a package for the feed from a signer its roster does not hold, named in `signer`. The package is left out; the rest are sent. | Compare `signer` with `FEEDS.md` and RedStone's roster. A signer RedStone added is a rotation to make (`RUNBOOK.md`, *Rotate a feed's signer set*); one nobody knows is worth asking RedStone about. Left out because the program refuses a whole payload over one package from outside the roster, and LEZ charges for the refusal. |
| `roster_short_of_threshold` | A submission was due and, once strangers were left out, fewer of the roster's signers were served than the threshold needs, so nothing was sent. | Usually transient: the gateway served a thin round, and the other gateways are asked for the feed in the same round (`gateway_served_unusable_round`). If it persists, the roster has drifted from RedStone's; see `package_from_unregistered_signer` beside it. |
| `no_complete_round` | A submission was due and no single round was signed by as many of the roster as the threshold needs: the gateway's "latest" mixes rounds, a signer lagging behind. Nothing was sent, since the program refuses packages from two rounds (603). | Usually transient. The other gateways are asked for the feed in the same round (`gateway_served_unusable_round`). |
| `round_not_newer` | A submission was due and the gateway's newest complete round is no newer than the published one, so the program would refuse it (703). Nothing was sent. | A gateway stuck on an old round, or a cache. The other gateways are asked in the same round; if every one serves the old round, the round fails and backs off. |
| `round_unverifiable` | A submission was due and the round does not verify against the registration and the chain's clock: most often a round outside the feed's window, which the chain reverts and charges at the whole gas limit. `detail` carries the chain's code. Nothing was sent. | Look at the gateway's freshness and at the feed's `max_age_ms`. The other gateways are asked in the same round. |
| `gateway_served_unusable_round` | The gateway that won the round served a round the chain would refuse for one or more due feeds (`feeds`). It is dropped for the rest of the round and the other gateways are asked for those feeds. | Nothing, if another gateway serves a usable round. A gateway that does this every round is serving stale data: take it out of `gateways`. |

### Why a round failed

`verdict` sits beside the round's other fields and decides what happens next.

| code | meaning | consequence |
| --- | --- | --- |
| `weather` | Something that retrying may clear. | Back off and try again. |
| `data_unusable` | This round's bytes cannot be used. | Back off and try again; the next round is new data. |
| `endpoint_refused` | The endpoint refused for a reason no retry changes. | A heartbeat of them, three rounds at least, ends the run. |

### Fetching

| code | what happened |
| --- | --- |
| `gateway_unreachable` | The connection could not be established. |
| `gateway_timeout` | The gateway accepted the connection and then went quiet. |
| `gateway_rejected` | A status that means "later": 408 or 429. |
| `gateway_refused` | A status that does not: 401 and 403 (a key missing or not accepted), and 1xx/3xx. A redirect is not followed, so a gateway's key never goes to a host nobody configured. A heartbeat of it on every gateway stops the daemon. |
| `gateway_denied` | Any other 4xx, such as 404. Retried at the back-off and logged as an error; check the URL if it persists. |
| `fetch_internal` | The fetch task itself did not run to completion. A bug here, not there. |
| `gateway_oversized` | The answer passed 8 MiB, which no gateway response needs (the live service's is about 1.8 MB), and was abandoned rather than buffered. Retried; if it persists, the URL is not a gateway. |

### A package the gateway served

| code | what happened |
| --- | --- |
| `package_signature_malformed` | Not base64, or not 65 bytes. |
| `package_signer_malformed` | The signer address was not 20 hex bytes. |
| `package_value_malformed` | The value was not a decimal the scaler can read, or did not fit 32 bytes. Exponent notation lands here. |
| `package_unverifiable` | No candidate value the gateway's rendering could stand for produces a signature by the address it reported. |

### The wallet

Off unless `[wallet]` is configured. See **Paying for submissions** below.

| code | what happened | what to do |
| --- | --- | --- |
| `no_wallet_thresholds` | No `[wallet]` section, so monitoring is off. Said once at startup. | Nothing. This is the default and it is deliberate. |
| `wallet_account_malformed` | The configured account is not 32 bytes of hex. | Unreachable through the config loader; if you see it, a caller built a config without validating it. |
| `sequencer_unreachable` | The connection to the sequencer could not be established. | Check `sequencer_url`. |
| `sequencer_timeout` | The sequencer accepted the connection and went quiet. | Check the sequencer's health. |
| `sequencer_transport_failed` | Neither of the above — a TLS handshake, or a body that would not decode. | Check the endpoint is a sequencer. |
| `sequencer_status` | The sequencer answered a non-success status. | Check the URL and the sequencer's health. |
| `sequencer_answer_malformed` | The answer was not a JSON-RPC result the call can use -- wrong envelope, a `sendTransaction` result that is not a hash, or over 64 KiB. | Check the URL points at a sequencer and not at a proxy. |
| `sequencer_refused_the_call` | The sequencer refused the call -- the balance read, an account read, the nonce read or the send. | Check the account exists on that chain, and that the sequencer serves the method. |
| `https_client_unbuildable` | The TLS stack would not build, so no endpoint can be reached. Said once, at startup, and the daemon stops. | A broken system certificate store or a platform without one. Nothing in the configuration causes this. |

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

## Submitting, and how to turn it on

**The daemon does not submit unless `[signer]` names a key file.** Without it a
round still fetches, reconstructs, reads the chain and decides — and logs
`no_signer_configured` for each feed that was due. That is the default on
purpose: a relayer that starts submitting because a dependency was upgraded is
worse than one that says it is not configured to.

```toml
[signer]
key_file = "/etc/kanon/relayer.key"
```

The file holds the account's secret as 64 hex characters, and **nothing
else** -- the same 32 bytes a LEZ wallet keeps for a public account. Since LEZ
v0.4.1 an account signs with a fresh key per nonce derived from that secret, and
its id is derived from it too, so a file written for an earlier LEZ names a
different account here: fund the one `kanon` prints as the signer. It is read at startup and again per submission, never held in memory
between them, and never written to a log.

The daemon refuses a key file any other user can read. A key that has been
world-readable is a key that has to be treated as disclosed: rotate it, then

```sh
chmod 600 /etc/kanon/relayer.key
```

A path rather than the key inline, for the reason credentials are refused in a
URL: a key in a configuration file reaches logs, process listings and backups.

**Pin the zone you mean to sign for.** Each signature covers a zone, and is
valid on the chain that zone names. The daemon asks the sequencer for it every
round, so a sequencer answering another chain's zone would be handed
signatures valid there. With `[chain] zone_id` set to what `getZoneId` answers
for your chain, a round whose sequencer answers any other zone signs nothing
and logs `zone_mismatch`. That round counts as failed, so the daemon backs off,
and after a heartbeat and three such rounds it stops with exit code 3, as it does
for a gateway that refuses: no retry changes the zone. A devnet reset is a new
zone, so update it then (QA #432).

```toml
[chain]
zone_id = "<64 hex, as getZoneId answers>"
```

**What a successful send means.** `submission accepted into the mempool` means
the bytes were queued — not that they executed. A transaction that fails still
returns a hash and leaves every account untouched. Whether a submission
published is the *next* round's read of the price account, which is where
`decision` will say `hold` instead of `heartbeat`.

## Paying for submissions

**Every submission pays a fee on LEZ, and the signing key pays it.** A
transaction without a fee declaration is refused at the sequencer's door, so the
daemon declares one on every send: the signer as payer, `[chain] gas_limit` as
the most cycles it may run, and a `max_fee` sized by the LEZ wallet's own rule.

```toml
[chain]
# gas_limit = 3570000   # unset by default; at most 10000000
```

Gas is cycles, one for one. **Unset, each submission declares what its feed's
roster needs**: 320,000 plus 650,000 per registered signer, so 3,570,000 for
five and 8,120,000 for twelve, the most a feed may register. The 320,000
covers a payload padded to the longest the decoder reads, which costs the
same whatever the roster. A submission
costs about 605,000 per signer (3.1M for five, `COSTS.md`), and
`methods/tests/phases.rs` holds the declared figure above the measured one for
every roster size. Set `gas_limit` only to override it for every feed.

Sized rather than fixed because the limit counts twice. A block admits a
transaction only while the gas it has already charged plus that transaction's
declared limit fits 10,000,000, so a five-signer submission at 3,570,000 leaves
room for two more where a flat 8,000,000 would leave room for none. And a
transaction that runs out of gas, or panics, is charged the whole limit.

A submission the program **refuses** is charged what it ran, not the limit:
Kanon's programs refuse with a non-zero exit, which LEZ meters, rather than a
panic, which it does not. The refusal's code is in the sequencer's log as
`kanon:<code> <cause>`, and LEZ reports the exit code, the code divided by 100.
The daemon still reads the registration first and does not send to a paused or
retired feed, because a refusal is not free either.

A round outside its feed's freshness window is **not** a refusal. The feed
accepts it and states the window, LEZ checks the window after the program has
run, and a transaction outside it is charged the whole limit (`COSTS.md`). So
the daemon checks each round before signing it: newer than the published
price, and verified against the registration and the chain's clock, as
`kanon submit` does. A round that fails is not sent (`round_not_newer`,
`round_unverifiable`).

A value outside `1..=10000000` is refused at load: above it no block can run the
transaction, and zero runs nothing.

**Each due feed costs one more read.** A submission carries the feed's
registration, so a round reads the feed account once a feed is both due and
signable -- one extra `getAccountView` per due feed per round, on top of the
price read every configured feed already costs. On a large feed set that is
sequencer load worth sizing for; on a round where nothing is due it is nothing.

**A rotation can race a submission, and that is not an incident.** The
registration is read when the round decides, and the program verifies against
the one it holds when the transaction executes. If the admin rotates the signer
set, pauses or retires the feed in between, the submission lands if it still
verifies and is otherwise refused (601 or 602, or 103 or 106), and LEZ charges
what the refusal ran. Expect one such refusal per feed per change; the next
round reads the new registration and carries on.

The signer's account needs a balance for any of this to happen, which is what
`[wallet]` watches:

```toml
[wallet]
account = "<the signer's account, hex>"
warn_below = 1000000000
critical_below = 100000000
```

Size the thresholds against what a round spends at your cadence and roster, not
against these numbers: the daemon logs the balance every tick, and a week of
that is the figure to size from.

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

**`poll_ms` moved what the timing rules measure against, and this too can refuse
a configuration that started yesterday.** Every derived value and every rule --
the fetch timeout, the back-off ceiling and first wait, and the sum rule that
refuses a round which could outlast its interval — is computed from the poll
interval now rather than from the heartbeat. Omit `poll_ms` and that is a quarter
of the heartbeat, so each bound is four times tighter than before.

Concretely: `heartbeat_ms = 60000` with `timeout_ms = 20000` was valid and is now
refused, because the derived poll is 15000 ms and a fetch may not outlast the
round it belongs to. Set `poll_ms = 60000` to keep the old behaviour exactly — at
the cost of `deviation_bps` never firing, which is the trade that section
describes — or lower `timeout_ms`.

Two derived values move even where nothing is refused. At the shipped
fifteen-minute heartbeat the back-off ceiling goes from 60000 ms to 56250 ms and
the first wait stays 1000 ms. And the smallest workable heartbeat rises from
about 10 ms to about 40 ms, which only ever affected test fixtures.

## What this does not cover

Who may submit, what the relayer is trusted for, and what depends on RedStone
rather than on this code: [`CENTRALISATION.md`](CENTRALISATION.md).
