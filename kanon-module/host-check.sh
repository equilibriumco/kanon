#!/usr/bin/env bash
# The relayer module in a real Logos Core host (F8).
#
# Run it as `nix run ./kanon-module#host-check`, which puts `logosctl` on PATH
# at the flake's pinned revision and sets KANON_LGX to the `.lgx` the flake
# builds. `logosctl` is Logos Core's headless host with package management
# built in: it replaced `logoscore`, `lgpd` and `lgpm` in testnet v0.3, and is
# the one its releases ship. What the Rust tests in `rust-lib/tests/` cannot show
# is that the package installs, that a host loads it, and that the host's own
# call path -- Qt glue, IPC, JSON marshalling -- reaches the relayer. This does
# that, and nothing else: no chain, no gateway, every endpoint a closed port.
#
# Each step prints what it checked; the first answer that is not what it should
# be ends the run with a non-zero status and the answer that was wrong.
#
# Linux only: how a module's process ends is read with `strace`, because
# nothing the daemon reports tells a clean stop from a crash (`host_exits`).
set -euo pipefail

: "${KANON_LGX:?run through nix run ./kanon-module#host-check}"

work=$(mktemp -d)
# One session: logosctl keeps the daemon's config, its installed modules and
# its logs together under one directory, so a run touches nothing outside it.
session="$work/session"
ctl() { logosctl --config-dir "$session" "$@"; }
daemon_pid=
cleanup() {
  if [ -n "$daemon_pid" ] && kill -0 "$daemon_pid" 2>/dev/null; then
    ctl daemon stop >/dev/null 2>&1 || kill "$daemon_pid" || true
  fi
  if [ -z "${KEEP:-}" ]; then rm -rf "$work"; else echo "kept: $work"; fi
}
trap cleanup EXIT

step() { printf '%-58s ' "$1"; }
ok() { echo "ok${1:+ ($1)}"; }
fail() {
  echo "FAILED"
  echo "  $1" >&2
  [ -f "$work/daemon.log" ] && { echo "--- daemon log ---" >&2; tail -20 "$work/daemon.log" >&2; }
  for log in "$session"/logs/daemon*.log; do
    [ -f "$log" ] && { echo "--- $log ---" >&2; tail -20 "$log" >&2; }
  done
  exit 1
}

# Asserts a Python expression over the JSON `logosctl --json` printed, bound to `r`.
expect() {
  local answer=$1 check=$2
  python3 -c '
import json, sys
r = json.loads(sys.argv[1])
sys.exit(0 if eval(sys.argv[2]) else 1)
' "$answer" "$check" || fail "wanted $check, got: $answer"
}

# `str:` on every argument: logosctl types an untagged argument by its shape,
# and the relayer's configuration is TOML whose first line is `[data_service]`,
# which reads as the start of a JSON array.
call() {
  local method=$1 args=() arg
  shift
  for arg in "$@"; do args+=("str:$arg"); done
  ctl call kanon_relayer "$method" "${args[@]}" --json
}

# A port nothing listens on: bound, read, released.
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
configure() {
  echo "[data_service]
name = \"redstone-primary-prod\"
gateways = [$1]

[chain]
sequencer_url = \"http://127.0.0.1:$port\"
program_id = \"9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7\"

[triggers]
heartbeat_ms = 500
deviation_bps = 50
poll_ms = 500

[[feed]]
id = \"BTC\""
}
config=$(configure "\"http://127.0.0.1:$port\"")

# The module reads its configuration from the file the host's environment
# names, never from a caller (logos-co/audit-reports#432, K-01). Exported before the
# daemon starts, so every module process it spawns inherits it; the steps
# below rewrite the file rather than pass anything to `start`.
export KANON_RELAYER_CONFIG="$work/relayer.toml"
operator() { printf '%s\n' "$1" >"$KANON_RELAYER_CONFIG"; }
operator "$config"

lgx=$(find "$KANON_LGX" -name '*.lgx' | head -1)
[ -n "$lgx" ] || fail "no .lgx under $KANON_LGX"

# The package is this flake's own build and carries no signature, so the
# session installs unsigned packages: `none` skips the check rather than
# printing a warning per install. Read at daemon start, so written first.
mkdir -p "$session/daemon"
printf 'signature_policy: none\n' >"$session/daemon/config.yaml"

step "a headless logosctl daemon starts"
# In the foreground under `strace -f`, so every module process the daemon
# spawns is followed to its end (`host_exits`). Only `execve` is traced; the
# exit line strace writes for each process comes regardless. `--detach` would
# fork the daemon away from strace.
strace -f -q -e trace=execve -o "$work/strace.out" \
  logosctl --config-dir "$session" daemon start >"$work/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do
  if status=$(ctl daemon status --json 2>/dev/null); then break; fi
  sleep 0.5
done
[ -n "${status:-}" ] || fail "the daemon never answered"
expect "$status" 'r["daemon"]["status"] == "running"'
ok

step "logosctl installs the package"
ctl package install --file "$lgx" -y --json >"$work/install.log" 2>&1 \
  || fail "$(tail -5 "$work/install.log")"
listed=$(ctl module ls --json) || fail "module ls: $listed"
expect "$listed" 'any(m["name"] == "kanon_relayer" for m in r)'
ok

step "module load loads it"
ctl module load kanon_relayer --json >"$work/load.log" 2>&1 || fail "$(tail -5 "$work/load.log")"
ok

step "version is the relayer library's"
answer=$(call version)
expect "$answer" 'r["status"] == "ok" and r["result"] == "0.1.0"'
ok "$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["result"])' "$answer")"

step "feed_status answers through the host, and says why it cannot read"
# No chain here: the closed port stands in for a sequencer that is down. What
# this shows is that the dashboard's read is in the package, reachable through
# the host's call path, and fails the way the contract says: a status whose
# verdict is `unavailable` and whose `error` says why, not a failed call.
answer=$(call feed_status "http://127.0.0.1:$port" 9166c6f3f031934e581569c544dff7136c67fdb8370b80c166823e8ae113c1f7 BTC)
expect "$answer" 'r["status"] == "ok" and r["result"]["verdict"] == "unavailable" and r["result"]["error"]'
ok

step "validate_config reads the operator's file and names it"
expect "$(call validate_config)" \
  "r[\"result\"][\"success\"] is True and r[\"result\"][\"value\"] == \"$KANON_RELAYER_CONFIG\""
ok

step "validate_config refuses a bad one in the daemon's words"
operator "$(configure "")"
expect "$(call validate_config || true)" \
  'r["result"]["success"] is False and r["result"]["error"] == "no gateways: the data service needs at least one URL to fetch from"'
operator "$config"
ok

step "start starts the loop"
expect "$(call start)" 'r["result"]["success"] is True'
ok

step "status shows rounds completing"
for _ in $(seq 1 40); do
  answer=$(call status)
  if python3 -c 'import json,sys; sys.exit(0 if json.loads(sys.argv[1])["result"]["ticks"] >= 2 else 1)' "$answer"; then break; fi
  sleep 0.25
done
# A closed port is weather: retry, never stop.
expect "$answer" 'r["result"]["running"] is True and r["result"]["ticks"] >= 2 and r["result"]["last_verdict"] == "weather"'
ok "$(python3 -c 'import json,sys; print("ticks", json.loads(sys.argv[1])["result"]["ticks"])' "$answer")"

step "a second start is refused"
expect "$(call start || true)" \
  'r["result"]["success"] is False and "already running" in r["result"]["error"]'
ok

step "stop stops it, and status says why"
expect "$(call stop)" 'r["result"]["success"] is True'
expect "$(call status)" 'r["result"]["running"] is False and r["result"]["stopped"] == "requested"'
ok

# How each `logos_host` that ran this module ended, one line per process in the
# order they started: "exited with 0", "killed by SIGABRT (core dumped)", or
# "still running".
#
# Why strace rather than the daemon: on unload or shutdown the daemon closes the
# module's stderr and then reports "Module unloaded" and `crashed: 0` whether the
# process goes on to exit cleanly or abort. Both were seen, from the same daemon,
# for a build that aborted and one that did not. The exit status is the one
# witness that differs.
host_exits() {
  python3 -c '
import re, sys
lines = open(sys.argv[1], errors="replace").read().splitlines()
pids = [m.group(1) for l in lines
        if (m := re.match(r"(\d+) +execve\(\"[^\"]*logos_host[^\"]*\", \[.*\"--name\", \"kanon_relayer\"", l))]
for pid in dict.fromkeys(pids):
    ends = [l.split("+++")[1].strip() for l in lines if l.startswith(pid + " ") and "+++" in l]
    print(ends[0] if ends else "still running")
' "$work/strace.out"
}

wait_for_host_exit() {
  for _ in $(seq 1 40); do
    [ "$(host_exits | tail -1)" != "still running" ] && return
    sleep 0.25
  done
}

# A relayer still running when its module goes away has to be stopped by the
# module's unload hook, and the process then has to exit on its own. Until the
# relayer's last log line could meet a closed pipe safely, it aborted here
# every time (`rust-lib/tests/closed_stderr.rs`).
step "module unload with a relayer running exits cleanly"
expect "$(call start)" 'r["result"]["success"] is True'
ctl module unload kanon_relayer --json >"$work/unload.log" 2>&1 || fail "$(tail -5 "$work/unload.log")"
wait_for_host_exit
end=$(host_exits | tail -1)
[ "$end" = "exited with 0" ] || fail "the module's process ended: $end"
ok

step "the daemon shuts down with a relayer running, cleanly"
ctl module load kanon_relayer --json >"$work/load.log" 2>&1 || fail "$(tail -5 "$work/load.log")"
expect "$(call start)" 'r["result"]["success"] is True'
ctl daemon stop >/dev/null
for _ in $(seq 1 40); do kill -0 "$daemon_pid" 2>/dev/null || break; sleep 0.25; done
kill -0 "$daemon_pid" 2>/dev/null && fail "the daemon is still running"
daemon_pid=
exits=$(host_exits)
# One process per load, so two; a count of one would mean the second load was
# never seen, and its "exited with 0" would be the first one's.
[ "$(echo "$exits" | wc -l)" -eq 2 ] || fail "wanted two module processes, one per load: $exits"
end=$(echo "$exits" | tail -1)
[ "$end" = "exited with 0" ] || fail "the module's process ended: $end"
ok

echo "host check passed"
