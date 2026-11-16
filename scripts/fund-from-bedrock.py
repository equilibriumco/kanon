#!/usr/bin/env python3
"""Move funds from a Bedrock wallet into a LEZ account, through the LEZ channel.

LEZ v0.3 has no faucet. Its native balance arrives from Bedrock: a Bedrock
`channel/deposit` locks a note into the LEZ channel, with the LEZ recipient as
its metadata, and the LEZ sequencer mints the same amount to that recipient once
the deposit is final on Bedrock. One Bedrock unit is one LEZ base unit: the
sequencer passes the deposit's amount straight to the bridge program, which
credits `u128::from(amount)`.

    python3 scripts/fund-from-bedrock.py \\
        --bedrock http://127.0.0.1:18080 --bedrock-key <hex public key> \\
        --sequencer https://testnet.lez.logos.co \\
        --to <LEZ account, 64 hex characters> --amount 1000000 [--dry-run]

`--bedrock` is a node whose wallet holds `--bedrock-key`: on the testnet, the
node that mined the funds, since mining rewards are claimed to its key. The
node's wallet API is how it spends them; nothing here holds a Bedrock secret.

# What it checks, and why

- **The channel id is the sequencer's own**, read with `getChannelId`, never
  typed. A deposit into another channel is locked where this sequencer never
  looks, and nothing reports it.
- **The deposit spends one whole note of exactly the amount.** If there is none,
  the wallet's `transactions/transfer-funds` makes one first, the way LEZ's own
  (commented-out) bridge test does.
- **Success is the LEZ balance rising by the amount**, not Bedrock accepting the
  deposit: an accepted Bedrock transaction is not a finalized one, and only a
  finalized deposit is minted.
- **The fee is bounded,** by `--max-fee`, the amount by default: never pay more
  to move funds than is moved. The node refuses a deposit whose fee exceeds it.
  The fee is funded from the wallet's other notes, not from the deposited one,
  which the deposit consumes and re-creates whole in the channel, so the mint is
  the full amount whatever the fee.
- **The recipient is 64 hex characters,** never base58: a base58 id has no
  checksum, and one that loses its last character is usually another valid
  account. The length of hex is what catches a bad paste.
- **URLs and account ids follow `scripts/lez.py`**, which the deploy script uses
  too and `traceability/tests/scripts_lez.rs` holds to the relayer's and
  `kanon-chain`'s rules.

Exit codes: 0 funded; 1 the network, or the mint did not arrive in time (look
again before depositing again: the deposit may still land); 2 refused before
anything was sent.
"""

import argparse
import importlib.util
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lez import Refused, account_bytes, base58, check_url  # noqa: E402 -- the shared rules


def http(method, url, body=None, timeout=30):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(
        url, data=data, method=method, headers={"content-type": "application/json"}
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return json.loads(response.read() or b"null")
    except urllib.error.HTTPError as error:
        raise RuntimeError(f"{method} {url}: {error.code} {error.read().decode()[:500]}") from error


def rpc(sequencer, method, params):
    answer = http("POST", sequencer, {"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
    if "error" in answer:
        raise RuntimeError(f"{method}: {answer['error']}")
    return answer["result"]


def notes(bedrock, key):
    return http("GET", f"{bedrock}/wallet/{key}/balance")


def exact_note(balance, amount):
    return next((note for note, value in balance["notes"].items() if value == amount), None)


def record_deposit(path, amount, note):
    """Appends the deposit to the fee ledger, through the ledger's own writer."""
    spec = importlib.util.spec_from_file_location(
        "fee_ledger", os.path.join(os.path.dirname(os.path.abspath(__file__)), "fee-ledger.py")
    )
    ledger = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(ledger)
    ledger.append(path, {"kind": "deposit", "time": ledger.now_iso(), "amount": amount, "note": note})


def log(text):
    print(f"[fund] {text}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--bedrock", required=True, help="Bedrock node API URL")
    parser.add_argument("--bedrock-key", required=True, help="the Bedrock wallet public key, hex")
    parser.add_argument("--sequencer", required=True, help="LEZ sequencer URL")
    parser.add_argument("--to", required=True, help="the LEZ account to fund, as 64 hex characters")
    parser.add_argument("--amount", required=True, type=int, help="base units")
    parser.add_argument("--wait-s", type=int, default=600, help="how long to wait for the mint")
    parser.add_argument("--max-fee", type=int, help="the most the Bedrock fee may be (default: the amount)")
    parser.add_argument("--ledger", help="a fee ledger to record the deposit in (scripts/fee-ledger.py)")
    parser.add_argument("--dry-run", action="store_true", help="say what would be sent, send nothing")
    args = parser.parse_args()

    try:
        bedrock = check_url(args.bedrock, "--bedrock")
        sequencer = check_url(args.sequencer, "--sequencer")
        # Hex only, because its length is fixed: base58 has no checksum, and a
        # 44-character id that loses its last character is usually the
        # canonical spelling of another, valid account. Here that account
        # would receive the funds. `python3 scripts/lez.py hex <base58>`
        # converts. @diogofriggo on #115.
        if not re.fullmatch(r"[0-9a-fA-F]{64}", args.to):
            raise Refused("--to must be 64 hex characters; `python3 scripts/lez.py hex <base58>` converts")
        recipient = account_bytes(args.to)
        if args.amount <= 0:
            raise Refused("--amount must be positive")
        max_fee = args.amount if args.max_fee is None else args.max_fee
        if max_fee <= 0:
            raise Refused("--max-fee must be positive")

        channel = rpc(sequencer, "getChannelId", [])
        before = int(rpc(sequencer, "getAccountBalance", [base58(recipient)]))
        balance = notes(bedrock, args.bedrock_key)
        log(f"channel {channel} (from {sequencer})")
        log(f"recipient {base58(recipient)} holds {before}")
        log(f"Bedrock wallet {args.bedrock_key[:12]}... holds {balance['balance']} in {len(balance['notes'])} notes")
        if balance["balance"] < args.amount:
            raise Refused(f"the Bedrock wallet holds {balance['balance']}, less than {args.amount}")

        note = exact_note(balance, args.amount)
        if args.dry_run:
            how = f"note {note}" if note else "a note split off first with transfer-funds"
            log(f"dry run: would deposit {args.amount} from {how}; nothing sent")
            return 0

        if note is None:
            log(f"no note of exactly {args.amount}; splitting one off")
            http("POST", f"{bedrock}/wallet/transactions/transfer-funds", {
                "tip": None,
                "change_public_key": args.bedrock_key,
                "funding_public_keys": [args.bedrock_key],
                "recipient_public_key": args.bedrock_key,
                "amount": args.amount,
            })
            for _ in range(60):
                time.sleep(1)
                note = exact_note(notes(bedrock, args.bedrock_key), args.amount)
                if note:
                    break
            if note is None:
                raise RuntimeError(f"no note of exactly {args.amount} appeared after the split")

        sent = http("POST", f"{bedrock}/channel/deposit", {
            "tip": None,
            "deposit": {"channel_id": channel, "inputs": [note], "metadata": list(recipient)},
            "change_public_key": args.bedrock_key,
            "funding_public_keys": [args.bedrock_key],
            "max_tx_fee": max_fee,
        })
        log(f"deposit accepted by Bedrock: {sent.get('hash')}; waiting for the mint")

        started = time.time()
        while time.time() - started < args.wait_s:
            now = int(rpc(sequencer, "getAccountBalance", [base58(recipient)]))
            if now >= before + args.amount:
                log(f"funded: {before} -> {now} after {time.time() - started:.0f} s")
                if args.ledger:
                    record_deposit(args.ledger, args.amount, f"bedrock {sent.get('hash')}")
                print(json.dumps({
                    "recipient": base58(recipient), "amount": args.amount, "channel": channel,
                    "bedrock_tx": sent.get("hash"), "balance_before": before, "balance_after": now,
                    "seconds": round(time.time() - started),
                }))
                return 0
            time.sleep(5)
        log(f"the mint has not arrived after {args.wait_s} s; check the balance before depositing again")
        return 1
    except Refused as error:
        log(f"refused: {error}")
        return 2
    except (RuntimeError, OSError, KeyError, ValueError) as error:
        log(f"failed: {error}")
        return 1


if __name__ == "__main__":
    sys.exit(main())
