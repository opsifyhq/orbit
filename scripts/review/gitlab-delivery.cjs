// GitLab write receipts and delivery verification, end to end (#698).
//
// Run from the repository root with a built API, worker and production web app
// (`cargo build --workspace`, `pnpm --filter @orbit/web build`). It needs Docker, Git,
// Node and playwright-core with a Chromium (`CHROME=<binary>`), as browser.cjs does:
//
//   node scripts/review/gitlab-delivery.cjs
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher and
// background loops, a worker with the scripted Claude Code stand-in of this directory,
// the web app, and a GitLab stand-in that serves one project in a subgroup: the REST
// reads ORBIT makes by project id, merge request creation, and a real bare Git
// repository over smart HTTP. Each case is a team run held to a delivery binding.
//
// Nothing here talks to a real GitLab. It shows what ORBIT records before it writes,
// what the Git remote accepted, and what ORBIT concludes from the stand-in's answers,
// not that GitLab behaves as the stand-in does.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const { mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18298";
const web = "http://127.0.0.1:13298";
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

// The project's repository: a default branch with a readme, a file to remove and a
// passing test.
const root = mkdtempSync(require("node:os").tmpdir() + "/orbit-gitlab-delivery-");
const bare = root + "/" + PROJECT + ".git";
const author = ["-c", "user.email=test@example.org", "-c", "user.name=test"];
const inBare = (...args) => execFileSync("git", ["--git-dir=" + bare, ...author, ...args], { encoding: "utf8" }).trim();
execFileSync("git", ["init", "--bare", "-q", bare]);
inBare("config", "http.receivepack", "true");
execFileSync("git", ["init", "-q", "-b", "main", root + "/seed"]);
writeFileSync(root + "/seed/README.md", "# Docs\n\nOld intro.\n");
writeFileSync(root + "/seed/old.txt", "remove me\n");
writeFileSync(root + "/seed/sum.test.js", 'require("node:test")("adds", () => require("node:assert").equal(1 + 1, 2));\n');
execFileSync("git", ["-C", root + "/seed", "add", "-A"]);
execFileSync("git", ["-C", root + "/seed", ...author, "commit", "-qm", "base"], { stdio: "ignore" });
execFileSync("git", ["-C", root + "/seed", "push", "-q", bare, "main"], { stdio: "ignore" });
inBare("symbolic-ref", "HEAD", "refs/heads/main");
const head = (branch) => {
  try {
    return inBare("rev-parse", "--verify", "--quiet", "refs/heads/" + branch);
  } catch {
    return null;
  }
};
// Every ref the remote holds, with its commit.
const refs = () => inBare("for-each-ref", "--format=%(refname) %(objectname)").split("\n").filter(Boolean);

// The stand-in. Every request is kept, so the journey can count what reached it. When
// a push or a merge request arrives it reads ORBIT's database: the write must already
// be recorded there, without a result.
const requests = [];
const merges = [];
const arrivals = [];
const labels = new Map();
let outage = false;
const open = () =>
  sql("select coalesce(string_agg((intent->>'capability') || ' ' || (intent->>'branch'), ','), '') from bound_write_receipts where confirmation is null");
const json = (res, status, value, headers = {}) => {
  res.writeHead(status, { "Content-Type": "application/json", ...headers });
  res.end(JSON.stringify(value));
};
const gitlab = createServer(async (req, res) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const input = Buffer.concat(chunks);
  const url = new URL(req.url, "http://localhost");
  requests.push(req.method + " " + url.pathname);
  if (url.pathname.startsWith("/" + PROJECT + ".git/")) {
    if (req.method === "POST" && url.pathname.endsWith("/git-receive-pack")) arrivals.push("push while open: " + open());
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
      if (key === "Status") res.statusCode = Number(value.join(": ").slice(0, 3));
      else res.setHeader(key, value.join(": "));
    }
    return res.end(output.subarray(split + 4));
  }
  if (url.pathname === "/api/v4/version") return json(res, 200, { version: "0.0.0-stand-in", revision: "fixture" });
  const project = "/api/v4/projects/" + encodeURIComponent(PROJECT);
  const byId = "/api/v4/projects/" + PROJECT_ID;
  if (req.method === "GET" && [project, byId].includes(url.pathname)) {
    if (outage) return json(res, 503, { message: "fixture outage" });
    return json(res, 200, {
      id: PROJECT_ID,
      path_with_namespace: PROJECT,
      default_branch: "main",
      autoclose_referenced_issues: true,
    });
  }
  if (url.pathname.startsWith(byId + "/repository/branches/")) {
    const name = decodeURIComponent(url.pathname.slice((byId + "/repository/branches/").length));
    const commit = head(name);
    return commit ? json(res, 200, { name, commit: { id: commit } }) : json(res, 404, { message: "404 Branch Not Found" });
  }
  // GitLab's documented shape for a merge request. `diff_refs` is filled in later on
  // a real instance, so it is absent here.
  const shown = (iid) => {
    const body = merges[iid - 1];
    return {
      id: 9000 + iid,
      iid,
      title: body.title,
      description: body.description ?? null,
      state: "opened",
      created_at: body.at,
      project_id: PROJECT_ID,
      source_project_id: PROJECT_ID,
      target_project_id: PROJECT_ID,
      source_branch: body.source_branch,
      target_branch: body.target_branch,
      sha: head(body.source_branch),
      diff_refs: null,
      web_url: "https://gitlab.example/" + PROJECT + "/-/merge_requests/" + iid,
    };
  };
  const all = byId + "/merge_requests";
  if (req.method === "POST" && url.pathname === all) {
    const body = JSON.parse(input.toString());
    arrivals.push("merge request while open: " + open());
    merges.push({ ...body, at: new Date().toISOString() });
    // The merge request exists and the answer never arrives.
    if (body.source_branch.startsWith("orbit/lost")) return req.socket.destroy();
    return json(res, 201, shown(merges.length));
  }
  // Every merge request of a source branch, in every state. One page: the header that
  // names the next page is empty, and no total is sent.
  if (req.method === "GET" && url.pathname === all) {
    assert.equal(url.searchParams.get("state"), "all");
    const branch = url.searchParams.get("source_branch");
    const list = merges.map((_, index) => shown(index + 1)).filter((mr) => mr.source_branch === branch);
    return json(res, 200, list, { "x-next-page": "" });
  }
  if (req.method === "GET" && url.pathname.startsWith(all + "/")) {
    const [iid, rest] = url.pathname.slice(all.length + 1).split("/");
    // The issues GitLab would close on merge: those the description names with a
    // closing pattern.
    if (rest === "closes_issues") {
      const closes = [...(merges[iid - 1].description ?? "").matchAll(/Closes #(\d+)/g)].map((match) => Number(match[1]));
      return json(res, 200, closes.map((issue) => ({ id: 7000 + issue, iid: issue, project_id: PROJECT_ID, state: "opened" })));
    }
    return json(res, 200, shown(Number(iid)));
  }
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
  const apiStart = () =>
    start("target/debug/orbit-api", [], {
      ORBIT_HTTP_ADDR: api.slice(7),
      ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
      ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
      ORBIT_EVENTS_DRIVER: "memory",
      ORBIT_SEED_DEMO: "false",
    });
  let server = apiStart();
  const ready = () => until(() => fetch(api + "/api/v1/agents").then((r) => r.ok).catch(() => false), "API");
  await ready();
  const { token } = await created("worker-tokens", { name: "gitlab-delivery", harnesses: ["claude_code"] });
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
  // Two teams on the same project: one whose writes a person reviews, and one whose
  // policy allows them without a review.
  const team = async (name, autonomy) => {
    const agent = await created("agents", {
      apiVersion: "orbit.io/v1",
      kind: "Agent",
      metadata: { name },
      spec: {
        harness: { type: "claude_code", executionMode: "on_demand", config: {} },
        model: { management: "harness" },
        instructions: { system: "Fixture" },
        connectors: [
          {
            connector: "gitlab",
            connectionId: connection.id,
            capabilities: ["repo.checkout", "repo.commit", "repo.push", "merge_requests.create"],
          },
        ],
        triggers: [],
        autonomy,
        resources: { timeoutSeconds: 180, maxConcurrentExecutions: 1 },
      },
    });
    const made = await created("agent-teams", {
      name,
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
        completionPolicy: {
          version: "v1",
          goal: { kind: "tested_pull_request", baseBranch: "main", headPrefix: "orbit/", requiredChecks: [CHECK] },
        },
      },
    });
    return "agent-teams/" + made.id + "/queue";
  };
  const reviewed = await team("GitLab reviewed delivery", { level: 3 });
  const automatic = await team("GitLab automatic delivery", { level: 4, approvalMode: "auto" });
  start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13298"], {
    ORBIT_API_INTERNAL_URL: api,
  });
  await until(() => fetch(web + "/approvals").then((r) => r.ok).catch(() => false), "web");

  // One queue item per case. The run is held to a delivery binding for the project.
  let issue = 0;
  const begin = async (queue, task) => {
    issue += 1;
    const added = await created(queue, {
      items: [{ externalKey: PROJECT + "#" + issue, repository: PROJECT, payload: { task: task.replace("ISSUE", issue) } }],
    });
    const item = (added.items ?? added)[0];
    const started = await request(queue + "/" + item.id + "/run", {});
    assert.ok(started.status < 300, JSON.stringify(started.body));
    const binding = started.body.run.input.deliveryBinding;
    assert.deepEqual([binding.version, binding.work.repository.id, binding.work.issue], [2, PROJECT_ID, issue]);
    return { run: started.body.run.id, issue };
  };
  const dump = (run) => {
    console.error(sql("select status, error->>'code', left(error->>'message', 200) from executions where team_run_id='" + run + "'"));
    console.error(
      sql(
        "select level, left(message, 200) from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" +
          run +
          "' order by ev.created_at",
      ),
    );
  };
  const pending = (run, capability) =>
    sql(
      "select a.id from approvals a join executions e on e.id=a.execution_id where a.status='pending' and e.team_run_id='" +
        run +
        "' and a.requested_action->>'capability'='" +
        capability +
        "'",
    ).split("\n")[0];
  const finished = (run) => ["failed", "succeeded", "cancelled"].includes(sql("select status from executions where team_run_id='" + run + "'"));
  // A person reads the proposal and confirms the commit it names.
  const approve = async (run, capability) => {
    await until(() => {
      if (finished(run)) throw Error("the run ended before asking for " + capability);
      return pending(run, capability);
    }, capability + " review").catch((error) => {
      dump(run);
      throw error;
    });
    const id = pending(run, capability);
    const proposal = JSON.parse(sql("select requested_action->'proposal' from approvals where id='" + id + "'"));
    const r = await request("approvals/" + id + "/approve", { comment: "reviewed " + proposal.change.head });
    assert.equal(r.status, 200, JSON.stringify(r.body));
    return { id, proposal };
  };
  // The run ends and its outcome is applied: the delivery result is stored.
  const ended = async (run) => {
    await until(async () => {
      const shell = pending(run, "bash");
      if (shell) await request("approvals/" + shell + "/approve", { comment: "fixture" });
      return finished(run);
    }, "the end of the run").catch((error) => {
      dump(run);
      throw error;
    });
    await until(async () => (await request("team-runs/" + run)).body.run.delivery, "the delivery result");
    return (await request("team-runs/" + run)).body.run.delivery;
  };
  const verification = async (run) => (await request("team-runs/" + run + "/delivery")).body;
  const receipts = (run) =>
    JSON.parse(
      sql(
        "select coalesce(json_agg(json_build_object('intent', r.intent, 'confirmation', r.confirmation) order by r.started_at), '[]') from bound_write_receipts r join executions e on e.id=r.execution_id where e.team_run_id='" +
          run +
          "'",
      ),
    );
  const state = (delivery, id) => delivery.requirements.find((requirement) => requirement.id === id)?.state;
  const posts = (branch) => merges.filter((merge) => merge.source_branch === branch).length;

  // 1. Reviewed push and merge request. The receipts name the approvals, the remote
  // gains exactly the reviewed ref, and GitLab's answers verify the merge request.
  console.log("reviewed push and merge request");
  let before = refs();
  const first = await begin(reviewed, "case-mr-open mr-branch=orbit/reviewed mr-closes=ISSUE");
  const push = await approve(first.run, "repo.push");
  const merge = await approve(first.run, "merge_requests.create");
  let delivery = await ended(first.run);
  const sha = push.proposal.change.head;
  assert.deepEqual(refs(), [...before, "refs/heads/orbit/reviewed " + sha].sort(), "the remote gained exactly the reviewed ref");
  let stored = receipts(first.run);
  assert.deepEqual(
    stored.map((r) => [r.intent.capability, r.intent.repositoryId, r.intent.branch, r.intent.sha, r.intent.approvalId, r.confirmation?.sha]),
    [
      ["repo.push", PROJECT_ID, "orbit/reviewed", sha, push.id, sha],
      ["merge_requests.create", PROJECT_ID, "orbit/reviewed", sha, merge.id, sha],
    ],
  );
  assert.deepEqual(stored[1].confirmation.changeRequest, {
    number: 1,
    id: 9001,
    base: "main",
    baseSha: head("main"),
    sourceRepositoryId: PROJECT_ID,
    targetRepositoryId: PROJECT_ID,
  });
  assert.match(stored[0].intent.attemptDigest, /^[0-9a-f]{64}$/);
  let checked = await verification(first.run);
  assert.deepEqual(
    [checked.status, checked.reason, checked.observed.pull, checked.observed.remote.project.id, checked.observed.remote.branchSha],
    ["verified", "Matches the receipt, the pushed commit and the source issue.", 1, PROJECT_ID, sha],
  );
  // The result shows what the records prove, and is still not a completion.
  assert.deepEqual([delivery.result, delivery.nextAction, delivery.retry], ["unverified", "inspect_remote", false]);
  for (const id of ["approved_revision", "check:" + CHECK, "pull_request"]) assert.equal(state(delivery, id), "satisfied", id);
  assert.equal(state(delivery, "guarantees"), "missing");
  assert.deepEqual([delivery.evidence.pushedSha, delivery.evidence.checkReceipts.deliveredRevision, delivery.evidence.pull.number], [sha, sha, 1]);

  // 2. The same without a review: policy allows the writes, and they are recorded and
  // confirmed the same way, with no approval to name.
  console.log("automatic push and merge request");
  before = refs();
  const second = await begin(automatic, "case-mr-open mr-branch=orbit/automatic mr-closes=ISSUE");
  delivery = await ended(second.run);
  stored = receipts(second.run);
  const pushed = head("orbit/automatic");
  assert.deepEqual(refs(), [...before, "refs/heads/orbit/automatic " + pushed].sort());
  assert.deepEqual(
    stored.map((r) => [r.intent.capability, r.intent.sha, r.intent.approvalId ?? null, r.confirmation?.sha]),
    [
      ["repo.push", pushed, null, pushed],
      ["merge_requests.create", pushed, null, pushed],
    ],
  );
  assert.equal(sql("select count(*) from approvals a join executions e on e.id=a.execution_id where e.team_run_id='" + second.run + "' and a.requested_action->>'connector'='gitlab'"), "0");
  checked = await verification(second.run);
  assert.deepEqual([checked.status, checked.observed.pull], ["verified", 2]);
  assert.deepEqual([delivery.result, state(delivery, "pull_request"), state(delivery, "check:" + CHECK)], ["unverified", "satisfied", "satisfied"]);

  // 3. A merge request that names no issue: GitLab would close nothing, so the issue
  // relation is not proven.
  console.log("merge request without the issue");
  const third = await begin(automatic, "case-mr-open mr-branch=orbit/unlinked");
  delivery = await ended(third.run);
  checked = await verification(third.run);
  assert.deepEqual(
    [checked.status, checked.reason],
    ["mismatched", "GitLab does not list issue #" + third.issue + " as closed by this merge request."],
  );
  // GitLab may still be catching up this soon after the run, so the result waits.
  assert.deepEqual([delivery.result, delivery.nextAction, state(delivery, "pull_request")], ["pending", "wait", "missing"]);

  // 4. The answer to the creation is lost. The write stays recorded without a result,
  // nothing is sent again, and the instance shows which merge request it left.
  console.log("lost reply");
  const fourth = await begin(automatic, "case-mr-open mr-branch=orbit/lost mr-closes=ISSUE");
  delivery = await ended(fourth.run);
  stored = receipts(fourth.run);
  assert.deepEqual(
    stored.map((r) => [r.intent.capability, r.confirmation !== null]),
    [
      ["repo.push", true],
      ["merge_requests.create", false],
    ],
  );
  assert.equal(posts("orbit/lost"), 1, "the creation was sent once");
  checked = await verification(fourth.run);
  assert.deepEqual(
    [checked.status, checked.reason, checked.observed.pull],
    ["verified", "Matches the recorded intent. GitLab's response was never received.", 4],
  );
  assert.deepEqual(delivery.evidence.writes, { recorded: 2, confirmed: 1, unconfirmed: 0, settledByCodeHost: 1, approvedWithoutRecord: 0 });
  assert.equal(delivery.result, "unverified");

  // Each write reached the stand-in while its own intent, and nothing else, was
  // recorded without a result.
  assert.deepEqual(arrivals, [
    "push while open: repo.push orbit/reviewed",
    "merge request while open: merge_requests.create orbit/reviewed",
    "push while open: repo.push orbit/automatic",
    "merge request while open: merge_requests.create orbit/automatic",
    "push while open: repo.push orbit/unlinked",
    "merge request while open: merge_requests.create orbit/unlinked",
    "push while open: repo.push orbit/lost",
    "merge request while open: merge_requests.create orbit/lost",
  ]);

  // 5. From here on only verification talks to the stand-in. The stored result
  // survives a restart; reading again writes nothing.
  console.log("restart, repeated reads and an outage");
  const quiet = requests.length;
  const kept = await verification(first.run);
  server.kill("SIGKILL");
  await require("node:events").once(server, "exit");
  await sleep(600);
  server = apiStart();
  await ready();
  assert.deepEqual(await verification(first.run), kept, "the stored result is the same after a restart");
  for (let i = 0; i < 3; i++) {
    const again = await request("team-runs/" + first.run + "/delivery/verify", {});
    assert.deepEqual([again.status, again.body.status], [200, "verified"]);
  }
  // The instance cannot be read: that is not an absence. ORBIT reads again by itself.
  outage = true;
  const down = (await request("team-runs/" + first.run + "/delivery/verify", {})).body;
  assert.deepEqual([down.status, down.reason, typeof down.nextCheckAt], ["unreadable", "GitLab answered 503 for the project.", "string"]);
  outage = false;
  sql("update bound_delivery_verifications set next_check_at=now() where team_run_id='" + first.run + "'");
  await until(async () => (await verification(first.run)).status === "verified", "the automatic re-read");
  // The restarted API also lists the project's issues for the queue. Everything else
  // is verification.
  const since = requests.slice(quiet);
  assert.deepEqual(
    since.filter((line) => !line.startsWith("GET ")),
    [],
    "nothing was written after the runs ended",
  );
  const after = since.filter((line) => !line.endsWith("/issues"));
  assert.ok(after.length >= 20, "verification read the stand-in");
  for (const line of after)
    assert.ok(
      line === "GET /api/v4/version" || line.startsWith("GET /api/v4/projects/" + PROJECT_ID),
      "verification reads the project by its id only: " + line,
    );

  // The run page, at a desktop and a phone width: the result and each requirement in
  // GitLab's words.
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  try {
    for (const width of [1280, 360]) {
      const page = await browser.newPage({ viewport: { width, height: 900 } });
      page.setDefaultTimeout(9000);
      await page.goto(web + "/agent-teams/runs/" + first.run);
      await page.getByText("Not verified").first().waitFor();
      const row = page.getByText("Merge request verified");
      await row.waitFor();
      await page.getByText("Verification available on GitLab").waitFor();
      assert.equal(await page.getByText(/Pull request|GitHub/).count(), 0, "a GitLab run does not speak of GitHub");
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      assert.ok(overflow <= 1, "the page is " + overflow + "px wider than the window");
      if (process.env.SHOTS) {
        await row.evaluate((element) => element.scrollIntoView({ block: "center" }));
        await sleep(350);
        await page.screenshot({ path: process.env.SHOTS + "/" + width + "-gitlab-delivery.png" });
      }
      await page.close();
    }
  } finally {
    await browser.close();
  }

  // What reached the stand-in in total: one creation per case, and never a merge, an
  // approval, a pipeline, a status or a change to a merge request.
  assert.deepEqual(merges.map((merge) => merge.source_branch), ["orbit/reviewed", "orbit/automatic", "orbit/unlinked", "orbit/lost"]);
  assert.ok(!requests.some((line) => /\/merge$|\/approve$|pipelines|statuses|^(PUT|DELETE) .*merge_requests/.test(line)));
  // The unlinked merge request, once the settle time is over: decided, not completed,
  // and never started again.
  await until(async () => (await request("team-runs/" + third.run)).body.run.delivery.result !== "pending", "the settled result", 800);
  delivery = (await request("team-runs/" + third.run)).body.run.delivery;
  assert.deepEqual(
    [delivery.result, delivery.nextAction, delivery.retry, delivery.reason],
    [
      "partial",
      "inspect_remote",
      false,
      "A branch was pushed, but no merge request was verified. GitLab does not list issue #" + third.issue + " as closed by this merge request.",
    ],
  );
  console.log("writes recorded before I/O:", arrivals.length, "| verification requests after the runs:", after.length, "all GET");
}

main()
  .then(() => console.log("GitLab delivery journey passed"))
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
