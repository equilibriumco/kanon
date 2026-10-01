//! `CLI.md` describes the binary that exists, and describes all of it.
//!
//! The same job `kanon-relayer/tests/operator_doc.rs` does for `RELAYER.md`, and
//! for the same reason: a document about an interface is part of the interface,
//! and prose cannot be compiled. Two directions, because only checking one is how
//! a document ends up describing a command that was renamed and omitting one that
//! was added.
//!
//! What is checked is the surface a caller depends on -- the commands, their
//! flags, and the exit codes -- rather than the prose around it. `clap` is asked
//! rather than the source scanned, so a flag that moves between commands still
//! has to be documented.

use std::process::Command;

const DOC: &str = include_str!("../../CLI.md");

/// Every subcommand the binary offers, from `--help`.
fn commands() -> Vec<String> {
    let help = help(&["--help"]);
    // clap lists subcommands after the `Commands:` heading, one per line,
    // indented, name first.
    let Some(section) = help.split("Commands:").nth(1) else {
        panic!("`kanon --help` has no Commands section:\n{help}");
    };
    section
        .lines()
        .take_while(|line| !line.starts_with("Options:"))
        .filter_map(|line| {
            let trimmed = line.trim();
            (!trimmed.is_empty() && line.starts_with("  ")).then(|| {
                trimmed
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
        })
        .filter(|name| name != "help")
        .collect()
}

fn help(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_kanon"))
        .env_clear()
        .args(args)
        .output()
        .expect("the binary this test built runs");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Every long flag a command accepts, from its own `--help`.
fn flags(command: &str) -> Vec<String> {
    help(&[command, "--help"])
        .split_whitespace()
        .filter(|word| word.starts_with("--"))
        .map(|word| {
            word.trim_end_matches([',', '.', '>', ']'])
                .trim_start_matches('[')
                .to_owned()
        })
        .filter(|flag| flag.len() > 2)
        .collect()
}

#[test]
fn every_command_is_documented_and_nothing_else_is() {
    let commands = commands();
    assert!(
        !commands.is_empty(),
        "no subcommands were parsed out of --help, so this test proves nothing"
    );

    let undocumented: Vec<&String> = commands
        .iter()
        .filter(|name| !DOC.contains(&format!("`kanon {name}")))
        .collect();
    assert!(
        undocumented.is_empty(),
        "the binary offers these and CLI.md does not describe them: {undocumented:?}"
    );

    // The other direction. A command renamed or removed leaves a heading behind,
    // and a caller reading it gets an error they cannot act on.
    for line in DOC.lines() {
        let Some(rest) = line.strip_prefix("### `kanon ") else {
            continue;
        };
        // `### `kanon init`` has no argument, so the closing backtick is on the
        // name itself.
        let named = rest
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches('`');
        assert!(
            commands.iter().any(|command| command == named),
            "CLI.md documents `kanon {named}` and the binary has no such command; it has \
             {commands:?}"
        );
    }
}

#[test]
fn every_flag_a_command_takes_is_documented() {
    // `--help` and `--version` are clap's and are not this document's business;
    // `--json` is documented in its own section rather than per command.
    const NOT_OURS: [&str; 3] = ["--help", "--version", "--json"];

    let mut missing: Vec<String> = Vec::new();
    for command in commands() {
        for flag in flags(&command) {
            if NOT_OURS.contains(&flag.as_str()) || DOC.contains(&format!("`{flag}`")) {
                continue;
            }
            missing.push(format!("{command} {flag}"));
        }
    }
    missing.sort();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "these flags exist and CLI.md does not mention them: {missing:?}"
    );
}

#[test]
fn every_flag_the_document_mentions_is_one_that_command_accepts() {
    // The other direction, which this test did not have and should have: removing
    // `--decimals` from `submit` left a table row describing a flag the binary
    // would refuse.
    //
    // Checked **per section**, not against the union of every command's flags.
    // The first version of this test was global and missed exactly that case,
    // because `register` still takes `--decimals` — so the stale row under
    // `submit` looked fine. A document about an interface is part of it, and the
    // part that matters is which command takes what.
    //
    // Flags outside any `### `kanon x`` section — the two global ones, and
    // `--key-file` under "Writing" — are checked against the union, which is all
    // that can be said about them there.
    let commands = commands();
    let union: std::collections::BTreeSet<String> = commands
        .iter()
        .flat_map(|command| flags(command))
        .chain([
            "--help".to_owned(),
            "--version".to_owned(),
            "--json".to_owned(),
        ])
        .collect();

    let mut section: Option<(String, std::collections::BTreeSet<String>)> = None;
    let mut stale: Vec<String> = Vec::new();

    for line in DOC.lines() {
        if let Some(rest) = line.strip_prefix("### `kanon ") {
            let named = rest
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim_end_matches('`')
                .to_owned();
            section = commands
                .iter()
                .find(|command| **command == named)
                .map(|command| (named.clone(), flags(command).into_iter().collect()));
            continue;
        }
        // A `##` heading leaves whatever command section was open.
        if line.starts_with("## ") {
            section = None;
        }

        for flag in flags_mentioned(line) {
            match &section {
                Some((command, accepted)) if !accepted.contains(&flag) => {
                    stale.push(format!("{command} {flag}"));
                }
                None if !union.contains(&flag) => stale.push(format!("(no command) {flag}")),
                _ => {}
            }
        }
    }

    stale.sort();
    stale.dedup();
    assert!(
        stale.is_empty(),
        "CLI.md describes these and the named command does not accept them: {stale:?}"
    );
}

/// Every `` `--flag` `` in one line of prose.
fn flags_mentioned(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("`--") {
        rest = &rest[at + 1..];
        let Some(end) = rest.find('`') else { break };
        let flag = rest[..end].split_whitespace().next().unwrap_or_default();
        if flag.len() > 2 {
            found.push(flag.to_owned());
        }
        rest = &rest[end..];
    }
    found
}

#[test]
fn the_exit_codes_the_document_publishes_are_the_ones_the_binary_uses() {
    // The table is an interface: a script branches on these numbers. Checked
    // against `Failure::code`'s arms rather than against prose, so renaming a
    // variant or adding one moves this test.
    let source = include_str!("../src/main.rs");
    let arms: Vec<&str> = source
        .lines()
        .skip_while(|line| !line.contains("const fn code(&self)"))
        .take_while(|line| !line.trim_start().starts_with('}'))
        .filter_map(|line| line.split("=> ").nth(1))
        .map(|code| code.trim_end_matches(','))
        .collect();

    assert!(
        !arms.is_empty(),
        "no exit codes were parsed out of `Failure::code`, so this test proves nothing"
    );

    for code in arms.iter().chain(["0"].iter()) {
        assert!(
            DOC.contains(&format!("| {code} |")),
            "the binary can exit {code} and CLI.md's table does not list it"
        );
    }

    // And nothing in the table the binary cannot produce.
    for line in DOC.lines() {
        let Some(rest) = line.strip_prefix("| ") else {
            continue;
        };
        let Some((code, _)) = rest.split_once(" |") else {
            continue;
        };
        if code.len() != 1 || !code.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        assert!(
            code == "0" || arms.contains(&code),
            "CLI.md's table lists exit {code} and `Failure::code` never returns it"
        );
    }
}
