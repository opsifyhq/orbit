// Worker checks of a GitLab policy run, end to end (#696).
//
// Run from the repository root with a built API and worker (`target/debug/orbit-api`,
// `target/debug/orbit-worker`). It needs Docker, Git and Node on the PATH:
//
//   node scripts/review/gitlab-checks.cjs
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher, a
// worker with the scripted Claude Code stand-in of this directory, and a GitLab
// stand-in that serves one project in a subgroup: its REST lookup and a real Git
// repository over smart HTTP. The worker clones the project, runs the fixed check
// before and after the harness, and reports version 2 receipts.
//
// Nothing here talks to a real GitLab or reads provider CI. It shows what the worker
// runs and what ORBIT stores, not that GitLab accepts anything.
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const { mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18296";
const PROJECT = "sample/platform/docs";
const PROJECT_ID = 4711;
const CHECK = "node-test-v1";
const children = [];
// Every process gets an empty home. A worker whose home holds a code-host login
// (a netrc, an SSH key, a CLI login) takes no work under a completion policy (#703).
const home = require("node:fs").mkdtempSync(require("node:os").tmpdir() + "/orbit-journey-home-");
process.on("exit", () => require("node:fs").rmSync(home, { recursive: true, force: true }));
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
const db = docker("run", "--rm", "-d", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");
const sql = (query) => docker("exec", db, "psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", query);

// The project's repository: one commit on main with a test that fails.
const root = mkdtempSync(require("node:os").tmpdir() + "/orbit-gitlab-checks-");
const bare = root + "/" + PROJECT + ".git";
const author = ["-c", "user.email=test@example.org", "-c", "user.name=test"];
execFileSync("git", ["init", "--bare", "-q", bare]);
execFileSync("git", ["init", "-q", "-b", "main", root + "/seed"]);
writeFileSync(root + "/seed/sum.test.js", 'require("node:test")("adds", () => require("node:assert").equal(1 + 1, 3));\n');
execFileSync("git", ["-C", root + "/seed", "add", "-A"]);
execFileSync("git", ["-C", root + "/seed", ...author, "commit", "-qm", "base"], { stdio: "ignore" });
execFileSync("git", ["-C", root + "/seed", "push", "-q", bare, "main"], { stdio: "ignore" });
execFileSync("git", ["--git-dir=" + bare, "symbolic-ref", "HEAD", "refs/heads/main"]);
const SEED = execFileSync("git", ["--git-dir=" + bare, "rev-parse", "refs/heads/main"], { encoding: "utf8" }).trim();

// The stand-in: the project lookup, its issues, and the repository. Every path asked
// for is kept, so the journey can show that no pipeline or status was read.
const paths = [];
const labels = new Map();
const json = (res, status, value) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(value));
};
const gitlab = createServer(async (req, res) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const input = Buffer.concat(chunks);
  const url = new URL(req.url, "http://localhost");
  paths.push(req.method + " " + url.pathname);
  if (url.pathname.startsWith("/" + PROJECT + ".git/")) {
    if (url.pathname.endsWith("/git-receive-pack") || url.searchParams.get("service") === "git-receive-pack")
      return res.writeHead(403).end();
    const output = execFileSync("git", ["http-backend"], {
      input,
      env: {
        PATH: process.env.PATH,
        GIT_PROJECT_ROOT: root,
        GIT_HTTP_EXPORT_ALL: "1",
        PATH_INFO: url.pathname,
        REQUEST_METHOD: req.method,
        QUERY_STRING: url.search.slice(1),
        CONTENT_TYPE: req.headers["content-type"] ?? "",
        CONTENT_LENGTH: String(input.length),
      },
    });
    const split = output.indexOf("\r\n\r\n");
    for (const line of output.subarray(0, split).toString().split("\r\n")) {
      const [key, ...value] = line.split(": ");
      res.setHeader(key, value.join(": "));
    }
    return res.end(output.subarray(split + 4));
  }
  const project = "/api/v4/projects/" + encodeURIComponent(PROJECT);
  if (req.method === "GET" && [project, "/api/v4/projects/" + PROJECT_ID].includes(url.pathname))
    return json(res, 200, { id: PROJECT_ID, path_with_namespace: PROJECT });
  if (url.pathname.includes("pipelines")) return json(res, 200, [{ id: 1, status: "success", sha: "f".repeat(40) }]);
  const base = project + "/issues";
  // Issue operations of a bound run address the project by its id (#701).
  const numbered = "/api/v4/projects/" + PROJECT_ID + "/issues";
  const pathname = url.pathname.startsWith(numbered) ? base + url.pathname.slice(numbered.length) : url.pathname;
  if (req.method === "GET" && pathname === base) return json(res, 200, []);
  const match = pathname.startsWith(base + "/") ? pathname.slice(base.length + 1).split("/") : [];
  const iid = Number(match[0]);
  if (!iid) return json(res, 404, { message: "404 Not found" });
  if (!labels.has(iid)) labels.set(iid, ["ready", "agent-in-progress"]);
  if (match[1] === "notes") return json(res, 201, { id: 1 });
  if (req.method === "PUT") {
    const change = JSON.parse(input.toString() || "{}");
    const list = (value) => (value ? value.split(",") : []);
    const [add, remove] = [list(change.add_labels), list(change.remove_labels)];
    labels.set(iid, [...labels.get(iid).filter((label) => !remove.includes(label) && !add.includes(label)), ...add]);
  }
  json(res, 200, { id: 7000 + iid, iid, title: "Fixture issue " + iid, state: "opened", labels: labels.get(iid) });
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
    if (await test()) return;
    await sleep(200);
  }
  throw Error("Timeout waiting for " + label);
}
async function request(path, body) {
  const r = await fetch(
    api + "/api/v1/" + path,
    body === undefined ? {} : { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) },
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
  const origin = "http://127.0.0.1:" + gitlab.address().port;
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
  const { token } = await created("worker-tokens", { name: "gitlab-checks", harnesses: ["claude_code"] });
  start("target/debug/orbit-worker", [], {
    ORBIT_API_URL: api,
    ORBIT_WORKER_TOKEN: token,
    ORBIT_WORKER_HARNESSES: "claude_code",
    ORBIT_WORKER_POLL_MS: "150",
  });
  const connection = await created("connections", {
    name: "GitLab fixture",
    connectorSlug: "gitlab",
    credential: "fixture-only",
    config: { baseUrl: origin + "/api/v4", cloneBaseUrl: origin, allowedProjects: [PROJECT] },
  });
  const agent = await created("agents", {
    apiVersion: "orbit.io/v1",
    kind: "Agent",
    metadata: { name: "GitLab checks" },
    spec: {
      harness: { type: "claude_code", executionMode: "on_demand", config: {} },
      model: { management: "harness" },
      instructions: { system: "Fixture" },
      connectors: [{ connector: "gitlab", connectionId: connection.id, capabilities: ["repo.checkout"] }],
      triggers: [],
      autonomy: { level: 3 },
      resources: { timeoutSeconds: 120, maxConcurrentExecutions: 1 },
    },
  });
  const team = await created("agent-teams", {
    name: "GitLab checks",
    mode: "pipeline",
    instructions: "Fixture",
    steps: [{ agentId: agent.id }],
    workSource: {
      provider: "gitlab",
      enabled: true,
      connectionId: connection.id,
      project: PROJECT,
      labels: ["ready"],
      pollSeconds: 3600,
      checkBaseline: true,
      completionPolicy: {
        version: "v1",
        goal: { kind: "tested_pull_request", baseBranch: "main", headPrefix: "orbit/", requiredChecks: [CHECK] },
      },
    },
  });
  const queue = "agent-teams/" + team.id + "/queue";

  // One queue item per issue. The worker clones, checks, runs the harness, checks.
  const attempt = async (issue, mode) => {
    const added = await created(queue, {
      items: [{ externalKey: PROJECT + "#" + issue, repository: PROJECT, payload: { task: "case-" + mode } }],
    });
    const item = (added.items ?? added)[0];
    const started = await request(queue + "/" + item.id + "/run", {});
    assert.ok(started.status < 300, JSON.stringify(started.body));
    const run = started.body.run.id;
    const binding = started.body.run.input.deliveryBinding;
    assert.deepEqual(
      [binding.version, binding.work.repository.id, binding.work.repository.path, binding.work.issue],
      [2, PROJECT_ID, PROJECT, issue],
    );
    const detail = async () => (await request("team-runs/" + run)).body.run;
    await until(async () => {
      // An operator check may ask for approval under the agent's autonomy policy.
      const pending = sql(
        "select a.id from approvals a join executions e on e.id=a.execution_id where a.status='pending' and e.team_run_id='" + run + "'",
      ).split("\n")[0];
      if (pending) await request("approvals/" + pending + "/approve", { comment: "fixture" });
      const result = (await detail()).delivery?.result;
      return result && result !== "pending";
    }, "the result of issue " + issue).catch((error) => {
      console.error(sql("select status, error->>'code', left(error->>'message', 200) from executions where team_run_id='" + run + "'"));
      console.error(
        sql(
          "select level, left(message, 160) from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" +
            run +
            "' order by ev.created_at",
        ),
      );
      throw error;
    });
    const shown = await detail();
    const stored = sql(
      "select c.phase, c.report->>'result', c.report->>'commit', c.attempt_digest, c.repository_id, c.instance, c.repository " +
        "from execution_checks c join executions e on e.id=c.execution_id where e.team_run_id='" +
        run +
        "' order by c.captured_at",
    )
      .split("\n")
      .filter(Boolean)
      .map((line) => line.split("|"));
    return { run, shown, stored };
  };
  const oid = /^[0-9a-f]{40}$/;
  const bound = (result, stored) => {
    // Every stored receipt names this attempt and the project by its id on this instance.
    const digest = result.shown.delivery.evidence.attemptDigest;
    assert.match(digest, /^[0-9a-f]{64}$/);
    for (const row of stored)
      assert.deepEqual(row.slice(3), [digest, String(PROJECT_ID), origin, PROJECT], JSON.stringify(row));
    return digest;
  };

  // Issue 1: the base commit fails the check, the harness commits a fix, and the
  // final check passes on that commit.
  const fix = await attempt(1, "checks-fix");
  assert.equal(fix.shown.status, "succeeded", JSON.stringify(fix.shown.error));
  assert.equal(fix.stored.length, 2, JSON.stringify(fix.stored));
  const [baseline, final] = fix.stored;
  assert.deepEqual(baseline.slice(0, 3), ["baseline", "failed", SEED]);
  assert.deepEqual(final.slice(0, 2), ["final", "passed"]);
  assert.match(final[2], oid);
  assert.notEqual(final[2], SEED);
  const digest = bound(fix, fix.stored);
  const checks = fix.shown.delivery.evidence.checkReceipts;
  assert.deepEqual(
    checks.receipts.map((r) => [r.phase, r.result, r.commit, r.exitCode]),
    [
      ["baseline", "failed", SEED, 1],
      ["final", "passed", final[2], 0],
    ],
  );
  assert.equal(checks.kind, "local_worker_checks");
  assert.equal(checks.deliveredRevision, null);
  // A passing local check is not a verified delivery: nothing was read from GitLab.
  assert.equal(fix.shown.delivery.result, "unverified");
  const requirement = fix.shown.delivery.requirements.find((r) => r.id === "check:" + CHECK);
  assert.ok(requirement && requirement.state !== "satisfied", JSON.stringify(fix.shown.delivery.requirements));
  console.log(
    "issue 1: baseline failed on " + SEED.slice(0, 12) + ", fix committed, final passed on " + final[2].slice(0, 12) +
      "; receipts bound to attempt " + digest.slice(0, 12) + " and project " + PROJECT_ID + "; delivery " + fix.shown.delivery.result,
  );

  // Issue 2: the harness commits the fix and then edits the tested file. The tree is
  // not the commit's, so the check does not run and nothing is reported as passed.
  const stale = await attempt(2, "checks-stale");
  assert.equal(stale.shown.status, "succeeded", JSON.stringify(stale.shown.error));
  assert.deepEqual(
    stale.stored.map((row) => row.slice(0, 2)),
    [
      ["baseline", "failed"],
      ["final", "stale"],
    ],
  );
  const other = bound(stale, stale.stored);
  assert.notEqual(other, digest, "each attempt has its own digest");
  assert.equal(stale.shown.delivery.evidence.checkReceipts.receipts[1].exitCode, null);
  assert.notEqual(stale.shown.delivery.result, "completed");
  console.log("issue 2: edit after the commit, final check stale, no result; its receipts carry another attempt digest");

  // The worker cloned over HTTP and ORBIT read the project. Nobody read provider CI,
  // and nothing was pushed.
  assert.ok(paths.some((path) => path.endsWith("/" + PROJECT + ".git/git-upload-pack")), "the worker cloned the project");
  assert.ok(!paths.some((path) => /pipelines|statuses|jobs|receive-pack/.test(path)), JSON.stringify(paths));
  assert.equal(
    execFileSync("git", ["--git-dir=" + bare, "rev-parse", "refs/heads/main"], { encoding: "utf8" }).trim(),
    SEED,
  );
  console.log("no pipeline, status or push request reached the stand-in");
}

main()
  .then(() => console.log("GitLab checks journey passed"))
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(() => {
    for (const child of children.reverse()) child.kill();
    gitlab.close();
    docker("stop", "-t", "1", db);
    rmSync(root, { recursive: true, force: true });
  });
