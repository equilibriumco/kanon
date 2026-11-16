#!/usr/bin/env python3
"""Fill the monthly operating report from the operator's logs (M5-16).

    python3 scripts/monthly-report.py --month 2026-10 --network "the LEZ testnet" \\
        --freshness-log freshness.jsonl --roster-log roster.jsonl [--ledger ledger.jsonl] \\
        > report-2026-10.md

The logs are what the scheduled watches write: each `kanon freshness --json` and
`kanon roster --json` run appended to its file, one report after another. The
ledger is `scripts/fee-ledger.py`'s. The template is
`ops/monthly-operating-report.md`; its measured sections are filled here and its
written ones are left for the operator.

A run belongs to the month its chain time falls in: `now_ms` for a freshness
check, the newest round watched for a roster watch. A run that failed wrote
nothing to stdout, so it is absent rather than counted: the report says how many
checks it rests on.
"""

import argparse
import importlib.util
import json
import os
import sys
from collections import defaultdict
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from lez import Refused  # noqa: E402 -- what the ledger raises for a bad file

TEMPLATE = os.path.join(HERE, "..", "ops", "monthly-operating-report.md")


def load_ledger_module():
    spec = importlib.util.spec_from_file_location("fee_ledger", os.path.join(HERE, "fee-ledger.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def reports(path):
    """Every JSON object in `path`, which holds them one after another, pretty-printed
    or not, as appending `--json` output leaves them."""
    with open(path, encoding="utf-8") as log:
        text = log.read()
    decoder = json.JSONDecoder()
    at, out = 0, []
    while True:
        while at < len(text) and text[at].isspace():
            at += 1
        if at == len(text):
            return out
        value, at = decoder.raw_decode(text, at)
        out.append(value)


def month_of(ms):
    return datetime.fromtimestamp(ms / 1000, timezone.utc).strftime("%Y-%m")


def availability(path, month):
    runs = [r for r in reports(path) if month_of(r["now_ms"]) == month]
    if not runs:
        return "No freshness checks this month.\n"
    counts = defaultdict(lambda: defaultdict(int))
    for run in runs:
        for feed in run["feeds"]:
            counts[feed["feed"]][feed["state"]] += 1
    rows = []
    for feed in sorted(counts):
        c = counts[feed]
        in_window = c["fresh"] + c["going_stale"]
        out_of_window = c["stale"] + c["unpublished"]
        served = in_window + out_of_window
        share = f"{100 * in_window / served:.2f}%" if served else "n/a"
        rows.append(f"| {feed} | {served + c['paused']} | {in_window} | {out_of_window} | {c['paused']} | {share} |\n")
    return (
        f"{len(runs)} checks.\n\n"
        "| feed | checks | in window | stale or unpublished | paused | in window, of checks not paused |\n"
        "| --- | ---: | ---: | ---: | ---: | ---: |\n" + "".join(rows)
    )


def roster(path, month):
    runs = [
        r for r in reports(path)
        if r.get("rounds") and month_of(max(x["timestamp_ms"] for x in r["rounds"])) == month
    ]
    if not runs:
        return "No roster watches this month.\n"
    per = defaultdict(lambda: {"runs": 0, "drift": 0})
    # Per address, in how many watches it was seen: silent once is a signer that
    # missed rounds, silent in every watch is a removal upstream, and the runbook
    # acts on the difference. @diogofriggo on #119.
    strangers, silent = defaultdict(lambda: defaultdict(int)), defaultdict(lambda: defaultdict(int))
    for run in runs:
        key = (run["feed"], run["gateway"])
        per[key]["runs"] += 1
        per[key]["drift"] += int(run["drift"])
        for address in run["strangers"]:
            strangers[run["feed"]][address] += 1
        for address in run["silent"]:
            silent[run["feed"]][address] += 1
    watches = defaultdict(int)
    for (feed, _), v in per.items():
        watches[feed] += v["runs"]
    rows = "".join(
        f"| {feed} | {gateway} | {v['runs']} | {v['runs'] - v['drift']} |\n" for (feed, gateway), v in sorted(per.items())
    )
    seen = []
    for feed in sorted(set(strangers) | set(silent)):
        for kind, found in (("stranger", strangers[feed]), ("silent", silent[feed])):
            for address in sorted(found):
                seen.append(f"- {feed}: {kind} {address}, in {found[address]} of {watches[feed]} watches\n")
    return (
        f"{len(runs)} watches.\n\n"
        "| feed | gateway | watches | matching the roster |\n| --- | --- | ---: | ---: |\n"
        + rows
        + "\n"
        + ("".join(seen) if seen else "No stranger or silent signer was seen.\n")
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--month", required=True, help="YYYY-MM")
    parser.add_argument("--network", required=True, help='e.g. "the LEZ testnet"')
    parser.add_argument("--freshness-log", required=True)
    parser.add_argument("--roster-log", required=True)
    parser.add_argument("--ledger", help="the fee ledger; omit and the section says there is none")
    args = parser.parse_args()
    if len(args.month) != 7 or args.month[4] != "-":
        print("[report] refused: --month is YYYY-MM", file=sys.stderr)
        return 2
    try:
        if args.ledger:
            ledger = load_ledger_module()
            fees = ledger.markdown(ledger.month_summary(ledger.entries(args.ledger), args.month))
        else:
            fees = "No fee ledger was given.\n"
        with open(TEMPLATE, encoding="utf-8") as template:
            text = template.read()
        filled = (
            text.replace("{{month}}", args.month)
            .replace("{{network}}", args.network)
            .replace("{{availability}}", availability(args.freshness_log, args.month).rstrip("\n"))
            .replace("{{roster}}", roster(args.roster_log, args.month).rstrip("\n"))
            .replace("{{fees}}", fees.rstrip("\n"))
        )
    except (Refused, OSError, ValueError, KeyError) as error:
        print(f"[report] refused: {error}", file=sys.stderr)
        return 2
    sys.stdout.write(filled)
    return 0


if __name__ == "__main__":
    sys.exit(main())
