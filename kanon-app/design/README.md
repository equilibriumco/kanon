# Dashboard designs (M4-18, S7)

The designs the mini-app was built from. They were signed off on 2026-09-25,
before any QML was written.

| Screen | Board |
| --- | --- |
| Feeds overview | [`Main.png`](Main.png) |
| Feed detail (BTC) | [`FeedDetail.png`](FeedDetail.png) |
| Pull dry run, verified | [`DryRun.png`](DryRun.png) |
| Pull dry run, refused (code 605) | [`DryRunRefused.png`](DryRunRefused.png) |
| Connection, and an unreachable chain | [`Connection.png`](Connection.png) |

The built app, rendered by its integration test against a fixture chain, is the
comparison to make. `nix build ./kanon-app#integration-test` runs it.

## What is real and what is illustrative

- **Real.** The five F7 feeds, the five RedStone signers and the 3-of-5
  threshold (`FEEDS.md`). The gateway and data service. The prices, from the
  committed RedStone capture of 2026-08-14 12:29:50 UTC. BTC's exact Q64.64
  integer. The program id and BTC feed account, from the LEZ v0.2 testnet
  deployment (`TESTNET.md`); the testnet has since been reset to v0.3, so they
  were real when drawn and name nothing now. M5's deployment on the public
  v0.4.1 testnet (`TESTNET.md`, since 2026-12-02) has ids the designs could use. The
  refusal code 605, `StalePackage`, from the aggregator's own table.
- **Illustrative.** Which feed is in which state. The five rows show the five
  verdicts an operator has to tell apart, one each.

## Where each element comes from

- **Overview and detail:** `kanon_relayer.feed_status` → `FeedStatus`.
  - Price and observed time are `price` and `timestamp_ms`.
  - The age bar is `age_ms` against `max_age_ms`.
  - Quorum is `threshold` against `signers`.
  - The feed account is `feed_account`.
  - The badge is `verdict`.
- **Dry run:** `kanon_relayer.dry_run` → `DryRun`.
  - Verified shows `price`, `timestamp_ms` and `signers`.
  - Refused shows `code` and `error`.
  - No code with an error means nothing could be checked.

The price is at the feed's own decimals (62,818.95637347), with the exact Q64.64
integer beneath it. The stored value, rendered exactly, would read
62818.956373469999999999, which is not the number that was signed.

## Decided with the designs

- Refresh every 10 s, one RedStone round.
- No relayer status panel: U2 asks for feeds and a dry run.
- One chain at a time, set in Connection.

The detail board lists the data service under Registration. The app shows it
on the dry-run page instead, because it is the dry run's setting and not part
of a feed's registration on chain.

## Regenerating the PNGs

`source/` holds the boards as authored. `source/support.js` is a local stand-in
for the design tool's runtime, enough to render these five boards. Each board
renders at its own size, for example:

```sh
chromium --headless=new --hide-scrollbars --window-size=1280,800 \
  --virtual-time-budget=4000 --screenshot=Main.png "file://$PWD/source/Main.dc.html"
```

The sizes are 1280×800, except `DryRunRefused` at 1280×560 and `Connection` at
1280×640.
