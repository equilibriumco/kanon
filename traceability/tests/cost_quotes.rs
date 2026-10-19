//! The SDK doc packet's cost guide quotes `COSTS.md`, and nothing types a figure.
//!
//! `COSTS.md` is pinned to the measurements by `methods/tests/phases.rs`. The
//! packet's push-or-pull guide repeats some of its figures and derives others
//! -- a ratio, a break-even read count -- and a docs team publishes it, so a
//! figure there that moved with nothing failing would be published wrong. Each
//! one is read from `COSTS.md` here, derived the way the packet derives it, and
//! looked for in the packet's text (S5, M5-04, M5-07).

use std::fs;

use traceability::repo_root;

fn read(path: &str) -> String {
    let path = repo_root().join(path);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()))
}

/// `3,103,500` as a number.
fn number(text: &str) -> u64 {
    text.replace(',', "")
        .parse()
        .unwrap_or_else(|err| panic!("{text:?} is not a figure: {err}"))
}

/// A number as the documents write it: thousands separated by commas.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The cells of the first table row in `text` whose first cell starts with
/// `label`.
fn row<'a>(text: &'a str, label: &str) -> Vec<&'a str> {
    text.lines()
        .find(|line| {
            line.strip_prefix("| ")
                .is_some_and(|rest| rest.starts_with(label))
        })
        .unwrap_or_else(|| panic!("no row starting {label:?}"))
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect()
}

/// `n / d` rounded to `places` decimals, rendered.
fn rounded(n: u64, d: u64, places: u32) -> String {
    let scale = 10_u64.pow(places);
    let scaled = (n * scale + d / 2) / d;
    if places == 0 {
        scaled.to_string()
    } else {
        format!(
            "{}.{:0width$}",
            scaled / scale,
            scaled % scale,
            width = places as usize
        )
    }
}

struct Costs {
    update: u64,
    pull: u64,
    read: u64,
    per_signer: u64,
    share: String,
    /// The push update and the pull settlement at 1,000 gas a precompile call,
    /// and the pull settlement's ratio as `COSTS.md` prints it.
    update_at_1000: u64,
    pull_at_1000: u64,
    pull_ratio_at_1000: String,
}

fn costs() -> Costs {
    let costs = read("COSTS.md");
    let gas = |label: &str| number(row(&costs, label)[1]);

    // `90,925 (33.9x)`: the figure, and the ratio in brackets.
    let at_1000 = |label: &str| {
        let cell = row(&costs, label)[3];
        let (figure, ratio) = cell.split_once(" (").expect("a figure and its ratio");
        (number(figure), ratio.trim_end_matches(')').to_owned())
    };
    let (update_at_1000, _) = at_1000("push update |");
    let (pull_at_1000, pull_ratio_at_1000) = at_1000("pull settlement |");

    let per_signer = costs
        .split_once("One more signer costs about ")
        .and_then(|(_, rest)| rest.split_once(" cycles"))
        .map(|(figure, _)| number(figure))
        .expect("COSTS.md states the cost of one more signer");
    let share = row(&costs, "push update (aggregator)")[2]
        .split_once('%')
        .map(|(share, _)| share.to_owned())
        .expect("the summary row names the primitives' share");

    Costs {
        update: gas("push update (aggregator)"),
        pull: gas("pull settlement (consumer verifies)"),
        read: gas("push read (the aggregator asserts the price for the consumer)"),
        per_signer,
        share,
        update_at_1000,
        pull_at_1000,
        pull_ratio_at_1000,
    }
}

fn packet() -> String {
    read("doc-packets/sdk.md")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn says(packet: &str, phrase: &str) {
    assert!(
        packet.contains(phrase),
        "doc-packets/sdk.md does not say {phrase:?}; COSTS.md's figures put it that way"
    );
}

#[test]
fn the_sdk_packet_quotes_the_figures_costs_md_publishes() {
    let c = costs();
    let packet = packet();

    says(
        &packet,
        &format!(
            "| a push consumer's settlement (aggregator-read) | {} |",
            grouped(c.read)
        ),
    );
    says(
        &packet,
        &format!(
            "| a pull consumer's settlement (verifies five signatures) | {} |",
            grouped(c.pull)
        ),
    );
    says(
        &packet,
        &format!(
            "| a push update (the aggregator, five signers) | {} |",
            grouped(c.update)
        ),
    );
    says(
        &packet,
        &format!("about {} gas per signer", grouped(c.per_signer)),
    );
    says(&packet, &format!("{}% of a push update", c.share));
}

#[test]
fn the_sdk_packets_derived_figures_follow_from_costs_md() {
    let c = costs();
    let packet = packet();

    // A push read against a pull read, as "about 1/N".
    says(&packet, &format!("about 1/{}", rounded(c.pull, c.read, 0)));
    // A pull read in millions.
    says(
        &packet,
        &format!(
            "about {}M gas at five signers",
            rounded(c.pull, 1_000_000, 1)
        ),
    );
    // Pull is cheaper in total while R x pull < R x read + update.
    says(
        &packet,
        &format!("R < {}", rounded(c.update, c.pull - c.read, 2)),
    );

    // The same break-even with a precompile at 1,000 gas a call.
    says(
        &packet,
        &format!(
            "falls from {} to {} ({})",
            grouped(c.pull),
            grouped(c.pull_at_1000),
            c.pull_ratio_at_1000
        ),
    );
    says(
        &packet,
        &format!(
            "R < {}",
            rounded(c.update_at_1000, c.pull_at_1000 - c.read, 2)
        ),
    );
}
