//! The dashboard designs against the module contract they were drawn from (S7).
//!
//! `kanon-app/design/README.md` says which field of `kanon_relayer`'s contract
//! each element on the boards shows. The boards are pictures and cannot fail a
//! build, so this holds the README's mapping to `kanon_relayer.lidl`: a field
//! renamed or dropped from the contract, or a board pointed at a method that
//! returns something else, fails here rather than leaving a design that
//! describes a module that no longer exists.

use std::{collections::BTreeMap, fs};

use traceability::repo_root;

const README: &str = "kanon-app/design/README.md";
const LIDL: &str = "kanon-module/rust-lib/kanon_relayer.lidl";

fn read(path: &str) -> String {
    let path = repo_root().join(path);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()))
}

/// Every span between backticks, in order.
fn code_spans(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// Each `type Name { ... }` in the LIDL, with its field names. Comments are
/// lines starting with `;`; an optional field is spelled `? name: type`.
fn records(lidl: &str) -> BTreeMap<String, Vec<String>> {
    let mut records = BTreeMap::new();
    let mut current: Option<(String, Vec<String>)> = None;
    for line in lidl.lines().map(str::trim) {
        if line.starts_with(';') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix("type ")
            .and_then(|rest| rest.strip_suffix('{'))
        {
            current = Some((name.trim().to_owned(), Vec::new()));
        } else if line == "}" {
            if let Some((name, fields)) = current.take() {
                records.insert(name, fields);
            }
        } else if let Some((_, fields)) = current.as_mut() {
            if let Some((field, _)) = line.trim_start_matches("? ").split_once(':') {
                fields.push(field.trim().to_owned());
            }
        }
    }
    records
}

/// Each `method name(...) -> Record` in the LIDL.
fn methods(lidl: &str) -> BTreeMap<String, String> {
    lidl.lines()
        .map(str::trim)
        .filter_map(|line| line.strip_prefix("method "))
        .filter_map(|rest| {
            let (name, _) = rest.split_once('(')?;
            let (_, returns) = rest.rsplit_once("->")?;
            Some((name.trim().to_owned(), returns.trim().to_owned()))
        })
        .collect()
}

/// The README's *Where each element comes from*: one entry per top-level
/// bullet, naming `kanon_relayer.<method>`, the record it returns, and every
/// code span in its nested bullets.
struct Board {
    heading: String,
    method: String,
    record: String,
    spans: Vec<String>,
}

fn boards(readme: &str) -> Vec<Board> {
    let mut boards: Vec<Board> = Vec::new();
    let section = readme
        .lines()
        .skip_while(|line| *line != "## Where each element comes from")
        .skip(1)
        .take_while(|line| !line.starts_with("## "));
    for line in section {
        if let Some(top) = line.strip_prefix("- ") {
            let spans = code_spans(top);
            let method = spans
                .iter()
                .find_map(|span| span.strip_prefix("kanon_relayer."))
                .unwrap_or_else(|| panic!("{README}: a board names no method: {line}"));
            let record = spans
                .last()
                .unwrap_or_else(|| panic!("{README}: a board names no record: {line}"));
            boards.push(Board {
                heading: top
                    .split("**")
                    .nth(1)
                    .unwrap_or(top)
                    .trim_end_matches(':')
                    .to_owned(),
                method: method.to_owned(),
                record: (*record).to_owned(),
                spans: Vec::new(),
            });
        } else if line.starts_with("  - ") {
            let board = boards
                .last_mut()
                .unwrap_or_else(|| panic!("{README}: a nested bullet before any board: {line}"));
            board
                .spans
                .extend(code_spans(line).into_iter().map(str::to_owned));
        }
    }
    boards
}

#[test]
fn every_field_the_designs_show_is_in_the_module_contract() {
    let lidl = read(LIDL);
    let records = records(&lidl);
    let methods = methods(&lidl);
    let boards = boards(&read(README));

    // Both of U2's reads, so a README that lost its mapping, or a parser that
    // stopped finding it, cannot pass by checking nothing.
    let named: Vec<&str> = boards.iter().map(|board| board.method.as_str()).collect();
    assert_eq!(named, ["feed_status", "dry_run"], "{README}'s boards");

    let mut checked = 0;
    for board in &boards {
        assert_eq!(
            methods.get(&board.method),
            Some(&board.record),
            "{}: {README} says `kanon_relayer.{}` returns `{}`; {LIDL} disagrees",
            board.heading,
            board.method,
            board.record
        );
        let fields = records.get(&board.record).unwrap_or_else(|| {
            panic!(
                "{}: `{}` is not a record {LIDL} declares",
                board.heading, board.record
            )
        });
        for span in &board.spans {
            assert!(
                fields.contains(span),
                "{}: {README} shows `{span}`, which `{}` in {LIDL} does not have (it has {fields:?})",
                board.heading,
                board.record
            );
            checked += 1;
        }
    }
    // Thirteen today: eight on the overview and detail, five on the dry run.
    assert!(checked >= 13, "only {checked} fields checked");
}

#[test]
fn the_refusal_the_designs_show_is_the_aggregators_own_code() {
    // The README lists code 605, `StalePackage`, under *Real*, and the refused
    // dry-run board shows it.
    // Whitespace-insensitive, as the README is re-wrapped whenever a sentence
    // in it changes. @diogofriggo on #124.
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let readme = flat(&read(README));
    assert!(
        readme.contains("The refusal code 605, `StalePackage`"),
        "{README} no longer claims 605 as StalePackage; update this test with it"
    );
    let board = read("kanon-app/design/source/DryRunRefused.dc.html");
    assert!(
        board.contains(">605<"),
        "the refused board no longer shows 605"
    );
    let submit = read("aggregator-program/src/submit.rs");
    assert!(
        submit.contains("VerifyError::StalePackage => 605,"),
        "aggregator-program/src/submit.rs no longer answers StalePackage with 605"
    );
}
