#!/usr/bin/env bash
# A standalone LEZ sequencer, from the same revision the code is built against.
# The RFP asks for end-to-end integration tests against one in standalone mode,
# in CI, and this is the sequencer half of that.
#
# Usage: `build` or `fetch`, then `start`, `smoke`, `stop`. `pin` prints the
# revision. Run with no arguments for the full list.
#
# Three things a reader needs before the code makes sense:
#
#   * `build` compiles LEZ from source and is what a developer uses. `fetch`
#     pulls a prebuilt image, published once per revision by
#     `lez-sequencer-image.yml`, and is what CI uses. Both leave the same layout
#     behind, so `start`, `smoke` and `stop` do not care which ran.
#
#   * `start` runs the sequencer **in a container** by default.
#     `KANON_SEQUENCER_RUNTIME=host` runs the
#     binary as a host process instead, which is the only thing that works where
#     the published image's glibc does not -- NixOS, or any host that is not
#     x86_64 linux, where `build` is the way in. ADR 34 records the switch and
#     what host networking costs; ADR 12 is the decision it supersedes in part.
#
#   * The LEZ revision is read from the committed product lockfiles, never
#     configured here, and the script refuses to run if they disagree. A
#     sequencer built from any other revision than the one `lee_core` resolves
#     to is the failure mode this exists to make impossible.
#
#   * From LEZ 0.4 the sequencer is built with its `standalone` feature, which
#     mocks the Bedrock connection: there is no Bedrock node to run beside it.
#     It is set up into a home once (`setup`) and started from it (`start`).
#
#   * `KANON_SEQUENCER_MODE=indexed` runs the whole stack instead: LEZ's
#     single-node Bedrock, a sequencer built without `standalone` that settles
#     to it, and LEZ's indexer following the channel. That is the only way to
#     read a program's events back -- the sequencer serves none, the indexer
#     does (`getEvents`) -- and it costs a Bedrock node, so it is opt-in.
#
# Why it runs `sequencer_service` directly rather than going through `lgs
# test-node`, and why CI pulls an image rather than building: ADR 12,
# `adr/0012-a-standalone-lez-sequencer-without-lgs-run-from-a-prebuilt-image.md`.
#
# Requirements: docker (with the compose plugin), a host Rust toolchain, git,
# curl. On NixOS, `nix-shell` provides everything but the docker daemon. An
# indexed stack in the host runtime also needs RISC Zero's `r0vm` 3.0.5 where
# risc0 finds it (`~/.risc0`, or `RISC0_SERVER_PATH`): without one the indexer
# stops a few blocks in and logs nothing (see `indexer_up`). The image carries
# its own.
set -euo pipefail

readonly REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Where the LEZ checkout and its build cache live. Outside the repository: it is
# a multi-gigabyte build of third-party code, keyed by revision so a pin
# bump does not overwrite the previous one.
readonly CACHE_ROOT="${KANON_LEZ_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/kanon-lez}"
# Run state: pid, home directory, port. Under `target/`, which is gitignored.
readonly STATE_DIR="${KANON_SEQUENCER_STATE:-$REPO_ROOT/target/lez-sequencer}"
# Written into a state directory this script creates, and required to be present
# before anything is deleted recursively. `KANON_SEQUENCER_STATE` and
# `KANON_LEZ_CACHE` are caller-supplied, and `rm -rf` on a caller-supplied path
# is how a harness destroys somebody's home directory.
readonly STATE_SENTINEL=".kanon-sequencer-state"
readonly LEZ_REPO_URL="https://github.com/logos-blockchain/logos-execution-zone"
# Where CI gets a prebuilt sequencer instead of building one. A cold build does
# not fit a standard runner, so `ci.yml` pulls this and `fetch` unpacks it into
# the layout `build` would have produced.
readonly IMAGE="${KANON_SEQUENCER_IMAGE:-ghcr.io/equilibriumco/kanon-lez-sequencer}"
# Which of the two `start` paths runs. `container` is the default because it is
# the one that does not depend on the host's libc matching the image's; `host`
# is for a machine where a glibc binary will not run, and is what `build`
# produces for.
readonly RUNTIME="${KANON_SEQUENCER_RUNTIME:-container}"
# What shape of image `start` needs, independent of the LEZ revision the tag
# names. The tag answers "which sequencer"; this answers "built how", and the two
# move for different reasons -- a Dockerfile change, a package added to the apt
# list, a new path inside the payload, all at one unchanged LEZ revision. Without
# it the entrypoint check only ever catches the one transition it was written
# for, and every later change silently reuses a stale image.
#
# The script owns the number and `format` prints it, the way `pin` prints the
# revision, so `lez-sequencer-image.yml` stamps what this file asks for rather
# than carrying a second copy to keep in step.
# 3: libpcsclite1 joined the apt list, after a format-2 image that could not
# start was left in the runners' local docker. 4: the binary is built with
# `prove`, so a format-3 image's payload is not one to reuse. 5: a format-4
# image went out with the old binary before the forced rebuild replaced it,
# and a runner that pulled it would keep it at 4. 6: the payload carries the
# Bedrock-backed sequencer and the indexer too, for an indexed stack. 7: and
# `r0vm`, which the indexer cannot apply blocks without.
readonly IMAGE_FORMAT=7
# The label it is stamped as, on both sides.
readonly FORMAT_LABEL=co.equilibrium.kanon.image-format
# Marks a container this script started, so a name collision with something
# unrelated is not something `start` will delete.
readonly OWNER_LABEL=co.equilibrium.kanon.sequencer
# Named rather than left to docker so `stop` can find it after a shell has gone
# away, and so two checkouts on one machine collide loudly rather than silently
# sharing a port.
readonly CONTAINER="${KANON_SEQUENCER_CONTAINER:-kanon-lez-sequencer}"
readonly PORT="${KANON_SEQUENCER_PORT:-3055}"
# The Bedrock wallet key `setup` records as paying the node's inscriptions:
# LEZ's own debug value (its `Justfile`'s `BEDROCK_FUNDING_PUBLIC_KEY`). A
# standalone sequencer never spends it, but `setup` requires one.
readonly FUNDING_PUBLIC_KEY="2e03b2eff5a45478e7e79668d2a146cf2c5c7925bce927f2b1c67f2ab4fc0d26"
# Where the image keeps the config the sequencer is pointed at. The image's own
# copy of the file `fetch` extracts, so the two runtimes read the same bytes --
# LEZ's committed local-network config, unmodified, which is the property ADR 12
# chose host networking to keep. It was `configs/debug/sequencer_config.json`
# until LEZ #980 moved it, byte for byte, to `networks/local.json`.
readonly CONTAINER_CONFIG=/lez/lez/sequencer/service/networks/local.json
# The image's WORKDIR, and where the run state is bind-mounted. Named because
# `--home` has to be given the path as the *sequencer* sees it, not as the host
# does.
readonly CONTAINER_HOME=/var/lib/lez
# The host-side config path and binary, resolved in `cmd_start` once the checkout
# is known. The binary is resolved eagerly there rather than inside the two
# functions that need it: `sequencer_bin` reports a missing build by dying, and
# a `die` inside a command substitution only kills the subshell -- the caller
# would go on to run `--help` with an empty command and report that instead.
HOST_CONFIG=""
HOST_BIN=""
readonly READY_TIMEOUT="${KANON_SEQUENCER_TIMEOUT:-180}"
# `standalone` (the default): the sequencer alone, Bedrock mocked. `indexed`:
# Bedrock, the sequencer settling to it, and the indexer.
readonly MODE="${KANON_SEQUENCER_MODE:-standalone}"
# Fixed by LEZ's debug configs: the sequencer's and the indexer's
# `bedrock_config` both name `localhost:18080`, and Bedrock's own listens there.
readonly BEDROCK_PORT=18080
# The channel the debug configs post the sequencer's blocks to, and the indexer
# reads them from: both LEZ configs name it.
readonly CHANNEL_ID=0101010101010101010101010101010101010101010101010101010101010101
# The devnet makes a block every two seconds or so (1 s slots, activation 1/2),
# so a minute without one is a stall, not bad luck.
readonly BEDROCK_BLOCK_TIMEOUT=60
readonly INDEXER_PORT="${KANON_INDEXER_PORT:-8779}"
readonly INDEXER_CONTAINER="${CONTAINER}-indexer"
# The indexer's config, as the image carries it; LEZ's debug one, which keeps
# every event (`"event_filter": "archival"`) and follows the channel the
# sequencer's debug config creates.
readonly CONTAINER_INDEXER_CONFIG=/lez/lez/indexer/service/configs/debug/indexer_config.json

log() { printf '[lez-sequencer] %s\n' "$*" >&2; }
die() { log "$*"; exit 1; }

# Refuses a path that must never be handed to `rm -rf`.
#
# Both directory roots come from the environment, so "the caller would not do
# that" is not a guarantee this script is entitled to make. An unset or
# mistyped variable is the realistic case rather than a malicious one:
# `KANON_SEQUENCER_STATE=$HOME` or a trailing-slash typo turns cleanup into
# data loss.
assert_safe_to_remove() {
  local path="$1" what="$2"
  [ -n "$path" ] || die "$what is empty; refusing to remove anything"
  case "$path" in
    /*) ;;
    *) die "$what must be an absolute path, got '$path'" ;;
  esac
  case "$path" in
    *//*|*/./*|*/../*|*/..) die "$what contains a traversal or empty segment: '$path'" ;;
  esac
  # Depth, not a denylist: a denylist cannot enumerate every directory that
  # matters, while requiring three segments rules out /, /home, /home/user and
  # every other shallow path in one condition.
  local trimmed depth
  trimmed="${path%/}"
  depth="$(printf '%s' "${trimmed#/}" | tr -cd '/' | wc -c)"
  [ "$depth" -ge 2 ] || die "$what is too shallow to remove safely: '$trimmed'"
  for reserved in "$HOME" "$REPO_ROOT" /tmp /var /usr /etc /opt; do
    [ "$trimmed" != "${reserved%/}" ] || die "$what resolves to '$trimmed'; refusing"
  done
}

# Recreates the run-state directory, empty.
#
# Only ever removes a directory this script created, proven by the sentinel. A
# pre-existing directory without one is somebody else's, so it is a hard error
# rather than something to clean up helpfully.
reset_state_dir() {
  assert_safe_to_remove "$STATE_DIR" "KANON_SEQUENCER_STATE"
  if [ -e "$STATE_DIR" ]; then
    [ -d "$STATE_DIR" ] || die "$STATE_DIR exists and is not a directory"
    [ -f "$STATE_DIR/$STATE_SENTINEL" ] || die \
      "$STATE_DIR was not created by this script (no $STATE_SENTINEL); refusing to delete it"
    rm -rf "$STATE_DIR"
  fi
  mkdir -p "$STATE_DIR"
  : > "$STATE_DIR/$STATE_SENTINEL"
}

# Removes one path beneath the state directory, with the same proof.
remove_state_subpath() {
  local sub="$1"
  assert_safe_to_remove "$STATE_DIR" "KANON_SEQUENCER_STATE"
  [ -f "$STATE_DIR/$STATE_SENTINEL" ] || return 0
  rm -rf "${STATE_DIR:?}/${sub:?}"
}

# The LEZ revision the *product* resolves, read from the committed lockfiles.
#
# Every product lockfile, and deliberately not `m0/`'s. This sequencer exists to
# integration-test the product, so it has to match the product, and the two are no
# longer the same answer: the product tracks LEZ v0.2.4, because that is what
# `twap_oracle_core` pins and therefore what the canonical price account is built
# against, while `m0/` stays at v0.2.1 because that is what its published figures
# were measured against. Neither is wrong, and the workspace split is what lets
# them differ. Scanning both would only ever produce a false alarm.
#
# Within the product the check still bites: the root workspace and each guest
# workspace resolve separately, and a guest built against a different LEZ than the
# host is exactly the mismatch that made `lgs` unusable.
#
# The match is on the `#<sha>` fragment rather than on `?rev=`, because a manifest
# may pin by tag, and cargo records `?tag=v0.2.0#<sha>` for that. Both forms carry
# the resolved commit after the `#`.
lez_rev() {
  local revs
  # `-exec … +` rather than a pipe into xargs: with no matches xargs would run
  # sed with no file arguments, and sed would sit reading stdin forever.
  revs="$(find "$REPO_ROOT" -name Cargo.lock -not -path '*/target/*' -not -path "$REPO_ROOT/m0/*" \
    -exec sed -n 's|.*git+'"$LEZ_REPO_URL"'[^#]*#\([0-9a-f]\{40\}\).*|\1|p' {} + \
    | sort -u)"
  [ -n "$revs" ] || die "no logos-execution-zone revision in any product Cargo.lock"
  # More than one would mean the product builds against two LEZ revisions at once,
  # which would make "the sequencer matches the code" untrue whichever one was
  # picked.
  [ "$(printf '%s\n' "$revs" | wc -l)" -eq 1 ] \
    || die "the product resolves multiple LEZ revisions:"$'\n'"$revs"
  printf '%s' "$revs"
}

checkout_dir() { printf '%s/%s' "$CACHE_ROOT" "$(lez_rev)"; }

cmd_pin() { lez_rev; printf '\n'; }

cmd_format() { printf '%s\n' "$IMAGE_FORMAT"; }

cmd_tag() { printf '%s-f%s\n' "$(lez_rev)" "$IMAGE_FORMAT"; }

cmd_checkout() { checkout_dir; printf '\n'; }

cmd_build() {
  local rev dir
  rev="$(lez_rev)"
  dir="$(checkout_dir)"

  if [ ! -d "$dir/.git" ]; then
    log "cloning LEZ at $rev into $dir"
    assert_safe_to_remove "$dir" "KANON_LEZ_CACHE checkout"
    mkdir -p "$CACHE_ROOT"
    rm -rf "$dir"
    # A blobless partial clone: the history is not needed, one revision is.
    git clone --filter=blob:none --no-checkout "$LEZ_REPO_URL" "$dir"
    git -C "$dir" fetch --depth 1 origin "$rev"
    git -C "$dir" checkout --detach "$rev"
  fi

  local actual
  actual="$(git -C "$dir" rev-parse HEAD)"
  [ "$actual" = "$rev" ] || die "checkout at $dir is $actual, expected $rev"

  log "building sequencer_service, both ways, and indexer_service (first build takes minutes)"
  # `standalone` replaces the Bedrock connection with LEZ's own mock, which is
  # what "a sequencer in standalone mode" means from LEZ 0.4 on: no Bedrock
  # node to start, resolve or wait for. `prove` links risc0's executor in
  # process, as LEZ's own Dockerfile builds it; without it every execution,
  # genesis included, spawns an `r0vm`, and without one the sequencer dies at
  # genesis with "No such file or directory".
  #
  # The indexer re-executes every block, so it is built with `prove` too, and
  # still needs an `r0vm` (see `indexer_up`); without one CI's failed block 1
  # with "No such file or directory" and parked behind it.
  #
  # The two builds share one target directory and one binary name, so the
  # Bedrock-backed one is built first and copied aside, and the standalone one
  # last, leaving `sequencer_service` what every other caller expects. Only the
  # crates the feature reaches are rebuilt each way.
  (
    cd "$dir"
    cargo build --release --features prove -p sequencer_service --bin sequencer_service
    cp target/release/sequencer_service target/release/sequencer_service_bedrock
    cargo build --release --features standalone,prove -p sequencer_service --bin sequencer_service
    cargo build --release --features prove -p indexer_service --bin indexer_service
  )
  log "built $dir/target/release/{sequencer_service,sequencer_service_bedrock,indexer_service}"

  # Bedrock's node, as a host binary, for an indexed stack in the host runtime.
  # The container runtime resolves its own through LEZ's compose file instead.
  # Once per checkout, which is one LEZ revision: the resolver asks GitHub's API
  # about releases on every run, and is rate-limited for it.
  if [ "$MODE" = indexed ] && [ "$RUNTIME" = host ] \
    && [ ! -x "$dir/bedrock/.resolved-host/logos-blockchain-node" ]; then
    log "resolving the host bedrock node (first run builds it)"
    ( cd "$dir" && python3 bedrock/tools/resolve_bedrock_node.py --target-platform host \
      --output-directory bedrock/.resolved-host --target-directory target/bedrock-node-host )
  fi
}

# The prebuilt alternative to `build`, for CI.
#
# Same end state, different means: `build` compiles LEZ from source, which takes
# tens of minutes and does not fit a runner's budget, while this pulls an image
# published once per revision and copies its contents into the same cache
# directory. Everything downstream -- `start`, `smoke`, `stop` -- cannot tell
# which one ran.
#
# The image is a transport format rather than a service: nothing executes inside
# it, and the binary it carries is dynamically linked against ubuntu-24.04, so
# this is for CI. On a developer machine, and on NixOS in particular, use
# `build`.
#
# The tag is the revision and the image format, so a branch whose script needs
# another format pulls its own image instead of refusing the one a branch
# ahead of it published at the same revision -- one tag per revision let
# whichever published last break every other branch's sequencer job.
image_ref() { printf '%s:%s' "$IMAGE" "$(cmd_tag)"; }

# The image for the pinned revision, on this machine.
#
# An image already present is used as-is, which makes both callers idempotent and
# lets the container path be exercised locally against a hand-built image rather
# than only against the registry -- unless it is of another format, which a
# republish at the same revision replaces: a runner that kept the old one would
# otherwise refuse it for ever rather than fetch the new.
ensure_image() {
  local ref
  ref="$(image_ref)"
  if docker image inspect "$ref" >/dev/null 2>&1 \
    && [ "$(image_format "$ref")" = "$IMAGE_FORMAT" ]; then
    log "using local image $ref"
  else
    log "pulling $ref"
    docker pull "$ref" || die \
      "no published sequencer image for $(lez_rev)."$'\n'"Run the 'LEZ sequencer image' workflow to publish one, or run it here as a host process:"$'\n'"  $0 build"$'\n'"  KANON_SEQUENCER_RUNTIME=host $0 start"
  fi
}

# That the image is one the container runtime can actually run.
#
# Every image published before ADR 34 is `FROM scratch` with no entrypoint.
# `fetch` still works against one -- extraction does not care -- so this is
# asserted by `start` and not by `ensure_image`, which both share. Without it the
# failure is `docker run` complaining about a missing executable, which reads
# like a broken script rather than like an image that needs republishing.
assert_image_runnable() {
  local ref problem
  ref="$(image_ref)"

  problem="$(image_problem "$ref")"
  if [ -n "$problem" ]; then
    # One refresh, whichever of the two is stale. The entrypoint check used to
    # exit here on its own, so the `FROM scratch` case -- the very transition
    # this was written for -- never reached the pull below: someone holding an
    # old local image met the error for ever while the registry had the
    # replacement, and re-running the publish workflow could not help them
    # because they never fetched the result.
    log "$ref $problem; refreshing from the registry"
    docker pull "$ref" >/dev/null 2>&1 || true
    problem="$(image_problem "$ref")"
  fi

  [ -z "$problem" ] || die \
    "$ref $problem, after a refresh."$'\n'"Re-run the 'LEZ sequencer image' workflow to republish it, or: KANON_SEQUENCER_RUNTIME=host $0 start"
}

# Why an image cannot be run, or the empty string.
#
# Both reasons in one place so that neither can be checked without the other:
# an entrypoint says the image predates ADR 34 at all, the format label says
# which shape of it this is.
image_problem() {
  local ref="$1" entrypoint format
  # An inspect that fails is not an image that passes: the substitution would
  # yield the empty string and every comparison below would read as "fine".
  entrypoint="$(docker image inspect -f '{{len .Config.Entrypoint}}' "$ref" 2>&1)" \
    || { printf 'could not be inspected: %s' "$entrypoint"; return; }
  if [ "$entrypoint" = 0 ]; then
    printf 'carries no entrypoint, so it predates adr/0034'
    return
  fi
  format="$(image_format "$ref")"
  [ "$format" = "$IMAGE_FORMAT" ] \
    || printf "is image format '%s' and this script needs %s" "${format:-<none>}" "$IMAGE_FORMAT"
}

# The format label on an image, or the empty string.
image_format() {
  docker image inspect -f "{{index .Config.Labels \"$FORMAT_LABEL\"}}" "$1" 2>/dev/null || true
}

cmd_fetch() {
  local rev dir cid
  rev="$(lez_rev)"
  dir="$(checkout_dir)"

  if [ -x "$dir/target/release/sequencer_service" ] \
    && [ -x "$dir/target/release/sequencer_service_bedrock" ] \
    && [ -x "$dir/target/release/indexer_service" ]; then
    log "sequencer and indexer for $rev already present at $dir"
    return 0
  fi

  # A checkout `build` made is a clone with a multi-gigabyte incremental build
  # in it, and on runners that share a home it is the image workflow's own:
  # replacing it with an image's payload would cost the next build an hour from
  # cold. Only a directory `fetch` made is `fetch`'s to replace.
  [ ! -d "$dir/.git" ] || die \
    "$dir is a build checkout without every binary this script runs -- usually a build that stopped part way, or one from before the indexer joined; finish it with: $0 build (minutes, since the build is incremental)"

  ensure_image

  assert_safe_to_remove "$dir" "KANON_LEZ_CACHE checkout"
  rm -rf "$dir"
  mkdir -p "$dir"

  # The container is created and never started: it exists only so its filesystem
  # can be copied out. The argument is left in place from when the image was
  # `FROM scratch` and `docker create` refused without one; the image has an
  # entrypoint of its own now, so it is redundant rather than load-bearing, and
  # harmless either way because nothing here runs.
  cid="$(docker create "$(image_ref)" /lez/target/release/sequencer_service)" \
    || die "could not create a container from $(image_ref)"
  if ! docker cp "$cid:/lez/." "$dir/"; then
    docker rm -f "$cid" >/dev/null 2>&1 || true
    die "could not extract the payload from $(image_ref)"
  fi
  docker rm -f "$cid" >/dev/null 2>&1 || true

  chmod +x "$dir/target/release/"{sequencer_service,sequencer_service_bedrock,indexer_service}
  log "extracted $rev to $dir"
}

# The sequencer binary this mode runs: the standalone build, or the one that
# settles to Bedrock (`cmd_build`).
sequencer_name() {
  if [ "$MODE" = indexed ]; then
    printf 'sequencer_service_bedrock'
  else
    printf 'sequencer_service'
  fi
}

sequencer_bin() {
  local bin
  bin="$(checkout_dir)/target/release/$(sequencer_name)"
  [ -x "$bin" ] || die "no sequencer binary at $bin; run: $0 build"
  printf '%s' "$bin"
}

# What is the sequencer this state directory started doing?
#
# `running`, `stopped`, `gone`, or `unknown`. One place computes it; the two
# predicates below are the only ways to ask about it, because the two questions
# callers actually have are different and collapsing them broke both:
#
#   * *may something still be alive?*  — `start`'s refusal, the readiness loop.
#     Uncertainty is a yes.
#   * *is it safe to delete the run state?* — `stop`'s gate. Only a confirmed
#     `gone` is, because a stopped container still holds the bind mount.
#
# Answering the second question for the first is what made `start` refuse to run
# beside its own stopped container instead of reclaiming it, and made an exited
# container wait out the readiness timeout rather than reporting a death. Three
# rounds of review found seven ways to fail *open* on this; the round that fixed
# them introduced one that failed closed. The states are named now so that neither
# can recur by a caller inventing its own answer.
sequencer_state() { component_state pid container; }

# The same question of one component, by the pid file a host run of it wrote
# and the container-id file a container run of it wrote (either may be empty).
# The sequencer is one; in an indexed stack the indexer and a host Bedrock are
# the others, and their data lives under the same state directory.
component_state() {
  local pidfile="$1" idfile="$2" id="" state running
  [ -n "$idfile" ] && [ -f "$STATE_DIR/$idfile" ] && id="$(cat "$STATE_DIR/$idfile")"
  state=absent
  [ -n "$id" ] && state="$(container_state "$id")"

  # A live host process outranks whatever the container is doing: `stop` has to
  # keep the database for it either way.
  if [ -f "$STATE_DIR/$pidfile" ] && kill -0 "$(cat "$STATE_DIR/$pidfile")" 2>/dev/null; then
    printf 'running'
    return
  fi

  case "$state" in
    unknown) printf 'unknown' ;;
    present)
      running="$(docker inspect -f '{{.State.Running}}' "$id" 2>/dev/null)" || running=""
      case "$running" in
        true) printf 'running' ;;
        false) printf 'stopped' ;;
        # Present, and its state could not be read. Not a licence to guess.
        *) printf 'unknown' ;;
      esac
      ;;
    *) printf 'gone' ;;
  esac
}

# Everything this state directory may have started, as one answer: the most
# alive of its components. `running` over `unknown` over `stopped` over `gone`,
# so a dead sequencer beside a live indexer is not a stack that is safe to
# delete, and an unanswerable docker is never read as an absence.
stack_state() {
  local each worst=gone
  for each in "$(sequencer_state)" "$(component_state indexer.pid indexer.container)" \
    "$(component_state bedrock.pid '')"; do
    case "$each:$worst" in
      running:*) worst=running ;;
      unknown:gone|unknown:stopped) worst=unknown ;;
      stopped:gone) worst=stopped ;;
    esac
  done
  printf '%s' "$worst"
}

# May the sequencer still be alive? Uncertainty answers yes; a stopped
# container is not alive, and is `start`'s to reclaim. The sequencer alone, for
# the readiness loop: a live Bedrock beside a dead sequencer is still a failed
# start.
sequencer_alive() {
  case "$(sequencer_state)" in
    running|unknown) return 0 ;;
    *) return 1 ;;
  esac
}

# Is it safe to delete the run state? Only a confirmed absence of everything
# that writes under it is.
sequencer_gone() { [ "$(stack_state)" = gone ]; }

# Brings `$STATE_DIR/sequencer.log` up to date.
#
# A host process writes there itself, so this is a no-op for it. A container's
# output lives in docker's own log, and copying it out each time round the loop
# is what lets one `grep` serve both runtimes -- and leaves a file behind that
# `logs` can read after the container is gone.
refresh_log() {
  [ "$RUNTIME" = container ] || return 0
  local id
  id="$(started_container)" || true
  [ -n "$id" ] || return 0
  docker logs "$id" >"$STATE_DIR/sequencer.log" 2>&1 || true
}

# The sequencer's `--help`, from whichever artefact is about to be run.
#
# The CLI is not stable across LEZ releases, so the sequencer is asked what it
# accepts rather than told. v0.2.1 takes `--listen-address` and `--home`; v0.2.0,
# which the product now tracks, takes neither and fails outright on an unknown
# flag. Feature-detecting keeps this script working across a pin move instead of
# breaking on the one after next.
#
# A sequencer that cannot print its help cannot run either, and treating that as
# "no flags supported" would start it subtly misconfigured instead of failing, so
# both callers below turn a failure here into an error.
sequencer_help() {
  if [ "$RUNTIME" = container ]; then
    docker run --rm --entrypoint "/lez/target/release/$(sequencer_name)" "$(image_ref)" --help 2>&1
  else
    "$HOST_BIN" --help 2>&1
  fi
}

# The sequencer in a container.
#
# `--network host` puts the RPC straight onto the host's `$PORT`, bound to
# loopback by `--rpc-listen-address`, so nothing downstream has to know a
# container is involved. (Before LEZ 0.4 it was also what let the debug config
# reach a Bedrock node on `localhost`; standalone, there is none.) It needs no setting up on
# linux; on Docker Desktop it needs 4.34 or later with host networking enabled
# in Settings -> Resources -> Network, which is off by default.
# `KANON_SEQUENCER_RUNTIME=host` is the way out either way, and ADR 34 records
# the alternative that was weighed against this.
#
# `--user` matters more than it looks: RocksDB writes into the bind mount below,
# and a root-owned state directory is one `stop` cannot delete, under a `target/`
# the developer owns.
start_container() {
  local home
  home="$STATE_DIR/home"

  log "starting sequencer container $CONTAINER on :$PORT (home $home)"
  # The id is captured and recorded, and everything afterwards addresses the
  # container by it. A name is a caller's variable: `KANON_SEQUENCER_CONTAINER=foo
  # start` followed by a plain `stop` would look up the default name, find
  # nothing, conclude nothing was running and delete the state directory while
  # `foo` still had it mounted. The id is what this run actually created.
  local id
  # LEZ 0.4's sequencer is set up once into its home, then started from it.
  docker run --rm \
    --user "$(id -u):$(id -g)" \
    --volume "$home:$CONTAINER_HOME" \
    --entrypoint "/lez/target/release/$(sequencer_name)" \
    "$(image_ref)" \
    setup "$CONTAINER_HOME/node" --config "$CONTAINER_CONFIG" \
      --funding-public-key "$FUNDING_PUBLIC_KEY" --create-channel \
    >"$STATE_DIR/setup.log" 2>&1 \
    || { cat "$STATE_DIR/setup.log" >&2; die "the sequencer's setup failed"; }
  id="$(docker run --detach --name "$CONTAINER" \
    --label "$OWNER_LABEL=1" \
    --network host \
    --user "$(id -u):$(id -g)" \
    --volume "$home:$CONTAINER_HOME" \
    --env RISC0_DEV_MODE="${RISC0_DEV_MODE:-1}" \
    --env RUST_LOG="${RUST_LOG:-info}" \
    --entrypoint "/lez/target/release/$(sequencer_name)" \
    "$(image_ref)" \
    start "$CONTAINER_HOME/node" --rpc-listen-address "127.0.0.1:$PORT")" \
    || die "could not start $CONTAINER from $(image_ref)"
  printf '%s' "$id" >"$STATE_DIR/container"
}

# Whether a container exists, distinguishing "no" from "could not tell".
#
# `docker inspect` exits non-zero both for a container that is genuinely absent
# and for a daemon that would not answer, and the two must not be treated alike:
# reading the second as the first is how `stop` concludes there is nothing left
# and deletes a live sequencer's database. Prints `present`, `absent`, or
# `unknown`, and every caller here fails closed on the third.
container_state() {
  local id="$1" out
  if out="$(docker inspect "$id" 2>&1)"; then
    printf 'present'
  elif printf '%s' "$out" | grep -qi 'no such object'; then
    printf 'absent'
  else
    printf 'unknown'
  fi
}

# The container this run started, or nothing.
#
# Read from the state directory rather than derived from `$CONTAINER`, for the
# reason `start_container` gives. Empty output means there is nothing of ours to
# act on, which is the safe answer for every caller below.
started_container() {
  [ -f "$STATE_DIR/container" ] && cat "$STATE_DIR/container"
}

# The sequencer as a host process, from a binary `build` or `fetch` left behind.
start_host() {
  local home
  home="$STATE_DIR/home"

  log "starting sequencer on :$PORT (home $home)"
  # LEZ 0.4's sequencer is set up once into its home, then started from it.
  "$HOST_BIN" setup "$home/node" --config "$HOST_CONFIG" \
    --funding-public-key "$FUNDING_PUBLIC_KEY" --create-channel \
    >"$STATE_DIR/setup.log" 2>&1 \
    || { cat "$STATE_DIR/setup.log" >&2; die "the sequencer's setup failed"; }
  (
    cd "$home"
    RISC0_DEV_MODE="${RISC0_DEV_MODE:-1}" RUST_LOG="${RUST_LOG:-info}" \
      "$HOST_BIN" start "$home/node" --rpc-listen-address "127.0.0.1:$PORT" \
      >"$STATE_DIR/sequencer.log" 2>&1 &
    printf '%s' "$!" >"$STATE_DIR/pid"
  )
}

# LEZ's Bedrock resolver runs `cargo metadata --locked` over LEZ's workspace, so
# it needs LEZ's sources. A checkout `build` made has them; one `fetch` extracted
# from the image holds only the binaries and `bedrock/`. Runners that share a home
# never noticed, because the image workflow's build checkout was already there; a
# fresh runner (GitHub's own, every time) failed here with "could not find
# `Cargo.toml`". The pinned revision's tree is laid over the payload, keeping
# every file the image put there, and without a `.git`, so `fetch` still owns the
# directory.
lez_sources_for_resolver() {
  local root tmp rev
  root="$(checkout_dir)"
  [ ! -f "$root/Cargo.toml" ] || return 0
  rev="$(lez_rev)"
  log "fetching LEZ's sources at $rev for the bedrock resolver"
  tmp="$(mktemp -d)"
  git -C "$tmp" init -q
  git -C "$tmp" fetch -q --depth 1 "$LEZ_REPO_URL" "$rev" \
    || { rm -rf "$tmp"; die "could not fetch LEZ at $rev"; }
  git -C "$tmp" archive FETCH_HEAD | tar -x -C "$root" --skip-old-files \
    || { rm -rf "$tmp"; die "could not lay LEZ's sources over $root"; }
  rm -rf "$tmp"
  [ -f "$root/Cargo.toml" ] || die "LEZ's sources at $rev have no Cargo.toml"
}

# LEZ's single-node Bedrock, for an indexed stack: its compose file in the
# container runtime, as before LEZ 0.4, and the node binary `build` resolved in
# the host runtime, run from a copy of the same two configs under the state
# directory (its state is written beside them).
bedrock_up() {
  local dir
  dir="$(checkout_dir)/bedrock"
  [ -d "$dir" ] || die \
    "no bedrock directory in the LEZ checkout at $dir; run: $0 fetch (or $0 build)"

  if [ "$RUNTIME" = container ]; then
    # The compose file builds its image from a node binary resolved into
    # `bedrock/.resolved/` -- a matching release if there is one, otherwise a
    # build of the Cargo-resolved Logos revision. LEZ's own resolver does that;
    # it is run once per checkout and its output reused.
    if [ ! -x "$dir/.resolved/logos-blockchain-node" ]; then
      lez_sources_for_resolver
      log "resolving the bedrock node binary (first run builds or downloads it)"
      bash "$dir/tools/resolve_bedrock_node_in_docker.sh"
    fi
    log "starting bedrock node (docker compose)"
    ( cd "$dir" && docker compose up -d --build )
  else
    local node="$dir/.resolved-host/logos-blockchain-node" run="$STATE_DIR/home/bedrock"
    [ -x "$node" ] || die \
      "no host bedrock node at $node; run: KANON_SEQUENCER_MODE=indexed KANON_SEQUENCER_RUNTIME=host $0 build"
    mkdir -p "$run"
    cp "$dir/node-config.yaml" "$dir/deployment-settings.yaml" "$run/"
    log "starting bedrock node (host process)"
    (
      cd "$run"
      # What LEZ's container entrypoint sets: proofs of leadership are mocked.
      POL_PROOF_DEV_MODE=true "$node" node-config.yaml --deployment deployment-settings.yaml \
        >"$STATE_DIR/bedrock.log" 2>&1 &
      printf '%s' "$!" >"$STATE_DIR/bedrock.pid"
    )
  fi

  # The sequencer's own startup blocks on Bedrock, so waiting here turns
  # "sequencer never came up" into "bedrock never came up", which is the more
  # useful failure.
  local waited=0
  until curl -fsS -m 5 "http://localhost:$BEDROCK_PORT/cryptarchia/info" >/dev/null 2>&1; do
    waited=$((waited + 2))
    [ "$waited" -lt "$READY_TIMEOUT" ] || {
      bedrock_log_tail
      die "bedrock did not answer within ${READY_TIMEOUT}s"
    }
    sleep 2
  done
  # Answering is not producing, and a sequencer settling to a Bedrock that makes
  # no blocks sits silent until its own timeout.
  bedrock_producing || {
    bedrock_log_tail
    die "bedrock answers but made no block in ${BEDROCK_BLOCK_TIMEOUT}s"
  }
  log "bedrock up on :$BEDROCK_PORT, producing blocks"
}

# Bedrock's chain height, or nothing if it cannot be read.
bedrock_height() {
  curl -fsS -m 5 "http://localhost:$BEDROCK_PORT/cryptarchia/info" 2>/dev/null \
    | grep -o '"height": *[0-9]*' | grep -o '[0-9]*$' || true
}

# Whether the height moves within BEDROCK_BLOCK_TIMEOUT. The first reading may
# be empty while the node starts; any reading after a different one counts.
bedrock_producing() {
  local first="" now waited=0
  while [ "$waited" -lt "$BEDROCK_BLOCK_TIMEOUT" ]; do
    now="$(bedrock_height)"
    if [ -n "$now" ]; then
      if [ -z "$first" ]; then
        first="$now"
      elif [ "$now" != "$first" ]; then
        return 0
      fi
    fi
    sleep 2
    waited=$((waited + 2))
  done
  return 1
}

# The end of Bedrock's log, for a failure to be read beside.
bedrock_log_tail() {
  log "bedrock's last log lines:"
  if [ "$RUNTIME" = container ]; then
    ( cd "$(checkout_dir)/bedrock" && docker compose logs --no-color --tail 40 ) >&2 2>&1 || true
  else
    tail -40 "$STATE_DIR/bedrock.log" >&2 2>/dev/null || true
  fi
}

# LEZ's indexer, following the channel the sequencer settles to Bedrock, with
# its data under the state directory. Started before the sequencer, so it is
# there from the channel's first block; `indexer_ready` waits for it once the
# sequencer is up.
#
# At f6afdd28 the indexer applies blocks only when it can run an external
# `r0vm` and is not in RISC0 dev mode -- built with `prove` or without.
# Otherwise it indexes a few blocks past a program's deployment and stops,
# logging nothing. Measured: dev mode with `r0vm` stalls, `prove` without
# `r0vm` stalls, either without both stalls; only dev mode off with `r0vm`
# reads every event back. So it never inherits the caller's
# `RISC0_DEV_MODE` (LEZ's `Justfile` suggests dev mode for it), and the image
# carries `r0vm` for it. The sequencer, built with `prove`, needs neither.
#
# Its RPC listens on every interface: `indexer_service` takes only `--port` and
# binds 0.0.0.0 (`lez/indexer/service/src/lib.rs`), with no flag for an
# address, and under `--network host` that is the machine's. The sequencer is
# bound to loopback. It cannot be put on docker's bridge instead, because its
# config names Bedrock as `localhost:18080`.
# The indexer's log filter: `KANON_INDEXER_LOG` when set, so its HTTP client can
# be logged on its own (`info,reqwest=trace`, for a stall: see `diagnose`)
# without the sequencer's log growing too; otherwise `RUST_LOG`, then `info`.
indexer_log() { printf '%s' "${KANON_INDEXER_LOG:-${RUST_LOG:-info}}"; }

indexer_up() {
  local data="$STATE_DIR/home/indexer"
  mkdir -p "$data"
  if [ "$RUNTIME" = container ]; then
    local id
    id="$(docker run --detach --name "$INDEXER_CONTAINER" \
      --label "$OWNER_LABEL=1" \
      --network host \
      --user "$(id -u):$(id -g)" \
      --volume "$data:$CONTAINER_HOME/indexer" \
      --env RISC0_DEV_MODE=0 \
      --env RISC0_SERVER_PATH=/lez/target/release/r0vm \
      --env RUST_LOG="$(indexer_log)" \
      --entrypoint /lez/target/release/indexer_service \
      "$(image_ref)" \
      "$CONTAINER_INDEXER_CONFIG" --port "$INDEXER_PORT" --data-dir "$CONTAINER_HOME/indexer")" \
      || die "could not start $INDEXER_CONTAINER from $(image_ref)"
    printf '%s' "$id" >"$STATE_DIR/indexer.container"
  else
    local dir bin
    dir="$(checkout_dir)"
    bin="$dir/target/release/indexer_service"
    [ -x "$bin" ] || die "no indexer binary at $bin; run: $0 build"
    (
      RISC0_DEV_MODE=0 RUST_LOG="$(indexer_log)" \
        "$bin" "$dir/lez/indexer/service/configs/debug/indexer_config.json" \
        --port "$INDEXER_PORT" --data-dir "$data" >"$STATE_DIR/indexer.log" 2>&1 &
      printf '%s' "$!" >"$STATE_DIR/indexer.pid"
    )
  fi
}

# Ready once the indexer answers with an indexed block, so a caller's first
# `getEvents` has something to range over.
indexer_ready() {
  local waited=0 tip
  until tip="$(curl -fsS -m 5 -X POST "http://127.0.0.1:$INDEXER_PORT" \
      -H 'content-type: application/json' \
      -d '{"jsonrpc":"2.0","id":1,"method":"getLastFinalizedBlockId","params":[]}' 2>/dev/null)" \
    && printf '%s' "$tip" | grep -Eq '"result": *[1-9]'; do
    case "$(component_state indexer.pid indexer.container)" in
      running|unknown) ;;
      *)
        tail -30 "$STATE_DIR/indexer.log" >&2 2>/dev/null || true
        die "the indexer exited during startup"
        ;;
    esac
    waited=$((waited + 1))
    [ "$waited" -lt "$READY_TIMEOUT" ] || die "the indexer indexed no block within ${READY_TIMEOUT}s"
    sleep 1
  done
  printf 'http://127.0.0.1:%s' "$INDEXER_PORT" >"$STATE_DIR/indexer"
  log "indexer up at http://127.0.0.1:$INDEXER_PORT"
}

cmd_start() {
  local dir home previous

  case "$RUNTIME" in
    container|host) ;;
    *) die "KANON_SEQUENCER_RUNTIME is '$RUNTIME'; expected 'container' or 'host'" ;;
  esac
  case "$MODE" in
    standalone|indexed) ;;
    *) die "KANON_SEQUENCER_MODE is '$MODE'; expected 'standalone' or 'indexed'" ;;
  esac

  dir="$(checkout_dir)"
  # v0.2.x nests the crate tree under `lez/`. That relocation is what breaks
  # scaffold's hardcoded paths; here it is simply where the config is. The
  # container reads the same file from inside the image, which is why the two
  # paths differ by a prefix and not by content.
  HOST_CONFIG="$dir/lez/sequencer/service/networks/local.json"

  # The whole stack: an indexer or a host Bedrock left running writes under the
  # state directory `reset_state_dir` is about to empty.
  case "$(stack_state)" in
    running) die "a sequencer, indexer or bedrock is already running; run: $0 stop" ;;
    unknown) die "a sequencer or indexer may still be running and docker would not say; run: $0 stop" ;;
    # `stopped` deliberately falls through: a container this checkout left behind
    # is exactly what the reclaim below exists to clear, and refusing here is what
    # made that path unreachable.
  esac
  # Two separate concerns, and conflating them deleted a database. This one is
  # *our own previous container*, addressed by the id this state directory saved
  # -- whatever it was named. `reset_state_dir` below wipes that directory, which
  # is where that container's RocksDB lives, so it has to be gone first.
  #
  # Looking the previous container up by the *current* `$CONTAINER` name is the
  # bug: a run under `KANON_SEQUENCER_CONTAINER=foo` followed by a default `start`
  # finds nothing at the default name, reclaims nothing, and then resets the state
  # directory out from under `foo`, which is still sitting there holding it.
  #
  # Not gated on the runtime either, for the same reason in a different shape: a
  # container-mode run followed by `KANON_SEQUENCER_RUNTIME=host start` would
  # otherwise skip this entirely and reset the directory just the same.
  previous="$(started_container)" || true
  if [ -n "$previous" ]; then
    case "$(container_state "$previous")" in
      absent) ;;
      unknown) die "this checkout's previous container $previous may still exist and docker would not say; run: $0 stop" ;;
      present)
        log "removing this checkout's previous container $previous"
        docker rm -f "$previous" >/dev/null 2>&1 || true
        # Confirmed before the state directory is reset, because the reset is what
        # takes its database away.
        [ "$(container_state "$previous")" = absent ] \
          || die "could not remove this checkout's previous container $previous; run: $0 stop"
        ;;
    esac
    rm -f "$STATE_DIR/container"
  fi
  # The same for a previous indexer container, which holds `home/indexer`.
  if [ -f "$STATE_DIR/indexer.container" ]; then
    previous="$(cat "$STATE_DIR/indexer.container")"
    case "$(container_state "$previous")" in
      absent) ;;
      unknown) die "this checkout's previous indexer $previous may still exist and docker would not say; run: $0 stop" ;;
      present)
        log "removing this checkout's previous indexer container $previous"
        docker rm -f "$previous" >/dev/null 2>&1 || true
        [ "$(container_state "$previous")" = absent ] \
          || die "could not remove this checkout's previous indexer $previous; run: $0 stop"
        ;;
    esac
    rm -f "$STATE_DIR/indexer.container"
  fi

  # And this one is the *name* the run about to happen needs. `docker run --name`
  # refuses an occupied one, and anything still holding it after the reclaim above
  # is by definition not ours -- so it is reported, never removed.
  if [ "$RUNTIME" = container ]; then
    case "$(container_state "$CONTAINER")" in
      absent) ;;
      unknown) die "a container named $CONTAINER may exist and docker would not say; not removing anything" ;;
      present) die "a container named $CONTAINER is in the way and is not this checkout's; rename with KANON_SEQUENCER_CONTAINER, or remove it where it was started" ;;
    esac
    if [ "$MODE" = indexed ]; then
      case "$(container_state "$INDEXER_CONTAINER")" in
        absent) ;;
        unknown) die "a container named $INDEXER_CONTAINER may exist and docker would not say; not removing anything" ;;
        present) die "a container named $INDEXER_CONTAINER is in the way and is not this checkout's; rename with KANON_SEQUENCER_CONTAINER, or remove it where it was started" ;;
      esac
    fi
    ensure_image
    assert_image_runnable
  else
    [ -f "$HOST_CONFIG" ] || die \
      "no local sequencer config at $HOST_CONFIG; run: $0 fetch (or $0 build)"
    HOST_BIN="$(sequencer_bin)"
  fi

  # Built `standalone` (see `cmd_build`), the sequencer mocks its Bedrock
  # connection, so there is no node to bring up first -- unless the stack is
  # indexed, when Bedrock comes up below, once the state directory is fresh.

  reset_state_dir
  home="$STATE_DIR/home"
  mkdir -p "$home"

  local help
  if ! help="$(sequencer_help)"; then
    log "$help"
    die "the sequencer could not run; if this came from \`fetch\`, the image is for x86_64 linux"
  fi
  case "$help" in
    *setup*) ;;
    *) die "this sequencer has no \`setup\` command, so it predates LEZ 0.4; rebuild it at $(lez_rev)" ;;
  esac

  # RISC0_DEV_MODE makes block production fast enough for tests to run at all;
  # the proofs it produces are not real ones, which is why testnet verification
  # is a separate deliverable and not something CI claims.
  if [ "$MODE" = indexed ]; then
    bedrock_up
    indexer_up
  fi
  if [ "$RUNTIME" = container ]; then
    start_container
  else
    start_host
  fi

  local waited=0
  refresh_log
  # v0.2 logs "RPC server started"; v0.3 logs "Starting RPC Server on <addr>",
  # after which the listener is up; v0.4.1 logs "Starting RPC server" with the
  # address as a field. Waiting for only the first made a healthy v0.3
  # sequencer look stuck until the timeout stopped it, and v0.4.1's lowercase
  # did the same.
  until grep -Eq "RPC server started|Starting RPC Server on|Starting RPC server" "$STATE_DIR/sequencer.log" 2>/dev/null; do
    if ! sequencer_alive; then
      log "sequencer exited during startup; last lines:"
      refresh_log
      tail -30 "$STATE_DIR/sequencer.log" >&2 || true
      die "sequencer failed to start"
    fi
    waited=$((waited + 1))
    if [ "$waited" -ge "$READY_TIMEOUT" ]; then
      tail -30 "$STATE_DIR/sequencer.log" >&2 || true
      cmd_stop
      die "sequencer did not report a listening RPC within ${READY_TIMEOUT}s"
    fi
    sleep 1
    refresh_log
  done

  printf 'http://127.0.0.1:%s' "$PORT" >"$STATE_DIR/rpc"
  log "sequencer up at http://127.0.0.1:$PORT"
  if [ "$MODE" = indexed ]; then indexer_ready; fi
  # On stdout, so a caller can do: RPC=$(scripts/lez-sequencer.sh start)
  printf 'http://127.0.0.1:%s\n' "$PORT"
}

rpc_call() {
  curl -fsS -m 10 -X POST "http://127.0.0.1:$PORT" \
    -H 'content-type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":[]}"
}

# The readiness assertion. Two calls, because "the port accepts a connection" is not
# the same claim as "the chain is running": `checkHealth` answers, and
# `getLastBlockId` shows the sequencer is producing blocks rather than sitting in
# a retry loop.
cmd_smoke() {
  local health blocks
  health="$(rpc_call checkHealth)" || die "checkHealth did not answer"
  case "$health" in
    *'"error"'*) die "checkHealth returned an error: $health" ;;
    *'"result"'*) log "checkHealth ok" ;;
    *) die "checkHealth returned something unexpected: $health" ;;
  esac

  blocks="$(rpc_call getLastBlockId)" || die "getLastBlockId did not answer"
  case "$blocks" in
    *'"result"'*) log "getLastBlockId: $blocks" ;;
    *) die "getLastBlockId returned no result: $blocks" ;;
  esac

  log "smoke passed: the sequencer serves RPC and has produced at least one block"
}

# Stops everything `start` started, and deletes the run state only if it did.
#
# That condition is the whole shape of this function, and it is here because the
# obvious version destroyed a running chain. Deleting the state directory is the
# one irreversible thing here -- it is the sequencer's RocksDB -- and every step
# that stops something is a `docker` call that can fail for reasons that have
# nothing to do with this script. Measured, on a shell with no docker socket:
# `docker inspect` failed, which is indistinguishable from "no such container",
# so the container was never stopped; `docker compose down -v` failed into its
# `|| true`; and the home directory was then removed under a sequencer that was
# still serving RPC, which kept running off the unlinked inodes and would have
# lost the chain at its next restart.
#
# So a stop that could not stop something leaves the state alone and says so.
# The previous version could not hit this: the sequencer was a host process
# killed by pid, so it was always genuinely dead before its home was removed.
# Stops one host process this state directory started, by its pid file, and
# removes the file only once the process is gone. Fails if it survived.
stop_host_process() {
  local pidfile="$1" what="$2"
  if [ -f "$STATE_DIR/$pidfile" ]; then
    local pid
    pid="$(cat "$STATE_DIR/$pidfile")"
    if kill -0 "$pid" 2>/dev/null; then
      log "stopping $what (pid $pid)"
      # SIGINT, because that is the only signal the sequencer listens for:
      # `listen_for_shutdown_signal` awaits `tokio::signal::ctrl_c()` and
      # installs no SIGTERM handler. This line sent SIGTERM for as long as the
      # script has existed, under a comment asserting it was the clean path, so
      # every `stop` until now has been waiting thirty seconds for a signal the
      # process was never going to act on and then killing it outright. A killed
      # sequencer can leave its RocksDB home locked, which is what the clean
      # path is for.
      kill -INT "$pid" 2>/dev/null || true
      local waited=0
      while kill -0 "$pid" 2>/dev/null && [ "$waited" -lt 30 ]; do
        waited=$((waited + 1))
        sleep 1
      done
      # `kill -9` returns as soon as the signal is queued, not when the process
      # is gone, and a sequencer in an uninterruptible wait can outlive it for a
      # while. So it is waited on too, and the pid file is removed only once the
      # process really has gone: it is the only record that there was one, and
      # deleting it while the process lives makes `sequencer_state` answer
      # "nothing here" and lets the RocksDB be unlinked underneath it. That is
      # the same failure this function was rewritten to prevent on the container
      # side, and leaving it open here would have kept it alive on the other.
      kill -9 "$pid" 2>/dev/null || true
      waited=0
      while kill -0 "$pid" 2>/dev/null && [ "$waited" -lt 30 ]; do
        waited=$((waited + 1))
        sleep 1
      done
    fi
    if kill -0 "$pid" 2>/dev/null; then
      log "$what $pid survived SIGKILL"
      return 1
    else
      rm -f "$STATE_DIR/$pidfile"
    fi
  fi
}

cmd_stop() {
  local stopped_everything=1

  # The container runtime needs docker, so a daemon that cannot be reached
  # means nothing it ran was stopped. A host run needs none: its sequencer is a
  # pid, and since LEZ 0.4 there is no Bedrock node beside it.
  if [ "$RUNTIME" = container ] && ! docker info >/dev/null 2>&1; then
    log "docker is not reachable, so nothing it is running was stopped"
    stopped_everything=0
  fi

  # Attempted regardless of the selected runtime: a `stop` run with a different
  # `KANON_SEQUENCER_RUNTIME` than the `start` before it should still clean up,
  # and removing a container that does not exist costs nothing.
  #
  # The last log is copied out first, because `docker rm` takes docker's copy
  # with it and a sequencer that misbehaved is exactly when the log is wanted.
  local id
  id="$(started_container)" || true
  if [ "$stopped_everything" = 1 ] && [ -n "$id" ] && docker info >/dev/null 2>&1 \
    && [ "$(container_state "$id")" = present ]; then
    log "stopping sequencer container $id"
    # Only in the container runtime, and the distinction is not pedantic. The
    # removal above is deliberately attempted whatever the runtime, so a stray
    # container gets cleaned up either way -- but a *stray* one is by definition
    # not what produced the log this file holds. A developer whose container
    # died at startup and who switched to `KANON_SEQUENCER_RUNTIME=host` to get
    # a working sequencer would otherwise have `stop` overwrite the host run's
    # log with the dead container's, losing the diagnostics for the run they
    # just stopped.
    if [ "$RUNTIME" = container ]; then
      docker logs "$id" >"$STATE_DIR/sequencer.log" 2>&1 || true
    fi
    # SIGINT, not docker's default SIGTERM. The pinned sequencer installs one
    # handler, `tokio::signal::ctrl_c()`, which is SIGINT and nothing else -- so
    # a SIGTERM is ignored until docker gives up and sends SIGKILL ten seconds
    # later, and the clean shutdown the comment below claims never happens. The
    # image also carries `STOPSIGNAL SIGINT` so that a `docker stop` from
    # anywhere else gets it right; this flag is belt and braces for an image
    # predating that.
    docker stop --signal SIGINT "$id" >/dev/null 2>&1 || true
    docker rm -f "$id" >/dev/null 2>&1 || log "could not remove $id"

    # The id file is the only record that this container exists, so it goes only
    # on a confirmed absence. Dropping it after a failed removal left the *next*
    # `stop` with nothing to look up, and that one deleted the database of a
    # container still holding it.
    [ "$(container_state "$id")" = absent ] && rm -f "$STATE_DIR/container"
  fi

  # Indexer first, so nothing is left reading the chain; Bedrock last, so the
  # sequencer is not left settling to nothing while it shuts down.
  local id_indexer
  id_indexer="$( [ -f "$STATE_DIR/indexer.container" ] && cat "$STATE_DIR/indexer.container" )" || true
  if [ -n "$id_indexer" ] && docker info >/dev/null 2>&1 \
    && [ "$(container_state "$id_indexer")" = present ]; then
    log "stopping indexer container $id_indexer"
    docker logs "$id_indexer" >"$STATE_DIR/indexer.log" 2>&1 || true
    docker stop --signal SIGINT "$id_indexer" >/dev/null 2>&1 || true
    docker rm -f "$id_indexer" >/dev/null 2>&1 || log "could not remove $id_indexer"
    [ "$(container_state "$id_indexer")" = absent ] && rm -f "$STATE_DIR/indexer.container"
  fi
  stop_host_process indexer.pid indexer || stopped_everything=0
  stop_host_process pid sequencer || stopped_everything=0
  stop_host_process bedrock.pid bedrock || stopped_everything=0
  # A compose Bedrock keeps its state in docker's volumes, not under the state
  # directory, so it does not gate the deletion below; it is brought down
  # whenever this checkout has one up, whatever the mode now says.
  local compose_dir
  compose_dir="$(checkout_dir 2>/dev/null)/bedrock"
  if [ -f "$compose_dir/docker-compose.yml" ] && docker info >/dev/null 2>&1 \
    && [ -n "$(cd "$compose_dir" && docker compose ps -q 2>/dev/null)" ]; then
    log "stopping bedrock (docker compose)"
    ( cd "$compose_dir" && docker compose down -v ) >/dev/null 2>&1 \
      || { log "could not bring bedrock down"; stopped_everything=0; }
  fi

  # The gate, and the only one. Everything above is an *attempt*; this is the
  # question, asked once, of the single function that answers it. A stop that
  # cannot prove the sequencer is gone deletes nothing, whatever the attempts
  # above happened to report -- and `stopped_everything` is now only about what
  # to tell the reader, not about what is safe.
  if ! sequencer_gone; then
    log "run state left at $STATE_DIR; deleting it under a sequencer that is still there takes its database away"
    die "stop cannot confirm the sequencer is gone ($(sequencer_state)), so it deleted nothing"
  fi
  [ "$stopped_everything" = 1 ] || log "something did not stop cleanly; the sequencer is gone all the same"

  # The gate has confirmed there is no container, so its id is a record of
  # nothing. Removed here rather than beside the removal attempt, because this is
  # the only place that knows it is safe.
  rm -f "$STATE_DIR/container"
  remove_state_subpath home
  log "stopped"
}

# The sequencer's log, from wherever it currently lives.
#
# A running container's log is docker's, and the file under `$STATE_DIR` is only
# as fresh as the last `refresh_log`; once the container is gone, `stop` has
# copied the final one into that file. So the container is preferred when it is
# there and the file is the fallback, which also covers the host runtime.
cmd_logs() {
  local lines="${2:-50}"
  # Gated on the runtime and not merely on a container existing. A container
  # left behind by an earlier run is still findable by name, and preferring it
  # would print a dead container's output while a host sequencer is live, with
  # nothing to say which one the reader is looking at.
  local id
  id="$(started_container)" || true
  if [ "$RUNTIME" = container ] && [ -n "$id" ] \
    && docker inspect "$id" >/dev/null 2>&1; then
    docker logs --tail "$lines" "$id" 2>&1
  else
    tail -n "$lines" "$STATE_DIR/sequencer.log"
  fi
}

# What to read when the indexer stops indexing, which it can do silently (CI's
# `events` job). It indexes the sequencer's blocks from its
# channel on Bedrock, below Bedrock's immutable tip, so two samples tell the
# candidates apart. If `lib_slot` does not move, Bedrock stopped finalising.
# If the channel's `tip_message` does not move while the sequencer keeps
# publishing -- each block goes out "on pin" the tip it expects -- the
# sequencer's blocks are not landing on Bedrock, and the indexer has nothing
# new to find. If both move and the indexer's tip does not, the indexer is
# stuck; its sockets, and its last requests below, show whether waiting on
# Bedrock. (The first CI diagnosis ruled out finality; the second, with the
# requests logged, showed the indexer polling and answered, block 1 indexed
# and nothing after.) On this single-node stack a slot is about a
# second and the immutable tip follows it slot by slot (measured: 10 slots in
# 10 s), so the default 30 s gap is some thirty intervals: a tip that has not
# moved has stopped, not slowed. The sequencer's height says the chain itself
# is still producing. Read-only, and safe on a healthy stack.
cmd_diagnose() {
  local gap="${2:-30}" round socks
  case "$gap" in
    ''|*[!0-9]*) die "diagnose takes a gap in whole seconds, not '$gap'" ;;
  esac
  for round in 1 2; do
    printf '== sample %s at %s\n' "$round" "$(date -u +%FT%TZ)"
    printf 'bedrock:   %s\n' \
      "$(curl -fsS -m 5 "http://localhost:$BEDROCK_PORT/cryptarchia/info" 2>/dev/null || echo unreachable)"
    printf 'channel:   %s\n' \
      "$(curl -fsS -m 5 "http://localhost:$BEDROCK_PORT/channel/$CHANNEL_ID" 2>/dev/null \
        | grep -o '"tip_message":"[0-9a-f]*"\|"tip_slot":[0-9]*' | tr '\n' ' ' || echo unreachable)"
    printf 'sequencer: %s\n' "$(rpc_call getLastBlockId 2>/dev/null || echo unreachable)"
    printf 'indexer:   %s\n' \
      "$(curl -fsS -m 5 -X POST "http://127.0.0.1:$INDEXER_PORT" \
        -H 'content-type: application/json' \
        -d '{"jsonrpc":"2.0","id":1,"method":"getLastFinalizedBlockId","params":[]}' 2>/dev/null \
        || echo unreachable)"
    socks="$(ss -tnpoH "( dport = :$BEDROCK_PORT )" 2>/dev/null | grep indexer || true)"
    printf 'indexer sockets to bedrock (state, recv-q, send-q, local, peer, process, timer):\n%s\n' \
      "${socks:-  none}"
    [ "$round" = 2 ] || sleep "$gap"
  done
  # With `KANON_INDEXER_LOG` naming `hyper_util::client::legacy::pool=debug`,
  # every request to Bedrock logs "reuse idle connection" when it takes the
  # connection and "pooling idle connection" when its response returns it. A
  # last line of the first kind, with none of the second after it, is a
  # request Bedrock never answered.
  local requests
  requests="$(indexer_log_text | grep 'client::legacy::pool' \
    | grep -E 'reuse idle|pooling idle' | tail -6 | sed 's/^/  /' || true)"
  printf "indexer's last requests to bedrock:\n%s\n" \
    "${requests:-  none logged; set KANON_INDEXER_LOG}"
  # The pin each block was published on is the channel tip the sequencer
  # expected; one that stops changing while blocks keep going out is a channel
  # Bedrock is no longer extending.
  local published
  published="$(sequencer_log_text | grep -o 'Publishing block [0-9]* on pin [0-9a-f]*' \
    | tail -8 | sed 's/^/  /' || true)"
  printf "sequencer's last blocks published to bedrock:\n%s\n" "${published:-  none logged}"
}

# The sequencer's whole log, wherever it is, for `diagnose` to search.
sequencer_log_text() {
  local id
  id="$(started_container)" || true
  if [ "$RUNTIME" = container ] && [ -n "$id" ] && docker inspect "$id" >/dev/null 2>&1; then
    docker logs "$id" 2>&1
  else
    cat "$STATE_DIR/sequencer.log" 2>/dev/null
  fi
}

# The indexer's log, wherever it is: docker's for a container, else the file.
indexer_log_text() {
  local id
  id="$(cat "$STATE_DIR/indexer.container" 2>/dev/null)" || true
  if [ "$RUNTIME" = container ] && [ -n "$id" ]; then
    docker logs "$id" 2>&1
  else
    cat "$STATE_DIR/indexer.log" 2>/dev/null
  fi
}


usage() {
  cat >&2 <<'USAGE'
usage: scripts/lez-sequencer.sh <command>

  pin     print the LEZ revision Cargo.lock resolves, which is what gets built
  format  print the image format `start` requires, which the publish workflow stamps
  tag     print the image tag `fetch` and `start` use: <revision>-f<format>
  checkout print the LEZ checkout `build` and `fetch` leave behind
  build   clone that revision and build sequencer_service (minutes, cached)
  fetch   pull a prebuilt sequencer for that revision instead of building it
  start   set up and start the sequencer (and, indexed, Bedrock and the
          indexer); prints the sequencer's RPC URL on stdout
  smoke   assert the running sequencer serves RPC and is producing blocks
  stop    stop it and delete the run state
  logs    tail the sequencer log
  diagnose [SECONDS]
          when the indexer has stopped: Bedrock's finality, the sequencer's
          and the indexer's tips, and the indexer's sockets to Bedrock, sampled
          twice SECONDS apart (default 30)

Both `build` and `fetch` leave a LEZ checkout behind, and `start` needs one
either way: the debug config is read from it.

environment:
  KANON_LEZ_CACHE         checkout and build cache (default ~/.cache/kanon-lez)
  KANON_SEQUENCER_STATE   run state (default target/lez-sequencer)
  KANON_SEQUENCER_PORT    sequencer RPC port (default 3055)
  KANON_SEQUENCER_TIMEOUT readiness timeout in seconds (default 180)
  KANON_SEQUENCER_IMAGE   prebuilt image for `fetch` and for the container
                          (default ghcr.io/equilibriumco/kanon-lez-sequencer)
  KANON_SEQUENCER_RUNTIME container (default) runs the sequencer in a container
                          from that image, with --network host; host runs the
                          binary as a host process, which is what to use where
                          the image's glibc will not run (NixOS, non-x86_64,
                          anything but linux). See adr/0034.
  KANON_SEQUENCER_CONTAINER
                          container name (default kanon-lez-sequencer); the
                          indexer's is the same with -indexer
  KANON_SEQUENCER_MODE    standalone (default): the sequencer alone, Bedrock
                          mocked. indexed: LEZ's single-node Bedrock on :18080,
                          the sequencer settling to it, and LEZ's indexer, whose
                          getEvents is the only way to read events back. In the
                          host runtime, `build` in this mode also resolves the
                          Bedrock node.
  KANON_INDEXER_PORT      the indexer's RPC port (default 8779); its URL is
                          written to $KANON_SEQUENCER_STATE/indexer
  KANON_INDEXER_LOG       the indexer's RUST_LOG (default: RUST_LOG, then info)
USAGE
  exit 64
}

case "${1:-}" in
  pin) cmd_pin ;;
  format) cmd_format ;;
  tag) cmd_tag ;;
  checkout) cmd_checkout ;;
  build) cmd_build ;;
  fetch) cmd_fetch ;;
  start) cmd_start ;;
  smoke) cmd_smoke ;;
  stop) cmd_stop ;;
  logs) cmd_logs "$@" ;;
  diagnose) cmd_diagnose "$@" ;;
  *) usage ;;
esac
