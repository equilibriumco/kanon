#!/usr/bin/env python3
"""The relayer's fee ledger: what keeping the feeds published actually costs.

LEZ v0.3 records no fee per transaction: the chain charges gas times the base
fee and keeps only the balance. So the ledger is built from what can be read,
sampled on a schedule, and from what was paid in:

    python3 scripts/fee-ledger.py snapshot --sequencer <url> --account <64 hex>
    python3 scripts/fee-ledger.py deposit --amount <base units> [--note <text>]
    python3 scripts/fee-ledger.py report --month 2026-10

`snapshot` appends the account's balance, its nonce (one per transaction it
signed) and the base fees. `deposit` appends a funding; `fund-from-bedrock.py
--ledger` does that itself. `report` takes a month's first and last snapshots:

    spent        = balance at the first + deposits between - balance at the last
    transactions = nonce at the last - nonce at the first
    per tx       = spent / transactions

and sets the average against what `COSTS.md` expects a five-signer submission
to cost at the minimum base fee, so a rising base fee, refused submissions, or
an operator spending from the same key show as a gap rather than hiding in a
total. The ledger is JSON lines, one entry per line, append-only; `--ledger`
or `KANON_LEDGER` says where (default `~/.local/share/kanon/ledger.jsonl`).

Exit codes: 0 done; 1 the sequencer would not answer; 2 refused, nothing
written.
"""

import argparse
import json
import os
import sys
import urllib.error
import urllib.request
from datetime import datetime, timezone

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lez import Refused, account_bytes, base58, check_url  # noqa: E402 -- the shared rules

# What `COSTS.md` publishes for one five-signer submission at the minimum base
# fee: execution gas plus the instruction's storage gas, times 8. Held to
# `COSTS.md` by `traceability/tests/ops_scripts.rs`.
EXPECTED_PER_SUBMISSION = 24_736_840

DEFAULT_LEDGER = os.path.expanduser("~/.local/share/kanon/ledger.jsonl")


def ledger_path(arg):
    return arg or os.environ.get("KANON_LEDGER") or DEFAULT_LEDGER


def now_iso():
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def append(path, entry):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "a", encoding="utf-8") as ledger:
        ledger.write(json.dumps(entry, sort_keys=True) + "\n")


def entries(path):
    """Every entry, oldest first. A line that is not an entry is an error, not skipped:
    a ledger with a hole in it would report a wrong spend without saying so."""
    out = []
    with open(path, encoding="utf-8") as ledger:
        for number, line in enumerate(ledger, 1):
            if not line.strip():
                continue
            try:
                out.append(json.loads(line))
            except ValueError as error:
                raise Refused(f"{path}:{number} is not a ledger entry: {error}") from None
    return out


def rpc(sequencer, method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    request = urllib.request.Request(
        sequencer, data=body, headers={"content-type": "application/json"}, method="POST"
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        answer = json.loads(response.read())
    if "error" in answer:
        raise RuntimeError(f"{method}: {answer['error']}")
    return answer["result"]


def snapshot(args):
    sequencer = check_url(args.sequencer, "--sequencer")
    if len(args.account) != 64:
        raise Refused("--account must be 64 hex characters")
    account = base58(account_bytes(args.account))
    fees = rpc(sequencer, "getFeeState", [])
    entry = {
        "kind": "snapshot",
        "time": now_iso(),
        "account": args.account.lower(),
        "height": fees["height"],
        "balance": int(rpc(sequencer, "getAccountBalance", [account])),
        "nonce": int(rpc(sequencer, "getAccountsNonces", [[account]])[0]),
        "base_fee_exec": fees["base_fee_exec"],
        "base_fee_stor": fees["base_fee_stor"],
    }
    append(ledger_path(args.ledger), entry)
    print(json.dumps(entry, sort_keys=True))


def deposit(args):
    if args.amount <= 0:
        raise Refused("--amount must be positive")
    entry = {"kind": "deposit", "time": now_iso(), "amount": args.amount}
    if args.note:
        entry["note"] = args.note
    append(ledger_path(args.ledger), entry)
    print(json.dumps(entry, sort_keys=True))


def month_summary(all_entries, month):
    """What a month cost, from its own snapshots and deposits, or None without two
    snapshots to measure between."""
    inside = [e for e in all_entries if e["time"].startswith(month)]
    # By time, not file order: a ledger appended out of order, or two merged,
    # still measures between the month's earliest and latest. @diogofriggo on #119.
    shots = sorted((e for e in inside if e["kind"] == "snapshot"), key=lambda e: e["time"])
    if len(shots) < 2:
        return None
    first, last = shots[0], shots[-1]
    deposited = sum(
        e["amount"] for e in inside if e["kind"] == "deposit" and first["time"] < e["time"] <= last["time"]
    )
    spent = first["balance"] + deposited - last["balance"]
    transactions = last["nonce"] - first["nonce"]
    seconds = (
        datetime.fromisoformat(last["time"].replace("Z", "+00:00"))
        - datetime.fromisoformat(first["time"].replace("Z", "+00:00"))
    ).total_seconds()
    return {
        "month": month,
        "from": first["time"],
        "to": last["time"],
        "days": round(seconds / 86_400, 2),
        "deposited": deposited,
        "spent": spent,
        "balance": last["balance"],
        "transactions": transactions,
        "per_transaction": spent // transactions if transactions else None,
        "expected_per_submission": EXPECTED_PER_SUBMISSION,
        "base_fee_exec_min": min(s["base_fee_exec"] for s in shots),
        "base_fee_exec_max": max(s["base_fee_exec"] for s in shots),
        "per_day": round(spent * 86_400 / seconds) if seconds else None,
        "days_left": (
            round(last["balance"] / (spent * 86_400 / seconds), 1) if seconds and spent > 0 else None
        ),
    }


def markdown(summary):
    if summary is None:
        return "No fee figures: the ledger holds fewer than two snapshots this month.\n"
    per_tx = summary["per_transaction"]
    ratio = (
        f"{per_tx / summary['expected_per_submission']:.2f}x what `COSTS.md` expects of a "
        f"five-signer submission at the minimum base fee"
        if per_tx is not None
        else "no transactions"
    )
    rows = [
        ("measured", f"{summary['from']} to {summary['to']}, {summary['days']} days"),
        ("spent", f"{summary['spent']:,} base units"),
        ("deposited", f"{summary['deposited']:,}"),
        ("transactions signed", f"{summary['transactions']:,}"),
        ("per transaction", f"{per_tx:,} ({ratio})" if per_tx is not None else ratio),
        ("per day", f"{summary['per_day']:,}" if summary["per_day"] is not None else "n/a"),
        (
            "base fee",
            f"{summary['base_fee_exec_min']} to {summary['base_fee_exec_max']}"
            if summary["base_fee_exec_min"] != summary["base_fee_exec_max"]
            else f"{summary['base_fee_exec_min']} throughout",
        ),
        (
            "balance",
            f"{summary['balance']:,}"
            + (f", about {summary['days_left']} days at this rate" if summary["days_left"] is not None else ""),
        ),
    ]
    return "| | |\n| --- | --- |\n" + "".join(f"| {k} | {v} |\n" for k, v in rows)


def report(args):
    if len(args.month) != 7 or args.month[4] != "-":
        raise Refused("--month is YYYY-MM")
    summary = month_summary(entries(ledger_path(args.ledger)), args.month)
    if args.json:
        print(json.dumps(summary, sort_keys=True))
    else:
        print(markdown(summary), end="")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--ledger", help="the ledger file (default $KANON_LEDGER or ~/.local/share/kanon/ledger.jsonl)")
    sub = parser.add_subparsers(dest="command", required=True)
    shot = sub.add_parser("snapshot", help="append the account's balance, nonce and base fee")
    shot.add_argument("--sequencer", required=True)
    shot.add_argument("--account", required=True, help="the relayer's account, 64 hex characters")
    dep = sub.add_parser("deposit", help="append a funding")
    dep.add_argument("--amount", required=True, type=int)
    dep.add_argument("--note")
    rep = sub.add_parser("report", help="a month's spend, as markdown or --json")
    rep.add_argument("--month", required=True, help="YYYY-MM")
    rep.add_argument("--json", action="store_true")
    args = parser.parse_args()
    try:
        {"snapshot": snapshot, "deposit": deposit, "report": report}[args.command](args)
    except Refused as error:
        print(f"[ledger] refused: {error}", file=sys.stderr)
        return 2
    except FileNotFoundError as error:
        print(f"[ledger] refused: no ledger at {error.filename}", file=sys.stderr)
        return 2
    except (RuntimeError, OSError, KeyError, ValueError, urllib.error.URLError) as error:
        print(f"[ledger] failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
