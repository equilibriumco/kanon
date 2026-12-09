# Kanon Feeds: the Basecamp mini-app (U2)

The off-chain feed dashboard (RFP-020 Usability 2, M4-19 to M4-21), built from
the M4-18 designs in [`design/`](design/README.md). It is a QML-only `ui_qml`
module over the `kanon_relayer` core module. It reimplements no part of verification: the module composes
`kanon-sdk`'s reads and `kanon_sdk::pull::verify`, which is what a consumer
program runs. It is read-only: no key, no transaction, no relayer running. It
does need the operator's relayer configuration file
([RELAYER.md](../RELAYER.md), *Or run it as a Logos module*), because the
module reads only from the sequencer and gateways that names. Those two are all
the reads take from it: `[chain] sequencer_url` and `[data_service] gateways`
are enough for a dashboard on its own, and no key file it names is opened.

- **Feeds.** Each feed Connection names (the five F7 feeds unless told
  otherwise), with its price at the feed's decimals, when it was observed, its
  age against `maxAge`, its quorum and the push-mode verdict a consumer program
  would get. The page refreshes every 10 s.
- **Feed detail.** The published price and its exact Q64.64 value, the
  registration, and the signer set.
- **Pull dry run.** Fetches a gateway's latest payload and verifies it the way a
  pull-mode program would, for any feed id typed in, listed or not. The answer is
  one of three: *would verify*, *would be refused* (with the aggregator's own
  code), or *could not check*.
- **Connection.** One sequencer and aggregator at a time, and the feeds to read
  from it: ids separated by commas, each in USD unless written `ID/QUOTE`. The
  chain has no call that lists its registrations, so a feed is shown once it is
  named here. The app remembers all three. The sequencer has to be the one the
  operator's configuration names; the module refuses any other.

Every read is `kanon_relayer.feed_status` or `kanon_relayer.dry_run` (see
`kanon-module/rust-lib/kanon_relayer.lidl`). The view has no network of its own.

## Who can reach the network through it

A Basecamp view has no network, which is why every read goes through
`kanon_relayer`. Logos's inter-module access policy is off by default, so any
module the host has loaded can call any of its methods, not only this app.

- `start`, `stop`, `validate_config` and `status` control and report the
  relayer. `start` and `validate_config` read the operator's configuration
  file (`RELAYER.md`, *Or run it as a Logos module*), never one from the
  caller, so no caller chooses which key files are read or where keys are
  sent. Any caller can still `stop` a running relayer.
- `feed_status` and `dry_run` read only from the sequencer and gateways the
  operator's configuration names; any other URL is refused before a request is
  made. So the Connection page has to name that sequencer, and a dry run one
  of those gateways. What they send: `getAccountView` calls, and a GET for one
  data service's latest packages, with the id held to letters, digits and
  dashes. What comes back: the decoded fields the contract lists, and on
  failure an error that names the endpoint and may quote its JSON-RPC error or
  HTTP status. The gateway sees the machine's address.

To let only this app call the module, start the host with a policy naming it
(Basecamp's `--access-policy`, or `LOGOS_ACCESS_POLICY`):

```sh
LogosBasecamp --access-policy \
  '{"version":1,"mode":"enforce","restrictions":{"kanon_relayer":{"allowedCallers":["kanon_ui"]}}}'
```

The bare `enforce` mode is not enough on its own. Basecamp derives its
allow-list from core modules' dependencies, and a `ui_qml` module is not
tracked as one, so this app would be refused too. Basecamp's README gives that
as the reason the policy is off by default.

## Run

```sh
nix run ./kanon-app                         # standalone, with kanon_relayer loaded
nix build ./kanon-app#lgx                   # the package Basecamp installs
```

## Test

```sh
node --test 'kanon-app/tests/unit/*.test.mjs'  # Feeds.js against the module's answers
nix build ./kanon-app#integration-test -L   # the app in a Logos host, real module
nix build ./kanon-app#basecamp-test -L      # the same, in Basecamp 0.3.0
```

Nothing under `tests/` is hand-written data. `tests/fixtures/module-answers.json`
and the generated block in `tests/dashboard.mjs` are written by kanon-module's
`the_dashboards_fixtures_are_what_the_module_answers`, and that test fails if
they go stale. Regenerate them with:

```sh
KANON_BLESS=1 cargo test --manifest-path kanon-module/rust-lib/Cargo.toml --test reads the_dashboards
```

The integration test serves that chain from a sequencer on loopback. It then
checks each feed's state, the detail page, a verified dry run, and that a
sequencer that goes down leaves no price on screen.

It runs in two hosts: the builder's logos-standalone-app, and Basecamp 0.3.0,
with the packages installed into Basecamp's user directory and the app opened
from its sidebar. Basecamp resolves every `Logos.*` import from its own copy of
the design system, which can be older than the builder's. A control only the
newer copy has compiles in one host and not the other: `LogosStatCard` did,
which is why `qml/StatCard.qml` exists. Lint against Basecamp's pinned
revision before using a new control.
