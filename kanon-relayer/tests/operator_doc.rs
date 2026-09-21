//! `RELAYER.md`'s reason table against the codes the daemon actually emits.
//!
//! The operator documentation (M4-09) is the one place a code's *meaning* is
//! written down, and a table of thirty strings is exactly the kind of prose that
//! rots quietly: a code added in a later task is undocumented, a code renamed
//! leaves a row describing something that no longer happens, and nothing fails.
//! An operator then greps for a `reason` the daemon never emits and concludes
//! their pipeline is broken.
//!
//! So the table is checked rather than trusted, the way `tests/example_config.rs`
//! checks the shipped configuration. The scan is deliberately crude -- two
//! patterns over the crate's own sources -- and that is why `BalanceError::code`
//! is a `match` rather than an `if` chain: every code in the crate is reachable
//! by one of these two shapes, so the check cannot be evaded by accident.

use std::collections::BTreeSet;

/// Every code the daemon can put in a field, found in the source.
///
/// `reason = "..."` covers the log sites, `=> "..."` the `code()` impls on
/// [`kanon_relayer::Reason`], [`kanon_relayer::Verdict`] and
/// [`kanon_relayer::Level`].
fn codes_in_the_source() -> BTreeSet<String> {
    // Both crates, because the daemon's codes live in two now: the transport and
    // the envelope moved to `kanon-chain` when the CLI needed them, and a scan of
    // this crate alone would have reported every `sequencer_*` code as one
    // `RELAYER.md` invented.
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let roots = [
        manifest.join("src"),
        manifest
            .parent()
            .expect("the crate sits in the repository")
            .join("kanon-chain")
            .join("src"),
    ];
    let mut found = BTreeSet::new();

    // Walked rather than listed. `read_dir` found `src/*.rs` only, which is every
    // module today and would stop being every module the first time one became
    // `src/<name>/mod.rs` -- silently, because the floor below catches the scan
    // breaking wholesale and not one file's worth going missing.
    // @diogofriggo on #83.
    let mut queue: Vec<std::path::PathBuf> = roots.to_vec();
    let mut sources = Vec::new();
    while let Some(dir) = queue.pop() {
        for entry in std::fs::read_dir(&dir).expect("a readable directory") {
            let path = entry.expect("a readable directory entry").path();
            if path.is_dir() {
                queue.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                sources.push(path);
            }
        }
    }

    for path in sources {
        let text = std::fs::read_to_string(&path).expect("a readable source file");
        for line in text.lines() {
            for marker in ["reason = \"", "=> \""] {
                let mut rest = line;
                while let Some(at) = rest.find(marker) {
                    rest = &rest[at + marker.len()..];
                    let Some(end) = rest.find('"') else { break };
                    let code = &rest[..end];
                    if is_a_code(code) {
                        found.insert(code.to_owned());
                    }
                    rest = &rest[end..];
                }
            }
        }
    }
    found
}

/// Lower snake case and nothing else, so an unrelated string literal in a
/// `match` arm cannot be mistaken for a code.
fn is_a_code(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        && !text.starts_with('_')
        && !text.ends_with('_')
}

/// Every code `RELAYER.md` documents, from the first column of its tables.
fn codes_in_the_document() -> BTreeSet<String> {
    let doc = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crate sits in the repository")
        .join("RELAYER.md");
    let text = std::fs::read_to_string(&doc).expect("RELAYER.md is at the repository root");

    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line.strip_prefix("| `")?;
            let (code, _) = rest.split_once('`')?;
            is_a_code(code).then(|| code.to_owned())
        })
        .collect()
}

#[test]
fn every_code_the_daemon_emits_is_documented_and_nothing_else_is() {
    let source = codes_in_the_source();
    let documented = codes_in_the_document();

    assert!(
        source.len() >= 20,
        "the scan found only {} codes, so it has stopped matching the source \
         rather than the source having shrunk",
        source.len()
    );

    let undocumented: Vec<&String> = source.difference(&documented).collect();
    assert!(
        undocumented.is_empty(),
        "the daemon emits these and RELAYER.md does not explain them: {undocumented:?}"
    );

    let invented: Vec<&String> = documented.difference(&source).collect();
    assert!(
        invented.is_empty(),
        "RELAYER.md documents these and the daemon never emits them, so an \
         operator would wait for a line that cannot arrive: {invented:?}"
    );
}
