// Claim recovery and release with a GitLab work source, in the browser (#699, #700).
//
// Run from the repository root with a built API (`target/debug/orbit-api`) and a
// production build of the web app:
//
//   CHROME=<chrome-headless-shell> NODE_PATH=<dir with playwright-core>/node_modules \
//     [SHOTS=<dir>] node scripts/review/gitlab-claims.cjs
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher, the
// web app and a counting GitLab stand-in. Every claim state on screen comes from a poll.
// The one write to the database stores a team as a release before #699 would have: with
// an enabled work source that names a board.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18299";
const web = "http://127.0.0.1:13299";
const PROJECT = "sample/platform/docs";
const children = [];
// Every process gets an empty home. A worker whose home holds a code-host login
// (a netrc, an SSH key, a CLI login) takes no work under a completion policy (#703).
const home = require("node:fs").mkdtempSync(require("node:os").tmpdir() + "/orbit-journey-home-");
process.on("exit", () => require("node:fs").rmSync(home, { recursive: true, force: true }));
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
const db = docker("run", "--rm", "-d", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");

// The stand-in: one project with issues, served under /api/v4.
const issues = new Map();
const lose = new Set(); // apply the next label write to these issues, then answer 502
const refuse = new Set(); // answer label writes to these issues with 403, unapplied
const log = { listings: 0, boardListings: 0, reads: 0, writes: [] };
const sql = (query) => docker("exec", db, "psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", query);
const json = (res, status, value) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(value));
};
const record = (iid) => ({
  id: 7000 + iid,
  iid,
  // The project's stable id: what an owner of the issue is recorded under (#700).
  project_id: 77,
  title: "Fixture issue " + iid,
  state: "opened",
  labels: issues.get(iid),
  web_url: "https://gitlab.example.test/" + PROJECT + "/-/issues/" + iid,
  references: { full: PROJECT + "#" + iid },
});
const gitlab = createServer((req, res) => {
  let body = "";
  req.on("data", (chunk) => (body += chunk));
  req.on("end", () => {
    const [path, query = ""] = req.url.split("?");
    // The nested project path must arrive as one encoded segment.
    const base = "/api/v4/projects/" + encodeURIComponent(PROJECT) + "/issues";
    if (req.method === "GET" && path === base) {
      const label = new URLSearchParams(query).get("labels");
      if (label === "board-ready") log.boardListings++;
      else log.listings++;
      assert.match(query, /state=opened/);
      assert.ok(label === "ready" || label === "board-ready", query);
      return json(res, 200, [...issues.keys()].filter((iid) => issues.get(iid).includes(label)).map(record));
    }
    const iid = Number(path.startsWith(base + "/") ? path.slice(base.length + 1) : NaN);
    if (!issues.has(iid)) return json(res, 404, { message: "404 Not found" });
    if (req.method === "GET") {
      log.reads++;
      return json(res, 200, record(iid));
    }
    if (req.method === "PUT") {
      const change = JSON.parse(body);
      const list = (value) => (value ? value.split(",") : []);
      const [add, remove] = [list(change.add_labels), list(change.remove_labels)];
      if (refuse.has(iid)) return json(res, 403, { message: "403 Forbidden" });
      issues.set(iid, [...issues.get(iid).filter((label) => !remove.includes(label) && !add.includes(label)), ...add]);
      log.writes.push({ iid, add: change.add_labels ?? "", remove: change.remove_labels ?? "" });
      if (lose.delete(iid)) return json(res, 502, { message: "bad gateway" });
      return json(res, 200, record(iid));
    }
    json(res, 404, { message: "404 Not found" });
  });
});

function start(bin, args, env) {
  const child = spawn(bin, args, {
    stdio: "ignore",
    env: { PATH: process.env.PATH, HOME: home, ORBIT_OUTBOUND_ALLOWED_HOSTS: "127.0.0.1", ...env },
  });
  children.push(child);
  return child;
}
async function until(test, label, tries = 150) {
  for (let i = 0; i < tries; i++) {
    if (await test()) return;
    await sleep(200);
  }
  throw Error("Timeout waiting for " + label);
}
async function request(path, body, method) {
  const r = await fetch(
    api + "/api/v1/" + path,
    body === undefined
      ? {}
      : { method: method ?? "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) },
  );
  return { status: r.status, body: await r.json().catch(() => null) };
}
async function created(path, body) {
  const r = await request(path, body);
  assert.ok(r.status < 300, path + " HTTP " + r.status + " " + JSON.stringify(r.body));
  return r.body;
}

async function main() {
  await new Promise((resolve) => gitlab.listen(0, "127.0.0.1", resolve));
  const port = docker("port", db, "5432").split(":").pop();
  await until(() => {
    try {
      return docker("exec", db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres").includes("accepting");
    } catch {
      return false;
    }
  }, "postgres");
  start("target/debug/orbit-api", [], {
    ORBIT_HTTP_ADDR: api.slice(7),
    ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
    ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
    ORBIT_EVENTS_DRIVER: "memory",
    ORBIT_SEED_DEMO: "false",
  });
  await until(() => fetch(api + "/api/v1/agents").then((r) => r.ok).catch(() => false), "API");

  const connection = await created("connections", {
    name: "GitLab fixture",
    connectorSlug: "gitlab",
    credential: "fixture-only",
    config: { baseUrl: "http://127.0.0.1:" + gitlab.address().port + "/api/v4", allowedProjects: [PROJECT] },
  });
  const agent = await created("agents", {
    apiVersion: "orbit.io/v1",
    kind: "Agent",
    metadata: { name: "GitLab claims" },
    spec: {
      harness: { type: "mock", executionMode: "on_demand", config: {} },
      model: { management: "harness" },
      instructions: { system: "Fixture" },
      connectors: [],
      triggers: [],
      autonomy: { level: 1 },
      resources: { timeoutSeconds: 60, maxConcurrentExecutions: 1 },
    },
  });
  const source = (extra) => ({
    provider: "gitlab",
    enabled: true,
    connectionId: connection.id,
    project: PROJECT,
    labels: ["ready"],
    maxItems: 5,
    pollSeconds: 5,
    ...extra,
  });
  const team = (extra) => ({
    name: "GitLab queue",
    mode: "pipeline",
    instructions: "Fixture",
    steps: [{ agentId: agent.id }],
    workSource: source(extra),
  });

  // A board selection is refused before anything is polled.
  const refused = await request("agent-teams", team({ boardId: 3 }));
  assert.equal(refused.status, 422, JSON.stringify(refused.body));
  assert.ok(refused.body.error.details.some((detail) => detail.path === "workSource.boardId"));
  assert.equal(log.listings, 0);
  console.log("board selection refused, 0 requests");

  // Issue 1 is claimed cleanly. Issues 2 and 3 are claimed at the source, but the
  // answer is lost.
  issues.set(1, ["ready", "docs"]);
  issues.set(2, ["ready", "docs"]);
  issues.set(3, ["ready"]);
  lose.add(2).add(3);
  const { id } = await created("agent-teams", team({}));
  const queue = async () => (await request("agent-teams/" + id + "/queue")).body.items ?? [];
  const state = async () =>
    Object.fromEntries((await queue()).map((item) => [item.externalKey.split("#")[1], item.claimState]));
  await until(async () => Object.keys(await state()).length === 3, "first poll");
  assert.deepEqual(await state(), { 1: "claimed", 2: "claiming", 3: "claiming" });
  assert.deepEqual(
    log.writes.map((write) => [write.iid, write.add, write.remove]),
    [1, 2, 3].map((iid) => [iid, "agent-in-progress", "ready"]),
  );
  for (const iid of [1, 2, 3]) assert.ok(!issues.get(iid).includes("ready"));
  assert.deepEqual(issues.get(1), ["docs", "agent-in-progress"]);
  const item = async (iid) => (await queue()).find((entry) => entry.externalKey === PROJECT + "#" + iid);
  // Nothing may start on an unconfirmed claim.
  const early = await request("agent-teams/" + id + "/queue/" + (await item(2)).id + "/run", {});
  assert.equal(early.status, 409, JSON.stringify(early.body));
  console.log("first poll: 3 label writes, issue 1 claimed, 2 and 3 not confirmed, start refused (409)");

  start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13299"], {
    ORBIT_API_INTERNAL_URL: api,
  });
  await until(() => fetch(web + "/agent-teams").then((r) => r.ok).catch(() => false), "web");
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  const open = async (width) => {
    const page = await browser.newPage({ viewport: { width, height: 900 } });
    page.setDefaultTimeout(9000);
    await page.goto(web + "/agent-teams/" + id);
    await page.getByRole("tab", { name: /Queue/ }).click();
    await page.getByText(PROJECT + "#2").first().waitFor();
    return page;
  };
  const shot = async (page, name) => {
    // No sideways scrolling at either width.
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert.ok(overflow <= 1, name + ": the page is " + overflow + "px wider than the window");
    if (!process.env.SHOTS) return;
    // The viewport, with the queue rows in the middle and any menu fully open. A full
    // page capture would draw the fixed navigation bar across the rows at 360px.
    const row = page.getByText(PROJECT + "#2").first();
    if (!(await page.getByRole("menu").count()) && (await row.count())) {
      await row.evaluate((element) => element.scrollIntoView({ block: "center" }));
    }
    await sleep(350);
    await page.screenshot({ path: process.env.SHOTS + "/" + name + ".png" });
  };
  try {
    // Waiting: the row says the claim is not confirmed and when it is checked next.
    for (const width of [1280, 360]) {
      const page = await open(width);
      await page.getByText("Cannot start yet: the claim at the work source is not confirmed").first().waitFor();
      await page.getByText(/Next check/).first().waitFor();
      await shot(page, width + "-waiting");
      await page.close();
    }
    console.log("waiting state shown at 1280 and 360");

    // Someone removes the claim label from both issues at the source. The source no
    // longer says whose they are, so the next check leaves the decision to a person.
    for (const iid of [2, 3]) issues.set(iid, issues.get(iid).filter((label) => label !== "agent-in-progress"));
    const writes = log.writes.length;
    await until(async () => (await state())[2] === "ambiguous" && (await state())[3] === "ambiguous", "the due check", 600);
    assert.equal(log.writes.length, writes, "nothing is written on a guess");
    console.log("after the due check: both need a decision, 0 further writes, " + log.reads + " issue reads");

    // Desktop: confirm the claim of issue 2 by hand.
    let page = await open(1280);
    await page.getByText("Cannot start: the claim at the work source needs your decision").first().waitFor();
    await shot(page, "1280-decision");
    await page.getByRole("button", { name: "More actions for " + PROJECT + "#2" }).click();
    await page.getByRole("menuitem", { name: "Confirm claim" }).waitFor();
    await shot(page, "1280-menu");
    await page.getByRole("menuitem", { name: "Confirm claim" }).click();
    await until(async () => (await state())[2] === "claimed", "confirmation");
    await page.close();
    console.log("1280: claim of issue 2 confirmed by the operator");

    // 360px: the ready label is put back on issue 3, and the operator asks for a check.
    issues.set(3, ["ready"]);
    page = await open(360);
    await page.getByText("Cannot start: the claim at the work source needs your decision").first().waitFor();
    await shot(page, "360-decision");
    await page.getByRole("button", { name: "More actions for " + PROJECT + "#3" }).click();
    await page.getByRole("menuitem", { name: "Check again" }).waitFor();
    await shot(page, "360-menu");
    await page.getByRole("menuitem", { name: "Check again" }).click();
    await until(async () => (await state())[3] === "claimed", "the recheck", 300);
    await page.reload();
    await page.getByRole("tab", { name: /Queue/ }).click();
    await page.getByText(PROJECT + "#3").first().waitFor();
    await shot(page, "360-claimed");
    await page.close();
    assert.deepEqual(issues.get(3), ["agent-in-progress"]);
    assert.deepEqual(log.writes.map((write) => write.iid), [1, 2, 3, 3]);
    console.log("360: issue 3 checked again and claimed, one more label write");

    // Confirmed claims can start; nothing started before.
    const run = await request("agent-teams/" + id + "/queue/" + (await item(2)).id + "/run", {});
    assert.ok(run.status < 300, JSON.stringify(run.body));
    assert.deepEqual(await state(), { 1: "claimed", 2: "claimed", 3: "claimed" });
    console.log("label writes per issue: " + JSON.stringify(log.writes.map((write) => write.iid)) + ", listings: " + log.listings);

    // #700: cancelling an item that never ran gives its claim up at the source. The
    // request names the claim label and nothing else. When the source refuses, the
    // label stays and the queue says why, at both widths.
    const cancel = async (iid) => request("agent-teams/" + id + "/queue/" + (await item(iid)).id + "/cancel", {});
    const released = await cancel(1);
    assert.equal(released.body.releaseState, "released", JSON.stringify(released.body));
    assert.deepEqual(issues.get(1), ["docs"]);
    assert.deepEqual(log.writes.at(-1), { iid: 1, add: "", remove: "agent-in-progress" });
    refuse.add(3);
    const applied = log.writes.length;
    const kept = await cancel(3);
    assert.equal(kept.body.status, "cancelled", JSON.stringify(kept.body));
    assert.equal(kept.body.releaseState, "kept", JSON.stringify(kept.body));
    assert.deepEqual(issues.get(3), ["agent-in-progress"]);
    assert.equal(log.writes.length, applied);
    for (const width of [1280, 360]) {
      const view = await open(width);
      await view
        .getByText(/The label agent-in-progress stays on the issue: the source refused to remove the label/)
        .first()
        .waitFor();
      await shot(view, width + "-label-kept");
      await view.close();
    }
    console.log("cancelled items: issue 1 released with one request for one label, issue 3 kept with its reason on screen");

    // A team stored with a board, as a release before #699 accepted it. It is not
    // polled, the team page says why, and the form lets its owner remove the board.
    issues.set(4, ["board-ready"]);
    const stale = await created("agent-teams", {
      ...team({ boardId: 3, labels: ["board-ready"], enabled: false }),
      name: "Board team",
    });
    sql("UPDATE agent_teams SET definition = jsonb_set(definition, '{workSource,enabled}', 'true') WHERE id = '" + stale.id + "'");
    const stored = async () => (await request("agent-teams/" + stale.id)).body;
    await until(async () => /not polled/.test((await stored()).lastPollError ?? ""), "the refused poll", 300);
    assert.equal(log.boardListings, 0, "a source with a board is never listed");
    for (const width of [1280, 360]) {
      const view = await browser.newPage({ viewport: { width, height: 900 } });
      view.setDefaultTimeout(9000);
      await view.goto(web + "/agent-teams/" + stale.id);
      await view.getByText(/boardId is not supported/).first().waitFor();
      await shot(view, width + "-board-not-polled");
      await view.goto(web + "/agent-teams/" + stale.id + "/edit#repository");
      const remove = view.getByRole("button", { name: "Remove board" });
      await remove.waitFor();
      await remove.scrollIntoViewIfNeeded();
      await shot(view, width + "-board-form");
      if (width === 360) {
        await remove.click();
        await remove.waitFor({ state: "detached" });
        await view.locator("button:visible", { hasText: "Save changes" }).first().click();
        await until(async () => (await stored()).definition.workSource.boardId == null, "the saved form");
      }
      await view.close();
    }
    assert.equal((await stored()).definition.workSource.enabled, true);
    await until(async () => issues.get(4).includes("agent-in-progress"), "the first poll without a board", 300);
    assert.ok(log.boardListings >= 1);
    console.log("stored board: 0 requests and a visible reason; removed in the form at 360, then issue 4 claimed");
  } finally {
    await browser.close();
  }
}

main()
  .then(() => console.log("GitLab claim journey passed"))
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    for (const child of children.reverse()) child.kill();
    gitlab.close();
    docker("stop", "-t", "1", db);
  });
