#!/usr/bin/env bash
# Build the audit-ready artifact bundle (M5-08) for the commit checked out.
#
# `AUDIT.md` says what an auditor should look at; this writes down what was
# built from it, so every claim the bundle makes can be checked against the
# commit rather than taken from us:
#
#   source.tar.gz   `git archive` of the commit, lockfiles included
#   image-ids.txt   the three program guests' image ids, from a container build
#   guests.sha256   the ELFs those ids are computed from
#   tests.log       the product workspace's whole test suite, run here as CI
#                   runs it: with no genesis key
#   build.log       the guest build with the genesis keys given, whose ids and
#                   ELFs the next two files are
#   licences.log    `cargo deny` over every workspace, as CI runs it
#   advisories.log  `cargo deny check advisories` over the product workspace
#                   and the three guest workspaces, informational
#   in-guests.txt   for each crate an advisory names, how many of its symbols
#                   each program guest's ELF carries, under control rows for
#                   crates every guest links
#   lines.txt       lines of code per crate in scope, tests excluded
#   MANIFEST.md     the commit, the toolchain, the build inputs, and a sha256
#                   of every file above
#
# Usage:
#   scripts/audit-bundle.sh
#
# Reads, all optional:
#
#   KANON_GENESIS_ADMIN            the aggregator's genesis key (account id,
#   KANON_PULL_GENESIS_AUTHORITY   hex) and the two reference consumers'. Each
#   KANON_READ_GENESIS_AUTHORITY   is compiled into its guest, so it changes the
#                                  image id: to reproduce a deployed id, build
#                                  with the key that deployment used. Unset is
#                                  all zeros, a build that refuses to initialise.
#   KANON_AUDIT_OUT                where the bundle goes (default
#                                  target/audit-bundle). Each commit gets a
#                                  directory of its own, which must not exist.
#
# Needs docker with buildx (the guests compile in RISC Zero's builder image,
# which is what makes their image ids reproducible) and a clean working tree: a
# bundle for a commit has to be built from that commit. cargo-deny is installed
# under target/tools at the version CI pins, the first time it is needed.
set -euo pipefail

log() { printf '[audit] %s\n' "$*" >&2; }
die() { log "$*"; exit 1; }

# What `AUDIT.md` puts in scope, in its order. `traceability/tests/audit.rs`
# holds the two lists equal.
readonly SCOPE=(
  verifier-core
  aggregator-program
  methods/guest
  pull-lib
  reference-consumers/pull
  reference-consumers/aggregator-read
)

# Every workspace CI's `cargo deny` job checks after the product one, in its
# order. `traceability/tests/audit.rs` holds this to the workflow.
readonly DENY_WORKSPACES=(
  m0
  methods/guest
  reference-consumers/pull/guest
  reference-consumers/aggregator-read/guest
  kanon-feeds/sample/guest
  m0/cost-baseline/methods-software/guest
  m0/cost-baseline/methods-accelerated/guest
  m0/cost-baseline/methods-mixed/guest
  m0/lez-probe/methods-accelerated/guest
  m0/lez-probe/methods-mixed/guest
  e2e
  kanon-relayer
  kanon-chain
  kanon-cli
  examples/read-a-price
  test-gateway
)

# The program guests' workspaces, and the guests themselves as
# `<package>/<binary>` under the container build's output. The cost probes beside
# them are measurement, not product.
readonly GUESTS_WORKSPACES=(
  methods/guest
  reference-consumers/pull/guest
  reference-consumers/aggregator-read/guest
)
readonly GUESTS=(
  kanon-guest/aggregator
  reference-consumer-pull-guest/pull_consumer
  reference-consumer-aggregator-read-guest/aggregator_read_consumer
)

root=$(git rev-parse --show-toplevel)
cd "$root"

# `git status` rather than `git diff`: an untracked file is not in the archive,
# and the build and the tests would still read it. @diogofriggo on #109.
[ -z "$(git status --porcelain)" ] || die "the working tree has changes or untracked files; commit or stash them first"
docker buildx version >/dev/null 2>&1 || die "docker buildx is not available; the guests compile in a container"
docker info >/dev/null 2>&1 || die "no docker daemon answers; the guests compile in a container"

commit=$(git rev-parse HEAD)
out="${KANON_AUDIT_OUT:-$root/target/audit-bundle}/kanon-${commit:0:12}"
[ ! -e "$out" ] || die "$out exists; each bundle gets a directory of its own"
mkdir -p "$out"
log "commit $commit"
log "writing $out"

log "source"
git archive --format=tar.gz --prefix="kanon-${commit:0:12}/" -o "$out/source.tar.gz" HEAD

# The suite runs as CI's does, with no genesis key: the cycle counts COSTS.md
# publishes are an unconfigured build's, and a key is compiled into its guest, so
# a configured one can measure a cycle apart and fail the guardrails that pin
# them. The keys apply to the build after it, which is what gets deployed.
log "tests (the product workspace, release, unconfigured as CI runs it)"
env -u KANON_GENESIS_ADMIN -u KANON_PULL_GENESIS_AUTHORITY -u KANON_READ_GENESIS_AUTHORITY \
  cargo test --release --locked --workspace >"$out/tests.log" 2>&1 \
  || die "the test suite failed; see $out/tests.log"

log "image ids (rebuilt with the genesis keys given)"
cargo build --release --locked -p kanon-methods >"$out/build.log" 2>&1 \
  || die "the guest build failed; see $out/build.log"
cargo test --release --locked -p kanon-methods --test build_mode -- \
  --ignored --nocapture --exact print_the_image_ids 2>/dev/null \
  | grep -E '^(aggregator|pull|read) ' >"$out/image-ids.txt"
grep -q '^aggregator ' "$out/image-ids.txt" || die "no image ids were printed"

log "guest hashes"
for guest in "${GUESTS[@]}"; do
  elf="target/riscv-guest/kanon-methods/${guest%/*}/riscv32im-risc0-zkvm-elf/docker/${guest#*/}.bin"
  [ -f "$elf" ] || die "$elf is missing; was the build containerised?"
  sha256sum "$elf"
done >"$out/guests.sha256"

# CI's version, because neither its command line nor its licence matching is
# stable across releases: 0.20 takes `--config` before `check`, not after, and
# matches an exception's SPDX id exactly where 0.18 did not.
deny_version=$(sed -n 's/^ *tool: cargo-deny@\([0-9.]*\)$/\1/p' .github/workflows/ci.yml | sort -u)
[[ "$deny_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] \
  || die "ci.yml does not pin one cargo-deny version (found: ${deny_version:-none})"
deny="$root/target/tools/cargo-deny-$deny_version/bin/cargo-deny"
if [ ! -x "$deny" ]; then
  log "installing cargo-deny $deny_version under target/tools"
  cargo install --quiet --locked --root "$root/target/tools/cargo-deny-$deny_version" "cargo-deny@$deny_version"
fi

# Every workspace runs, and any one failing fails the bundle. Inside a group
# guarded by `||`, bash ignores `set -e`, so the failures are counted rather
# than left to it.
log "licences (cargo-deny $deny_version)"
config="$root/deny.toml"
failed=()
{
  printf '== .\n'
  "$deny" check licenses bans sources || failed+=(.)
  for ws in "${DENY_WORKSPACES[@]}"; do
    printf '\n== %s\n' "$ws"
    "$deny" --manifest-path "$ws/Cargo.toml" --config "$config" check licenses bans sources || failed+=("$ws")
  done
} >"$out/licences.log" 2>&1
[ ${#failed[@]} -eq 0 ] || die "cargo deny failed for ${failed[*]}; see $out/licences.log"

log "advisories (cargo-deny $deny_version, informational)"
advisories=()
advised="$out/advised.json"
: >"$advised"
for ws in . "${GUESTS_WORKSPACES[@]}"; do
  {
    printf '== %s\n' "$ws"
    "$deny" --manifest-path "$ws/Cargo.toml" --config "$config" check advisories || advisories+=("$ws")
    printf '\n'
  } >>"$out/advisories.log" 2>&1
  "$deny" --format json --manifest-path "$ws/Cargo.toml" --config "$config" check advisories 2>>"$advised" >/dev/null || true
done

# A crate an advisory names is in the lockfile; whether its code is in a program
# is a different question, and the one that matters on chain. Named symbols are
# the evidence. Code inlined into a caller carries the caller's name, so a zero
# is strong evidence rather than proof, and a non-zero is a reason to look.
log "advised crates in the guests"
python3 - "$advised" >"$out/in-guests.list" <<'PY'
import json, sys
crates = set()
for line in open(sys.argv[1]):
    try:
        fields = json.loads(line).get("fields", {})
    except ValueError:
        continue
    for graph in fields.get("graphs", []) if fields.get("advisory") else []:
        crates.add(graph["Krate"]["name"].replace("-", "_"))
print("\n".join(sorted(crates)))
PY
rm "$advised"

# Controls first, as rows of the same table, so a column of zeros below them is
# visibly a scan that found nothing rather than one that read nothing. Every
# program guest links `lee_core` and `risc0_zkvm`, and the run stops if either
# reads zero; `verifier_core` is there to read, and is zero in the read
# consumer, which verifies nothing. @diogofriggo on #109.
readonly CONTROLS=(lee_core risc0_zkvm)
symbols() { nm -C "$1" | grep -cE -- "(^|[^A-Za-z0-9_])$2::" || true; }
{
  printf '%-24s' crate
  for guest in "${GUESTS[@]}"; do printf ' %26s' "${guest#*/}"; done
  printf '\n'
  for crate in "${CONTROLS[@]/#/control:}" verifier_core $(cat "$out/in-guests.list"); do
    printf '%-24s' "$crate"
    for guest in "${GUESTS[@]}"; do
      # The ELF, not the `.bin` beside it: that is RISC Zero's program
      # format, which `nm` cannot read.
      elf="target/riscv-guest/kanon-methods/${guest%/*}/riscv32im-risc0-zkvm-elf/docker/${guest#*/}"
      [ -f "$elf" ] || die "$elf is missing; was the build containerised?"
      printf ' %26d' "$(symbols "$elf" "${crate#control:}")"
    done
    printf '\n'
  done
} >"$out/in-guests.txt"
rm "$out/in-guests.list"
for guest in "${GUESTS[@]}"; do
  elf="target/riscv-guest/kanon-methods/${guest%/*}/riscv32im-risc0-zkvm-elf/docker/${guest#*/}"
  for control in "${CONTROLS[@]}"; do
    [ "$(symbols "$elf" "$control")" -gt 0 ] \
      || die "${guest#*/} shows no $control symbols, which every guest links; in-guests.txt cannot be trusted"
  done
done

# A line of code is a line that is neither blank nor only a comment, in a crate's
# `src/`, above the file's first `#[cfg(test)]`. Test modules in this
# repository close their files, so that cut is where the tests begin.
log "lines in scope"
{
  printf '%-40s %8s\n' crate lines
  total=0
  for crate in "${SCOPE[@]}"; do
    n=$(find "$crate/src" -name '*.rs' -print0 | sort -z | xargs -0 awk '
      FNR == 1 { inside = 1 }
      /^#\[cfg\(test\)\]/ { inside = 0 }
      inside && !/^[[:space:]]*$/ && !/^[[:space:]]*\/\// { n++ }
      END { print n + 0 }')
    printf '%-40s %8d\n' "$crate" "$n"
    total=$((total + n))
  done
  printf '%-40s %8d\n' total "$total"
} >"$out/lines.txt"

log "manifest"
builder=$(sed -n 's/^ *"\(r0\.[^"]*@sha256:[0-9a-f]*\)";$/\1/p' methods/build.rs)
{
  printf '# Kanon audit bundle, %s\n\n' "${commit:0:12}"
  printf 'Built %s by `scripts/audit-bundle.sh`. Start with `AUDIT.md` in the source.\n\n' "$(date -u +%Y-%m-%dT%H:%MZ)"
  printf '| | |\n| --- | --- |\n'
  printf '| commit | `%s` |\n' "$commit"
  printf '| rustc | `%s` |\n' "$(rustc --version)"
  printf '| cargo-deny | `%s` |\n' "$("$deny" --version)"
  printf '| guest builder | `risczero/risc0-guest-builder:%s` |\n' "$builder"
  for var in KANON_GENESIS_ADMIN KANON_PULL_GENESIS_AUTHORITY KANON_READ_GENESIS_AUTHORITY; do
    printf '| %s | `%s` |\n' "$var" "${!var:-unset (all zeros)}"
  done
  if [ ${#advisories[@]} -eq 0 ]; then
    printf '| advisories | none reported |\n\n'
  else
    printf '| advisories | reported in `%s`; see advisories.log and in-guests.txt |\n\n' "${advisories[*]}"
  fi
  printf '## Image ids\n\n```\n%s\n```\n\n' "$(cat "$out/image-ids.txt")"
  printf '## Lines in scope\n\n```\n%s\n```\n\n' "$(cat "$out/lines.txt")"
  printf '## Files\n\n```\n'
  (cd "$out" && sha256sum source.tar.gz image-ids.txt guests.sha256 tests.log build.log licences.log advisories.log in-guests.txt lines.txt)
  printf '```\n'
} >"$out/MANIFEST.md"

log "done; the bundle is $out"
