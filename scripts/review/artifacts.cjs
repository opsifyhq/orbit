// Two specialists and a verifier with separate workspaces (#740).
//
// Run from the repository root with a built API, worker and production web app
// (`cargo build --workspace`, `pnpm --filter @orbit/web build`). It needs Docker, Node
// and playwright-core with a Chromium (`CHROME=<binary>`), as browser.cjs does:
//
//   NODE_PATH=<dir with playwright-core>/node_modules CHROME=<chromium> \
//     node scripts/review/artifacts.cjs
//
// It starts PostgreSQL in a throwaway container, the API, the web app and three real
// workers, each with a workspace root of its own. The agent is the scripted one in
// artifacts/claude; no model is called. Two specialists run at the same time on two
// workers and store what they found. The verifier is placed on the third worker and
// starts when their workspaces are gone, so the stored artifacts are all it has.
//
// What it does not show: that workspaces are contained. The three workers run as one
// user on one machine, and an agent with a shell could open any path that user can.
// Nor how a real model uses the tools.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { mkdtempSync, mkdirSync, openSync, readFileSync, existsSync, renameSync, rmSync, writeFileSync } = require("node:fs");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18305";
const web = "http://127.0.0.1:13305";
const children = [];
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
const root = mkdtempSync(require("node:os").tmpdir() + "/orbit-artifacts-");
const home = root + "/home";
mkdirSync(home);
const db = docker("run", "--rm", "-d", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");

function start(name, bin, args, env) {
  const out = openSync(root + "/" + name + ".log", "a");
  children.push(
    spawn(bin, args, {
      stdio: ["ignore", out, out],
      env: { PATH: process.cwd() + "/scripts/review/artifacts:" + process.env.PATH, HOME: home, ...env },
    }),
  );
}
async function until(test, label, tries = 300) {
  for (let i = 0; i < tries; i++) {
    if (await test()) return;
    await sleep(200);
  }
  throw Error("Timeout waiting for " + label);
}
async function request(path, sent) {
  const r = await fetch(
    api + "/api/v1/" + path,
    sent === undefined
      ? {}
      : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(sent) },
  );
  return { status: r.status, body: await r.json().catch(() => null) };
}
async function ok(path, sent) {
  const r = await request(path, sent);
  assert.ok(r.status < 300, path + " HTTP " + r.status + " " + JSON.stringify(r.body));
  return r.body;
}

async function main() {
  await until(() => {
    try {
      return docker("exec", db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres").includes("accepting");
    } catch {
      return false;
    }
  }, "postgres");
  start("api", "target/debug/orbit-api", [], {
    ORBIT_HTTP_ADDR: api.slice(7),
    ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + docker("port", db, "5432").split(":").pop() + "/postgres",
    ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
    ORBIT_EVENTS_DRIVER: "memory",
    ORBIT_SEED_DEMO: "false",
  });
  await until(() => fetch(api + "/api/v1/agents").then((r) => r.ok).catch(() => false), "API");
  start("web", "apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13305"], {
    ORBIT_API_INTERNAL_URL: api,
  });

  // Two workers for the specialists, one that only takes the verifier's placement.
  const roots = {};
  for (const [name, target] of [
    ["specialists-1", "local"],
    ["specialists-2", "local"],
    ["verification", "docker"],
  ]) {
    roots[name] = root + "/workspaces-" + name;
    const { token } = await ok("worker-tokens", { name, harnesses: ["claude_code"] });
    start(name, "target/debug/orbit-worker", [], {
      ORBIT_API_URL: api,
      ORBIT_WORKER_TOKEN: token,
      ORBIT_WORKER_ID: name,
      ORBIT_WORKER_HARNESSES: "claude_code",
      ORBIT_WORKER_CONCURRENCY: "1",
      ORBIT_WORKER_POLL_MS: "150",
      ORBIT_WORKER_TARGET: target,
      ORBIT_WORKSPACE_ROOT: roots[name],
    });
  }
  await until(async () => (await request("workers")).body.items.filter((w) => w.live).length === 3, "three workers");

  const agent = (role, placement) =>
    ok("agents", {
      apiVersion: "orbit.io/v1",
      kind: "Agent",
      metadata: { name: "Agent " + role },
      spec: {
        harness: { type: "claude_code", executionMode: "on_demand", placement, config: {} },
        model: { management: "harness" },
        instructions: { system: "role-" + role },
        connectors: [],
        triggers: [],
        autonomy: { level: 2 },
        resources: { timeoutSeconds: 120, maxConcurrentExecutions: 1 },
      },
    });
  const agents = { web: await agent("web", "local"), api: await agent("api", "local"), verifier: await agent("verifier", "docker") };
  const node = (id, name, kind) => ({
    id,
    name: "Step " + id,
    agentId: agents[id].id,
    outcomes: [],
    artifacts: [{ name, kind }],
  });
  const edge = (from, to, when) => ({ id: from + "-" + to, from, to, when });
  const team = await ok("agent-teams", {
    name: "Two specialists and a verifier",
    mode: "workflow",
    instructions: "Look at the shop.",
    workflow: {
      nodes: [node("web", "findings", "finding_set"), node("api", "findings", "finding_set"), node("verifier", "verdict", "verification_result")],
      edges: [edge("start", "web", "always"), edge("start", "api", "always"), edge("web", "verifier", "success"), edge("api", "verifier", "success")],
    },
  });

  let runs = 0;
  // One run of the team. `plan` gets the specialists' artifacts by step and says which
  // ids the verifier asks for, after doing whatever it does to them.
  async function run(plan) {
    const journal = root + "/journal-" + ++runs;
    mkdirSync(journal);
    const noted = (name) => JSON.parse(readFileSync(journal + "/" + name, "utf8"));
    const started = await ok("agent-teams/" + team.id + "/runs", { task: "Check the shop. journal=" + journal });
    const id = started.run.id;
    await until(() => existsSync(journal + "/verifier.started"), "the verifier of run " + runs);
    const steps = async () => Object.fromEntries((await ok("team-runs/" + id)).steps.map((step) => [step.nodeId, step]));
    const during = await steps();
    const artifacts = {};
    for (const name of ["web", "api"]) {
      const list = await ok("executions/" + during[name].executionId + "/artifacts");
      assert.equal(list.length, 1, "only the valid artifact of " + name + " is stored");
      artifacts[name] = list[0];
    }
    writeFileSync(journal + "/plan.tmp", JSON.stringify({ read: await plan(artifacts) }));
    renameSync(journal + "/plan.tmp", journal + "/plan");
    await until(async () => ["succeeded", "failed", "cancelled"].includes((await ok("team-runs/" + id)).run.status), "run " + runs);
    const finished = await ok("team-runs/" + id);
    assert.equal(finished.run.status, "succeeded", JSON.stringify(finished));
    return { id, steps: await steps(), artifacts, web: noted("web.done"), api: noted("api.done"), verifier: noted("verifier.done") };
  }

  console.log("1. two specialists at once, then a verifier on a worker of its own");
  const first = await run((artifacts) => [artifacts.web.id, artifacts.api.id]);
  const executions = {};
  for (const name of ["web", "api", "verifier"]) executions[name] = await ok("executions/" + first.steps[name].executionId);
  const workers = Object.fromEntries(Object.entries(executions).map(([name, execution]) => [name, execution.workerId]));
  assert.deepEqual([workers.web, workers.api].sort(), ["specialists-1", "specialists-2"]);
  assert.equal(workers.verifier, "verification");
  // Each ran in a directory under its own worker's root, and the verifier's held
  // nothing of the others', whose directories were gone by then.
  const real = (path) => path.replace(/^\/private/, "");
  for (const name of ["web", "api", "verifier"])
    assert.equal(real(first[name].cwd), real(roots[workers[name]]) + "/" + executions[name].id);
  assert.equal(first.web.siblingFileHere || first.api.siblingFileHere, false);
  for (const name of ["web", "api"]) assert.deepEqual(first.verifier.seen[name], { workspaceLeft: false, fileHere: false });
  assert.ok(!first.verifier.files.some((file) => file.endsWith("-only.txt")), String(first.verifier.files));

  console.log("2. what was refused, and what the verifier read");
  for (const name of ["web", "api"]) {
    for (const [what, reason] of [
      ["malformed", /severity/],
      ["oversized", /at most 262144/],
      ["undeclared", /`name` is one of: findings/],
      ["read", /read_artifact/],
    ]) {
      const answer = first[name].refused[what];
      assert.ok(!answer.ok && reason.test(answer.text), name + " " + what + ": " + answer.text);
    }
    assert.ok(first[name].stored.ok, first[name].stored.text);
    const artifact = first.artifacts[name];
    assert.deepEqual(
      [artifact.executionId, artifact.teamRunId, artifact.stepNode, artifact.stepAttempt, artifact.kind, artifact.name],
      [executions[name].id, first.id, name, 1, "finding_set", "findings"],
    );
    const read = first.verifier.reads[artifact.id];
    assert.ok(read.ok, read.text);
    assert.ok(read.text.includes("Finding of " + name) && read.text.includes(artifact.digest), read.text);
    // The reference was in its prompt, the content was not.
    assert.ok(first.verifier.prompt.includes(artifact.id));
    assert.ok(!first.verifier.prompt.includes("Finding of " + name));
    const held = await ok("artifacts/" + artifact.id);
    assert.equal(held.digestMatches, true);
  }
  const [verdict] = await ok("executions/" + executions.verifier.id + "/artifacts");
  assert.deepEqual([verdict.stepNode, verdict.kind, verdict.teamRunId], ["verifier", "verification_result", first.id]);
  assert.deepEqual((await ok("artifacts/" + verdict.id)).content.checks.map((check) => check.result), ["passed", "passed"]);

  console.log("3. an artifact of an earlier run and one revoked after it was handed over");
  const second = await run(async (artifacts) => {
    await ok("artifacts/" + artifacts.web.id + "/revoke", { reason: "Taken back by the journey" });
    return [first.artifacts.web.id, artifacts.web.id, artifacts.api.id];
  });
  const answer = (id) => second.verifier.reads[id];
  assert.equal(answer(first.artifacts.web.id).ok, false, "an earlier run's artifact was read");
  assert.equal(answer(second.artifacts.web.id).ok, false, "a revoked artifact was read");
  assert.ok(answer(second.artifacts.api.id).ok, answer(second.artifacts.api.id).text);
  for (const id of [first.artifacts.web.id, second.artifacts.web.id]) assert.ok(!answer(id).text.includes("Finding of"));

  console.log("4. the page of a run that stored one, at 360 and 1280 px, by keyboard");
  await until(() => fetch(web).then((r) => r.ok).catch(() => false), "web");
  const browser = await chromium.launch({ executablePath: process.env.CHROME || undefined });
  try {
    for (const width of [360, 1280]) {
      const page = await browser.newPage({ viewport: { width, height: 800 } });
      await page.goto(web + "/executions/" + executions.web.id);
      const row = page.getByRole("button", { name: /findings/ });
      await row.focus();
      await page.keyboard.press("Enter");
      await page.getByText("Finding of web").waitFor();
      await page.getByText("Matches what was stored").waitFor();
      await page.getByText("web, run 1").waitFor();
      assert.equal(await row.getAttribute("aria-expanded"), "true");
      assert.ok((await page.evaluate(() => document.documentElement.scrollWidth)) <= width, "scrolls sideways at " + width);
      await page.goto(web + "/executions/" + second.steps.web.executionId);
      await page.getByRole("button", { name: /findings.*Revoked/ }).click();
      await page.getByText("Taken back by the journey").waitFor();
      assert.equal(await page.getByText("Finding of web").count(), 0);
      await page.close();
    }
  } finally {
    await browser.close();
  }
}

main()
  .then(() => console.log("Artifact journey passed"))
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    for (const child of children.reverse()) child.kill();
    docker("stop", "-t", "1", db);
    if (process.exitCode && process.env.KEEP_LOGS) console.error("logs kept in " + root);
    else rmSync(root, { recursive: true, force: true });
  });
