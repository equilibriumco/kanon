//! Every product lockfile resolves one LEZ revision, and `scaffold.toml` pins
//! that one.
//!
//! Two sources of LEZ would link two incompatible `AccountId` types into one
//! build, and a sequencer built from either revision would not be the chain the
//! other half of the code talks to. `scripts/lez-sequencer.sh` refuses to run
//! when the lockfiles disagree (`lez_rev`), but only at runtime, so a pin move
//! that missed a workspace failed CI as a generic `--locked` error in whichever
//! job reached it first. This names the lockfiles that disagree, in the one job
//! that reads every one. @diogofriggo on #126.
//!
//! The scope is the script's: every committed `Cargo.lock` but `m0/`'s, which
//! pins the LEZ its published figures were measured against on purpose. The
//! nix flakes pin LEZ a third time, for the module's build, and are held to the
//! same revision: the move to `f6afdd28` missed them, and CI only said so from
//! inside a nix evaluation in two jobs.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use traceability::repo_root;

const LEZ: &str = "git+https://github.com/logos-blockchain/logos-execution-zone";

/// The committed lockfiles, as git lists them: an untracked checkout under the
/// tree (a spike, a cache) is not the product's.
fn committed_lockfiles() -> Vec<String> {
    let out = Command::new("git")
        .args(["ls-files", "--", "*Cargo.lock"])
        .current_dir(repo_root())
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git ls-files failed");
    String::from_utf8(out.stdout)
        .expect("utf-8 paths")
        .lines()
        .filter(|path| !path.starts_with("m0/"))
        .map(str::to_owned)
        .collect()
}

/// The LEZ commits a lockfile resolves: the 40 hex digits after `#` in each
/// LEZ source, which cargo writes whether the manifest pinned a tag or a rev.
fn lez_revisions(lock: &str) -> BTreeSet<String> {
    lock.lines()
        .filter_map(|line| line.trim().strip_prefix("source = \""))
        .filter(|source| source.starts_with(LEZ))
        .filter_map(|source| {
            source
                .rsplit_once('#')
                .map(|(_, rev)| rev.trim_end_matches('"'))
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_product_lockfile_resolves_one_lez_revision() {
    let mut by_revision: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in committed_lockfiles() {
        let lock = std::fs::read_to_string(repo_root().join(&path)).expect("readable");
        for revision in lez_revisions(&lock) {
            by_revision.entry(revision).or_default().push(path.clone());
        }
    }
    assert!(!by_revision.is_empty(), "no lockfile resolves LEZ at all");
    assert_eq!(
        by_revision.len(),
        1,
        "the product resolves more than one LEZ revision: {by_revision:#?}"
    );
}

#[test]
fn scaffold_toml_pins_the_revision_the_lockfiles_resolve() {
    let root = std::fs::read_to_string(repo_root().join("Cargo.lock")).expect("the root lockfile");
    let resolved = lez_revisions(&root);
    let scaffold =
        std::fs::read_to_string(repo_root().join("scaffold.toml")).expect("scaffold.toml");
    let section = scaffold
        .split_once("[repos.lez]")
        .expect("scaffold.toml names LEZ")
        .1;
    let pin = section
        .lines()
        .find_map(|line| line.trim().strip_prefix("pin = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect("a LEZ pin");
    assert_eq!(resolved, BTreeSet::from([pin.to_owned()]));
}

#[test]
fn every_flake_pins_the_revision_the_lockfiles_resolve() {
    let root = std::fs::read_to_string(repo_root().join("Cargo.lock")).expect("the root lockfile");
    let resolved = lez_revisions(&root);
    let out = Command::new("git")
        .args(["ls-files", "--", "*flake.lock"])
        .current_dir(repo_root())
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git ls-files failed");
    let flakes = String::from_utf8(out.stdout).expect("utf-8 paths");
    let mut seen = 0;
    for path in flakes.lines().filter(|path| !path.starts_with("m0/")) {
        let lock: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(repo_root().join(path)).expect("readable"),
        )
        .expect("a flake lock is JSON");
        for (name, node) in lock["nodes"].as_object().expect("nodes") {
            for half in ["locked", "original"] {
                let pin = &node[half];
                if pin["repo"] == "logos-execution-zone" {
                    seen += 1;
                    let rev = pin["rev"].as_str().unwrap_or("<none>").to_owned();
                    assert!(
                        resolved.contains(&rev),
                        "{path}'s {name} ({half}) pins LEZ {rev}; the lockfiles resolve {resolved:?}"
                    );
                }
            }
        }
    }
    assert!(seen > 0, "no flake pins LEZ, so this checks nothing");
}

#[test]
fn the_reader_finds_a_revision_whether_a_tag_or_a_rev_pinned_it() {
    // What a lockfile actually records for each form, so the reader is not
    // only tested against the form the tree happens to use today.
    let lock = r#"
[[package]]
name = "lee_core"
source = "git+https://github.com/logos-blockchain/logos-execution-zone.git?tag=v0.3.0#db66590ab821a4e142c211017a3866d007f6fa77"

[[package]]
name = "clock_core"
source = "git+https://github.com/logos-blockchain/logos-execution-zone.git?rev=f6afdd285d274b3406b93877b16d85fd849c2df3#f6afdd285d274b3406b93877b16d85fd849c2df3"

[[package]]
name = "something_else"
source = "git+https://github.com/risc0/RustCrypto-hashes?tag=sha2-v0.10.6-risczero.0#7fd6900c"
"#;
    assert_eq!(
        lez_revisions(lock),
        BTreeSet::from([
            "db66590ab821a4e142c211017a3866d007f6fa77".to_owned(),
            "f6afdd285d274b3406b93877b16d85fd849c2df3".to_owned(),
        ])
    );
}
