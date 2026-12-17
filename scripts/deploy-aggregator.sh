#!/usr/bin/env bash
# Deploy the aggregator and register F7's five feeds, the way an operator does.
#
# The same path `doc-packets/cli.md` walks by hand, made repeatable: LEZ's own
# wallet deploys the program through `program_loader`, and `kanon` establishes
# the admin and registers each feed against RedStone's published roster. Nothing
# here talks to the chain except through those two tools, so a run is also a
# check that the operator journey works.
#
# Usage:
#   scripts/deploy-aggregator.sh account <key-file>    # the account id a key signs as
#                                                       (asks a sequencer; sends nothing)
#   scripts/deploy-aggregator.sh deploy                 # everything below, in order
#   scripts/deploy-aggregator.sh register               # finish a deploy that stopped
#                                                       after the program was up
#
# `deploy` reads, all required:
#
#   KANON_SEQUENCER_URL  the chain. Refused unless https, or http on loopback.
#   KANON_ELF            the aggregator guest, built with KANON_GENESIS_ADMIN set
#                        to the admin key's account (`account` prints it).
#   KANON_GENESIS_ADMIN  that same account id, hex. Checked against the admin key,
#                        because a guest built for another key refuses `init` on
#                        chain (806), and that refusal is charged.
#   KANON_PAYER_KEY      a funded key: pays the deploy and funds the admin.
#   KANON_ADMIN_KEY      the admin key. Signs `init` and every registration.
#   KANON_HEADER_KEY     the program header's key. Kept apart from the admin key:
#                        until the header is frozen it can replace the program
#                        (CENTRALISATION.md, claim 8).
#   KANON_WALLET         LEZ's `wallet` binary, at the pinned revision.
#   KANON_BIN            the `kanon` binary.
#   KANON_WORK           a directory of its own for this run: the wallet's home,
#                        and the record the run writes. Must not exist yet.
#
# and optionally ADMIN_FUNDING (default 10000000000 base units), MAX_AGE_MS
# (default 900000: fifteen minutes, the longest a feed may, and what the example
# relayer configuration's fourteen-minute heartbeat fits inside) and THRESHOLD
# (default 3).
#
# Key files are 64 hex characters, `chmod 600`, as `kanon` requires. Their
# contents are never printed. Since LEZ v0.4.1 a key file is the account's
# secret, which LEZ's wallet takes as `--secret`, and only as a
# command-line argument, so each import is visible in the process list for the
# moment it runs; run this on a machine nobody else is logged into.
#
# What it writes: `$KANON_WORK/deployment.md`, the program, admin, header and
# feed accounts and how to check each, for TESTNET.md.
set -euo pipefail

log() { printf '[deploy] %s\n' "$*" >&2; }
die() { log "$*"; exit 1; }

# RedStone's roster on `redstone-primary-prod`, as FEEDS.md records it: one set
# of five signs all five feeds.
readonly SIGNERS=(
  0x51ce04be4b3e32572c4ec9135221d0691ba7d202
  0x8bb8f32df04c8b654987daaed53d6b6091e3b774
  0x9c5ae89c4af6aa32ce58588dbaf90d18a855b6de
  0xdd682daec5a90dd295d14da4b0bec9281017b5be
  0xdeb22f54738d54976c4c0fe5ce6d408e40d88499
)
readonly FEEDS=(BTC ETH SOL XMR ZEC)

# The window each feed is registered with unless MAX_AGE_MS says otherwise:
# fifteen minutes, the longest a feed may. One value for `deploy` and
# `register` alike; kanon-relayer's example-config test reads it here to hold
# the example heartbeat inside it.
readonly DEFAULT_MAX_AGE_MS=900000

# An asset's LEZ account id: its symbol, ASCII, zero-padded to 32 bytes -- the
# convention FEEDS.md records, since no LEZ token stands for these assets and
# consumers need the ids to check a pair.
asset_id() { python3 -c 'import sys; print(sys.argv[1].encode().ljust(32, b"\0").hex())' "$1"; }

# The rules every operator script shares live in scripts/lez.py, held to the
# Rust implementations by traceability/tests/scripts_lez.rs.
LEZ_PY="$(dirname "$0")/lez.py"

# Base58, as the wallet prints an account, to the hex `kanon` takes.
b58_to_hex() { python3 "$LEZ_PY" hex "$1" || die "not an account id: $1"; }

# https, or http to this machine only, with the authority parsed rather than
# prefix-matched: `http://127.0.0.1.evil.tld` is a DNS name. @diogofriggo on #115.
check_sequencer_url() {
  python3 "$LEZ_PY" check-url "$KANON_SEQUENCER_URL" >/dev/null \
    || die "KANON_SEQUENCER_URL must be https, or http on loopback, with no credentials"
}

key_hex() {
  local file="$1"
  [ -f "$file" ] || die "no key file at $file"
  local mode
  mode=$(stat -c '%a' "$file")
  [ "$mode" = 600 ] || die "$file is mode $mode; chmod 600 it"
  local hex
  hex=$(tr -d '[:space:]' <"$file")
  [[ "$hex" =~ ^[0-9a-fA-F]{64}$ ]] || die "$file does not hold 64 hex characters"
  printf '%s' "$hex"
}

# A wallet home of its own, pointed at the chain, with a password nobody keeps:
# the keys it holds are imported from files that already exist.
wallet_home() {
  local home="$1" url="$2"
  mkdir -p "$home"
  # LEZ 0.4's wallet names one sequencer, not a list.
  printf '{"sequencer":{"sequencer_addr":"%s"},"seq_poll_timeout":"30s","seq_tx_poll_max_blocks":15,"seq_poll_max_retries":10,"seq_block_poll_max_amount":100}\n' \
    "$url" >"$home/wallet_config.json"
  export LEE_WALLET_HOME_DIR="$home"
  # The wallet takes the password from its environment, or else from a TTY;
  # stdin, which 0.3's took it from, is no longer read. The cost: exported, it
  # is in every child's environment for the rest of the run, readable in
  # /proc/<pid>/environ by this user, where the stdin pipe was not. It guards a
  # wallet home made for this run and discarded with it, holding keys imported
  # from files this user can already read. @diogofriggo on #127.
  LEE_WALLET_PASSWORD=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
  export LEE_WALLET_PASSWORD
  "$KANON_WALLET" check-health </dev/null >/dev/null 2>&1 \
    || die "the wallet could not reach $url"
}

# Imports a key and prints the account it signs as, base58.
import_key() {
  "$KANON_WALLET" account import public --secret "$(key_hex "$1")" 2>&1 \
    | grep -o 'Public/[1-9A-HJ-NP-Za-km-z]*' | head -1 | cut -d/ -f2
}

rpc() {
  curl -fsS -m 30 -X POST "$KANON_SEQUENCER_URL" -H 'content-type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}"
}

# An account's next nonce. Anything but an integer -- an error envelope, a
# proxy's page -- fails here, naming what came back, rather than becoming a
# 300-second wait that blames inclusion. @diogofriggo on #104.
nonce() {
  local answer value
  answer=$(rpc getAccountsNonces "[[\"$1\"]]") || die "getAccountsNonces failed for $1"
  value=$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["result"][0])' "$answer" 2>/dev/null || true)
  [[ "$value" =~ ^[0-9]+$ ]] || die "getAccountsNonces did not answer a nonce for $1: $answer"
  printf '%s' "$value"
}

# Waits until `account`'s nonce is past `before`: the transaction it signed is in
# a block. `kanon` reads a nonce from the chain for every command, so sending the
# next one earlier would reuse it, and the second would be dropped unexecuted.
wait_past() {
  local account="$1" before="$2" what="$3" waited=0
  until [ "$(nonce "$account")" -gt "$before" ]; do
    waited=$((waited + 2))
    [ "$waited" -lt 300 ] || die "$what: not included within 300s"
    sleep 2
  done
}

kanon() {
  KANON_SEQUENCER_URL="$KANON_SEQUENCER_URL" KANON_PROGRAM_ID="$PROGRAM_HEX" \
    KANON_KEY_FILE="$KANON_ADMIN_KEY" "$KANON_BIN" "$@"
}

cmd_account() {
  local file="${1:?usage: $0 account <key-file>}"
  local scratch
  scratch=$(mktemp -d)
  trap 'rm -rf -- "$scratch"' RETURN
  # The wallet derives the account locally, but will not start without a
  # sequencer to set itself up against, so it needs one to answer: any will do,
  # and nothing is sent. The public testnet unless told otherwise.
  : "${KANON_WALLET:?set KANON_WALLET to the LEZ wallet binary}"
  wallet_home "$scratch" "${KANON_SEQUENCER_URL:-https://testnet.lez.logos.co}"
  local b58
  b58=$(import_key "$file")
  [ -n "$b58" ] || die "the wallet did not derive an account from $file"
  b58_to_hex "$b58"
}

cmd_deploy() {
  local v
  for v in KANON_SEQUENCER_URL KANON_ELF KANON_GENESIS_ADMIN KANON_PAYER_KEY KANON_ADMIN_KEY \
    KANON_HEADER_KEY KANON_WALLET KANON_BIN KANON_WORK; do
    [ -n "${!v:-}" ] || die "set $v"
  done
  check_sequencer_url
  [ -f "$KANON_ELF" ] || die "no guest at $KANON_ELF"
  [ ! -e "$KANON_WORK" ] || die "$KANON_WORK exists; each run gets a directory of its own"
  local funding="${ADMIN_FUNDING:-10000000000}" max_age="${MAX_AGE_MS:-$DEFAULT_MAX_AGE_MS}"
  local threshold="${THRESHOLD:-3}"

  mkdir -p "$KANON_WORK"
  wallet_home "$KANON_WORK/wallet" "$KANON_SEQUENCER_URL"

  local payer admin header
  payer=$(import_key "$KANON_PAYER_KEY")
  admin=$(import_key "$KANON_ADMIN_KEY")
  header=$(import_key "$KANON_HEADER_KEY")
  [ -n "$payer" ] && [ -n "$admin" ] && [ -n "$header" ] || die "a key would not import"
  [ "$admin" != "$header" ] || die "the admin and header keys are the same key"
  local admin_hex
  admin_hex=$(b58_to_hex "$admin")
  [ "$admin_hex" = "${KANON_GENESIS_ADMIN,,}" ] \
    || die "KANON_GENESIS_ADMIN is not the admin key's account ($admin_hex); rebuild the guest with it"
  log "payer $payer, admin $admin, header $header"

  # The segment count is the wallet's to compute -- it chunks the ELF's user
  # part, not the file -- and it says so before uploading anything when given
  # the wrong number. One account is created to ask with, and kept as the first.
  local -a segments=()
  local first
  first=$("$KANON_WALLET" account new public --label "kanon-seg1" 2>&1 \
    | grep -o 'Public/[1-9A-HJ-NP-Za-km-z]*' | head -1)
  segments+=("$first")
  local probe count
  probe=$("$KANON_WALLET" program-loader deploy --elf "$KANON_ELF" --header "Public/$header" \
    --segments "${segments[@]}" --payer "Public/$payer" 2>&1 || true)
  count=$(grep -o 'splits into [0-9]* segment' <<<"$probe" | grep -o '[0-9]*' || true)
  if [ -n "$count" ]; then
    local i
    for ((i = 2; i <= count; i++)); do
      segments+=("$("$KANON_WALLET" account new public --label "kanon-seg$i" 2>&1 \
        | grep -o 'Public/[1-9A-HJ-NP-Za-km-z]*' | head -1)")
    done
    log "deploying in $count segments"
    probe=$("$KANON_WALLET" program-loader deploy --elf "$KANON_ELF" --header "Public/$header" \
      --segments "${segments[@]}" --payer "Public/$payer" 2>&1 || true)
  fi
  grep -q "Program deployed. Header account id: $header" <<<"$probe" \
    || { grep -v '^Transaction data is' <<<"$probe" | tail -5 >&2; die "the deploy did not complete"; }
  PROGRAM_HEX=$(b58_to_hex "$header")
  log "program $PROGRAM_HEX"
  # The header can be deployed once. Anything that fails from here is finished
  # by `register`, which skips whatever is already on chain.
  # The window and threshold go in the hint too: `register` takes them from the
  # environment, and without them a resume registers the rest at the defaults,
  # leaving one deployment with two windows. @diogofriggo on #108.
  log "if a step below fails, finish it with: KANON_PROGRAM_ID=$PROGRAM_HEX MAX_AGE_MS=$max_age THRESHOLD=$threshold KANON_WORK=<a new directory> $0 register"

  local before
  before=$(nonce "$payer")
  "$KANON_WALLET" auth-transfer send --from "Public/$payer" --to "Public/$admin" \
    --amount "$funding" >/dev/null 2>&1 || die "funding the admin failed"
  wait_past "$payer" "$before" "funding the admin"

  local usd
  usd=$(asset_id USD)
  establish_and_register "$admin" "$admin_hex" "$max_age" "$threshold"

  write_record "$admin_hex" "$(b58_to_hex "$payer")" "$usd" "$max_age" "$threshold"
  log "done; the record is $KANON_WORK/deployment.md"
}

# What this run did to each feed, for the record: `registered`, or `skipped`
# when the feed was registered before the run began.
declare -A RAN=()

# Establishes the admin unless it already is, then registers each feed that is
# not registered yet. What is already on chain is skipped rather than sent
# again: a second `init` or `register` would be refused there, and charged.
establish_and_register() {
  local admin="$1" admin_hex="$2" max_age="$3" threshold="$4" before readback

  # `init` over an established authority refuses here, sending nothing, and
  # names the admin it found -- which makes it the read as well as the write.
  before=$(nonce "$admin")
  readback=$(kanon init 2>&1 || true)
  if grep -q "already established (admin $admin_hex)" <<<"$readback"; then
    log "admin already established"
  elif grep -q "already established" <<<"$readback"; then
    die "the program's authority is not this admin key's: $readback"
  else
    grep -q "^established" <<<"$readback" || die "kanon init was refused: $readback"
    wait_past "$admin" "$before" "kanon init"
    readback=$(kanon init 2>&1 || true)
    grep -q "already established (admin $admin_hex)" <<<"$readback" \
      || die "the chain does not hold $admin_hex as the admin after init: $readback"
    log "admin established"
  fi

  local feed signer_args=() s empty code usd
  for s in "${SIGNERS[@]}"; do signer_args+=(--signer "$s"); done
  usd=$(asset_id USD)
  # `dry-run` reads the registration before the payload, and exits 3 when there
  # is none, or it is retired: a read that spends nothing.
  empty="$KANON_WORK/empty.payload"
  : >"$empty"
  for feed in "${FEEDS[@]}"; do
    code=0
    kanon dry-run "$feed" --payload "$empty" >/dev/null 2>&1 || code=$?
    # 3 is no registration, or a retired one; 5 is a registration read and an
    # empty payload refused against it. Everything else -- the sequencer, the
    # arguments, a bug -- is not an answer about this feed, and is fatal
    # rather than read as "registered". @diogofriggo on #108.
    case "$code" in
      3) ;;
      5) log "$feed already registered"; RAN[$feed]=skipped; continue ;;
      *) die "could not read $feed's registration (kanon dry-run exit $code)" ;;
    esac
    before=$(nonce "$admin")
    kanon register "$feed" --base "$(asset_id "$feed")" --quote "$usd" --decimals 8 \
      --max-age-ms "$max_age" --threshold "$threshold" "${signer_args[@]}" >/dev/null \
      || die "kanon register $feed was refused"
    wait_past "$admin" "$before" "registering $feed"
    log "registered $feed"
    RAN[$feed]=registered
  done
}

# Finishes a deploy that stopped after its program was up: the admin and the
# feeds, from the program id the deploy printed.
cmd_register() {
  local v
  for v in KANON_SEQUENCER_URL KANON_PROGRAM_ID KANON_ADMIN_KEY KANON_WALLET KANON_BIN KANON_WORK; do
    [ -n "${!v:-}" ] || die "set $v"
  done
  check_sequencer_url
  [[ "$KANON_PROGRAM_ID" =~ ^[0-9a-fA-F]{64}$ ]] || die "KANON_PROGRAM_ID is not 32 bytes of hex"
  [ ! -e "$KANON_WORK" ] || die "$KANON_WORK exists; each run gets a directory of its own"
  local max_age="${MAX_AGE_MS:-$DEFAULT_MAX_AGE_MS}" threshold="${THRESHOLD:-3}" admin
  mkdir -p "$KANON_WORK"
  wallet_home "$KANON_WORK/wallet" "$KANON_SEQUENCER_URL"
  admin=$(import_key "$KANON_ADMIN_KEY")
  [ -n "$admin" ] || die "the admin key would not import"
  PROGRAM_HEX="${KANON_PROGRAM_ID,,}"
  # A well-formed id that names no program reads as five unregistered feeds,
  # and `register` would send `init` and five registrations to nothing.
  kanon program >/dev/null 2>&1 \
    || die "no program is deployed at $PROGRAM_HEX on $KANON_SEQUENCER_URL; check KANON_PROGRAM_ID"
  establish_and_register "$admin" "$(b58_to_hex "$admin")" "$max_age" "$threshold"
  write_record "$(b58_to_hex "$admin")" "" "$(asset_id USD)" "$max_age" "$threshold"
  log "done; the record is $KANON_WORK/deployment.md"
}

write_record() {
  local admin_hex="$1" payer_hex="$2" usd="$3" max_age="$4" threshold="$5" feed ran
  {
    printf '# Kanon on %s\n\n' "$KANON_SEQUENCER_URL"
    printf 'Deployed %s by `scripts/deploy-aggregator.sh` from `%s`.\n\n' \
      "$(date -u +%Y-%m-%dT%H:%MZ)" "$(git -C "$(dirname "$0")" rev-parse --short=12 HEAD)"
    printf '| | |\n| --- | --- |\n'
    printf '| program (header account) | `%s` |\n' "$PROGRAM_HEX"
    printf '| admin | `%s` |\n' "$admin_hex"
    if [ -n "$payer_hex" ]; then
      printf '| payer | `%s` |\n' "$payer_hex"
    else
      printf '| payer | not recorded: completed by `register` |\n'
    fi
    if [ -n "${KANON_ELF:-}" ]; then
      printf '| guest sha256 | `%s` |\n' "$(sha256sum "$KANON_ELF" | cut -d' ' -f1)"
    else
      printf '| guest sha256 | not recorded: completed by `register`; `kanon program` gives the image id |\n'
    fi
    printf '| quote asset | `%s` (USD) |\n\n' "$usd"
    # Per feed, because a run states only what it did. A feed registered before
    # it began keeps whatever window and roster it was registered with, which
    # this run did not read. @diogofriggo on #108.
    printf '| feed | base asset | this run |\n| --- | --- | --- |\n'
    for feed in "${FEEDS[@]}"; do
      case "${RAN[$feed]:-}" in
        registered) ran="registered: the five signers in FEEDS.md, threshold $threshold, max age $max_age ms" ;;
        skipped) ran="already registered; its window and roster were not read" ;;
        *) ran="not reached" ;;
      esac
      printf '| %s | `%s` | %s |\n' "$feed" "$(asset_id "$feed")" "$ran"
    done
    printf '\nCheck any of it without trusting this file:\n\n'
    printf '```sh\nexport KANON_SEQUENCER_URL=%s KANON_PROGRAM_ID=%s\n' "$KANON_SEQUENCER_URL" "$PROGRAM_HEX"
    printf 'kanon query BTC        # exit 3 until a price is published\n'
    printf 'kanon dry-run BTC --gateway https://oracle-gateway.a.redstone.finance --gateway-key-file <your RedStone key file>\n```\n'
  } >"$KANON_WORK/deployment.md"
}

case "${1:-}" in
  account) shift; cmd_account "$@" ;;
  deploy) cmd_deploy ;;
  register) cmd_register ;;
  *) sed -n '2,40p' "$0" >&2; exit 2 ;;
esac
