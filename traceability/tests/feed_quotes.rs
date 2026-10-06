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
    Capture {
        lags,
        skipped: json["rounds_skipped"].as_u64().expect("a skip count"),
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
    let first: Vec<u64> = one
        .lags
        .iter()
        .filter_map(|(slot, lag)| two.lags.get(slot).map(|other| *lag.min(other)))
        .collect();

    let (m1, p1, x1) = spread(one.lags.values().copied().collect());
    let (m2, p2, x2) = spread(two.lags.values().copied().collect());
    let (mf, pf, xf) = spread(first);

    let feeds = read("FEEDS.md");
    let served = |c: &Capture| {
        let served = c.lags.len() as u64;
        format!("{served} of {}", served + c.skipped)
    };
    says(
        "FEEDS.md",
        &feeds,
        &format!("| rounds served | {} | {} | |", served(&one), served(&two)),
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
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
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
}
