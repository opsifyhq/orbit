// A GitLab work source with a completion policy, in the browser (#695).
//
// Run from the repository root with a built API and worker (`target/debug/orbit-api`,
// `target/debug/orbit-worker`) and a production build of the web app:
//
//   CHROME=<chrome-headless-shell> NODE_PATH=<dir with playwright-core>/node_modules \
//     [SHOTS=<dir>] node scripts/review/gitlab-intent.cjs
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher, a
// worker with the mock harness, the web app and a GitLab stand-in. Nothing here talks
// to a real GitLab: it shows what ORBIT stores and says, not that GitLab accepts it.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18295";
const web = "http://127.0.0.1:13295";
const PROJECT = "sample/platform/docs";
const PROJECT_ID = 4711;
const children = [];
// Every process gets an empty home. A worker whose home holds a code-host login
// (a netrc, an SSH key, a CLI login) takes no work under a completion policy (#703).
const home = require("node:fs").mkdtempSync(require("node:os").tmpdir() + "/orbit-journey-home-");
process.on("exit", () => require("node:fs").rmSync(home, { recursive: true, force: true }));
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
const db = docker("run", "--rm", "-d", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");

// The stand-in: one project with issues, served under /api/v4.
const issues = new Map();
const log = { lookups: 0, writes: [], notes: [] };
let known = true; // whether the instance still knows the project
const json = (res, status, value) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(value));
};
const record = (iid) => ({
  id: 7000 + iid,
  iid,
  // As GitLab's issue records carry it; without it the issue is not claimed (#700).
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
    const project = "/api/v4/projects/" + encodeURIComponent(PROJECT);
    if (req.method === "GET" && path === project) {
      log.lookups++;
      return known
        ? json(res, 200, { id: PROJECT_ID, path_with_namespace: PROJECT })
        : json(res, 404, { message: "404 Project Not Found" });
    }
    const base = project + "/issues";
    if (req.method === "GET" && path === base) {
      const label = new URLSearchParams(query).get("labels");
      return json(res, 200, [...issues.keys()].filter((iid) => issues.get(iid).includes(label)).map(record));
    }
    const match = path.startsWith(base + "/") ? path.slice(base.length + 1).split("/") : [];
    const iid = Number(match[0]);
    if (!issues.has(iid)) return json(res, 404, { message: "404 Not found" });
    if (match[1] === "notes" && req.method === "POST") {
      log.notes.push({ iid, body: JSON.parse(body).body });
      return json(res, 201, { id: log.notes.length });
    }
    if (match.length === 1 && req.method === "GET") return json(res, 200, record(iid));
    if (match.length === 1 && req.method === "PUT") {
      const change = JSON.parse(body);
      const list = (value) => (value ? value.split(",") : []);
      const [add, remove] = [list(change.add_labels), list(change.remove_labels)];
      issues.set(iid, [...issues.get(iid).filter((label) => !remove.includes(label) && !add.includes(label)), ...add]);
      log.writes.push({ iid, add: change.add_labels ?? "", remove: change.remove_labels ?? "" });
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
  const { token } = await created("worker-tokens", { name: "gitlab-intent", harnesses: ["mock"] });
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
    metadata: { name: "GitLab intent" },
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
  const policy = {
    version: "v1",
    goal: { kind: "tested_pull_request", baseBranch: "main", headPrefix: "orbit/", requiredChecks: ["unit"] },
  };
  issues.set(1, ["ready"]);
  issues.set(2, ["ready"]);
  const { id } = await created("agent-teams", {
    name: "GitLab delivery",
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
      completionPolicy: policy,
    },
  });
  const queue = async () => (await request("agent-teams/" + id + "/queue")).body.items ?? [];
  const item = async (iid) => (await queue()).find((entry) => entry.externalKey === PROJECT + "#" + iid);
  await until(async () => (await queue()).filter((entry) => entry.claimState === "claimed").length === 2, "the claims");

  // Issue 1 starts: the project is read from the instance and frozen with the goal.
  const started = await request("agent-teams/" + id + "/queue/" + (await item(1)).id + "/run", {});
  assert.ok(started.status < 300, JSON.stringify(started.body));
  const run = started.body.run.id;
  const binding = started.body.run.input.deliveryBinding;
  assert.equal(binding.version, 2);
  assert.deepEqual(
    [binding.work.repository.instance.kind, binding.work.repository.id, binding.work.repository.path, binding.work.issue],
    ["gitlab", PROJECT_ID, PROJECT, 1],
  );
  assert.equal(binding.goal.kind, "tested_change");
  assert.equal(binding.attempt, run);
  assert.equal(log.lookups, 1);
  console.log("issue 1 started: project " + PROJECT_ID + " frozen with a tested-change goal, 1 project lookup");

  // The mock harness finishes the run. ORBIT decides once: the process succeeded, and
  // nothing lets it verify the delivery on GitLab.
  const detail = async () => (await request("team-runs/" + run)).body.run;
  await until(async () => (await detail()).delivery?.result === "unverified", "the delivery result", 300);
  const delivery = (await detail()).delivery;
  assert.equal((await detail()).status, "succeeded");
  assert.equal(delivery.nextAction, "inspect_remote");
  assert.equal(delivery.retry, false);
  assert.equal(delivery.evidence.codeHost, "gitlab");
  assert.ok(delivery.evidence.missingGuarantees.length > 0);
  await until(async () => (await item(1)).status === "failed", "the closed item");
  assert.equal((await item(1)).delivery, "unverified");
  await until(() => issues.get(1).includes("agent-failed"), "the label");
  assert.ok(!issues.get(1).includes("agent-done"));
  assert.ok(!log.notes.some((note) => note.iid === 1), "no completion comment");
  console.log(
    "issue 1: run succeeded, delivery unverified (" +
      delivery.evidence.missingGuarantees.length +
      " guarantees missing), item closed for a person, labels " +
      JSON.stringify(issues.get(1)),
  );

  // Issue 2: the instance no longer knows the project. Nothing starts.
  known = false;
  const refused = await request("agent-teams/" + id + "/queue/" + (await item(2)).id + "/run", {});
  assert.equal(refused.status, 400, JSON.stringify(refused.body));
  assert.match(refused.body.error.message, /cannot be frozen/);
  assert.equal((await item(2)).status, "failed");
  assert.equal((await item(2)).teamRunId ?? null, null);
  known = true;
  console.log("issue 2: project not resolvable, start refused (400), no run created");

  start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13295"], {
    ORBIT_API_INTERNAL_URL: api,
  });
  await until(() => fetch(web + "/agent-teams").then((r) => r.ok).catch(() => false), "web");
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  const shot = async (page, name, target) => {
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert.ok(overflow <= 1, name + ": the page is " + overflow + "px wider than the window");
    if (!process.env.SHOTS) return;
    if (target) await target.evaluate((element) => element.scrollIntoView({ block: "center" }));
    await sleep(350);
    await page.screenshot({ path: process.env.SHOTS + "/" + name + ".png" });
  };
  try {
    for (const width of [1280, 360]) {
      const page = await browser.newPage({ viewport: { width, height: 900 } });
      page.setDefaultTimeout(9000);
      // Team history: the run ended well and is marked as not verified.
      await page.goto(web + "/agent-teams/" + id);
      await page.getByRole("tab", { name: /Runs/ }).click();
      const badge = page.getByText("Not verified").first();
      await badge.waitFor();
      await shot(page, width + "-history", badge);
      // Queue: the item, its result and what to do, in GitLab's words.
      await page.getByRole("tab", { name: /Queue/ }).click();
      const row = page.getByText(PROJECT + "#1").first();
      await row.waitFor();
      await page.getByText(/ORBIT cannot verify this on GitLab yet/).first().waitFor();
      await page.getByText(/cannot be frozen/).first().waitFor();
      assert.equal(await page.getByText(/GitHub/).count(), 0, "a GitLab queue does not speak of GitHub");
      await shot(page, width + "-queue", row);
      // The run: process and delivery apart, each requirement with its state.
      await page.goto(web + "/agent-teams/runs/" + run);
      await page.getByText("The run finished, but ORBIT cannot verify what it delivered").waitFor();
      const requirement = page.getByText("Verification available on GitLab");
      await requirement.waitFor();
      await page.getByText("Merge request verified").waitFor();
      assert.equal(await page.getByText("Pull request verified").count(), 0);
      await shot(page, width + "-run-top");
      await shot(page, width + "-run-delivery", requirement);
      await page.close();
    }
    console.log("history, queue and run page checked at 1280 and 360");
  } finally {
    await browser.close();
  }
}

main()
  .then(() => console.log("GitLab intent journey passed"))
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    for (const child of children.reverse()) child.kill();
    gitlab.close();
    docker("stop", "-t", "1", db);
  });
