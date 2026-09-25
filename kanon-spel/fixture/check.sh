#!/usr/bin/env bash
# A fresh `spel init` program, outside this repository, hooking in both of
# Kanon's feed modes (M4-17, U5).
#
# U5 is about a *new* program, so this does not reuse `kanon-spel/sample`. It
# scaffolds one the way a developer would start, with SPEL's own `spel init`, in
# a directory that is not this repository, and adds only what the extensions'
# documentation tells a developer to add:
#
#   1. the two dependencies, by git, at the commit under test;
#   2. the two marker attributes on the program module;
#   3. one instruction per mode, each declaring the account the extension
#      registers and making the one call it offers.
#
# Then it checks the program compiles, and that SPEL's own IDL generator,
# `spel generate-idl`, publishes the twelve instructions the extensions
# contribute next to the scaffold's own. With BUILD_GUEST=1 it also builds the
# guest ELF for the zkVM target, which needs the RISC Zero toolchain (`rzup`).
#
# Usage:
#   SPEL=/path/to/spel kanon-spel/fixture/check.sh
#
# The extensions come by git: from KANON_GIT (default: this checkout, as a
# `file://` URL) at KANON_REV (default: its HEAD). A git dependency needs a
# commit, so run it on a committed tree. KEEP=1 keeps the scaffolded program.
set -euo pipefail

: "${SPEL:?set SPEL to the spel binary}"
repo=$(cd "$(dirname "$0")/../.." && pwd)
git_url=${KANON_GIT:-file://$repo}
rev=${KANON_REV:-$(git -C "$repo" rev-parse HEAD)}
spel_tag=$(sed -n 's/^spel-framework = .*tag = "\(v[^"]*\)".*/\1/p' "$repo/Cargo.toml")
lez_tag=$(sed -n 's/^lee_core = .*tag = "\(v[^"]*\)".*/\1/p' "$repo/Cargo.toml")
[ -n "$spel_tag" ] && [ -n "$lez_tag" ] || { echo "cannot read the SPEL and LEZ tags from Cargo.toml" >&2; exit 1; }

work=$(mktemp -d)
trap '[ -n "${KEEP:-}" ] && echo "kept: $work" || rm -rf "$work"' EXIT
cd "$work"

step() { printf '%-64s ' "$1"; }
ok() { echo "ok${1:+ ($1)}"; }

step "spel init scaffolds a fresh program"
"$SPEL" init hook_fixture --spel-tag "$spel_tag" --lez-tag "$lez_tag" >"$work/init.log" 2>&1 \
  || { echo FAILED; cat "$work/init.log"; exit 1; }
guest=hook_fixture/methods/guest
program=$guest/src/bin/hook_fixture.rs
ok "spel $spel_tag, LEZ $lez_tag"

step "the guest takes both extensions, by git, at $rev"
python3 - "$guest/Cargo.toml" "$git_url" "$rev" "$spel_tag" <<'PY'
import re, sys
path, url, rev, spel_tag = sys.argv[1:]
s = open(path).read()
# `spel init` pins SPEL by branch regardless of `--spel-tag` in the guest it
# writes. The extensions are built against a tag, and a program linking two
# SPELs has two `SpelResult`s, so the guest takes the same tag.
s, n = re.subn(r'^spel-framework = .*$',
               f'spel-framework = {{ git = "https://github.com/logos-co/spel.git", tag = "{spel_tag}" }}',
               s, count=1, flags=re.M)
assert n == 1, "the scaffold's guest names no spel-framework"
s = s.replace('[dependencies]\n', '[dependencies]\n'
    f'kanon-spel-pull = {{ git = "{url}", rev = "{rev}" }}\n'
    f'kanon-spel-push = {{ git = "{url}", rev = "{rev}" }}\n', 1)
open(path, 'w').write(s)
PY
ok

step "the program activates both, and makes one call per mode"
python3 - "$program" <<'PY'
import sys
path = sys.argv[1]
s = open(path).read()
assert s.count('#[lez_program]\n') == 1, "the scaffold's program has no #[lez_program]"
s = s.replace('#[lez_program]\n', '#[lez_program]\n#[kanon_pull]\n#[kanon_push]\n', 1)
# Two instructions written the way a newcomer would, in the scaffold's own
# idiom: its `SpelOutput::execute(vec![accounts...])` and nothing Kanon-specific
# beyond the account each extension registers and the one call it offers.
hooks = r'''
    /// Verifies a RedStone payload for `feed_id`, priced in USD.
    #[instruction]
    pub fn check_pulled_price(
        ctx: ProgramContext,
        #[account(pda = [arg("feed_id"), r#const("KANON_PULL_TRUST")])]
        trust: AccountWithMetadata,
        clock: AccountWithMetadata,
        feed_id: [u8; 32],
        usd: [u8; 32],
        payload: Vec<u8>,
    ) -> SpelResult {
        let pair = kanon_spel_pull::AssetPair::new(feed_id, usd);
        kanon_spel_pull::verify(&trust, &clock, feed_id, &pair, &payload, ctx.self_program_id)?;
        Ok(SpelOutput::execute(vec![trust, clock], vec![]))
    }

    /// Reads the price Kanon's aggregator published for `feed_id`.
    #[instruction]
    pub fn check_pushed_price(
        ctx: ProgramContext,
        #[account(pda = [arg("feed_id"), r#const("KANON_READ_SOURCE")])]
        source: AccountWithMetadata,
        price: AccountWithMetadata,
        clock: AccountWithMetadata,
        feed_id: [u8; 32],
        base: [u8; 32],
        quote: [u8; 32],
    ) -> SpelResult {
        kanon_spel_push::read(&source, &price, &clock, feed_id, &base, &quote, ctx.self_program_id)?;
        Ok(SpelOutput::execute(vec![source, price, clock], vec![]))
    }
}
'''
i = s.rstrip().rfind('}')
s = s[:i] + hooks.lstrip('\n')
open(path, 'w').write(s)
PY
ok

# Fetched first, and it is a step a developer needs too: SPEL's discovery runs
# `cargo metadata --offline` during macro expansion, so a program whose new git
# dependencies are not fetched yet cannot be discovered. SPEL then refuses to
# compile it rather than build it without the extensions, which is the right
# failure, but the fix is to fetch.
step "cargo fetch resolves the new dependencies"
cargo fetch --manifest-path "$guest/Cargo.toml" >"$work/fetch.log" 2>&1 \
  || { echo FAILED; tail -20 "$work/fetch.log"; exit 1; }
ok

step "the program compiles"
cargo check --quiet --manifest-path "$guest/Cargo.toml" >"$work/check.log" 2>&1 \
  || { echo FAILED; tail -40 "$work/check.log"; exit 1; }
ok

step "spel generate-idl publishes the extensions' twelve instructions"
(cd hook_fixture && "$SPEL" generate-idl "methods/guest/src/bin/hook_fixture.rs") >"$work/idl.json" 2>"$work/idl.log" \
  || { echo FAILED; cat "$work/idl.log"; exit 1; }
python3 - "$work/idl.json" <<'PY'
import json, sys
names = [ix["name"] for ix in json.load(open(sys.argv[1]))["instructions"]]
wanted = [f"kanon_pull_{n}" for n in ("establish_authority", "nominate_authority", "accept_authority",
                                      "register_feed", "rotate_signers", "deregister_feed")] + \
         [f"kanon_push_{n}" for n in ("establish_authority", "nominate_authority", "accept_authority",
                                      "register_source", "update_aggregator", "deregister_source")]
missing = [n for n in wanted if n not in names]
own = [n for n in ("initialize", "do_something", "check_pulled_price", "check_pushed_price") if n not in names]
if missing or own:
    sys.exit(f"missing from the IDL: {missing + own}; it has {names}")
print(f"ok ({len(names)} instructions)")
PY

if [ -n "${BUILD_GUEST:-}" ]; then
  # Through `risc0-build`, from the scaffold's `methods` crate, rather than with
  # `cargo risczero build`. That builds in a container, which fetches the guest's
  # dependencies from inside, where neither the `file://` checkout this script
  # uses nor a private repository's URL resolves. A developer taking the
  # extensions from a public URL can use it as the scaffold's Makefile does.
  #
  # Not with a bare `cargo build --target` either: SPEL turns on LEZ's `host`
  # feature, whose `getrandom` has no backend for the zkVM target unless
  # `risc0-build` supplies one (ADR 31). `risc0-build` is how this repository
  # builds its own guests, and all the scaffold's `methods` crate lacks for it is
  # the table naming the guest.
  step "the guest builds for the zkVM target, through risc0-build"
  printf '\n[package.metadata.risc0]\nmethods = ["guest"]\n' >> hook_fixture/methods/Cargo.toml
  (unset RISC0_SKIP_BUILD; cargo build --release --manifest-path hook_fixture/methods/Cargo.toml) \
    >"$work/build.log" 2>&1 \
    || { echo FAILED; tail -40 "$work/build.log"; exit 1; }
  elf=$(find hook_fixture/target -path '*riscv32im-risc0-zkvm-elf/release/hook_fixture' -type f | head -1)
  [ -n "$elf" ] && [ -s "$elf" ] || { echo FAILED; echo "no guest ELF under hook_fixture/target" >&2; exit 1; }
  # An ELF for 32-bit RISC-V, read from its header rather than trusted from the
  # directory it was found in: the magic, ELFCLASS32, and e_machine 243.
  python3 - "$elf" <<'PY2' || { echo FAILED; exit 1; }
import struct, sys
head = open(sys.argv[1], "rb").read(20)
machine = struct.unpack_from("<H", head, 18)[0]
if head[:4] != b"\x7fELF" or head[4] != 1 or machine != 243:
    sys.exit(f"not a 32-bit RISC-V ELF: class {head[4]}, machine {machine}")
PY2
  ok "$(du -h "$elf" | cut -f1), RV32 ELF"
fi

echo "fixture check passed"
