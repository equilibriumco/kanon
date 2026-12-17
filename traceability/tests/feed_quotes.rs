//! `FEEDS.md` and `MANIPULATION-ANALYSIS.md` quote the round-lag captures, and
//! nothing types a figure.
//!
//! `scripts/capture-round-lag.py` wrote `scripts/captures/round-lag-gateway-*.json`;
//! the two documents report what they found. Each figure is recomputed here from
//! the captures, the way the documents present it, and looked for in their text,
//! so a figure edited by hand or a capture replaced without the prose following
//! fails (SEC3).

use std::{collections::BTreeMap, fs};

use traceability::repo_root;

fn read(path: &str) -> String {
    let path = repo_root().join(path);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()))
}

/// One gateway's capture: each round's slot and its age when first served, and
/// how many slots it skipped.
struct Capture {
    lags: BTreeMap<u64, u64>,
    skipped: u64,
    /// Each clock check, before and after, as (offset, error) in ms.
    clock: Vec<(i64, u64)>,
    /// The offset the capture applied, in ms.
    applied_ms: i64,
    poll_ms: u64,
}

fn capture(gateway: u8) -> Capture {
    let json: serde_json::Value = serde_json::from_str(&read(&format!(
        "scripts/captures/round-lag-gateway-{gateway}.json"
    )))
    .expect("a capture is JSON");
    let lags = json["rounds"]
        .as_array()
        .expect("rounds")
        .iter()
        .map(|round| {
            (
                round["slot_ms"].as_u64().expect("a slot"),
                round["lag_ms"].as_u64().expect("a lag"),
            )
        })
        .collect();
    let clock = ["clock_offsets_before", "clock_offsets_after"]
        .iter()
        .flat_map(|key| json[*key].as_array().expect("clock checks").iter())
        .filter_map(|check| Some((check["offset_ms"].as_i64()?, check["error_ms"].as_u64()?)))
        .collect();
    Capture {
        lags,
        skipped: json["rounds_skipped"].as_u64().expect("a skip count"),
        clock,
        applied_ms: json["clock_offset_applied_ms"]
            .as_i64()
            .expect("an applied offset"),
        poll_ms: json["poll_ms"].as_u64().expect("a poll interval"),
    }
}

/// Median (the mean of the middle two for an even count), the 95th percentile
/// as the capture script takes it, and the oldest.
fn spread(mut lags: Vec<u64>) -> (u64, u64, u64) {
    lags.sort_unstable();
    let n = lags.len();
    let median = if n % 2 == 1 {
        lags[n / 2]
    } else {
        (lags[n / 2 - 1] + lags[n / 2]).div_ceil(2)
    };
    let p95 = lags[(n * 95 / 100).min(n - 1)];
    (median, p95, lags[n - 1])
}

/// Milliseconds as the table prints seconds: one decimal, half up.
fn tenths(ms: u64) -> String {
    let tenths = (ms + 50) / 100;
    format!("{}.{} s", tenths / 10, tenths % 10)
}

/// Milliseconds as the prose rounds them: whole seconds, half up.
fn whole(ms: u64) -> u64 {
    (ms + 500) / 1000
}

fn says(doc: &str, text: &str, phrase: &str) {
    assert!(
        text.contains(phrase),
        "{doc} does not say {phrase:?}; the captures put it that way"
    );
}

#[test]
fn feeds_md_quotes_the_round_lag_the_captures_hold() {
    let (one, two) = (capture(1), capture(2));
    // The union, not the rounds both served: a relayer racing both gateways
    // has every round either one served, and the rounds only the second
    // served are the finding. @diogofriggo on #112.
    let mut first = one.lags.clone();
    for (slot, lag) in &two.lags {
        first
            .entry(*slot)
            .and_modify(|seen| *seen = (*seen).min(*lag))
            .or_insert(*lag);
    }
    let first_span =
        (first.keys().last().expect("rounds") - first.keys().next().expect("rounds")) / 10_000 + 1;

    let (m1, p1, x1) = spread(one.lags.values().copied().collect());
    let (m2, p2, x2) = spread(two.lags.values().copied().collect());
    let (mf, pf, xf) = spread(first.values().copied().collect());

    let feeds = read("FEEDS.md");
    let served = |c: &Capture| {
        let served = c.lags.len() as u64;
        format!("{served} of {}", served + c.skipped)
    };
    says(
        "FEEDS.md",
        &feeds,
        &format!(
            "| rounds served | {} | {} | {} of {first_span} |",
            served(&one),
            served(&two),
            first.len()
        ),
    );
    says(
        "FEEDS.md",
        &feeds,
        &format!(
            "| median age when first served | {} | {} | {} |",
            tenths(m1),
            tenths(m2),
            tenths(mf)
        ),
    );
    says(
        "FEEDS.md",
        &feeds,
        &format!(
            "| 95th percentile | {} | {} | {} |",
            tenths(p1),
            tenths(p2),
            tenths(pf)
        ),
    );
    says(
        "FEEDS.md",
        &feeds,
        &format!(
            "| oldest | {} | {} | {} |",
            tenths(x1),
            tenths(x2),
            tenths(xf)
        ),
    );

    // Every round the first gateway skipped, the second served: that is what
    // "never served sixteen rounds the second did" claims.
    let (low, high) = (
        *one.lags.keys().next().expect("rounds"),
        *one.lags.keys().last().expect("rounds"),
    );
    let skipped: Vec<u64> = (low..=high)
        .step_by(10_000)
        .filter(|slot| !one.lags.contains_key(slot))
        .collect();
    assert_eq!(skipped.len() as u64, one.skipped);
    assert!(skipped.iter().all(|slot| two.lags.contains_key(slot)));
    let word = [
        "none",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
        "twenty",
    ]
    .get(skipped.len())
    .copied()
    .unwrap_or("many");
    // Whitespace collapsed, and blockquote markers dropped, so a phrase reads
    // the same across a line break inside a quote.
    let flat = |text: &str| {
        text.lines()
            .map(|line| line.trim_start().trim_start_matches('>'))
            .flat_map(str::split_whitespace)
            .collect::<Vec<_>>()
            .join(" ")
    };
    says(
        "FEEDS.md",
        &flat(&feeds),
        &format!("never served {word} rounds the second did"),
    );

    let analysis = flat(&read("MANIPULATION-ANALYSIS.md"));
    says(
        "MANIPULATION-ANALYSIS.md",
        &analysis,
        &format!(
            "a round appears about {} s after its slot, {} s at the oldest",
            whole(mf),
            whole(xf)
        ),
    );
    says(
        "MANIPULATION-ANALYSIS.md",
        &analysis,
        &format!(
            "`oracle-gateway-1` alone, {} s and {} s",
            whole(m1),
            whole(x1)
        ),
    );
    says(
        "MANIPULATION-ANALYSIS.md",
        &analysis,
        &format!("which skipped {word} rounds in thirty minutes"),
    );

    // The recommendation's own arithmetic: the worst round gap FEEDS.md
    // records, plus the oldest a round was when first served, rounded to
    // whole seconds, taken from the provisional minimum.
    let gap_ms = feeds
        .split_once("| worst observed | ")
        .and_then(|(_, rest)| rest.split_once(" ms"))
        .map(|(figure, _)| figure.replace(',', "").parse::<u64>().expect("a gap"))
        .expect("FEEDS.md records the worst gap");
    let minimum_ms = analysis
        .split_once("a minimum of ")
        .and_then(|(_, rest)| rest.split_once(" ms"))
        .map(|(figure, _)| figure.replace(',', "").parse::<u64>().expect("a minimum"))
        .expect("the analysis states a minimum");
    let served_ms = whole(xf) * 1000;
    let grouped = |n: u64| {
        let digits = n.to_string();
        digits
            .chars()
            .enumerate()
            .fold(String::new(), |mut out, (i, digit)| {
                if i > 0 && (digits.len() - i).is_multiple_of(3) {
                    out.push(',');
                }
                out.push(digit);
                out
            })
    };
    says(
        "MANIPULATION-ANALYSIS.md",
        &analysis,
        &format!(
            "a {} ms gap and a round about {} ms old when first served leave about {} seconds of the {}",
            grouped(gap_ms),
            grouped(served_ms),
            (minimum_ms - gap_ms - served_ms) / 1000,
            grouped(minimum_ms)
        ),
    );

    // The clock: the tightly bounded readings span what FEEDS.md says, every
    // other reading's error bar is wider than the reading, and the offsets
    // applied are the captures' own.
    let readings: Vec<(i64, u64)> = one.clock.iter().chain(&two.clock).copied().collect();
    let tight: Vec<i64> = readings
        .iter()
        .filter(|(_, error)| *error < 200)
        .map(|(offset, _)| offset.abs())
        .collect();
    assert!(readings
        .iter()
        .filter(|(_, error)| *error >= 200)
        .all(|(offset, error)| offset.unsigned_abs() < *error));
    let flat_feeds = flat(&feeds);
    says(
        "FEEDS.md",
        &flat_feeds,
        &format!(
            "Every reading with an error bar under 0.2 s was {} to {} ms; every other reading carried an error bar wider than itself",
            tight.iter().min().expect("a tight reading"),
            tight.iter().max().expect("a tight reading")
        ),
    );
    let hundredths = |ms: i64| format!("{}.{:02} s", ms / 1000, (ms % 1000 + 5) / 10);
    says(
        "FEEDS.md",
        &flat_feeds,
        &format!(
            "the median offsets applied were {} and {}",
            hundredths(one.applied_ms),
            hundredths(two.applied_ms)
        ),
    );
    assert_eq!(one.poll_ms, 500);
    assert_eq!(two.poll_ms, 500);
    says(
        "FEEDS.md",
        &flat_feeds,
        "overstated by up to the half-second poll",
    );
}
