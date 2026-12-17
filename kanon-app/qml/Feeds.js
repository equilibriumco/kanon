// Presentation logic for the Kanon feed dashboard.
//
// Every function here is total and pure, so tests/unit runs this file in node
// against what the module actually answers (tests/fixtures/module-answers.json,
// written by kanon-module's own tests). The QML only lays out what these return.

// The feeds the dashboard reads unless Connection says otherwise: the five F7
// feeds (FEEDS.md). The chain names assets by account id, not by ticker, and
// the module has no call that lists registrations, so which feeds to read and
// the quote a person reads each in come from here or from Connection.
var DEFAULT_QUOTE = "USD";
var DEFAULT_FEEDS = "BTC, ETH, SOL, XMR, ZEC";

// A feed list as typed: ids separated by commas or white space, each
// optionally with its quote ("EURC/EUR"), USD when left out. Empty entries,
// entries with no id ("/EUR") and repeats are dropped, so this may be empty.
function feedEntries(text) {
    var seen = {};
    var feeds = [];
    String(text === undefined || text === null ? "" : text).split(/[\s,]+/).forEach(function (entry) {
        if (entry === "")
            return;
        var slash = entry.indexOf("/");
        var feed = slash < 0 ? entry : entry.slice(0, slash);
        var quote = slash < 0 ? "" : entry.slice(slash + 1);
        if (feed === "" || seen[feed])
            return;
        seen[feed] = true;
        feeds.push({ feed: feed, quote: quote !== "" ? quote : DEFAULT_QUOTE });
    });
    return feeds;
}

// The one feed a dry run checks, from what was typed in its field, and the quote
// to read it in: the one typed after its slash, else the one `list`
// (Connection's) gives the feed, else USD. Decided from that one entry, so a
// slash elsewhere in the text cannot change it. More than one entry is refused
// rather than all but the first dropped, and so is none. @diogofriggo on #145.
// Answers {feed, quote}, or {error} as a code -- "none", or "several" with the
// entries in `named` -- for the page to phrase, since translation (qsTr) is
// the page's. @diogofriggo on #146.
function dryRunFeed(text, list) {
    var tokens = String(text === undefined || text === null ? "" : text)
        .split(/[\s,]+/).filter(function (token) { return token !== ""; });
    if (tokens.length > 1)
        return { error: "several", named: tokens };
    var slash = tokens.length === 1 ? tokens[0].indexOf("/") : -1;
    var feed = tokens.length === 0 ? "" : slash < 0 ? tokens[0] : tokens[0].slice(0, slash);
    if (feed === "")
        return { error: "none" };
    var quote = slash < 0 ? "" : tokens[0].slice(slash + 1);
    if (quote === "") {
        quote = DEFAULT_QUOTE;
        for (var i = 0; i < (list || []).length; i++)
            if (list[i].feed === feed)
                quote = list[i].quote;
    }
    return { feed: feed, quote: quote };
}

// Connection's list: as `feedEntries`, and the default list when it names
// nothing, since an overview of no feeds is never what was meant.
function parseFeeds(text) {
    var feeds = feedEntries(text);
    return feeds.length > 0 ? feeds : feedEntries(DEFAULT_FEEDS);
}

// The list written back, the form Connection shows and Settings keeps.
function formatFeeds(feeds) {
    return feeds.map(function (f) {
        return f.quote === DEFAULT_QUOTE ? f.feed : f.feed + "/" + f.quote;
    }).join(", ");
}

var FEEDS = parseFeeds(DEFAULT_FEEDS);

// Where Connection starts: the testnet deployment (TESTNET.md).
var DEFAULT_SEQUENCER = "https://testnet.lez.logos.co";
var DEFAULT_PROGRAM = "b0af31cbb9a97ec6ee829fcce6da0bac1de59a6f1d503635d43524c050748d43";
var DEFAULT_GATEWAY = "https://oracle-gateway.a.redstone.finance";
var DEFAULT_DATA_SERVICE = "redstone-primary-prod";

// Severities, matching LogosNotice.Severity and LogosStatCard.Severity (less None).
var INFO = "info";
var SUCCESS = "success";
var WARNING = "warning";
var ERROR = "error";

// "BTC / USD". The quote is the one the dashboard read the feed under
// (`status.quote`, set from the configured list), else the default list's.
function pair(feed, quote) {
    if (quote)
        return feed + " / " + quote;
    for (var i = 0; i < FEEDS.length; i++)
        if (FEEDS[i].feed === feed)
            return feed + " / " + FEEDS[i].quote;
    return feed;
}

// A status with the quote the configured list gives its feed, for `row`.
function quoted(status, quote) {
    var copy = {};
    for (var key in status)
        copy[key] = status[key];
    copy.quote = quote;
    return copy;
}

// What the bridge hands a callModuleAsync callback, as an object. The bridge
// answers a string: the method's value as JSON, or {"error", "module",
// "method", "message"} when the call itself failed. A call that failed is not a
// verdict about the feed, so it comes back as {callError} for the caller to show
// as "unavailable" with the bridge's reason.
function answer(text) {
    var value;
    try {
        value = typeof text === "string" ? JSON.parse(text) : text;
    } catch (e) {
        return { callError: "the module answered something that is not JSON: " + String(text) };
    }
    if (value === null || typeof value !== "object")
        return { callError: "the module answered " + JSON.stringify(value) };
    // logoscore's envelope, in case a host passes it through.
    if (value.status === "ok" && value.result && typeof value.result === "object")
        value = value.result;
    // A FeedStatus or DryRun always names its feed; a bridge error never does.
    if (typeof value.feed !== "string") {
        var reason = value.error ? String(value.error) : "no answer";
        if (value.message)
            reason += ": " + value.message;
        return { callError: reason };
    }
    return value;
}

// A FeedStatus for a feed the chain could not be read for, in the module's own
// shape, so a failed call and an unreachable chain render identically.
function unavailable(feed, reason) {
    return { feed: feed, registered: false, signers: [], verdict: "unavailable", error: reason };
}

// "62818.95637347" -> "62,818.95637347". The module renders the decimal; this
// only groups the whole part, so no digit is recomputed in JS.
function grouped(decimal) {
    if (decimal === undefined || decimal === null || decimal === "")
        return "";
    var text = String(decimal);
    var dot = text.indexOf(".");
    var whole = dot < 0 ? text : text.slice(0, dot);
    var rest = dot < 0 ? "" : text.slice(dot);
    return whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",") + rest;
}

// A duration in milliseconds, as a person reads an age.
function duration(ms) {
    if (typeof ms !== "number" || !isFinite(ms) || ms < 0)
        return "";
    var s = Math.floor(ms / 1000);
    if (s < 60)
        return s + " s";
    var m = Math.floor(s / 60);
    if (m < 60)
        return m + " min" + (s % 60 ? " " + (s % 60) + " s" : "");
    var h = Math.floor(m / 60);
    if (h < 48)
        return h + " h" + (m % 60 ? " " + (m % 60) + " min" : "");
    return Math.floor(h / 24) + " d";
}

function pad2(n) {
    return (n < 10 ? "0" : "") + n;
}

// A chain timestamp as a UTC wall-clock time.
function utcTime(ms) {
    if (typeof ms !== "number" || !isFinite(ms))
        return "";
    var d = new Date(ms);
    return pad2(d.getUTCHours()) + ":" + pad2(d.getUTCMinutes()) + ":" + pad2(d.getUTCSeconds());
}

function utcDate(ms) {
    if (typeof ms !== "number" || !isFinite(ms))
        return "";
    var d = new Date(ms);
    return d.getUTCFullYear() + "-" + pad2(d.getUTCMonth() + 1) + "-" + pad2(d.getUTCDate());
}

// A long hex id with its ends kept, as the design shows the aggregator.
function shortened(id) {
    var text = String(id || "");
    return text.length <= 28 ? text : text.slice(0, 8) + "…" + text.slice(-18);
}

// A URL without its scheme, for a header that has little room.
function host(url) {
    return String(url || "").replace(/^[a-z]+:\/\//i, "").replace(/\/$/, "");
}

// What each verdict means to an operator. `label` goes on the badge, `severity`
// colours it, `sentence` is the detail page's line, `attention` counts it in
// the overview's "Need attention" card. The codes are the module's (the LIDL's
// FeedStatus.verdict); anything else is shown as its code, as an error.
var VERDICTS = {
    fresh:               { label: "Fresh", severity: SUCCESS, attention: false,
                           sentence: "A consumer program reading this account now gets this price." },
    stale:               { label: "Stale", severity: WARNING, attention: true,
                           sentence: "Older than the registered maxAge: a consumer program's read refuses it." },
    ahead_of_clock:      { label: "Ahead of clock", severity: ERROR, attention: true,
                           sentence: "Stamped later than the chain's clock: a consumer program's read refuses it." },
    unpublished:         { label: "Unpublished", severity: WARNING, attention: true,
                           sentence: "Registered, but no price has been published yet." },
    unregistered:        { label: "Unregistered", severity: INFO, attention: true,
                           sentence: "This aggregator holds no registration for the feed." },
    retired:             { label: "Retired", severity: INFO, attention: true,
                           sentence: "The feed was deregistered; its last price stays readable until it is registered again." },
    wrong_account:       { label: "Wrong account", severity: ERROR, attention: true,
                           sentence: "The price account is not the one this feed's address derives to." },
    undecodable:         { label: "Undecodable", severity: ERROR, attention: true,
                           sentence: "The price account does not decode as a price." },
    not_redstone:        { label: "Not RedStone", severity: ERROR, attention: true,
                           sentence: "The price account does not carry RedStone's source tag." },
    asset_mismatch:      { label: "Asset mismatch", severity: ERROR, attention: true,
                           sentence: "The published price is for different assets than the registration." },
    unavailable:         { label: "Unavailable", severity: WARNING, attention: true,
                           sentence: "The chain could not be read, so nothing here is a price." }
};

function verdict(code) {
    var known = VERDICTS[code];
    if (known)
        return known;
    return { label: String(code), severity: ERROR, attention: true,
             sentence: "The module answered a verdict this dashboard does not know: " + String(code) + "." };
}

// One overview row from a FeedStatus. Unknown values are an em dash, never a
// number carried over from an earlier read.
function row(status) {
    var v = verdict(status.verdict);
    var hasPrice = typeof status.price === "string" && status.price !== "";
    var threshold = typeof status.threshold === "number" ? status.threshold : null;
    var signers = status.signers ? status.signers.length : 0;
    var ageFraction = 0;
    if (typeof status.age_ms === "number" && typeof status.max_age_ms === "number" && status.max_age_ms > 0)
        ageFraction = Math.min(1, status.age_ms / status.max_age_ms);
    return {
        feed: status.feed,
        pair: pair(status.feed, status.quote),
        price: hasPrice ? grouped(status.price) : "—",
        observed: typeof status.timestamp_ms === "number" ? utcTime(status.timestamp_ms) : "—",
        age: typeof status.age_ms === "number"
             ? duration(status.age_ms) + (typeof status.max_age_ms === "number" ? " / " + duration(status.max_age_ms) : "")
             : "—",
        ageFraction: ageFraction,
        quorum: threshold !== null ? threshold + " of " + signers : "—",
        status: v.label,
        severity: v.severity
    };
}

// The overview's four cards, from every status read this round.
function summary(statuses) {
    var fresh = 0, attention = 0, now = null;
    for (var i = 0; i < statuses.length; i++) {
        var s = statuses[i];
        if (s.verdict === "fresh")
            fresh++;
        if (verdict(s.verdict).attention)
            attention++;
        if (typeof s.now_ms === "number" && now === null)
            now = s.now_ms;
    }
    return {
        fresh: fresh,
        attention: attention,
        total: statuses.length,
        clock: now === null ? "—" : utcTime(now) + " UTC",
        clockDate: now === null ? "the clock account could not be read" : utcDate(now) + " · read from the clock account",
        allUnavailable: statuses.length > 0 && statuses.every(function (s) { return s.verdict === "unavailable"; }),
        firstError: (statuses.filter(function (s) { return s.verdict === "unavailable" && s.error; })[0] || {}).error || ""
    };
}

// The verification refusals, 601 to 609, as the aggregator numbers them
// (aggregator-program/src/submit.rs, verify_code). The module's `error` says
// what went wrong, with its numbers; `check` here only says where to look.
// Every other code (the 4xx decode, 5xx signature and 7xx publish families) is
// shown as its number and the module's error text.
var REFUSALS = {
    601: { cause: "Unauthorised signer", check: "Check that the gateway's signers are the ones registered for the feed." },
    602: { cause: "Threshold not met", check: "Check how many of the registered signers the gateway is serving." },
    603: { cause: "Timestamp mismatch", check: "Check whoever assembled the payload." },
    604: { cause: "Too many packages", check: "Check whoever assembled the payload." },
    605: { cause: "Stale package", check: "Check that the gateway is serving current rounds, and the chain clock against the package's." },
    606: { cause: "Future package", check: "Check a signer's clock, and the chain's." },
    607: { cause: "Asset mismatch", check: "Check the pair the feed is registered with." },
    608: { cause: "Value out of range", check: "Check which signer served the value." },
    609: { cause: "Scaling out of range", check: "Check the feed's registered decimals." }
};

// The dry-run panel from a DryRun. `outcome` is "verified", "refused" (the
// aggregator would answer `code`) or "unchecked" (nothing could be checked, so
// there is no code: a refusal says the payload is wrong, this says nothing was
// checked).
function dryRun(result) {
    if (result.verified) {
        return {
            outcome: "verified",
            price: grouped(result.price),
            observed: typeof result.timestamp_ms === "number" ? utcTime(result.timestamp_ms) : "—",
            signers: typeof result.signers === "number" ? String(result.signers) : "—"
        };
    }
    if (typeof result.code === "number") {
        var known = REFUSALS[result.code];
        return {
            outcome: "refused",
            code: String(result.code),
            cause: known ? known.cause : "Refused",
            detail: result.error || "",
            check: known ? known.check : ""
        };
    }
    return { outcome: "unchecked", detail: result.error || "no reason given" };
}
