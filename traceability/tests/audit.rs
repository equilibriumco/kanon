//! `AUDIT.md` and the script that builds the bundle (M5-08).
//!
//! The page is where an auditor starts, so a stale name in it costs them the
//! first hour. Every test it cites has to exist, every path it names has to be
//! on disk, every invariant it lists has to cite a test, and the scope it
//! declares has to be the one `scripts/audit-bundle.sh` counts and packs.

use std::{collections::BTreeSet, fs};

use traceability::{all_rust_source_text, repo_root};

fn read(path: &str) -> String {
    let path = repo_root().join(path);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()))
}

/// Every span between backticks, in order.
fn code_spans(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// The lines of the section headed `## {heading}`, up to the next `## `.
fn section<'a>(text: &'a str, heading: &str) -> Vec<&'a str> {
    let start = format!("## {heading}");
    text.lines()
        .skip_while(|line| *line != start)
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .collect()
}

/// A bash array's elements: `readonly NAME=(` up to the closing `)`, one per
/// line, comments dropped.
fn bash_array(script: &str, name: &str) -> Vec<String> {
    let open = format!("readonly {name}=(");
    script
        .lines()
        .skip_while(|line| line.trim() != open)
        .skip(1)
        .take_while(|line| line.trim() != ")")
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_test_the_audit_page_cites_exists() {
    let page = read("AUDIT.md");
    let sources = all_rust_source_text(&repo_root());
    let cited: Vec<&str> = code_spans(&page)
        .into_iter()
        .filter_map(|span| span.strip_prefix("test:"))
        // The page's opening names the prefix itself.
        .filter(|name| !name.is_empty())
        .collect();

    assert!(
        cited.len() >= 12,
        "AUDIT.md cites {} tests; it should cite one per invariant at least",
        cited.len()
    );
    for name in cited {
        assert!(
            sources.contains(&format!("fn {name}(")),
            "AUDIT.md cites `test:{name}`, which does not exist"
        );
    }
}

#[test]
fn every_path_the_audit_page_names_exists() {
    let page = read("AUDIT.md");
    let root = repo_root();

    // Link targets, `[name]: path`, and code spans that are repository paths: a
    // file name or a directory, with no spaces and no placeholder. `target/` is
    // what the script writes, so it exists only after a run.
    let links = page.lines().filter_map(|line| {
        line.strip_prefix('[')?
            .split_once("]: ")
            .map(|(_, path)| path)
    });
    let spans = code_spans(&page).into_iter().filter(|span| {
        !span.contains([' ', '<', ':', '='])
            && !span.starts_with("target/")
            && (span.contains('/')
                || [".md", ".rs", ".sh", ".toml"]
                    .iter()
                    .any(|ext| span.ends_with(ext)))
    });

    let named: BTreeSet<&str> = links.chain(spans).collect();
    assert!(
        named.len() >= 20,
        "found only {} paths in AUDIT.md; the filter is wrong",
        named.len()
    );
    for path in named {
        assert!(
            root.join(path).exists(),
            "AUDIT.md names `{path}`, which does not exist"
        );
    }
}

#[test]
fn every_invariant_cites_a_test() {
    let page = read("AUDIT.md");
    let lines = section(&page, "What must hold");

    // An item starts at `<n>. ` and runs until the next one.
    let mut items: Vec<String> = Vec::new();
    for line in lines {
        let starts_item = line
            .split_once(". ")
            .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if starts_item {
            items.push(line.to_owned());
        } else if let Some(item) = items.last_mut() {
            item.push(' ');
            item.push_str(line);
        }
    }

    assert!(
        items.len() >= 10,
        "found {} invariants; the parse is wrong",
        items.len()
    );
    for item in &items {
        assert!(
            item.contains("`test:"),
            "this invariant cites no test: {item}"
        );
    }
}

#[test]
fn the_scope_the_page_declares_is_the_one_the_bundle_counts() {
    let page = read("AUDIT.md");
    let declared: Vec<String> = section(&page, "Scope")
        .into_iter()
        .filter_map(|line| {
            line.strip_prefix("| `")?
                .split_once('`')
                .map(|(path, _)| path.to_owned())
        })
        .collect();
    let counted = bash_array(&read("scripts/audit-bundle.sh"), "SCOPE");

    assert!(!declared.is_empty(), "AUDIT.md's scope table has no rows");
    assert_eq!(
        declared, counted,
        "AUDIT.md's scope and the bundle script's SCOPE differ"
    );
}

/// The workspaces a CI step's `for ws in` loop names, one per line, from the
/// step whose name contains `step` onwards.
fn ci_loop(workflow: &str, step: &str) -> Vec<String> {
    workflow
        .lines()
        .skip_while(|line| !(line.contains("- name:") && line.contains(step)))
        .skip_while(|line| line.trim() != "for ws in \\")
        .skip(1)
        .map_while(|line| {
            line.trim()
                .strip_suffix(" \\")
                .or_else(|| (line.trim() != "do").then(|| line.trim()))
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_bundle_checks_licences_over_the_workspaces_ci_does() {
    let ci = ci_loop(
        &read(".github/workflows/ci.yml"),
        "cargo deny (every workspace)",
    );
    let bundle = bash_array(&read("scripts/audit-bundle.sh"), "DENY_WORKSPACES");

    assert!(
        ci.len() >= 10,
        "found {} workspaces in ci.yml; the parse is wrong",
        ci.len()
    );
    assert_eq!(
        ci, bundle,
        "the bundle's DENY_WORKSPACES and CI's cargo deny loop differ"
    );
}

#[test]
fn ci_scans_advisories_over_the_guest_workspaces_the_bundle_does() {
    let ci = ci_loop(
        &read(".github/workflows/ci.yml"),
        "cargo deny advisories (informational)",
    );
    let bundle = bash_array(&read("scripts/audit-bundle.sh"), "GUESTS_WORKSPACES");

    assert!(!bundle.is_empty(), "the bundle names no guest workspace");
    assert_eq!(
        ci, bundle,
        "CI's advisory loop and the bundle's GUESTS_WORKSPACES differ"
    );
}
