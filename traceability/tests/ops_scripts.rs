//! The fee ledger and the monthly report compute what they say (M5-15, M5-16).
//!
//! Both are Python, outside every Rust test, and both turn logs into figures a
//! report to the client will quote. So each runs here over a synthetic month whose
//! answers are worked out by hand in the comments, with an entry from the month
//! before and the month after that must not count.

use std::{fs, path::PathBuf, process::Command};

use traceability::repo_root;

/// A directory of its own per test, so parallel tests do not share files.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kanon-ops-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

fn script(name: &str, args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new("python3")
        .arg(repo_root().join("scripts").join(name))
        .args(args)
        .output()
        .expect("python3 runs");
    (
        output.status.code(),
        String::from_utf8(output.stdout).expect("utf-8"),
        String::from_utf8(output.stderr).expect("utf-8"),
    )
}

/// Ten days of October: the balance goes from 1,000,000,000 to 1,200,000,000 with
/// 500,000,000 deposited between, so 300,000,000 was spent; the nonce goes from
/// 10 to 20, so ten transactions, 30,000,000 each. A snapshot in September and
/// one in November are outside the month.
const LEDGER: &str = r#"{"kind": "snapshot", "time": "2026-09-30T12:00:00Z", "account": "aa", "height": 1, "balance": 5, "nonce": 1, "base_fee_exec": 8, "base_fee_stor": 8}
{"kind": "snapshot", "time": "2026-10-01T00:00:00Z", "account": "aa", "height": 2, "balance": 1000000000, "nonce": 10, "base_fee_exec": 8, "base_fee_stor": 8}
{"kind": "deposit", "time": "2026-10-05T00:00:00Z", "amount": 500000000, "note": "bedrock x"}
{"kind": "snapshot", "time": "2026-10-11T00:00:00Z", "account": "aa", "height": 3, "balance": 1200000000, "nonce": 20, "base_fee_exec": 9, "base_fee_stor": 8}
{"kind": "snapshot", "time": "2026-11-01T00:00:00Z", "account": "aa", "height": 4, "balance": 1, "nonce": 99, "base_fee_exec": 8, "base_fee_stor": 8}
"#;

#[test]
fn the_ledger_reports_a_month_from_its_own_snapshots_and_deposits() {
    let dir = scratch("ledger");
    let ledger = dir.join("ledger.jsonl");
    fs::write(&ledger, LEDGER).expect("writable");
    let path = ledger.to_str().expect("utf-8");

    let (code, out, err) = script(
        "fee-ledger.py",
        &["--ledger", path, "report", "--month", "2026-10", "--json"],
    );
    assert_eq!(code, Some(0), "{err}");
    let summary: serde_json::Value = serde_json::from_str(&out).expect("a summary");
    assert_eq!(summary["spent"], 300_000_000);
    assert_eq!(summary["deposited"], 500_000_000);
    assert_eq!(summary["transactions"], 10);
    assert_eq!(summary["per_transaction"], 30_000_000);
    assert_eq!(summary["days"], 10.0);
    assert_eq!(summary["per_day"], 30_000_000);
    assert_eq!(summary["days_left"], 40.0);
    assert_eq!(summary["base_fee_exec_min"], 8);
    assert_eq!(summary["base_fee_exec_max"], 9);

    // 30,000,000 against 24,624,704 is 1.22 times.
    let (_, markdown, _) = script(
        "fee-ledger.py",
        &["--ledger", path, "report", "--month", "2026-10"],
    );
    assert!(
        markdown.contains("| per transaction | 30,000,000 (1.22x what `COSTS.md` expects"),
        "{markdown}"
    );
    assert!(markdown.contains("| base fee | 8 to 9 |"), "{markdown}");
    assert!(
        markdown.contains("about 40.0 days at this rate"),
        "{markdown}"
    );

    // One snapshot is not a measurement.
    let (_, september, _) = script(
        "fee-ledger.py",
        &["--ledger", path, "report", "--month", "2026-09"],
    );
    assert!(
        september.contains("fewer than two snapshots"),
        "{september}"
    );
}

#[test]
fn the_ledger_expects_what_costs_md_publishes() {
    let costs = fs::read_to_string(repo_root().join("COSTS.md")).expect("COSTS.md");
    let published = costs
        .split_once("so **")
        .and_then(|(_, rest)| rest.split_once(" base units**"))
        .map(|(figure, _)| figure.replace(',', ""))
        .expect("COSTS.md states a submission's cost at the minimum base fee");
    let ledger = fs::read_to_string(repo_root().join("scripts/fee-ledger.py")).expect("the ledger");
    let expected = ledger
        .split_once("EXPECTED_PER_SUBMISSION = ")
        .and_then(|(_, rest)| rest.split_once('\n'))
        .map(|(figure, _)| figure.replace('_', ""))
        .expect("the ledger's expectation");
    assert_eq!(expected, published);
}

#[test]
fn a_ledger_with_a_line_that_is_not_an_entry_is_refused() {
    // A hole in the ledger would report a wrong spend without saying so.
    let dir = scratch("corrupt");
    let ledger = dir.join("ledger.jsonl");
    fs::write(&ledger, format!("{LEDGER}not json\n")).expect("writable");
    let (code, _, err) = script(
        "fee-ledger.py",
        &[
            "--ledger",
            ledger.to_str().expect("utf-8"),
            "report",
            "--month",
            "2026-10",
        ],
    );
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains(":6 is not a ledger entry"), "{err}");
}

/// Three October checks and one September one, pretty-printed one after
/// another as appending `kanon freshness --json` leaves them. BTC is in window
/// twice and stale once: 66.67%. ZEC is paused throughout, so it has no share.
fn freshness_log() -> String {
    let check = |now_ms: u64, btc: &str| {
        serde_json::to_string_pretty(&serde_json::json!({
            "now_ms": now_ms,
            "feeds": [
                {"feed": "BTC", "state": btc},
                {"feed": "ZEC", "state": "paused"},
            ],
        }))
        .expect("renders")
    };
    // 2026-10-02, -03, -04 and 2026-09-29, at midnight UTC.
    [
        check(1_790_899_200_000, "fresh"),
        check(1_790_985_600_000, "going_stale"),
        check(1_791_072_000_000, "stale"),
        check(1_790_640_000_000, "fresh"),
    ]
    .join("\n")
}

/// Two October watches of BTC on gateway 1, one finding a stranger, one on
/// gateway 2, and one September watch that does not count.
fn roster_log() -> String {
    let watch = |at_ms: u64, gateway: &str, strangers: &[&str]| {
        serde_json::to_string_pretty(&serde_json::json!({
            "feed": "BTC",
            "gateway": gateway,
            "roster": [],
            "threshold": 3,
            "rounds": [{"timestamp_ms": at_ms - 10_000}, {"timestamp_ms": at_ms}],
            "strangers": strangers,
            "silent": [],
            "drift": !strangers.is_empty(),
        }))
        .expect("renders")
    };
    [
        watch(1_790_899_200_000, "https://gw1", &["0xaa"]),
        watch(1_790_985_600_000, "https://gw1", &[]),
        watch(1_790_985_600_000, "https://gw2", &[]),
        watch(1_790_640_000_000, "https://gw1", &["0xbb"]),
    ]
    .join("\n")
}

#[test]
fn the_monthly_report_fills_every_measured_section_from_the_logs() {
    let dir = scratch("report");
    let (freshness, roster, ledger) = (
        dir.join("f.jsonl"),
        dir.join("r.jsonl"),
        dir.join("l.jsonl"),
    );
    fs::write(&freshness, freshness_log()).expect("writable");
    fs::write(&roster, roster_log()).expect("writable");
    fs::write(&ledger, LEDGER).expect("writable");

    let (code, report, err) = script(
        "monthly-report.py",
        &[
            "--month",
            "2026-10",
            "--network",
            "the LEZ testnet",
            "--freshness-log",
            freshness.to_str().expect("utf-8"),
            "--roster-log",
            roster.to_str().expect("utf-8"),
            "--ledger",
            ledger.to_str().expect("utf-8"),
        ],
    );
    assert_eq!(code, Some(0), "{err}");
    assert!(!report.contains("{{"), "a placeholder is left: {report}");
    assert!(
        report.starts_with("# Kanon operating report, 2026-10"),
        "{report}"
    );
    assert!(report.contains("on the LEZ testnet"), "{report}");

    assert!(report.contains("3 checks."), "{report}");
    assert!(
        report.contains("| BTC | 3 | 2 | 1 | 0 | 66.67% |"),
        "{report}"
    );
    assert!(report.contains("| ZEC | 3 | 0 | 0 | 3 | n/a |"), "{report}");

    assert!(report.contains("3 watches."), "{report}");
    assert!(report.contains("| BTC | https://gw1 | 2 | 1 |"), "{report}");
    assert!(report.contains("| BTC | https://gw2 | 1 | 1 |"), "{report}");
    assert!(
        report.contains("- BTC: stranger 0xaa, in 1 of 3 watches"),
        "{report}"
    );
    assert!(
        !report.contains("0xbb"),
        "September's stranger counted: {report}"
    );

    assert!(
        report.contains("| spent | 300,000,000 base units |"),
        "{report}"
    );
    // The written sections are left for the operator.
    assert!(report.contains("## Incidents"), "{report}");
}

#[test]
fn the_ledger_measures_between_the_months_earliest_and_latest_snapshots_whatever_the_file_order() {
    // The same entries, the October ones reversed: a ledger appended out of
    // order, or two merged, must give the same month. @diogofriggo on #119.
    let mut lines: Vec<&str> = LEDGER.lines().collect();
    lines[1..4].reverse();
    let dir = scratch("order");
    let ledger = dir.join("ledger.jsonl");
    fs::write(&ledger, lines.join("\n") + "\n").expect("writable");

    let (code, out, err) = script(
        "fee-ledger.py",
        &[
            "--ledger",
            ledger.to_str().expect("utf-8"),
            "report",
            "--month",
            "2026-10",
            "--json",
        ],
    );
    assert_eq!(code, Some(0), "{err}");
    let summary: serde_json::Value = serde_json::from_str(&out).expect("a summary");
    assert_eq!(summary["spent"], 300_000_000);
    assert_eq!(summary["transactions"], 10);
    assert_eq!(summary["from"], "2026-10-01T00:00:00Z");
}
