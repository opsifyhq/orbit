// A GitLab issue is brought up to date by its own operations, in the browser (#701).
//
// Run from the repository root with a built API and worker (`target/debug/orbit-api`,
// `target/debug/orbit-worker`) and a production build of the web app:
//
//   CHROME=<chrome-headless-shell> NODE_PATH=<dir with playwright-core>/node_modules \
//     [SHOTS=<dir>] node scripts/review/gitlab-sync.cjs
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher, a
// worker with the mock harness, the web app and a GitLab stand-in that counts every
// request. A policy run ends while the stand-in refuses label updates; PostgreSQL is
// restarted; a person adds a label; the operator repairs the issue from the run page.
//
// Only the label operation is shown. No GitLab result is a verified completion yet,
// so the product plans no completion note for GitLab; the note is covered by the API
// tests. Nothing here talks to a real GitLab.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18301";
const web = "http://127.0.0.1:13301";
const PROJECT = "sample/platform/docs";
const PROJECT_ID = 4711;
const children = [];
// Every process gets an empty home. A worker whose home holds a code-host login
// (a netrc, an SSH key, a CLI login) takes no work under a completion policy (#703).
const home = require("node:fs").mkdtempSync(require("node:os").tmpdir() + "/orbit-journey-home-");
process.on("exit", () => require("node:fs").rmSync(home, { recursive: true, force: true }));
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
let db = null;

// The stand-in: one project with issues, served under /api/v4.
const issues = new Map();
const log = { applied: [], refused: 0, notes: 0, accountReads: 0, other: [] };
let refuseLabels = true;
const json = (res, status, value) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(value));
};
const record = (iid) => ({
  id: 7000 + iid,
  iid,
  project_id: PROJECT_ID,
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
    const [asked, query = ""] = req.url.split("?");
    // Issue operations of a bound run address the project by its id (#701).
    const numbered = "/api/v4/projects/" + PROJECT_ID + "/issues";
    const path = asked.startsWith(numbered)
      ? "/api/v4/projects/" + encodeURIComponent(PROJECT) + "/issues" + asked.slice(numbered.length)
      : asked;
    if (req.method === "GET" && path === "/api/v4/user") {
      log.accountReads++;
      return json(res, 200, { id: 51 });
    }
    const project = "/api/v4/projects/" + encodeURIComponent(PROJECT);
    if (req.method === "GET" && path === project)
      return json(res, 200, { id: PROJECT_ID, path_with_namespace: PROJECT });
    const base = project + "/issues";
    if (req.method === "GET" && path === base) {
      const label = new URLSearchParams(query).get("labels");
      return json(res, 200, [...issues.keys()].filter((iid) => issues.get(iid).includes(label)).map(record));
    }
    const match = path.startsWith(base + "/") ? path.slice(base.length + 1).split("/") : [];
    const iid = Number(match[0]);
    if (issues.has(iid) && match[1] === "notes") {
      if (req.method === "POST") log.notes++;
      return json(res, req.method === "POST" ? 201 : 200, req.method === "POST" ? { id: 1 } : []);
    }
    if (issues.has(iid) && match.length === 1 && req.method === "GET") return json(res, 200, record(iid));
    if (issues.has(iid) && match.length === 1 && req.method === "PUT") {
      const change = JSON.parse(body);
      // The claim is written when the issue is picked up. Outcome labels are refused
      // until the operator's access is restored.
      const outcome = (change.add_labels ?? "").includes("agent-failed");
      // By the project's id, as the run's binding names it.
      if (outcome) assert.equal(asked, numbered + "/1");
      if (outcome && refuseLabels) {
        log.refused++;
        return json(res, 403, { message: "403 Forbidden" });
      }
      const list = (value) => (value ? value.split(",") : []);
      const [add, remove] = [list(change.add_labels), list(change.remove_labels)];
      issues.set(iid, [...issues.get(iid).filter((label) => !remove.includes(label) && !add.includes(label)), ...add]);
      if (outcome) log.applied.push({ iid, add: change.add_labels ?? "", remove: change.remove_labels ?? "" });
      return json(res, 200, record(iid));
    }
    if (req.method !== "GET") log.other.push(req.method + " " + path);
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
// A port that stays the same when the container is restarted.
const freePort = () =>
  new Promise((resolve) => {
    const probe = createServer();
    probe.listen(0, "127.0.0.1", () => {
      const { port } = probe.address();
      probe.close(() => resolve(port));
    });
  });
const postgresReady = () => {
  try {
    return docker("exec", db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres").includes("accepting");
  } catch {
    return false;
  }
};

async function main() {
  await new Promise((resolve) => gitlab.listen(0, "127.0.0.1", resolve));
  const port = await freePort();
  db = docker("run", "-d", "-p", "127.0.0.1:" + port + ":5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");
  await until(postgresReady, "postgres");
  start("target/debug/orbit-api", [], {
    ORBIT_HTTP_ADDR: api.slice(7),
    ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
    ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
    ORBIT_EVENTS_DRIVER: "memory",
    ORBIT_SEED_DEMO: "false",
  });
  await until(() => fetch(api + "/api/v1/agents").then((r) => r.ok).catch(() => false), "API");
  const { token } = await created("worker-tokens", { name: "gitlab-sync", harnesses: ["mock"] });
  start("target/debug/orbit-worker", [], {
    ORBIT_API_URL: api,
    ORBIT_WORKER_TOKEN: token,
    ORBIT_WORKER_HARNESSES: "mock",
    ORBIT_WORKER_POLL_MS: "150",
  });

  const connection = await created("connections", {
    name: "GitLab fixture",
    connectorSlug: "gitlab",
    credential: "fixture-only",
    config: { baseUrl: "http://127.0.0.1:" + gitlab.address().port + "/api/v4", allowedProjects: [PROJECT] },
  });
  const agent = await created("agents", {
    apiVersion: "orbit.io/v1",
    kind: "Agent",
    metadata: { name: "GitLab sync" },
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
  issues.set(1, ["ready", "keep"]);
  const { id } = await created("agent-teams", {
    name: "GitLab issue sync",
    mode: "pipeline",
    instructions: "Fixture",
    steps: [{ agentId: agent.id }],
    workSource: {
      provider: "gitlab",
      enabled: true,
      connectionId: connection.id,
      project: PROJECT,
      labels: ["ready"],
      maxItems: 5,
      pollSeconds: 5,
      completionPolicy: {
        version: "v1",
        goal: { kind: "tested_pull_request", baseBranch: "main", headPrefix: "orbit/", requiredChecks: ["unit"] },
      },
    },
  });
  const queue = async () => (await request("agent-teams/" + id + "/queue")).body.items ?? [];
  const item = async () => (await queue()).find((entry) => entry.externalKey === PROJECT + "#1");
  await until(async () => (await item())?.claimState === "claimed", "the claim");
  const started = await request("agent-teams/" + id + "/queue/" + (await item()).id + "/run", {});
  assert.ok(started.status < 300, JSON.stringify(started.body));
  const run = started.body.run.id;
  const detail = async () => (await request("team-runs/" + run)).body.run;
  const operations = async () => (await request("team-runs/" + run + "/issue-sync")).body ?? [];
  const labels = async () => (await operations()).find((entry) => entry.operation === "labels");

  // The run ends. The decision is stored and the item closes on it, although the
  // issue cannot be labelled: the labels are an operation of their own.
  await until(async () => (await detail()).delivery?.result === "unverified", "the delivery result", 300);
  await until(async () => (await item()).status === "failed", "the closed item");
  await until(async () => (await labels())?.state === "pending", "the pending label operation");
  const before = await detail();
  let operation = await labels();
  assert.equal(operation.reason, "GitLab answered 403 to the label update.");
  assert.equal(operation.outcome, "failed");
  assert.deepEqual([operation.repository, operation.issue], [PROJECT, 1]);
  assert.ok(operation.nextAttemptAt, "a retry is scheduled");
  assert.equal((await operations()).length, 1, "no completion note for a result that is not a completion");
  assert.deepEqual(issues.get(1), ["keep", "agent-in-progress"]);
  assert.equal((await item()).syncState, "pending");
  console.log(
    "run ended: delivery " + before.delivery.result + ", item closed, label update refused (" +
      log.refused + " request), operation pending with a retry scheduled",
  );

  start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13301"], {
    ORBIT_API_INTERNAL_URL: api,
  });
  await until(() => fetch(web + "/agent-teams").then((r) => r.ok).catch(() => false), "web");
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  const shot = async (page, name) => {
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert.ok(overflow <= 1, name + ": the page is " + overflow + "px wider than the window");
    if (!process.env.SHOTS) return;
    await page.getByRole("heading", { name: "Source issue" }).evaluate((element) => element.scrollIntoView({ block: "center" }));
    await sleep(350);
    await page.screenshot({ path: process.env.SHOTS + "/sync-" + name + ".png" });
  };
  const open = async (width) => {
    const page = await browser.newPage({ viewport: { width, height: 900 } });
    page.setDefaultTimeout(9000);
    await page.goto(web + "/agent-teams/runs/" + run);
    await page.getByRole("heading", { name: "Source issue" }).waitFor();
    return page;
  };
  try {
    // Desktop: the run page says what the issue does not show yet, in GitLab's words,
    // apart from the delivery result.
    let page = await open(1280);
    await page.getByText(PROJECT + "#1").first().waitFor();
    await page.getByText(/GitLab answered 403 to the label update\./).waitFor();
    await page.getByText("Updating").first().waitFor();
    await page.getByRole("button", { name: "Update issue" }).waitFor();
    assert.equal(await page.getByText("Completion comment").count(), 0);
    assert.equal(await page.getByText(/GitHub/).count(), 0, "a GitLab run does not speak of GitHub");
    await shot(page, "1280-pending");
    await page.close();
    // The queue shows the same state on the item.
    page = await browser.newPage({ viewport: { width: 360, height: 900 } });
    page.setDefaultTimeout(9000);
    await page.goto(web + "/agent-teams/" + id);
    await page.getByRole("tab", { name: /Queue/ }).click();
    await page.getByText("Updating issue").first().waitFor();
    await page.close();

    // PostgreSQL restarts. The operation and its schedule are still there.
    const attempts = operation.attempts;
    docker("restart", "-t", "2", db);
    await until(postgresReady, "postgres after the restart");
    await until(async () => (await request("team-runs/" + run + "/issue-sync")).status === 200, "the API after the restart");
    operation = await labels();
    assert.equal(operation.state, "pending");
    assert.ok(operation.attempts >= attempts);
    console.log("PostgreSQL restarted: the label operation is still pending after " + operation.attempts + " attempt(s)");

    // A person labels the issue meanwhile.
    issues.get(1).push("urgent");

    // Phone width: a repair while access is still missing changes nothing and says so.
    page = await open(360);
    await page.getByRole("button", { name: "Update issue" }).click();
    await page.getByText("The issue is still not up to date").waitFor();
    await page.getByText(/GitLab answered 403 to the label update\./).waitFor();
    assert.equal(log.applied.length, 0);
    await shot(page, "360-still-refused");
    // Access is restored: one request, naming the labels to add and to remove.
    refuseLabels = false;
    await page.getByRole("button", { name: "Update issue" }).click();
    await page.getByText("Issue updated").waitFor();
    await page.getByText("Up to date").first().waitFor();
    await page.getByRole("button", { name: "Update issue" }).waitFor({ state: "detached" });
    await shot(page, "360-up-to-date");
    await page.close();
    page = await open(1280);
    await page.getByText("Up to date").first().waitFor();
    assert.equal(await page.getByRole("button", { name: "Update issue" }).count(), 0);
    await shot(page, "1280-up-to-date");
    await page.close();
  } finally {
    await browser.close();
  }

  // One update reached the issue. It named ORBIT's labels only, so the person's
  // labels are both still there.
  assert.deepEqual(log.applied, [{ iid: 1, add: "agent-failed", remove: "agent-in-progress" }]);
  assert.deepEqual(issues.get(1), ["keep", "urgent", "agent-failed"]);
  assert.ok(log.refused >= 2);
  assert.equal(log.notes, 0);
  assert.equal(log.accountReads, 0, "a label operation has no author to establish");
  assert.deepEqual(log.other, [], "nothing but the issue was written");
  // Nothing else moved: the same decision, the same run, the same attempt, and a
  // second repair has nothing to do.
  const after = await detail();
  assert.deepEqual(after.delivery, before.delivery);
  assert.equal(after.status, before.status);
  assert.equal((await item()).teamRunId, run);
  assert.equal((await item()).status, "failed");
  assert.equal((await item()).syncState, "synchronized");
  assert.equal((await request("team-runs/" + run + "/issue-sync/retry", {})).status, 409);
  assert.equal(log.applied.length, 1);
  console.log(
    "repaired from the run page at 360: 1 label update applied after " + log.refused +
      " refusals, labels " + JSON.stringify(issues.get(1)) + ", delivery unchanged, no note, no other write",
  );
}

main()
  .then(() => console.log("GitLab issue sync journey passed"))
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    for (const child of children.reverse()) child.kill();
    gitlab.close();
    if (db) docker("rm", "-f", db);
  });
