#!/usr/bin/env python3
"""Measure how old a RedStone round already is when a gateway first serves it.

Run by hand, like the captures next to it:

    python3 scripts/capture-round-lag.py --minutes 30 > target/round-lag.json

# Why this, and not a signer's clock skew

`MANIPULATION-ANALYSIS.md` names three terms under the minimum `maxAge`: the
publish interval, submission latency, and the skew between a signer's clock and
the sequencer's. The third cannot be read per signer. `FEEDS.md` records that
every package in a round carries the round's timestamp, identical across the five
signers, and the timestamp sits on a ten-second boundary: it is the slot the round
is for, not the moment anyone signed it. What can be read is the age of a round
when it first becomes fetchable -- the slot's distance from the moment the
gateway serves it -- and that is the quantity the floor needs, because a relayer
cannot submit a package before it can fetch it. It includes the signers' clocks
against true time, their signing and aggregation, and the gateway's caching.

# Against which clock

This machine's, corrected to true time. NTP is not always reachable, so the
offset is measured from HTTP `Date` headers: a server's `Date` has one-second
resolution, but polling until it ticks over pins the server's second boundary to
within the request's round trip. Measured before and after the sample, against
several servers, and reported, so a drifting or unsynchronised clock shows rather
than hiding inside the lag.

# Why adaptive polling

There is no per-feed endpoint; every request is the whole service, about 400 KB
compressed. Polling every half second for half an hour would be 3,600 of them.
Once a round has been seen, the next is not due for ten seconds, so the sampler
sleeps until just before the earliest lag seen so far and polls from there. A
round's lag is then known to the poll interval, and a skipped round shows as a
gap rather than as a long lag.
"""

import argparse
import gzip
import json
import statistics
import sys
import time
import urllib.request

DEFAULT_GATEWAY = "https://oracle-gateway-1.a.redstone.finance"
SERVICE = "redstone-primary-prod"
FEED = "BTC"
SLOT_MS = 10_000
# Servers whose `Date` ticks on a plain HEAD. Cloudflare and Wikipedia refuse
# HEAD (403), and GitHub and the RedStone gateway served a `Date` that did not
# change within the budget, so they are not here.
CLOCK_SERVERS = [
    "https://www.google.com",
    "https://www.apple.com",
    "https://www.microsoft.com",
]


def fetch_round(gateway):
    """The newest round's slot, in ms, and the local time the answer arrived."""
    url = f"{gateway}/data-packages/latest/{SERVICE}"
    request = urllib.request.Request(url, headers={"Accept-Encoding": "gzip"})
    with urllib.request.urlopen(request, timeout=10) as response:
        raw = response.read()
        encoding = response.headers.get("Content-Encoding")
    arrived = time.time()
    body = gzip.decompress(raw) if encoding == "gzip" else raw
    packages = json.loads(body)[FEED]
    stamps = {p["timestampMilliseconds"] for p in packages}
    # One round at a time is what FEEDS.md records; if a gateway ever serves a
    # mixed set, the newest is the round a relayer would submit.
    return max(stamps), len(packages), arrived


def date_header(url):
    request = urllib.request.Request(url, method="HEAD")
    sent = time.time()
    with urllib.request.urlopen(request, timeout=10) as response:
        date = response.headers.get("Date")
    received = time.time()
    return date, sent, received


def clock_offset(url, budget_s=4.0):
    """Server time minus local time, in seconds, from the moment `Date` ticks.

    Polls until the header changes. The new second began somewhere between the
    request that saw the old value being answered and the one that saw the new
    value being sent; the midpoint is the estimate, and half the gap is its
    error.
    """
    from email.utils import parsedate_to_datetime

    previous, _, previous_received = date_header(url)
    deadline = time.time() + budget_s
    while time.time() < deadline:
        date, sent, received = date_header(url)
        if date != previous:
            tick_server = parsedate_to_datetime(date).timestamp()
            tick_local = (previous_received + sent) / 2
            return tick_server - tick_local, (sent - previous_received) / 2 + (received - sent)
        previous, previous_received = date, received
    raise RuntimeError(f"{url}: Date did not change within {budget_s} s")


def offsets():
    found = []
    for url in CLOCK_SERVERS:
        try:
            offset, error = clock_offset(url)
            found.append({"server": url, "offset_ms": round(offset * 1000), "error_ms": round(error * 1000)})
        except Exception as error:  # noqa: BLE001 -- reported, not fatal
            found.append({"server": url, "failed": str(error)})
    return found


def summary(lags):
    ordered = sorted(lags)
    def at(q):
        return ordered[min(len(ordered) - 1, int(q * len(ordered)))]
    return {
        "rounds": len(ordered),
        "min_ms": ordered[0],
        "median_ms": round(statistics.median(ordered)),
        "p95_ms": at(0.95),
        "max_ms": ordered[-1],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--minutes", type=float, default=30)
    parser.add_argument("--gateway", default=DEFAULT_GATEWAY)
    parser.add_argument("--poll-ms", type=int, default=500)
    args = parser.parse_args()

    before = offsets()
    started = time.time()
    end = started + args.minutes * 60
    rounds = []
    seen = None
    earliest_lag_ms = None
    polls = 0
    failures = 0

    while time.time() < end:
        try:
            slot, signers, arrived = fetch_round(args.gateway)
        except Exception as error:  # noqa: BLE001 -- counted, not fatal
            failures += 1
            print(f"poll failed: {error}", file=sys.stderr)
            time.sleep(args.poll_ms / 1000)
            continue
        polls += 1
        if seen is None:
            # The first round was already up when we arrived: its lag is unknown.
            seen = slot
        elif slot > seen:
            lag_ms = round(arrived * 1000) - slot
            rounds.append({"slot_ms": slot, "first_seen_local_ms": round(arrived * 1000),
                           "lag_local_ms": lag_ms, "slots_advanced": (slot - seen) // SLOT_MS,
                           "signers": signers})
            print(f"round {slot}: +{lag_ms} ms, {signers} signers", file=sys.stderr)
            seen = slot
            earliest_lag_ms = lag_ms if earliest_lag_ms is None else min(earliest_lag_ms, lag_ms)
            # Sleep to just before the next round is likely: the next slot plus
            # the earliest lag seen, less two poll intervals of margin.
            wake_ms = slot + SLOT_MS + earliest_lag_ms - 2 * args.poll_ms
            pause = wake_ms / 1000 - time.time()
            if pause > 0:
                time.sleep(pause)
            continue
        time.sleep(args.poll_ms / 1000)

    after = offsets()
    usable = [o["offset_ms"] for o in before + after if "offset_ms" in o]
    offset_ms = round(statistics.median(usable)) if usable else 0
    for r in rounds:
        r["lag_ms"] = r["lag_local_ms"] + offset_ms

    print(json.dumps({
        "gateway": args.gateway,
        "service": SERVICE,
        "feed": FEED,
        "started_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(started)),
        "minutes": args.minutes,
        "poll_ms": args.poll_ms,
        "polls": polls,
        "poll_failures": failures,
        "clock_offsets_before": before,
        "clock_offsets_after": after,
        "clock_offset_applied_ms": offset_ms,
        "rounds_skipped": sum(r["slots_advanced"] - 1 for r in rounds),
        "lag": summary([r["lag_ms"] for r in rounds]) if rounds else None,
        "rounds": rounds,
    }, indent=2))


if __name__ == "__main__":
    main()
