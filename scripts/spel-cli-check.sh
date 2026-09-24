#!/usr/bin/env bash
# SPEL's IDL-driven CLI, run against the committed IDL (M4-12, U4).
#
# M4-12 asks for "a CLI generated from" the IDL. `spel` is that CLI: it reads an
# IDL and becomes a command line for the program, one subcommand per
# instruction. This runs it against `kanon-idl/aggregator-idl.json` and checks
# two things.
#
#   1. Every instruction the IDL declares is a `spel` command.
#   2. A dry run resolves real addresses. `deregister-feed BTC`, from the IDL
#      alone, must derive the BTC feed account and the admin config account the
#      public testnet deployment actually uses, as `TESTNET.md` records them.
#      Those were read back from the chain, so they are an answer key that
#      neither the IDL nor this repository's derivation code wrote.
#
# Usage: SPEL=/path/to/spel scripts/spel-cli-check.sh
# CI builds `spel` at the tag the root manifest pins SPEL to.
set -euo pipefail

: "${SPEL:?set SPEL to the spel binary}"
cd "$(dirname "$0")/.."

idl=kanon-idl/aggregator-idl.json
help=$("$SPEL" --idl "$idl" -- --help)

# The program id and the admin key, from the same record the addresses come
# from, so the dry run asks the question the deployment answered.
field() { python3 -c '
import re, sys
text = open("TESTNET.md").read()
m = re.search(r"^\| " + re.escape(sys.argv[1]) + r"[^|]*\| `([0-9a-f]{64})` \|", text, re.M)
if not m:
    sys.exit("TESTNET.md has no row for " + sys.argv[1])
print(m.group(1))
' "$1"; }
program=$(field "program")
admin=$(field "admin account")

dry=$("$SPEL" --idl "$idl" -p "$program" --dry-run=json -- \
  deregister-feed --feed-id BTC --admin "$admin")

python3 - "$idl" "$help" "$dry" <<'PY'
import json, re, sys

idl_path, help_text, dry_text = sys.argv[1:4]
failed = False

def fail(message):
    global failed
    failed = True
    print("FAILED:", message)

# 1. Every declared instruction is a command.
declared = [ix["name"].replace("_", "-") for ix in json.load(open(idl_path))["instructions"]]
commands = set(re.findall(r"^  ([a-z][a-z-]*)\s+--", help_text, re.M))
for name in declared:
    if name not in commands:
        fail(f"spel offers no `{name}` command for an instruction the IDL declares")
if len(declared) != 10:
    fail(f"the IDL declares {len(declared)} instructions, not ten")
print(f"spel offers a command for each of the IDL's {len(declared)} instructions")

# 2. The dry run derives the deployment's own addresses.
ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
def base58_to_hex(text):
    n = 0
    for c in text:
        n = n * 58 + ALPHABET.index(c)
    return n.to_bytes(32, "big").hex()

testnet = open("TESTNET.md").read()
def recorded(row):
    m = re.search(r"^\| " + re.escape(row) + r"[^|]*\| `([0-9a-f]{64})` \|", testnet, re.M)
    if not m:
        sys.exit(f"TESTNET.md has no row for {row}")
    return m.group(1)

accounts = {a["name"]: a["id"] for a in json.loads(dry_text)["accounts"]}
for account, row in [("feed", "BTC"), ("config", "admin config account")]:
    got = base58_to_hex(accounts[account])
    want = recorded(row)
    if got != want:
        fail(f"{account}: spel derived {got}, the testnet deployment uses {want}")
    else:
        print(f"{account}: spel derives {got}, the address the testnet deployment uses")

sys.exit(1 if failed else 0)
PY
