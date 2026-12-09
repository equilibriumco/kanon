// The dashboard's presentation logic, against what the module answers.
//
// tests/fixtures/module-answers.json is not hand-written: kanon-module's
// `the_dashboards_fixtures_are_what_the_module_answers` writes it from the
// module's own reads, and fails when the module's answers drift from it. So a
// renamed field or a changed shape fails there or here, not as a blank panel.
//
//   node --test 'kanon-app/tests/unit/*.test.mjs'
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import vm from "node:vm";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const feeds = {};
vm.createContext(feeds);
vm.runInContext(readFileSync(join(root, "qml/Feeds.js"), "utf8"), feeds);
const answers = JSON.parse(readFileSync(join(root, "tests/fixtures/module-answers.json"), "utf8"));

test("a fresh feed reads as its price at the feed's decimals, grouped", () => {
  const row = feeds.row(answers.fresh);
  assert.equal(row.pair, "BTC / USD");
  assert.equal(row.price, "62,818.95637347");
  assert.equal(row.observed, "12:29:50");
  assert.equal(row.age, "5 s / 1 min");
  assert.equal(row.quorum, "3 of 3");
  assert.equal(row.status, "Fresh");
  assert.equal(row.severity, "success");
  assert.equal(row.ageFraction, 5000 / 60000);
});

test("a stale feed still shows its price, and says it is stale", () => {
  const row = feeds.row(answers.stale);
  assert.equal(row.price, "1,876.376858");
  assert.equal(row.age, "2 min / 1 min");
  assert.equal(row.ageFraction, 1);
  assert.equal(row.status, "Stale");
  assert.equal(row.severity, "warning");
});

test("a feed with nothing to show shows dashes, never a number", () => {
  for (const name of ["unpublished", "unregistered", "unavailable"]) {
    const row = feeds.row(answers[name]);
    assert.equal(row.price, "—", name);
    assert.equal(row.observed, "—", name);
    assert.equal(row.age, "—", name);
  }
  assert.equal(feeds.row(answers.unpublished).quorum, "3 of 3");
  assert.equal(feeds.row(answers.unregistered).quorum, "—");
  assert.equal(feeds.row(answers.unregistered).status, "Unregistered");
  assert.equal(feeds.row(answers.unavailable).status, "Unavailable");
});

test("the overview counts what needs attention and reads the chain's clock", () => {
  const all = [answers.fresh, answers.stale, answers.unpublished, answers.unregistered];
  const summary = feeds.summary(all);
  assert.equal(summary.fresh, 1);
  assert.equal(summary.attention, 3);
  assert.equal(summary.total, 4);
  assert.equal(summary.clock, "12:29:55 UTC");
  assert.equal(summary.clockDate, "2026-08-14 · read from the clock account");
  assert.equal(summary.allUnavailable, false);
});

test("a chain that cannot be read is said so once, with the module's reason", () => {
  const summary = feeds.summary([answers.unavailable, answers.unavailable]);
  assert.equal(summary.allUnavailable, true);
  assert.equal(summary.clock, "—");
  assert.match(summary.firstError, /is not the sequencer the relayer configuration/);
});

test("the dry run's three outcomes are told apart", () => {
  const verified = feeds.dryRun(answers.dry_run_verified);
  assert.equal(verified.outcome, "verified");
  assert.equal(verified.price, "62,818.95637347");
  assert.equal(verified.observed, "12:29:53");
  assert.equal(verified.signers, "3");

  const refused = feeds.dryRun(answers.dry_run_refused);
  assert.equal(refused.outcome, "refused");
  assert.equal(refused.code, "605");
  assert.equal(refused.cause, "Stale package");

  // Nothing checked: no code, and the reason in its place.
  const unchecked = feeds.dryRun(answers.dry_run_unchecked);
  assert.equal(unchecked.outcome, "unchecked");
  assert.match(unchecked.detail, /error sending request/);
});

test("the bridge's answer is unwrapped, and a failed call is not a verdict", () => {
  const direct = feeds.answer(JSON.stringify(answers.fresh));
  assert.equal(direct.verdict, "fresh");
  const enveloped = feeds.answer(JSON.stringify({ status: "ok", result: answers.fresh }));
  assert.equal(enveloped.verdict, "fresh");
  // The bridge's own error payload (LogosQmlBridge makeErrorPayload).
  const failed = feeds.answer(JSON.stringify({
    error: "Module not reachable yet", module: "kanon_relayer", method: "feed_status",
    message: "still not reachable",
  }));
  assert.equal(failed.callError, "Module not reachable yet: still not reachable");
  assert.equal(feeds.answer("not json").callError.startsWith("the module answered"), true);
  // A FeedStatus's own `error` is not mistaken for a failed call.
  assert.equal(feeds.answer(JSON.stringify(answers.unavailable)).verdict, "unavailable");
});

test("grouping only groups the whole part", () => {
  assert.equal(feeds.grouped("62818.95637347"), "62,818.95637347");
  assert.equal(feeds.grouped("1234567"), "1,234,567");
  assert.equal(feeds.grouped("999.123456"), "999.123456");
  assert.equal(feeds.grouped("0.1"), "0.1");
});

test("an unknown verdict is shown as its code, as an error", () => {
  const v = feeds.verdict("something_new");
  assert.equal(v.label, "something_new");
  assert.equal(v.severity, "error");
  assert.equal(v.attention, true);
});

test("every verdict the module documents has a presentation", () => {
  // The list in kanon_relayer.lidl's FeedStatus.verdict.
  const lidl = readFileSync(join(root, "../kanon-module/rust-lib/kanon_relayer.lidl"), "utf8");
  const start = lidl.indexOf("The push-mode read's answer");
  const doc = lidl.slice(start, lidl.indexOf("verdict: tstr", start));
  const codes = [...doc.matchAll(/"([a-z_]+)"/g)].map((m) => m[1]);
  assert.ok(codes.length >= 11, `found ${codes}`);
  for (const code of codes)
    assert.ok(feeds.VERDICTS[code], `no presentation for ${code}`);
});

test("the feed list is whatever Connection names, not five fixed feeds", () => {
  // iftech/qa-audits#74: a feed registered on the program but outside the
  // F7 five must be readable and dry-runnable.
  const list = feeds.parseFeeds("BTC, ARB  EURC/EUR,,BTC");
  assert.deepEqual(JSON.parse(JSON.stringify(list)), [
    { feed: "BTC", quote: "USD" },
    { feed: "ARB", quote: "USD" },
    { feed: "EURC", quote: "EUR" },
  ]);
  assert.equal(feeds.formatFeeds(list), "BTC, ARB, EURC/EUR");
});

test("an empty feed list reads the five testnet feeds", () => {
  for (const text of ["", "  , ", null, undefined]) {
    assert.deepEqual(Array.from(feeds.parseFeeds(text), (f) => f.feed), ["BTC", "ETH", "SOL", "XMR", "ZEC"]);
  }
  assert.equal(feeds.formatFeeds(feeds.parseFeeds(feeds.DEFAULT_FEEDS)), feeds.DEFAULT_FEEDS);
});

test("a row names the quote its feed was read under", () => {
  const status = feeds.quoted(answers.unregistered, "EUR");
  assert.equal(feeds.row(status).pair, answers.unregistered.feed + " / EUR");
  // The status itself is the module's answer, left as it was.
  assert.equal(answers.unregistered.quote, undefined);
  assert.equal(feeds.row(answers.fresh).pair, "BTC / USD");
});

test("Connection starts on the deployed testnet program", () => {
  assert.equal(feeds.DEFAULT_PROGRAM, "b0af31cbb9a97ec6ee829fcce6da0bac1de59a6f1d503635d43524c050748d43");
});

test("a dry run's feed field that names no feed is not the default list", () => {
  // "," or "/EUR" names nothing; Connection's list falls back to the five, the
  // dry run must not. @diogofriggo on #145.
  for (const text of ["", ",", "/EUR", " , /USD "]) {
    assert.equal(feeds.feedEntries(text).length, 0, JSON.stringify(text));
    assert.equal(feeds.parseFeeds(text).length, 5, JSON.stringify(text));
  }
  assert.equal(feeds.feedEntries("ARB")[0].feed, "ARB");
});

test("a dry run takes one feed, and its quote from that entry or from Connection", () => {
  // Decided from the one entry it runs, not from a slash anywhere in the text:
  // "/EUR EURC" read EURC in USD, and "ETH BTC/EUR" dry-ran ETH in USD while
  // silently dropping BTC. @diogofriggo on #145.
  const list = [{ feed: "EURC", quote: "EUR" }, { feed: "BTC", quote: "USD" }];
  const chosen = (text) => {
    const pick = feeds.dryRunFeed(text, list);
    return pick.error ? "error" : pick.feed + "/" + pick.quote;
  };
  assert.equal(chosen("EURC"), "EURC/EUR");
  assert.equal(chosen("EURC/"), "EURC/EUR");
  assert.equal(chosen(" EURC/GBP "), "EURC/GBP");
  assert.equal(chosen("ARB"), "ARB/USD");
  for (const text of ["", ",", "/EUR", "/EUR EURC", "ETH BTC/EUR", "BTC ETH", "BTC, BTC"]) {
    assert.equal(chosen(text), "error", JSON.stringify(text));
  }
  // A code, not a sentence: the page phrases it, through qsTr.
  // As JSON, since the script runs in its own context with its own Object.
  const said = (text) => JSON.stringify(feeds.dryRunFeed(text, list));
  assert.equal(said("/EUR"), JSON.stringify({ error: "none" }));
  assert.equal(said("BTC ETH/EUR"), JSON.stringify({ error: "several", named: ["BTC", "ETH/EUR"] }));
});
