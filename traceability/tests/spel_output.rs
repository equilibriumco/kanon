//! No source returns through the path SPEL v0.7.0 turns into a signer claim.
//!
//! Inside a `#[lez_program]` module the macro rewrites a call spelled exactly
//! `SpelOutput::execute(…)`, two path segments, into `execute_with_claims`. That
//! applies the claims the instruction's `#[account]` constraints imply, and from
//! v0.7.0 `#[account(signer)]` implies claiming a still-unowned signer for the
//! program, permanently. SPEL's own changelog warns that such a wallet can then
//! receive native tokens and never send them.
//!
//! Every Kanon program returns post-states it built itself, spelled
//! `spel_framework::SpelOutput::execute`, which the rewrite does not match. Until
//! this test, the only thing keeping it that way was a comment. A
//! `use spel_framework::SpelOutput;` and a two-segment call would compile, pass
//! every other test in the repository, and change what the program does to a key
//! that signs it. @diogofriggo on #90.
//!
//! So: no Rust source outside `m0/` calls `SpelOutput::execute` with two segments,
//! and none calls `execute_with_claims` directly. Comments are skipped, because
//! several explain exactly this rule in exactly these words.

use std::fs;
use std::path::{Path, PathBuf};

/// Directories that hold no source this repository answers for: build output,
/// history, the frozen measurement workspace, and the Logos module's generated
/// and vendored code.
const SKIP: [&str; 5] = ["target", ".git", "m0", "generated", "logos-rust-sdk-src"];

fn rust_sources(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if SKIP.iter().any(|skip| entry.file_name() == *skip) {
            continue;
        }
        if path.is_dir() {
            rust_sources(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

/// `SpelOutput::execute` not preceded by another path segment, or any
/// `execute_with_claims`, in `code`.
///
/// Matched as text, so a spaced `SpelOutput :: execute` would pass. It cannot
/// land: rustfmt writes a path without the spaces, and `fmt and clippy` refuses
/// unformatted code.
fn offends(code: &str) -> bool {
    let two_segments = code.match_indices("SpelOutput::execute").any(|(at, _)| {
        let before = code[..at].trim_end();
        !before.ends_with("::")
    });
    two_segments || code.contains("execute_with_claims")
}

#[test]
fn no_source_returns_through_the_spelling_spel_rewrites_into_a_claim() {
    let root = traceability::repo_root();
    let mut files = Vec::new();
    rust_sources(&root, &mut files);
    // So a walk that stopped finding the guests could not pass by finding
    // nothing: the aggregator's guest is the file this rule matters most for.
    assert!(
        files
            .iter()
            .any(|f| f.ends_with("methods/guest/src/bin/aggregator.rs")),
        "the walk did not reach the aggregator's guest"
    );

    let mut offenders = Vec::new();
    for file in &files {
        // This file spells the rule out, in code, to test it.
        if file
            .strip_prefix(&root)
            .is_ok_and(|f| f == Path::new(file!()))
        {
            continue;
        }
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if offends(code) {
                offenders.push(format!(
                    "{}:{}: {}",
                    file.strip_prefix(&root).unwrap_or(file).display(),
                    n + 1,
                    line.trim()
                ));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "these return through the path SPEL v0.7.0 rewrites into a claim on an unowned \
         signer; spell it `spel_framework::SpelOutput::execute`:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_rule_catches_what_it_is_for_and_passes_what_it_is_not() {
    // The two spellings the rewrite matches and the helper it rewrites to.
    assert!(offends("Ok(SpelOutput::execute(post_states, vec![]))"));
    assert!(offends(
        "SpelOutput::execute_with_claims(&accounts, &claims, vec![])"
    ));
    // The spellings Kanon uses, which the rewrite does not match.
    assert!(!offends(
        "Ok(spel_framework::SpelOutput::execute(post_states, vec![]))"
    ));
    assert!(!offends(
        "Ok(::spel_framework::prelude::SpelOutput::execute(post_states, vec![]))"
    ));
}
