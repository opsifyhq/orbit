// What a run did, as people read it, end to end (#989).
//
// Run from the repository root with a built API, worker and production web app
// (`cargo build --workspace`, `pnpm --filter @orbit/web build`). It needs Docker, Node,
// axe-core and playwright-core with a Chromium (`CHROME=<binary>`), as browser.cjs does:
//
//   node scripts/review/outcomes.cjs
//
// It starts PostgreSQL in a throwaway container, one API and web app as an Owner and one
// as a Viewer, a worker with the scripted Claude Code stand-in of this directory, and a
// GitHub stand-in that answers a write normally, with 401, 403 or 500, or takes it and
// drops the connection. Every page is compared with what reached the stand-in.
//
// Nothing here talks to a real GitHub.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const { mkdtempSync, readFileSync, rmSync } = require("node:fs");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const axe = readFileSync(require.resolve("axe-core/axe.min.js"), "utf8");
const ROLES = {
  owner: { api: "http://127.0.0.1:18306", web: "http://127.0.0.1:13306" },
  viewer: { api: "http://127.0.0.1:18307", web: "http://127.0.0.1:13307" },
};
const children = [];
const home = mkdtempSync(require("node:os").tmpdir() + "/orbit-journey-home-");
process.on("exit", () => rmSync(home, { recursive: true, force: true }));
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
const db = docker("run", "--rm", "-d", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");

// The stand-in. `write` says how it treats the next comments; `comments` is what a person
// would find on the issue afterwards, and `requests` is everything that arrived.
const requests = [];
const comments = [];
let write = "ok";
let failReads = 0;
const github = createServer(async (req, res) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const json = (status, value) => {
    res.writeHead(status, { "Content-Type": "application/json" });
    res.end(JSON.stringify(value));
  };
  requests.push(req.method + " " + req.url);
  const issue = { number: 42, title: "Old intro", state: "open", body: "Fix it", html_url: "https://github.example/42" };
  if (req.method === "GET") {
    if (failReads > 0) {
      failReads -= 1;
      return json(502, { message: "Bad gateway" });
    }
    return /\/issues\/42$/.test(req.url) ? json(200, issue) : json(404, { message: "Not Found" });
  }
  if (write === "401") return json(401, { message: "Bad credentials" });
  if (write === "403") return json(403, { message: "Resource not accessible" });
  if (write === "500") return json(500, { message: "Server Error" });
  comments.push(JSON.parse(Buffer.concat(chunks)).body);
  // The comment exists and the answer never arrives.
  if (write === "lose") return req.socket.destroy();
  json(201, { id: comments.length, html_url: "https://github.example/42#" + comments.length });
});

function start(bin, args, env) {
  const child = spawn(bin, args, {
    stdio: "ignore",
    env: {
      PATH: process.cwd() + "/scripts/review:" + process.env.PATH,
      HOME: home,
      ORBIT_OUTBOUND_ALLOWED_HOSTS: "127.0.0.1",
      ...env,
    },
  });
  children.push(child);
  return child;
}
async function until(test, label, tries = 300) {
  for (let i = 0; i < tries; i++) {
    const value = await test();
    if (value) return value;
    await sleep(200);
  }
  throw Error("Timeout waiting for " + label);
}
async function request(path, body, role = "owner") {
  const r = await fetch(
    ROLES[role].api + "/api/v1/" + path,
    body === undefined ? {} : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) },
  );
  return { status: r.status, body: await r.json().catch(() => null) };
}
async function created(path, body) {
  const r = await request(path, body);
  assert.ok(r.status < 300, path + " HTTP " + r.status + " " + JSON.stringify(r.body));
  return r.body;
}

const COMMENT = "Comment on issue #42 in example/docs";
const comment = (repo = "docs") => ["github_issues_comment", { owner: "example", repo, number: 42, body: "The intro is fixed." }];
const read = ["github_issues_get", { owner: "example", repo: "docs", number: 42 }];
const script = (calls, says = "Finished") =>
  "script=" + Buffer.from(JSON.stringify({ calls, says })).toString("base64url");
const TERMINAL = ["succeeded", "failed", "timed_out", "cancelled"];

async function main() {
  await new Promise((resolve) => github.listen(0, "127.0.0.1", resolve));
  const origin = "http://127.0.0.1:" + github.address().port;
  const port = docker("port", db, "5432").split(":").pop();
  await until(() => {
    try {
      return docker("exec", db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres").includes("accepting");
    } catch {
      return false;
    }
  }, "postgres");
  for (const [role, { api, web }] of Object.entries(ROLES)) {
    start("target/debug/orbit-api", [], {
      ORBIT_HTTP_ADDR: api.slice(7),
      ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
      ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
      ORBIT_DEV_USER_ROLE: role,
      ORBIT_DEV_USER_EMAIL: role + "@example.test",
      ORBIT_EVENTS_DRIVER: "memory",
      ORBIT_SEED_DEMO: "false",
      // Every page load asks for /meta, and the handbook alone is a hundred pages.
      ORBIT_ANON_RATE_LIMIT_PER_MINUTE: "10000",
    });
    // One after the other: the first one migrates.
    await until(() => fetch(api + "/api/v1/agents").then((r) => r.ok).catch(() => false), role + " API");
    start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", web.split(":").pop()], {
      ORBIT_API_INTERNAL_URL: api,
    });
  }
  const { token } = await created("worker-tokens", { name: "outcomes", harnesses: ["claude_code"] });
  const worker = start("target/debug/orbit-worker", [], {
    ORBIT_API_URL: ROLES.owner.api,
    ORBIT_WORKER_TOKEN: token,
    ORBIT_WORKER_HARNESSES: "claude_code",
    ORBIT_WORKER_POLL_MS: "150",
    // One slot, so a run that waits for a person fills the worker.
    ORBIT_WORKER_CONCURRENCY: "1",
  });
  const connection = await created("connections", {
    name: "GitHub fixture",
    connectorSlug: "github",
    credential: "fixture-only",
    config: { baseUrl: origin, allowedRepositories: ["example/docs"] },
  });
  const githubTools = { connector: "github", connectionId: connection.id, capabilities: ["issues.get", "issues.comment"] };
  const agent = async (name, level, connector = githubTools, description = "") => {
    const made = await created("agents", {
      apiVersion: "orbit.io/v1",
      kind: "Agent",
      metadata: { name, description },
      spec: {
        harness: { type: "claude_code", executionMode: "on_demand", config: {} },
        model: { management: "harness" },
        instructions: { system: "Fixture" },
        connectors: [connector],
        triggers: [],
        autonomy: { level, approvalMode: "auto" },
        resources: { timeoutSeconds: 180, maxConcurrentExecutions: 4 },
      },
    });
    await created("agents/" + made.id + "/activate", {});
    return made.id;
  };
  const writer = await agent("Issue writer", 4);
  const asking = await agent("Careful writer", 3);
  const notes = await created("connections", { name: "Practice notes", connectorSlug: "mock", config: {} });
  const PURPOSE = "Practises writing notes, and explains at length what it would have done if the notes were real";
  const noter = await agent("Note taker", 3, { connector: "mock", connectionId: notes.id, capabilities: ["notes.create"] }, PURPOSE);
  for (const { web } of Object.values(ROLES)) {
    await until(() => fetch(web + "/approvals").then((r) => r.ok).catch(() => false), "web");
  }

  const ended = (id) =>
    until(async () => {
      const { body } = await request("executions/" + id);
      return TERMINAL.includes(body.status) ? body : null;
    }, "the end of " + id);
  const begin = async (id, task) => (await created("agents/" + id + "/executions", { task })).id;
  const asked = (id) =>
    until(async () => (await request("approvals?status=pending&executionId=" + id)).body.items[0], "an approval request");
  /** Start a run whose write needs a decision, and approve it. */
  const approved = async (task) => {
    const id = await begin(asking, task);
    await created("approvals/" + (await asked(id)).id + "/approve", {});
    return ended(id);
  };

  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  const open = async (role) => {
    const context = await browser.newContext({ baseURL: ROLES[role].web, viewport: { width: 1280, height: 860 } });
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    return page;
  };
  const owner = await open("owner");
  const viewer = await open("viewer");
  const main = (page) => page.locator("main");
  const sees = (page, text) => main(page).getByText(text).first().waitFor();
  const never = async (page, text) => assert.equal(await main(page).getByText(text).count(), 0, "should not say " + text);
  const row = (page, id) => main(page).locator(`a[href="/executions/${id}"]`).first();
  const NOT_DONE = "An action was not done";
  const NOT_CONFIRMED = "An action is not confirmed";

  /** The page at phone, tablet and desktop width: no sideways scroll, no serious axe finding. */
  const fits = async (path, text) => {
    await owner.goto(path);
    await sees(owner, text);
    for (const width of [320, 390, 768, 1440]) {
      await owner.setViewportSize({ width, height: 860 });
      await sleep(300);
      const label = path + " at " + width;
      const wide = await owner.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      assert.ok(wide <= 0, label + " scrolls sideways by " + wide);
      await owner.evaluate(axe);
      const found = await owner.evaluate(async () =>
        (await window.axe.run({ rules: { "label-content-name-mismatch": { enabled: true } } })).violations
          .filter(({ impact }) => ["serious", "critical"].includes(impact))
          .map(({ id, nodes }) => id + ": " + nodes.map((node) => node.target.join(" ")).join(", ")),
      );
      assert.deepEqual(found, [], label);
    }
  };

  // A comment that was posted while its answer got lost: nobody can say it was not done.
  write = "lose";
  const lost = await ended(await begin(writer, "Correct issue 42 " + script([comment()], "Posted.")));
  assert.deepEqual([lost.actionUnknown, lost.actionNotDone], [true, false]);
  assert.equal(comments.length, 1);
  for (const page of [owner, viewer]) {
    await page.goto("/executions/" + lost.id);
    await sees(page, "Not confirmed: " + COMMENT);
    await sees(page, /may have been applied\. Check the target/);
    await sees(page, "Actions through ORBIT: 1 not confirmed.");
    await sees(page, NOT_CONFIRMED);
    await never(page, /Not done/);
    await never(page, NOT_DONE);
    for (const list of ["/executions", "/"]) {
      await page.goto(list);
      await row(page, lost.id).getByText(NOT_CONFIRMED).waitFor();
    }
  }
  await viewer.goto("/executions/" + lost.id);
  await sees(viewer, NOT_CONFIRMED);
  assert.equal(await viewer.getByRole("button", { name: "Run again" }).count(), 0);
  console.log("PASS a lost answer reads as not confirmed, for an Owner and a Viewer");

  // Run again asks, and does nothing until the answer is yes.
  const runs = async () => (await request("executions?limit=50")).body.items.length;
  await owner.goto("/executions/" + lost.id);
  await sees(owner, "Not confirmed: " + COMMENT);
  await owner.getByRole("button", { name: "Run again" }).click();
  const dialog = owner.getByRole("dialog").or(owner.getByRole("alertdialog"));
  await dialog.getByText("Not confirmed: " + COMMENT).waitFor();
  await dialog.getByRole("button", { name: "Do not run" }).click();
  await dialog.waitFor({ state: "detached" });
  assert.equal(await runs(), 1);
  write = "ok";
  await owner.getByRole("button", { name: "Run again" }).click();
  await dialog.getByRole("button", { name: "Run again" }).click();
  await owner.waitForURL((url) => url.pathname.startsWith("/executions/") && !url.pathname.endsWith(lost.id));
  const again = await ended(owner.url().split("/").pop());
  assert.deepEqual([again.actionUnknown, again.actionNotDone, comments.length], [false, false, 2]);
  await sees(owner, "Actions through ORBIT: 1 applied.");
  await owner.getByRole("button", { name: "Run again" }).click();
  await dialog.getByText("This run already did: " + COMMENT).waitFor();
  await dialog.getByRole("button", { name: "Do not run" }).click();
  console.log("PASS running again names the write and waits for a yes");

  // An approved write, by what became of it.
  for (const [mode, repo, marker, decision, title] of [
    ["500", "docs", NOT_CONFIRMED, "Approved, not confirmed", "Not confirmed: "],
    ["403", "docs", NOT_DONE, "Approved, the write failed", "Not done: "],
    ["ok", "other", NOT_DONE, "Approved, the write failed", "Not done: "],
    ["ok", "docs", null, null, ""],
  ]) {
    write = mode;
    const before = [comments.length, requests.length];
    const run = await approved("Correct issue 42 " + script([comment(repo)]));
    const label = mode + " " + repo;
    assert.deepEqual([run.actionUnknown, run.actionNotDone], [marker === NOT_CONFIRMED, marker === NOT_DONE], label);
    assert.equal(comments.length - before[0], marker ? 0 : 1, label);
    // A repository outside the connection's limit is refused before anything is sent.
    if (repo === "other") assert.equal(requests.length, before[1]);
    await owner.goto("/executions/" + run.id);
    await sees(owner, title + COMMENT.replace("docs", repo));
    if (marker) await sees(owner, marker);
    else {
      await sees(owner, "Actions through ORBIT: 1 applied.");
      await never(owner, /require approval/i);
      await never(owner, NOT_DONE);
    }
    await owner.goto("/approvals");
    const decided = main(owner).locator("li", { has: owner.locator(`a[href="/executions/${run.id}"]`) });
    await decided.getByText(decision ?? /^Approved by/).waitFor();
  }
  console.log("PASS an approved write says what became of it on the run and in Recent decisions");

  // While the runs above are the newest: the Overview shows only a few.
  for (const path of ["/executions/" + lost.id, "/executions", "/"]) await fits(path, NOT_CONFIRMED);
  await fits("/approvals", "Approved, not confirmed");

  // Found again by its ID, by what it was aimed at, and from the search everywhere.
  for (const page of [owner, viewer]) {
    for (const text of [lost.id, "example/docs #42"]) {
      await page.goto("/executions");
      // The unfiltered list already contains this run. Wait for the debounced URL
      // replacement and server result before navigating away via the palette.
      const filtered = page.waitForResponse((response) => {
        const url = new URL(response.url());
        return url.pathname.endsWith("/api/v1/executions") && url.searchParams.get("q") === text;
      });
      await main(page).getByRole("searchbox", { name: "Filter executions by text" }).fill(text);
      const result = await filtered;
      assert.ok(result.ok() && (await result.json()).items.some((run) => run.id === lost.id));
      await page.waitForURL((url) => url.pathname === "/executions" && url.searchParams.get("q") === text);
      await row(page, lost.id).waitFor();
      if (text === lost.id) await until(async () => (await main(page).locator('a[href^="/executions/"]').count()) === 1, "only that run");
    }
    await page.keyboard.press("ControlOrMeta+k");
    await page.getByRole("combobox").fill(lost.id);
    await page.getByRole("option", { name: /Issue writer/ }).waitFor();
    await page.keyboard.press("Enter");
    await page.waitForURL("**/executions/" + lost.id);
    // Its times name a zone, whatever zone the browser is in.
    const zone = await page.evaluate(() =>
      new Intl.DateTimeFormat(undefined, { timeZoneName: "short" }).formatToParts().find((part) => part.type === "timeZoneName").value,
    );
    await sees(page, new RegExp("\\d\\d:\\d\\d:\\d\\d.* " + zone.replace(/[+]/g, "\\+")));
  }
  console.log("PASS a run is found by its ID and its target, and its times name a zone");

  // A refused credential: the run names the connection, and the connection says so too.
  write = "401";
  const refused = await ended(await begin(writer, "Correct issue 42 " + script([comment()])));
  await owner.goto("/executions/" + refused.id);
  await sees(owner, "Not done: " + COMMENT);
  await main(owner).getByRole("link", { name: "GitHub fixture" }).first().click();
  await owner.waitForURL("**/connections/" + connection.id);
  await sees(owner, /401/);
  console.log("PASS a refused credential names its connection, on the run and on the connection");

  // Words are not actions, and a retry that worked leaves nothing open.
  write = "ok";
  const claimed = await ended(await begin(writer, "Correct issue 42 " + script([], "I posted the comment.")));
  await owner.goto("/executions/" + claimed.id);
  await sees(owner, "I posted the comment.");
  await sees(owner, "No outside change was made through ORBIT.");
  failReads = 1;
  const retried = await ended(await begin(writer, "Read issue 42 " + script([read, read])));
  assert.deepEqual([retried.actionUnknown, retried.actionNotDone, failReads], [false, false, 0]);
  await owner.goto("/executions/" + retried.id);
  await sees(owner, "No outside change was made through ORBIT.");
  await never(owner, NOT_DONE);
  await never(owner, NOT_CONFIRMED);
  const silent = await ended(await begin(writer, "Say nothing " + script([], "")));
  await owner.goto("/executions/" + silent.id);
  await sees(owner, "This run ended without an answer.");
  await never(owner, /"text"/);
  console.log("PASS a claim, a retry and an empty answer are shown as what they are");

  // A team whose second step asks: every page says who is waited for, and they link.
  const team = await created("agent-teams", {
    name: "Issue team",
    mode: "pipeline",
    instructions: "Correct the issue",
    steps: [writer, asking].map((agentId) => ({ agentId })),
  });
  await owner.goto("/agent-teams/" + team.id);
  await until(async () => (await main(owner).getByText("Can change data").count()) === 2, "both agents marked");
  const teamRun = (
    await created("agent-teams/" + team.id + "/runs", { harness: "claude_code", task: "Correct issue 42 " + script([comment()]) })
  ).run.id;
  await owner.goto("/agent-teams/runs/" + teamRun);
  const steps = async () => (await request("team-runs/" + teamRun)).body.steps;
  const second = await until(async () => (await steps())[1]?.executionId, "the second step");
  const question = await asked(second);
  // The page asks every 1.5 seconds; the rest is room for a slow machine.
  await main(owner).getByText('Paused: "Careful writer" waits for approval').waitFor({ timeout: 3000 });
  await never(owner, /no step has started yet/);
  for (const page of [owner, viewer]) {
    await page.goto("/agent-teams/runs");
    await main(page).locator("li", { has: page.locator(`a[href="/agent-teams/runs/${teamRun}"]`) }).getByText("Waiting for approval").first().waitFor();
    await page.goto("/agent-teams/runs/" + teamRun);
    await main(page).getByRole("link", { name: "Open the step" }).click();
    await page.waitForURL("**/executions/" + second);
    await main(page).getByRole("link", { name: "Open team run" }).click();
    await page.waitForURL("**/agent-teams/runs/" + teamRun);
  }
  await owner.goto("/approvals");
  await main(owner).getByRole("link", { name: "a team run" }).click();
  await owner.waitForURL("**/agent-teams/runs/" + teamRun);
  console.log("PASS a waiting team run says so, and its step and request link to it and back");

  // That step holds the only slot: now, and only now, the worker is busy.
  const queued = await begin(asking, "Correct issue 42 " + script([comment()]));
  await owner.goto("/executions/" + queued);
  await sees(owner, /1 matching worker is online and busy/);
  await created("approvals/" + question.id + "/approve", {});
  const next = await asked(queued);
  await sees(owner, "Paused: waiting for approval");
  await never(owner, "Waiting for a worker");
  // The run page's question names the action and its target, as the queue's does.
  for (const name of ["Approve", "Reject"]) {
    await main(owner).getByRole("button", { name }).click();
    await dialog.getByText("Comment on issue #42").waitFor();
    await dialog.getByText("Repository: example/docs").waitFor();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await dialog.waitFor({ state: "detached" });
  }

  // Decided with the keyboard only: the note has the focus, and closing gives it back.
  const focused = () => owner.evaluate(() => document.activeElement.tagName + " " + document.activeElement.textContent.trim());
  const tabTo = async (name) => {
    for (let i = 0; i < 80; i++) {
      await owner.keyboard.press("Tab");
      if ((await focused()) === "BUTTON " + name) return;
    }
    throw Error("Tab does not reach " + name);
  };
  await owner.goto("/approvals");
  await sees(owner, "Careful writer");
  await never(owner, /Simulated/);
  for (const name of ["Approve", "Reject"]) {
    await tabTo(name);
    for (const close of ["Escape", "Cancel"]) {
      await owner.keyboard.press("Enter");
      await dialog.waitFor();
      assert.match(await focused(), /^TEXTAREA/, name);
      if (close === "Cancel") await tabTo(close);
      await owner.keyboard.press(close === "Cancel" ? "Enter" : close);
      await dialog.waitFor({ state: "detached" });
      await until(async () => (await focused()) === "BUTTON " + name, "the focus back on " + name + " after " + close, 10);
    }
  }
  await owner.keyboard.press("Enter");
  await owner.keyboard.type("Not this one");
  await tabTo("Reject");
  await owner.keyboard.press("Enter");
  await ended(queued);
  const { body: told } = await request("approvals?status=decided&executionId=" + queued);
  assert.deepEqual([told.items[0].id, told.items[0].status], [next.id, "rejected"]);
  assert.match(JSON.stringify(told.items[0]), /Not this one/);
  console.log("PASS a request is decided with the keyboard only, and its button has the focus again");
  await until(async () => (await request("team-runs/" + teamRun)).body.run.status === "succeeded", "the team run");

  // Start work says what an agent is for, and a request for a stand-in says it is one.
  await owner.goto("/work");
  await main(owner).getByRole("radio", { name: new RegExp("Note taker.*" + PURPOSE) }).click();
  await fits("/work", PURPOSE);
  const noted = await begin(noter, "Write a note " + script([["mock_notes_create", { title: "Hello", body: "Hi" }]]));
  const practice = await asked(noted);
  for (const path of ["/approvals", "/executions/" + noted]) {
    await owner.goto(path);
    await sees(owner, "Simulated, nothing outside ORBIT changes");
  }
  await created("approvals/" + practice.id + "/approve", {});
  assert.equal((await ended(noted)).status, "succeeded");
  console.log("PASS Start work shows what an agent is for, and a simulated request says so");

  // A schedule leads to the run it started; pausing says what goes on.
  write = "ok";
  await created("triggers", { agentId: writer, kind: "schedule", config: { cron: "0 0 1 1 *", task: "Say nothing " + script([], "On time.") } });
  docker("exec", db, "psql", "-U", "postgres", "-c", "UPDATE triggers SET next_run_at = now()");
  const fired = await until(async () => (await request("triggers")).body.items.find((item) => item.lastRunId), "the schedule");
  await ended(fired.lastRunId);
  await owner.goto("/schedules");
  await main(owner).getByText("Succeeded").waitFor();
  await main(owner).getByRole("button", { name: "Pause the schedule of Issue writer" }).click();
  await dialog.getByText(/A run it already started goes on/).waitFor();
  await dialog.getByRole("button", { name: "Pause schedule" }).click();
  await main(owner).getByRole("button", { name: "Resume the schedule of Issue writer" }).waitFor();
  await fits("/schedules", "Last run");
  await main(owner).getByRole("link", { name: /Last run/ }).click();
  await owner.waitForURL("**/executions/" + fired.lastRunId);
  await sees(owner, "On time.");
  console.log("PASS a schedule row opens its last run, and pausing says that a started run goes on");

  // Start work, its answer lost to a reload: the same form again opens the run that exists.
  const total = async () => (await request("executions?limit=1")).body.total;
  const had = await total();
  let sent = 0;
  await owner.goto("/work");
  await owner.route("**/api/v1/agents/*/executions", async (route) => {
    if (route.request().method() !== "POST" || sent++ > 0) return route.continue();
    await route.fetch();
    // The page never hears back; the reload below ends the request.
  });
  const TASK = "Say nothing " + script([], "Done once.");
  await main(owner).getByRole("radio", { name: /Issue writer/ }).click();
  await main(owner).locator("#work-task").fill(TASK);
  await main(owner).getByRole("button", { name: "Start work" }).click();
  await until(async () => (await total()) === had + 1, "the first start");
  await owner.reload();
  await until(async () => (await main(owner).locator("#work-task").inputValue()) === TASK, "the draft");
  await main(owner).getByRole("button", { name: "Start work" }).click();
  await owner.waitForURL("**/executions/*");
  await sees(owner, "Done once.");
  assert.deepEqual([sent, await total()], [2, had + 1]);
  await owner.unroute("**/api/v1/agents/*/executions");
  console.log("PASS one start is one run, also after a reload before the answer");

  // Killed, it says nothing any more: it counts as online for a minute, and is not busy.
  worker.kill("SIGKILL");
  const orphan = await begin(writer, "Correct issue 42 " + script([comment()]));
  await owner.goto("/executions/" + orphan);
  await sees(owner, /1 matching worker was last seen .* ago/);
  await never(owner, /busy/);
  await main(owner).getByRole("link", { name: "Open Workers" }).waitFor();
  console.log("PASS a queued run says busy only while every slot is in use");

  await fits("/agent-teams/" + team.id, "Can change data");
  await fits("/agent-teams/runs/" + teamRun, "Careful writer");
  await fits("/executions/" + orphan, "Waiting for a worker");
  await fits("/nowhere", "This page does not exist");
  await fits("/documentation/guide/start-work", "Choose who does the work");
  console.log("PASS no sideways scroll and no serious axe finding from 320 to 1440 px");

  // Every handbook page on a phone: wide code and tables scroll in their own frame, which a
  // keyboard can reach.
  const slugs = (await request("docs")).body.categories.flatMap(({ pages }) => pages.map(({ slug }) => slug));
  assert.ok(slugs.length > 90, "only " + slugs.length + " handbook pages");
  const wrong = [];
  let frames = 0;
  const reader = async () => {
    const page = await open("viewer");
    for (let slug = slugs.pop(); slug; slug = slugs.pop()) {
      await page.goto("/documentation" + (slug === "index" ? "" : "/" + slug));
      await page.locator("article h1").first().waitFor();
      for (const width of [320, 390]) {
        await page.setViewportSize({ width, height: 860 });
        const seen = await page.evaluate(() => {
          const wide = [...document.querySelectorAll("article pre, article div:has(> table)")].filter((item) => item.scrollWidth > item.clientWidth);
          const stuck = wide.filter((item) => item.tabIndex !== 0 || !["auto", "scroll"].includes(getComputedStyle(item).overflowX));
          return { over: document.documentElement.scrollWidth - innerWidth, wide: wide.length, stuck: stuck.length };
        });
        frames += seen.wide;
        if (seen.over > 0 || seen.stuck) wrong.push([slug, width, seen]);
      }
    }
  };
  await Promise.all([reader(), reader(), reader(), reader()]);
  assert.deepEqual(wrong, []);
  assert.ok(frames > 0, "no handbook page has a wide block");
  console.log("PASS every handbook page fits a phone, and a keyboard reaches what scrolls in it");
  await browser.close();
}
main()
  .then(() => 0)
  .catch((error) => {
    console.error(error);
    return 1;
  })
  .then((code) => {
    for (const child of children) child.kill();
    github.close();
    docker("rm", "-f", db);
    process.exit(code);
  });
