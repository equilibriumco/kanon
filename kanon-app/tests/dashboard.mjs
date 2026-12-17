#!/usr/bin/env node
// The dashboard in a real Logos host, reading through the real kanon_relayer
// module, from a sequencer and a gateway on loopback.
//
// What they serve is the generated block below, which kanon-module's
// `the_dashboards_fixtures_are_what_the_module_answers` writes from the
// aggregator's own code, and fails on when it drifts (KANON_BLESS=1 rewrites
// it): the accounts `submit_price` leaves for five feeds in five states, and a
// gateway body the registered roster signed. So a row that renders here is the
// module decoding what a chain would hold.
//
// Two hosts run it. The builder's logos-standalone-app opens the dashboard as
// its only view. Basecamp, with KANON_IN_BASECAMP=1, is the host Logos ships:
// the packages are installed into its user directory as its package manager
// would, and the first test opens the app from Basecamp's own sidebar.
//
//   nix build .#integration-test -L                    (standalone, hermetic)
//   nix build .#basecamp-test -L                       (Basecamp, hermetic)
//   nix build .#test-framework -o result-mcp && node tests/dashboard.mjs   (against a running app)
import { createServer } from "node:http";
import { writeFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import { dirname, join, resolve } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const root = process.env.LOGOS_QT_MCP || resolve(here, "../result-mcp");
const { test, run } = await import(resolve(root, "test-framework/framework.mjs"));

// BEGIN generated
const chain = {"accounts":{"4BdcjoXkq786TMWcBGGHqcxeLYMZmn17rL4eM9ZyRWNT":{"data":{"actor_states":{"7timEoFDdtDAjQdKWNB5GFAHBAtZy6j1hfu6UKvjoki2":[0,0,0,0,0,0,0,0,184,21,64,0,160,1,0,0]}},"nonce":0},"4XfNdcpHcrY4sV9R6Y2dzBFhN1kqq61AYy3CMqAFnqDd":{"data":{"actor_states":{"k7FaK87WHGVXzkaoHb7CdVPgkKDQhZ29VLDeBVbDfYn":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,26,102,104,60,17,196,121,96,84,7,0,0,0,0,0,0,248,64,62,0,160,1,0,0,82,101,100,83,116,111,110,101,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}},"nonce":0},"7PfLUxkD73EP8JQFMpr9moXbxCnLapZbD82LgsHAZ4Tm":{"data":{"actor_states":{"k7FaK87WHGVXzkaoHb7CdVPgkKDQhZ29VLDeBVbDfYn":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,195,67,123,105,72,228,212,244,98,245,0,0,0,0,0,0,48,2,64,0,160,1,0,0,82,101,100,83,116,111,110,101,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}},"nonce":0},"8kn7FH2kuNJqUuetvJRhR7b96MwpkXve8iQHBpWTEFKA":{"data":{"actor_states":{"k7FaK87WHGVXzkaoHb7CdVPgkKDQhZ29VLDeBVbDfYn":[66,84,67,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,8,96,234,0,0,0,0,0,0,3,0,0,0,26,100,47,14,60,58,245,69,231,172,189,56,176,114,81,179,153,9,20,241,80,80,164,244,179,249,51,140,52,114,220,192,26,135,199,106,20,75,60,156,51,37,167,132,37,241,122,126,72,126,181,102,107,43,253,147,171,176,108,112,3,0]}},"nonce":0},"F984ifpNCdBzpi8UFy9WDV9vnMT8iCCLGHRvbpZSmcSh":{"data":{"actor_states":{"k7FaK87WHGVXzkaoHb7CdVPgkKDQhZ29VLDeBVbDfYn":[83,79,76,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,8,96,234,0,0,0,0,0,0,3,0,0,0,26,100,47,14,60,58,245,69,231,172,189,56,176,114,81,179,153,9,20,241,80,80,164,244,179,249,51,140,52,114,220,192,26,135,199,106,20,75,60,156,51,37,167,132,37,241,122,126,72,126,181,102,107,43,253,147,171,176,108,112,3,0]}},"nonce":0},"J8xjScB6Pc4DaaxjndsPL3EVTkTuAjxRuLZ6tCNo9W6B":{"data":{"actor_states":{"k7FaK87WHGVXzkaoHb7CdVPgkKDQhZ29VLDeBVbDfYn":[69,84,72,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,2,8,96,234,0,0,0,0,0,0,3,0,0,0,26,100,47,14,60,58,245,69,231,172,189,56,176,114,81,179,153,9,20,241,80,80,164,244,179,249,51,140,52,114,220,192,26,135,199,106,20,75,60,156,51,37,167,132,37,241,122,126,72,126,181,102,107,43,253,147,171,176,108,112,3,0]}},"nonce":0}},"empty":{"data":{"actor_states":{}},"nonce":0},"gateway_body":{"BTC":[{"dataFeedId":"BTC","dataPackageId":"BTC","dataPoints":[{"dataFeedId":"BTC","value":62818.95637347}],"dataServiceId":"redstone-primary-prod","isSignatureValid":true,"signature":"ZxybXNZ4+S/fBylRp2zfuYEwxFRC+99CGWU+WLO50sR8Q/NNFLUeEZnhxYbQPzqU9gW/YQez3QIzbQu/Vf1lXAE=","signerAddress":"0x1a642f0e3c3af545e7acbd38b07251b3990914f1","timestampMilliseconds":1786710593000},{"dataFeedId":"BTC","dataPackageId":"BTC","dataPoints":[{"dataFeedId":"BTC","value":62818.95637347}],"dataServiceId":"redstone-primary-prod","isSignatureValid":true,"signature":"YMIIOEK5DXUEoxtUaEVWh/CbD2BU6icPOo94YYNMWuo9hr0eoetuH98J+sBcQf2BeLvg7CV59Ra4D8vGAbQ+fQA=","signerAddress":"0x5050a4f4b3f9338c3472dcc01a87c76a144b3c9c","timestampMilliseconds":1786710593000},{"dataFeedId":"BTC","dataPackageId":"BTC","dataPoints":[{"dataFeedId":"BTC","value":62818.95637347}],"dataServiceId":"redstone-primary-prod","isSignatureValid":true,"signature":"6zHqIfRYEh0EkHwL3h4hLQHpksHVAYotqx+boYVK0k5v6f4eyi5siYd6HKcYU6kJekjf3LZ4t8ns+PFIArbEFgA=","signerAddress":"0x3325a78425f17a7e487eb5666b2bfd93abb06c70","timestampMilliseconds":1786710593000}]},"program_id":"0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b"};
// END generated

// LEZ's default account: what the sequencer answers for an address nothing
// wrote. Generated with the chain, because its serialisation is LEZ's.
const EMPTY = chain.empty;

function listen(handler) {
  return new Promise((ok) => {
    const server = createServer(handler);
    server.listen(0, "127.0.0.1", () => ok(`http://127.0.0.1:${server.address().port}`));
  });
}

const sequencer = await listen((req, res) => {
  let body = "";
  req.on("data", (chunk) => (body += chunk));
  req.on("end", () => {
    const request = JSON.parse(body);
    // A selector names the account and the program whose shard is wanted; the
    // whole account comes back and the module reads the shard it selected.
    const result = request.method === "getAccountView"
      ? chain.accounts[request.params[0].account_id] || EMPTY
      : null;
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ jsonrpc: "2.0", id: request.id, result }));
  });
});

const gateway = await listen((req, res) => {
  res.writeHead(200, { "Content-Type": "application/json" });
  res.end(JSON.stringify(chain.gateway_body));
});

// A port nothing listens on: a sequencer that is down.
const closed = await new Promise((ok) => {
  const server = createServer();
  server.listen(0, "127.0.0.1", () => {
    const port = server.address().port;
    server.close(() => ok(`http://127.0.0.1:${port}`));
  });
});

// The module reads only from the sequencer and gateways the operator's relayer
// configuration names (logos-co/audit-reports#432, K-06), from the file
// KANON_RELAYER_CONFIG names. Set before the app starts, so the module's
// process inherits it, and rewritten when a test points the app elsewhere:
// the module reads it on every call.
process.env.KANON_RELAYER_CONFIG = join(mkdtempSync(join(tmpdir(), "kanon-ui-")), "relayer.toml");
function operator(sequencerUrl) {
  writeFileSync(process.env.KANON_RELAYER_CONFIG, `[data_service]
name = "redstone-primary-prod"
gateways = ["${gateway}"]

[chain]
sequencer_url = "${sequencerUrl}"
program_id = "${chain.program_id}"

[triggers]
heartbeat_ms = 60000
deviation_bps = 50

[[feed]]
id = "BTC"
`);
}
operator(sequencer);

// Every text is on screen. `expectTexts` also finds items that exist and are
// hidden -- the dry run's three verdict notices are all always there, two of
// them invisible -- so a check made with it passes whatever the verdict. An
// item's `visible` is its effective visibility, so a hidden parent (or a page
// further down the stack) counts as hidden here.
async function expectShown(app, texts) {
  const missing = [];
  for (const text of texts) {
    const found = await app.findByProperty("text", text);
    let shown = false;
    for (const match of found.matches || []) {
      const props = await app.getProperties(match.id);
      const visible = (props.properties || []).find((p) => p.name === "visible");
      if (visible && visible.value === true) {
        shown = true;
        break;
      }
    }
    if (!shown) missing.push(text);
  }
  if (missing.length > 0) throw new Error(`Not on screen: ${JSON.stringify(missing)}`);
}

async function objectNamed(app, name) {
  const found = await app.findByProperty("objectName", name);
  if (!found.matches || found.matches.length === 0)
    throw new Error(`no object named ${name}`);
  return found.matches[0].id;
}

// Clicks the first visible object whose `property` is `value`. By object name
// for the dashboard's own controls, so a Basecamp control that shares a label
// ("Back", "Connection") cannot take the click, and visible so a page further
// down the stack cannot either.
//
// `only` requires exactly one visible match, for the one control that is not
// ours and so has no object name: Basecamp's sidebar tile, found by its text.
async function press(app, value, property = "objectName", { only = false } = {}) {
  const found = await app.findByProperty(property, value);
  if (only) {
    const visible = [];
    for (const match of found.matches || []) {
      const props = await app.getProperties(match.id);
      if ((props.properties || []).some((p) => p.name === "visible" && p.value === true))
        visible.push(match);
    }
    if (visible.length !== 1)
      throw new Error(`${visible.length} visible objects with ${property} ${JSON.stringify(value)}, not exactly one`);
  }
  for (const match of found.matches || []) {
    const props = await app.getProperties(match.id);
    const visible = (props.properties || []).find((p) => p.name === "visible");
    if (visible && visible.value === true) {
      const res = await app.inspector.send("click", { objectId: match.id });
      if (res.error) throw new Error(`clicking ${value}: ${res.error}`);
      return;
    }
  }
  throw new Error(`nothing visible with ${property} ${JSON.stringify(value)}`);
}

async function type(app, name, text) {
  const id = await objectNamed(app, name);
  const res = await app.inspector.send("setProperty", { objectId: id, property: "text", value: text });
  if (res.error) throw new Error(`setting ${name}: ${res.error}`);
}

async function connect(app, url) {
  await press(app, "connectionButton");
  await app.waitFor(async () => expectShown(app, ["Save and read"]), { timeout: 5000, description: "Connection" });
  await type(app, "sequencerField", url);
  await type(app, "programField", chain.program_id);
  await press(app, "saveButton");
}

test("the overview opens on the feeds", async (app) => {
  if (process.env.KANON_IN_BASECAMP === "1") {
    // The sidebar tile is the app's display name, from its metadata.json. Its
    // launcher list fills asynchronously, so the tile is waited for, not assumed.
    await app.waitFor(async () => press(app, "Kanon Feeds", "text", { only: true }),
      { timeout: 30000, interval: 1000, description: "Kanon Feeds in Basecamp's sidebar" });
  }
  await app.waitFor(
    async () => expectShown(app, ["Feeds", "Kanon · RedStone on LEZ", "Chain clock", "Need attention", "Pull dry run"]),
    { timeout: 20000, interval: 500, description: "the overview" },
  );
});

test("each feed reads as the state the chain holds it in", async (app) => {
  await connect(app, sequencer);
  await app.waitFor(
    async () => expectShown(app, [
      // BTC at its eight decimals, the number that was signed, not the stored
      // Q64.64 value's 62818.956373469999999999.
      "62,818.95637347",
      "1,876.376858",
      "Fresh", "Stale", "Unpublished", "Unregistered",
      "12:29:55 UTC",
    ]),
    { timeout: 30000, interval: 500, description: "five feeds read from the fixture chain" },
  );
});

test("a feed's detail shows its registration and its signers", async (app) => {
  await press(app, "feed-BTC");
  await app.waitFor(
    async () => expectShown(app, ["Feeds / BTC", "Published price", "Registration", "Q64.64 1158805211198926588953539"]),
    { timeout: 5000, description: "BTC's detail" },
  );
  // The registration's own address, which the chain served it from: an account
  // the module derived wrongly would be one the fixture chain does not hold.
  const account = await app.getProperties(await objectNamed(app, "feedAccount"));
  const shown = (account.properties || []).find((p) => p.name === "text");
  if (!shown || !chain.accounts[shown.value])
    throw new Error(`the feed account shown, ${JSON.stringify(shown && shown.value)}, is not one the chain holds`);
  await press(app, "backButton");
});

test("a dry run of a payload the roster signed would verify", async (app) => {
  await press(app, "dryRunButton");
  await app.waitFor(async () => expectShown(app, ["Run dry run"]), { timeout: 5000, description: "the dry run page" });
  await type(app, "gatewayField", gateway);
  await press(app, "runDryRunButton");
  await app.waitFor(async () => expectShown(app, ["Would verify"]), { timeout: 20000, description: "the verdict" });
  await press(app, "backButton");
});

test("a sequencer that is down is said so, and no price is shown", async (app) => {
  // The operator's sequencer is the one that is down: an unconfigured one
  // would be refused before anything is sent, which is not this test.
  operator(closed);
  await connect(app, closed);
  await app.waitFor(
    async () => expectShown(app, ["The sequencer is not answering", "Unavailable"]),
    { timeout: 30000, interval: 500, description: "the unreachable notice" },
  );
  const stale = await app.findByProperty("text", "62,818.95637347");
  if (stale.matches && stale.matches.length > 0)
    throw new Error("a price from the earlier chain is still on screen");
});

run();
