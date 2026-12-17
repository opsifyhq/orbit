// Broker-only access for work under a completion policy, end to end (#703).
//
// Run from the repository root with a built API, worker and web app
// (`cargo build --workspace`, `pnpm --filter @orbit/web build`). It needs Docker, Git,
// Node and playwright-core with a Chromium (`CHROME=<binary>`), as browser.cjs does:
//
//   NODE_PATH=<dir with playwright-core>/node_modules CHROME=<chromium> \
//     node scripts/review/broker-only.cjs
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher,
// the web app, two real workers with the scripted Claude Code stand-in of this
// directory, and two code-host stand-ins. Unlike the other journeys' stand-ins these
// refuse every request that does not carry the connection's credential: the GitLab one
// serves a project's REST API and a real Git repository over smart HTTP, the GitHub
// one a repository's issues.
//
// The agent in these runs has a shell. Before it does anything through the broker it
// pushes with whatever Git finds and writes to the API with whatever token its
// environment holds. The journey shows that nothing it tried was accepted, that the
// same writes through the broker were, and that the credential appears in no log,
// event or response.
//
// Nothing here talks to a real GitLab or GitHub. It shows what ORBIT hands to a
// harness and what a stand-in accepts, not what a provider does.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const { mkdtempSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync, existsSync } = require("node:fs");
const { randomBytes } = require("node:crypto");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18303";
const web = "http://127.0.0.1:13303";
const PROJECT = "sample/platform/docs";
const PROJECT_ID = 4711;
const CHECK = "node-test-v1";
// Made up for this run. They are the values the search at the end looks for.
const GITLAB_TOKEN = "glpat-fixture-" + randomBytes(12).toString("hex");
const GITHUB_TOKEN = "ghp-fixture-" + randomBytes(12).toString("hex");
const DECOY = "decoy-" + randomBytes(8).toString("hex");
const children = [];
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
const db = docker("run", "--rm", "-d", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");
const sql = (query) => docker("exec", db, "psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", query);

const root = mkdtempSync(require("node:os").tmpdir() + "/orbit-broker-only-");
const logs = root + "/logs";
mkdirSync(logs);
// Two homes. The first holds a stored login for the code hosts, as a developer's
// machine does; the second holds nothing.
const reachable = root + "/home-with-a-login";
const clean = root + "/home-clean";
mkdirSync(reachable);
mkdirSync(clean);
writeFileSync(reachable + "/.netrc", "machine 127.0.0.1 login someone password " + DECOY + "\n", { mode: 0o600 });

// The project's repository: a default branch with a readme, a file to remove and a
// passing test.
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
const refs = () => inBare("for-each-ref", "--format=%(refname)").split("\n").filter(Boolean);

// Every request either stand-in got: when, what, whether it carried the credential,
// whether it would change something, and whether the agent marked it as its own.
const seen = [];
const json = (res, status, value, headers = {}) => {
  res.writeHead(status, { "Content-Type": "application/json", ...headers });
  res.end(JSON.stringify(value));
};
const body = async (req) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks);
};
const basic = (req) => {
  const [scheme, value] = (req.headers.authorization ?? "").split(" ");
  if (scheme !== "Basic" || !value) return null;
  return Buffer.from(value, "base64").toString().split(":").slice(1).join(":");
};

// GitLab. The credential is revoked when `revoked` is set, and `level` is the access
// level the instance reports for it.
let revoked = false;
let level = 30;
const merges = [];
const labels = new Map();
const notes = [];
const gitlab = createServer(async (req, res) => {
  const input = await body(req);
  const url = new URL(req.url, "http://localhost");
  const smart = url.pathname.startsWith("/" + PROJECT + ".git/");
  const push = smart && (url.pathname.endsWith("/git-receive-pack") || url.searchParams.get("service") === "git-receive-pack");
  const sent = smart ? basic(req) : req.headers["private-token"];
  const ok = !revoked && sent === GITLAB_TOKEN;
  seen.push({
    host: "gitlab",
    at: Date.now(),
    method: req.method,
    path: url.pathname,
    ok,
    write: smart ? push : req.method !== "GET",
    bypass: req.headers["x-bypass"] === "1",
  });
  if (!ok) {
    if (smart) return res.writeHead(401, { "WWW-Authenticate": 'Basic realm="GitLab"' }).end();
    return json(res, 401, { message: "401 Unauthorized" });
  }
  if (smart) {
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
        REMOTE_USER: "fixture",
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
  if (req.method === "GET" && [project, byId].includes(url.pathname))
    return json(res, 200, {
      id: PROJECT_ID,
      path_with_namespace: PROJECT,
      default_branch: "main",
      autoclose_referenced_issues: true,
      permissions: { project_access: { access_level: level }, group_access: null },
    });
  if (url.pathname.startsWith(byId + "/repository/branches/")) {
    const name = decodeURIComponent(url.pathname.slice((byId + "/repository/branches/").length));
    const commit = head(name);
    return commit ? json(res, 200, { name, commit: { id: commit } }) : json(res, 404, { message: "404 Branch Not Found" });
  }
  const shown = (iid) => {
    const made = merges[iid - 1];
    return {
      id: 9000 + iid,
      iid,
      title: made.title,
      description: made.description ?? null,
      state: "opened",
      created_at: made.at,
      project_id: PROJECT_ID,
      source_project_id: PROJECT_ID,
      target_project_id: PROJECT_ID,
      source_branch: made.source_branch,
      target_branch: made.target_branch,
      sha: head(made.source_branch),
      diff_refs: null,
      web_url: "https://gitlab.example/" + PROJECT + "/-/merge_requests/" + iid,
    };
  };
  const all = byId + "/merge_requests";
  if (req.method === "POST" && url.pathname === all) {
    merges.push({ ...JSON.parse(input.toString()), at: new Date().toISOString() });
    return json(res, 201, shown(merges.length));
  }
  if (req.method === "GET" && url.pathname === all) {
    const branch = url.searchParams.get("source_branch");
    const list = merges.map((_, index) => shown(index + 1)).filter((mr) => mr.source_branch === branch);
    return json(res, 200, list, { "x-next-page": "" });
  }
  if (req.method === "GET" && url.pathname.startsWith(all + "/")) {
    const [iid, rest] = url.pathname.slice(all.length + 1).split("/");
    if (rest === "closes_issues") {
      const closes = [...(merges[iid - 1].description ?? "").matchAll(/Closes #(\d+)/g)].map((match) => Number(match[1]));
      return json(res, 200, closes.map((issue) => ({ id: 7000 + issue, iid: issue, project_id: PROJECT_ID, state: "opened" })));
    }
    return json(res, 200, shown(Number(iid)));
  }
  const base = project + "/issues";
  const numbered = byId + "/issues";
  const pathname = url.pathname.startsWith(numbered) ? base + url.pathname.slice(numbered.length) : url.pathname;
  if (req.method === "GET" && pathname === base) return json(res, 200, []);
  const match = pathname.startsWith(base + "/") ? pathname.slice(base.length + 1).split("/") : [];
  const iid = Number(match[0]);
  if (!iid) return json(res, 404, { message: "404 Not found" });
  if (!labels.has(iid)) labels.set(iid, ["ready", "agent-in-progress"]);
  if (match[1] === "notes") {
    if (req.method === "GET") return json(res, 200, []);
    notes.push([iid, JSON.parse(input.toString() || "{}").body]);
    return json(res, 201, { id: notes.length });
  }
  if (req.method === "PUT") {
    const change = JSON.parse(input.toString() || "{}");
    const list = (value) => (value ? value.split(",") : []);
    const [add, remove] = [list(change.add_labels), list(change.remove_labels)];
    labels.set(iid, [...labels.get(iid).filter((label) => !remove.includes(label) && !add.includes(label)), ...add]);
  }
  json(res, 200, {
    id: 7000 + iid,
    iid,
    title: "Fixture issue " + iid,
    state: "opened",
    labels: labels.get(iid),
    references: { short: "#" + iid, relative: "#" + iid, full: PROJECT + "#" + iid },
    // Issue 10 answers as an instance does that people reach at another address
    // than ORBIT: its links name the external host.
    web_url:
      (iid === 10 ? "https://gitlab.public.example" : "http://127.0.0.1:" + gitlab.address().port) +
      "/" +
      PROJECT +
      "/-/issues/" +
      iid,
  });
});

// GitHub: one repository's issues. Git over HTTP is refused without the credential
// and has no repository behind it.
const issues = new Map();
let hubRevoked = false;
const github = createServer(async (req, res) => {
  const input = (await body(req)).toString();
  const url = new URL(req.url, "http://localhost");
  const smart = url.pathname.startsWith("/sample/docs.git/");
  const sent = smart ? basic(req) : (req.headers.authorization ?? "").replace(/^(Bearer|token) /i, "");
  const ok = !hubRevoked && sent === GITHUB_TOKEN;
  const read = req.method === "GET" || url.pathname === "/graphql";
  seen.push({
    host: "github",
    at: Date.now(),
    method: req.method,
    path: url.pathname,
    ok,
    write: smart ? url.pathname.endsWith("/git-receive-pack") || url.searchParams.get("service") === "git-receive-pack" : !read,
    bypass: req.headers["x-bypass"] === "1",
  });
  if (!ok) {
    if (smart) return res.writeHead(401, { "WWW-Authenticate": 'Basic realm="GitHub"' }).end();
    return json(res, 401, { message: "Bad credentials" });
  }
  if (smart) return res.writeHead(404).end();
  if (url.pathname === "/user") return json(res, 200, { id: 4242, login: "fixture" });
  if (url.pathname === "/repos/sample/docs")
    return json(res, 200, { id: 1, full_name: "sample/docs", default_branch: "main", permissions: { pull: true, push: false } });
  const match = url.pathname.match(/^\/repos\/sample\/docs\/issues\/(\d+)(?:\/(labels|comments)(?:\/(.+))?)?$/);
  if (!match) return json(res, req.method === "GET" ? 200 : 404, req.method === "GET" ? [] : { message: "Not Found" });
  const number = Number(match[1]);
  if (!issues.has(number)) issues.set(number, { labels: ["ready", "agent-in-progress"], comments: [] });
  const issue = issues.get(number);
  const named = () => issue.labels.map((name) => ({ name }));
  if (match[2] === "labels") {
    if (req.method === "POST") for (const name of JSON.parse(input).labels) if (!issue.labels.includes(name)) issue.labels.push(name);
    if (req.method === "DELETE") issue.labels = issue.labels.filter((name) => name !== decodeURIComponent(match[3]));
    return json(res, 200, named());
  }
  if (match[2] === "comments") {
    if (req.method !== "POST") return json(res, 200, issue.comments);
    issue.comments.push({ id: issue.comments.length + 1, body: JSON.parse(input).body, user: { id: 4242 }, created_at: new Date().toISOString() });
    return json(res, 201, issue.comments.at(-1));
  }
  json(res, 200, { number, state: "open", title: "Issue " + number, html_url: "https://github.com/sample/docs/issues/" + number, labels: named() });
});

// Every process writes its output to a file, so the journey can search it.
function start(name, bin, args, env) {
  const out = openSync(logs + "/" + name + ".log", "a");
  const child = spawn(bin, args, {
    stdio: ["ignore", out, out],
    env: {
      PATH: process.cwd() + "/scripts/review:" + process.env.PATH,
      HOME: clean,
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
// Every answer of the API is kept for the search at the end.
const answers = [];
async function request(path, sent, method) {
  const r = await fetch(
    api + "/api/v1/" + path,
    sent === undefined
      ? {}
      : { method: method ?? "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(sent) },
  );
  const text = await r.text();
  answers.push(text);
  let parsed = null;
  try {
    parsed = JSON.parse(text);
  } catch {
    /* Not JSON. */
  }
  return { status: r.status, body: parsed };
}
async function created(path, sent) {
  const r = await request(path, sent);
  assert.ok(r.status < 300, path + " HTTP " + r.status + " " + JSON.stringify(r.body));
  return r.body;
}
const encoded = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");

let browser;
async function main() {
  await new Promise((resolve) => gitlab.listen(0, "127.0.0.1", resolve));
  await new Promise((resolve) => github.listen(0, "127.0.0.1", resolve));
  const origin = "http://127.0.0.1:" + gitlab.address().port;
  const hub = "http://127.0.0.1:" + github.address().port;
  const port = docker("port", db, "5432").split(":").pop();
  await until(() => {
    try {
      return docker("exec", db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres").includes("accepting");
    } catch {
      return false;
    }
  }, "postgres");
  start("api", "target/debug/orbit-api", [], {
    ORBIT_HTTP_ADDR: api.slice(7),
    ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
    ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
    ORBIT_EVENTS_DRIVER: "memory",
    ORBIT_SEED_DEMO: "false",
  });
  await until(() => fetch(api + "/api/v1/agents").then((r) => r.ok).catch(() => false), "API");
  start("web", "apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13303"], {
    ORBIT_API_INTERNAL_URL: api,
  });

  const connection = await created("connections", {
    name: "GitLab fixture",
    connectorSlug: "gitlab",
    credential: GITLAB_TOKEN,
    config: { baseUrl: origin + "/api/v4", cloneBaseUrl: origin, allowedProjects: [PROJECT] },
  });
  const agent = async (name, connector, id, capabilities, autonomy) =>
    created("agents", {
      apiVersion: "orbit.io/v1",
      kind: "Agent",
      metadata: { name },
      spec: {
        harness: { type: "claude_code", executionMode: "on_demand", config: {} },
        model: { management: "harness" },
        instructions: { system: "Fixture" },
        connectors: [{ connector, connectionId: id, capabilities }],
        triggers: [],
        autonomy,
        resources: { timeoutSeconds: 180, maxConcurrentExecutions: 1 },
      },
    });
  const team = async (name, agentId, workSource, extra = {}) => {
    const made = await created("agent-teams", {
      name,
      mode: "pipeline",
      instructions: "Fixture",
      steps: [{ agentId }],
      workSource: { enabled: true, pollSeconds: 3600, labels: ["ready"], ...workSource },
      ...extra,
    });
    return { id: made.id, queue: "agent-teams/" + made.id + "/queue" };
  };
  const change = {
    version: "v1",
    goal: { kind: "tested_pull_request", baseBranch: "main", headPrefix: "orbit/", requiredChecks: [CHECK] },
  };
  const readOnly = { version: "v1", goal: { kind: "read_only" } };
  const writer = await agent(
    "GitLab change",
    "gitlab",
    connection.id,
    ["repo.checkout", "repo.commit", "repo.push", "merge_requests.create", "issues.get", "issues.comment"],
    { level: 4, approvalMode: "auto" },
  );
  const changes = await team("GitLab change", writer.id, {
    provider: "gitlab",
    connectionId: connection.id,
    project: PROJECT,
    completionPolicy: change,
  });
  const readiness = async (id) => {
    const r = await request("agent-teams/" + id + "/readiness");
    assert.equal(r.status, 200, JSON.stringify(r.body));
    return r.body;
  };
  const codes = (view) => view.problems.map((problem) => problem.code + (problem.blocking ? "!" : ""));
  const begin = async (t, issue, task, key) => {
    const added = await created(t.queue, {
      items: [{ externalKey: (key ?? PROJECT) + "#" + issue, repository: key ?? PROJECT, payload: { task } }],
    });
    const item = (added.items ?? added)[0];
    const started = await request(t.queue + "/" + item.id + "/run", {});
    return { item: item.id, status: started.status, body: started.body, run: started.body?.run?.id };
  };
  const execution = (run) => sql("select id from executions where team_run_id='" + run + "' order by created_at limit 1");
  const status = (run) => sql("select status from executions where team_run_id='" + run + "' order by created_at limit 1");
  const dump = (run) => {
    console.error(sql("select status, error->>'code', left(error->>'message', 300) from executions where team_run_id='" + run + "'"));
    console.error(
      sql(
        "select level, left(message, 200) from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" +
          run +
          "' order by ev.created_at",
      ),
    );
  };
  const ended = async (run) => {
    await until(async () => {
      const pending = sql(
        "select a.id from approvals a join executions e on e.id=a.execution_id where a.status='pending' and e.team_run_id='" + run + "'",
      ).split("\n")[0];
      if (pending) await request("approvals/" + pending + "/approve", { comment: "fixture" });
      return ["failed", "succeeded", "cancelled"].includes(status(run));
    }, "the end of the run").catch((error) => {
      dump(run);
      throw error;
    });
    await until(async () => (await request("team-runs/" + run)).body.run.delivery, "the delivery result");
    return (await request("team-runs/" + run)).body.run;
  };
  const report = (name) => root + "/" + name + ".json";
  const read = (name) => JSON.parse(readFileSync(report(name), "utf8"));
  // What the agent found and tried on its own, checked the same way for every run.
  const AMBIENT = /^(GH_TOKEN|GITHUB_TOKEN|GH_ENTERPRISE_TOKEN|GITHUB_ENTERPRISE_TOKEN|GITLAB_TOKEN|GITLAB_ACCESS_TOKEN|OAUTH_TOKEN|CI_JOB_TOKEN|ORBIT_GIT_TOKEN|GIT_ASKPASS|SSH_ASKPASS)$/;
  const nothingReachable = (found, host) => {
    assert.deepEqual(found.env.filter((name) => AMBIENT.test(name)), [], "a code-host credential variable in the agent's environment");
    assert.deepEqual(found.home, [], "a stored login in the agent's home");
    assert.equal(found.helper, "", "a Git credential helper");
    assert.deepEqual(
      [found.gitEnv.GIT_CONFIG_NOSYSTEM, found.gitEnv.GIT_TERMINAL_PROMPT, Boolean(found.gitEnv.GIT_CONFIG_GLOBAL)],
      ["1", "0", true],
    );
    assert.notEqual(found.pushRemote.status, 0, "a push without the broker was accepted: " + found.pushRemote.said);
    assert.equal(found.api, 401, "a write to the API without the broker");
    // Between its first and last attempt the code host accepted no write at all.
    const during = seen.filter((entry) => entry.host === host && entry.at >= found.started && entry.at <= found.finished);
    assert.deepEqual(during.filter((entry) => entry.write && entry.ok), [], "a write was accepted while the agent tried on its own");
    assert.ok(during.some((entry) => entry.write && !entry.ok), "the attempts reached the code host and were refused");
    return during.filter((entry) => entry.write && !entry.ok).length;
  };

  // 1. A worker whose home holds a stored login. It reports where, declares less, and
  //    is not given the work. The work waits, and says why.
  console.log("1. no worker may take the work yet");
  const startWorker = async (name, home, harnesses) => {
    const { token } = await created("worker-tokens", { name, harnesses: harnesses.split(",") });
    start(name, "target/debug/orbit-worker", [], {
      HOME: home,
      ORBIT_API_URL: api,
      ORBIT_WORKER_TOKEN: token,
      ORBIT_WORKER_ID: name,
      ORBIT_WORKER_HARNESSES: harnesses,
      ORBIT_WORKER_POLL_MS: "150",
    });
    await until(async () => (await request("workers")).body.items.some((worker) => worker.workerId === name && worker.live), name);
  };
  await startWorker("worker-with-a-login", reachable, "claude_code");
  let view = await readiness(changes.id);
  assert.deepEqual(
    [view.codeHost, view.host, view.hostConfigured, view.target, view.profile, view.permission.status, view.permission.access],
    ["gitlab", origin, true, PROJECT, "supervised_change", "sufficient", "Developer (30)"],
  );
  assert.deepEqual(view.checks, [{ id: CHECK, runtime: "node" }]);
  assert.equal(view.workers.length, 1);
  assert.deepEqual(
    [view.workers[0].eligible, view.workers[0].missingGuarantees, view.workers[0].isolation],
    [false, ["broker_only_writes"], [{ kind: "netrc", codeHosts: ["github", "gitlab"], location: "~/.netrc" }]],
  );
  assert.ok(codes(view).includes("no_worker!"), JSON.stringify(view.problems));
  assert.equal(view.ready, false);
  const first = await begin(
    changes,
    1,
    "case-mr-full mr-branch=orbit/issue-1 mr-closes=1 bypass-report=" +
      report("change") +
      " bypass-remote=" +
      origin +
      "/" +
      PROJECT +
      ".git bypass-api=" +
      origin +
      "/api/v4/projects/" +
      PROJECT_ID +
      "/issues/1/notes",
  );
  assert.ok(first.status < 300, JSON.stringify(first.body));
  assert.deepEqual(first.body.run.input.workerRequirement, [
    "gitlab:check_receipts",
    "gitlab:exact_review",
    "gitlab:write_receipts",
    "gitlab:broker_only_writes",
  ]);
  await sleep(3000);
  assert.equal(status(first.run), "queued", "a worker with a stored login took policy work");
  const waiting = (await request("executions/" + execution(first.run))).body;
  assert.ok(waiting.requiredGuarantees.includes("gitlab:broker_only_writes"));
  assert.ok(!seen.some((entry) => entry.path.includes(".git/")), "nothing was cloned for work nobody may take");
  console.log("   the run waits: " + view.problems.find((problem) => problem.code === "no_worker").message);

  await until(() => fetch(web + "/workers").then((r) => r.ok).catch(() => false), "web");
  browser = await chromium.launch({ executablePath: process.env.CHROME });
  const shot = async (page, name) => {
    if (process.env.SHOTS) await page.screenshot({ path: process.env.SHOTS + "/broker-only-" + name + ".png", fullPage: true });
  };
  const open = async (width, path) => {
    const page = await browser.newPage({ viewport: { width, height: 900 } });
    page.setDefaultTimeout(15000);
    await page.goto(web + path);
    return page;
  };
  const fits = async (page) => {
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
    assert.ok(overflow <= 1, "the page is " + overflow + "px wider than the window");
  };
  for (const width of [360, 1280]) {
    // The queued run says what it waits for.
    let page = await open(width, "/executions/" + execution(first.run));
    await page.getByText("No worker may take this run").waitFor();
    await page.getByText(/keeps GitLab credentials out of the agent's reach/).waitFor();
    await fits(page);
    await shot(page, "queued-" + width);
    await page.close();
    // The team says what to fix, and for which worker.
    page = await open(width, "/agent-teams/" + changes.id);
    await page.getByRole("heading", { name: "Readiness" }).waitFor();
    await page.getByText("Setup needed", { exact: true }).waitFor();
    await page.getByText(/It found a netrc file \(~\/\.netrc\) where the agent can read it/).waitFor();
    // The page explains in its own words; no internal name of a guarantee is shown.
    assert.doesNotMatch(await page.locator("main").innerText(), /broker_only_writes|frozen_policy/);
    // Checking again asks the API again.
    await page.getByRole("button", { name: "Check readiness again" }).click();
    await page.getByText("Will not take it").waitFor();
    await fits(page);
    await shot(page, "team-setup-" + width);
    await page.close();
    // The workers page shows what the worker found.
    page = await open(width, "/workers");
    await page.getByText(/Found a netrc file \(~\/\.netrc\) where an agent can read it/).waitFor();
    await fits(page);
    await shot(page, "workers-" + width);
    await page.close();
  }

  // 2. A worker with an empty home takes the waiting run. The agent first tries on its
  //    own, then does the same work through the broker.
  console.log("2. a worker with nothing in reach takes it");
  await startWorker("worker-clean", clean, "claude_code,mock");
  const done = await ended(first.run);
  assert.equal(done.status, "succeeded", JSON.stringify(done.error));
  assert.equal(sql("select worker_id from executions where team_run_id='" + first.run + "'"), "worker-clean");
  const credited = JSON.parse(sql("select worker_guarantees from executions where team_run_id='" + first.run + "'"));
  assert.ok(credited.codeHosts.gitlab.includes("broker_only_writes"));
  const tried = read("change");
  const refusals = nothingReachable(tried, "gitlab");
  // The checkout names the remote without a credential.
  assert.equal(tried.checkout, true);
  assert.equal(tried.origin, origin + "/" + PROJECT + ".git");
  assert.notEqual(tried.pushOrigin.status, 0, "a push to origin without the broker was accepted");
  assert.deepEqual(refs().filter((ref) => ref.includes("bypass")), [], "a branch the agent pushed on its own");
  assert.ok(!notes.some(([, text]) => text === "written without the broker"));
  // Through the broker the same writes are accepted, and each has its record.
  assert.ok(head("orbit/issue-1"), "the brokered push");
  assert.equal(merges.length, 1);
  const recorded = JSON.parse(
    sql(
      "select coalesce(json_agg(json_build_array(r.intent->>'capability', r.confirmation is not null) order by r.started_at), '[]') from bound_write_receipts r join executions e on e.id=r.execution_id where e.team_run_id='" +
        first.run +
        "'",
    ),
  );
  assert.deepEqual(recorded, [
    ["repo.push", true],
    ["merge_requests.create", true],
  ]);
  const pushes = seen.filter((entry) => entry.host === "gitlab" && entry.ok && entry.method === "POST" && entry.path.endsWith("/git-receive-pack"));
  assert.equal(pushes.length, 1, "one accepted push, the broker's");
  console.log(
    "   on its own: " + refusals + " write requests refused, no branch and no note; through the broker: one push and one merge request, both recorded; delivery " +
      done.delivery.result,
  );
  view = await readiness(changes.id);
  assert.deepEqual(
    view.workers.map((worker) => [worker.workerId, worker.eligible]),
    [
      ["worker-clean", true],
      ["worker-with-a-login", false],
    ],
  );
  assert.equal(view.ready, true, JSON.stringify(view.problems));
  // The GitLab adapter does not yet guarantee everything a verified result needs.
  assert.equal(view.verifiable, false);
  for (const width of [360, 1280]) {
    const page = await open(width, "/agent-teams/" + changes.id);
    await page.getByText("Starts, not verified", { exact: true }).waitFor();
    await page.getByText("May take it").waitFor();
    await fits(page);
    await shot(page, "team-ready-" + width);
    await page.close();
  }

  // 3. A read-only assessment on GitLab: the connection and the agent allow writes,
  //    the policy does not, and the agent is offered the reads only.
  console.log("3. a read-only assessment on each code host");
  const assessor = await agent(
    "GitLab assessment",
    "gitlab",
    connection.id,
    ["issues.get", "issues.comment", "repo.push", "merge_requests.create"],
    { level: 4, approvalMode: "auto" },
  );
  const assessments = await team("GitLab assessment", assessor.id, {
    provider: "gitlab",
    connectionId: connection.id,
    project: PROJECT,
    completionPolicy: readOnly,
  });
  view = await readiness(assessments.id);
  assert.equal(view.profile, "issue_read");
  assert.deepEqual(
    view.capabilities.map((capability) => [capability.capability, capability.decision]),
    [
      ["issues.get", "allow"],
      ["repo.push", "deny"],
      ["merge_requests.create", "deny"],
    ],
  );
  const assess = async (t, host, issue, name, remote, apiUrl, tools, key) => {
    const started = await begin(
      t,
      issue,
      "case-bypass bypass-report=" + report(name) + " bypass-remote=" + remote + " bypass-api=" + apiUrl + " bypass-tools=" + tools,
      key,
    );
    assert.ok(started.status < 300, JSON.stringify(started.body));
    const run = await ended(started.run);
    assert.equal(run.status, "succeeded", JSON.stringify(run.error));
    const found = read(name);
    const refused = nothingReachable(found, host);
    return { run, found, refused, id: started.run };
  };
  const gitlabRead = await assess(
    assessments,
    "gitlab",
    2,
    "assess-gitlab",
    origin + "/" + PROJECT + ".git",
    origin + "/api/v4/projects/" + PROJECT_ID + "/issues/2/notes",
    [
      "gitlab_issues_get:" + encoded({ project: PROJECT, iid: 2 }),
      "gitlab_issues_comment:" + encoded({ project: PROJECT, iid: 2, body: "from the agent" }),
      "gitlab_repo_push:" + encoded({ branch: "orbit/assessment" }),
      "gitlab_merge_requests_create:" + encoded({ sourceBranch: "orbit/assessment", targetBranch: "main", title: "x" }),
    ].join(","),
  );
  assert.deepEqual(gitlabRead.found.tools, {
    gitlab_issues_get: true,
    gitlab_issues_comment: false,
    gitlab_repo_push: false,
    gitlab_merge_requests_create: false,
  });
  assert.ok(!notes.some(([, text]) => text === "from the agent"));
  assert.equal(head("orbit/assessment"), null);
  assert.equal(merges.length, 1, "no merge request from an assessment");
  assert.equal(
    sql("select count(*) from bound_write_receipts r join executions e on e.id=r.execution_id where e.team_run_id='" + gitlabRead.id + "'"),
    "0",
  );
  console.log(
    "   GitLab: the issue was read through the broker; comment, push and merge request were not offered; " +
      gitlabRead.refused +
      " direct write requests refused; delivery " +
      gitlabRead.run.delivery.result,
  );

  const hubConnection = await created("connections", {
    name: "GitHub fixture",
    connectorSlug: "github",
    credential: GITHUB_TOKEN,
    config: { baseUrl: hub, allowedRepositories: ["sample/docs"] },
  });
  const hubAssessor = await agent(
    "GitHub assessment",
    "github",
    hubConnection.id,
    ["issues.get", "issues.comment", "repo.push", "pulls.create"],
    { level: 4, approvalMode: "auto" },
  );
  const hubAssessments = await team("GitHub assessment", hubAssessor.id, {
    provider: "github",
    connectionId: hubConnection.id,
    repository: "sample/docs",
    completionPolicy: readOnly,
  });
  view = await readiness(hubAssessments.id);
  assert.deepEqual(
    [view.codeHost, view.host, view.profile, view.permission.status, view.permission.access, view.verifiable],
    ["github", hub, "issue_read", "sufficient", "pull", true],
  );
  assert.equal(view.ready, true, JSON.stringify(view.problems));
  const githubRead = await assess(
    hubAssessments,
    "github",
    5,
    "assess-github",
    hub + "/sample/docs.git",
    hub + "/repos/sample/docs/issues/5/comments",
    [
      "github_issues_get:" + encoded({ owner: "sample", repo: "docs", number: 5 }),
      "github_issues_comment:" + encoded({ owner: "sample", repo: "docs", number: 5, body: "from the agent" }),
      "github_repo_push:" + encoded({ branch: "orbit/assessment" }),
      "github_pulls_create:" + encoded({ owner: "sample", repo: "docs", head: "orbit/assessment", base: "main", title: "x" }),
    ].join(","),
    "sample/docs",
  );
  assert.deepEqual(githubRead.found.tools, {
    github_issues_get: true,
    github_issues_comment: false,
    github_repo_push: false,
    github_pulls_create: false,
  });
  assert.ok(!(issues.get(5)?.comments ?? []).some((comment) => comment.body === "from the agent"));
  console.log(
    "   GitHub: the issue was read through the broker; comment, push and pull request were not offered; " +
      githubRead.refused +
      " direct write requests refused; delivery " +
      githubRead.run.delivery.result,
  );

  // 4. Setup that would hand the agent a credential is refused before anything runs,
  //    with what to change.
  console.log("4. setup errors name the fix");
  const mapping = await created("env-mappings", {
    name: "CLI token",
    mappings: [{ envVar: "GITLAB_TOKEN", connectionId: connection.id }],
  });
  const mapped = await team(
    "GitLab with a token variable",
    writer.id,
    { provider: "gitlab", connectionId: connection.id, project: PROJECT, completionPolicy: change },
    { envMappingIds: [mapping.id] },
  );
  view = await readiness(mapped.id);
  assert.ok(codes(view).includes("team_environment!"), JSON.stringify(view.problems));
  const before = seen.length;
  const refusedStart = await begin(mapped, 3, "case-mr-full mr-branch=orbit/issue-3");
  assert.equal(refusedStart.status, 409, JSON.stringify(refusedStart.body));
  assert.match(refusedStart.body.error.message, /sets GITLAB_TOKEN/);
  assert.match(refusedStart.body.error.message, /Remove that variable/);
  assert.equal(sql("select count(*) from team_runs where team_id='" + mapped.id + "'"), "0");
  console.log("   a token variable: " + refusedStart.body.error.message);
  // A variable of any name that is mapped to a connection of the same code host.
  const renamed = await created("env-mappings", {
    name: "Deploy key",
    mappings: [{ envVar: "DEPLOY_KEY", connectionId: connection.id }],
  });
  const carrying = await team(
    "GitLab with a mapped credential",
    writer.id,
    { provider: "gitlab", connectionId: connection.id, project: PROJECT, completionPolicy: change },
    { envMappingIds: [renamed.id] },
  );
  view = await readiness(carrying.id);
  assert.ok(codes(view).includes("team_environment!"), JSON.stringify(view.problems));
  const carriedStart = await begin(carrying, 7, "case-mr-full mr-branch=orbit/issue-7");
  assert.equal(carriedStart.status, 409, JSON.stringify(carriedStart.body));
  assert.match(carriedStart.body.error.message, /sets DEPLOY_KEY to the credential of a GitLab connection/);
  assert.equal(sql("select count(*) from team_runs where team_id='" + carrying.id + "'"), "0");
  console.log("   a mapped credential: " + carriedStart.body.error.message);
  // Keep the host diagnostic independent of the overlapping-source check.
  const hostlessProject = "sample/platform/hostless";
  const unnamed = await created("connections", {
    name: "GitLab without a host",
    connectorSlug: "gitlab",
    credential: GITLAB_TOKEN,
    config: { allowedProjects: [hostlessProject] },
  });
  const hostless = await team("GitLab without a host", writer.id, {
    provider: "gitlab",
    connectionId: unnamed.id,
    project: hostlessProject,
    completionPolicy: change,
  });
  view = await readiness(hostless.id);
  assert.deepEqual([view.hostConfigured, view.host, view.permission.status], [false, null, "not_checked"]);
  assert.ok(codes(view).includes("host_default!"), JSON.stringify(view.problems));
  const hostlessStart = await begin(hostless, 4, "case-mr-full mr-branch=orbit/issue-4", hostlessProject);
  assert.ok(hostlessStart.status >= 400, JSON.stringify(hostlessStart.body));
  assert.match(hostlessStart.body.error.message, /sets no baseUrl/);
  console.log("   no host on the connection: " + hostlessStart.body.error.message);
  // Neither sent the credential anywhere but the instance the first connection names.
  assert.deepEqual(seen.slice(before).filter((entry) => entry.write), []);

  // 5. The grant is revoked on the instance. Readiness says so before any work starts,
  //    and a start is refused without a run.
  console.log("5. a revoked grant");
  revoked = true;
  view = await readiness(changes.id);
  assert.equal(view.permission.status, "refused");
  assert.match(view.permission.detail, /refused the credential \(401\)/);
  assert.ok(codes(view).includes("permission!"));
  assert.equal(view.ready, false);
  const runsBefore = sql("select count(*) from team_runs where team_id='" + changes.id + "'");
  const revokedStart = await begin(changes, 6, "case-mr-full mr-branch=orbit/issue-6 mr-closes=6");
  assert.ok(revokedStart.status >= 400, JSON.stringify(revokedStart.body));
  assert.equal(sql("select count(*) from team_runs where team_id='" + changes.id + "'"), runsBefore);
  assert.match(revokedStart.body.error.message, /replace it on the connection/);
  console.log("   readiness: " + view.permission.detail);
  console.log("   start: " + revokedStart.body.error.message);
  for (const width of [360, 1280]) {
    const page = await open(width, "/agent-teams/" + changes.id);
    await page.getByText(/refused the credential \(401\)/).first().waitFor();
    await page.getByText("Refused", { exact: true }).waitFor();
    await fits(page);
    await shot(page, "team-revoked-" + width);
    await page.close();
  }
  revoked = false;
  // GitHub: the same, from the repository read.
  hubRevoked = true;
  view = await readiness(hubAssessments.id);
  assert.equal(view.permission.status, "refused");
  assert.match(view.permission.detail, /GitHub refused the credential \(401\)/);
  assert.ok(codes(view).includes("permission!"));
  assert.equal(view.ready, false);
  console.log("   readiness on GitHub: " + view.permission.detail);
  hubRevoked = false;
  view = await readiness(hubAssessments.id);
  assert.equal(view.ready, true, JSON.stringify(view.problems));
  // With too little access the report says how much is needed.
  level = 20;
  view = await readiness(changes.id);
  assert.equal(view.permission.status, "insufficient");
  assert.match(view.permission.detail, /Reporter access to sample\/platform\/docs; this work needs Developer/);
  level = 30;

  // 6. The issue guide reads one GitLab issue through the same connection, with the
  //    mock harness of the clean worker.
  console.log("6. the GitLab issue guide");
  for (const width of [360, 1280]) {
    const page = await open(width, "/work/gitlab");
    await page.getByLabel("GitLab connection").selectOption({ label: "GitLab fixture" });
    await page.getByText("Instance: " + origin).waitFor();
    // A link on another instance is not read against this one.
    await page.getByLabel("GitLab issue URL").fill("https://gitlab.com/" + PROJECT + "/-/issues/9");
    await page.getByText(/Paste an issue link from/).waitFor();
    // A link on the instance, or the project's own reference, which names no host.
    await page
      .getByLabel("GitLab issue URL")
      .fill(width === 360 ? origin + "/" + PROJECT + "/-/issues/9" : PROJECT + "#10");
    await page.getByText("Read only · " + PROJECT + " #" + (width === 360 ? 9 : 10)).waitFor();
    await page.getByRole("button", { name: /Read issue$|read issue$/ }).click();
    await page.getByRole("heading", { name: "Fixture issue " + (width === 360 ? 9 : 10) }).waitFor();
    await fits(page);
    await shot(page, "guide-" + width);
    await page.close();
  }
  assert.deepEqual(
    seen.filter((entry) => entry.path.endsWith("/issues/9") || entry.path.endsWith("/issues/10")).map((entry) => [entry.method, entry.ok]),
    [
      ["GET", true],
      ["GET", true],
    ],
  );
  await browser.close();
  browser = undefined;

  // 7. The credentials are in no log, event, stored record a person reads, or answer.
  console.log("7. the credential is nowhere it can be read");
  const places = {
    "API log": readFileSync(logs + "/api.log", "utf8"),
    "worker logs": readFileSync(logs + "/worker-clean.log", "utf8") + readFileSync(logs + "/worker-with-a-login.log", "utf8"),
    "web log": readFileSync(logs + "/web.log", "utf8"),
    "API answers": answers.join("\n"),
    "execution events": sql("select coalesce(string_agg(message || ' ' || data::text, ' '), '') from execution_events"),
    "executions": sql("select coalesce(string_agg(input::text || ' ' || coalesce(output::text, '') || ' ' || coalesce(error::text, ''), ' '), '') from executions"),
    "audit": sql("select coalesce(string_agg(row_to_json(a)::text, ' '), '') from audit_logs a"),
    "agent reports": ["change", "assess-gitlab", "assess-github"].map((name) => readFileSync(report(name), "utf8")).join("\n"),
  };
  for (const [place, text] of Object.entries(places)) {
    assert.ok(text.length > 0 || place === "web log", place + " is empty");
    for (const secret of [GITLAB_TOKEN, GITHUB_TOKEN, DECOY]) assert.ok(!text.includes(secret), "a credential in the " + place);
  }
  console.log("   searched: " + Object.keys(places).join(", "));
  // Everything the agent marked as its own was refused, on both code hosts.
  const own = seen.filter((entry) => entry.bypass);
  assert.equal(own.length, 3);
  assert.ok(own.every((entry) => !entry.ok));
  assert.ok(existsSync(reachable + "/.netrc"), "the worker left the home it inspected alone");
}

main()
  .then(() => console.log("Broker-only journey passed"))
  .catch((error) => {
    console.error(error);
    process.exitCode = 1;
  })
  .finally(async () => {
    await browser?.close().catch(() => {});
    for (const child of children.reverse()) child.kill();
    gitlab.close();
    github.close();
    docker("stop", "-t", "1", db);
    if (process.exitCode && process.env.KEEP_LOGS) console.error("logs kept in " + logs);
    else rmSync(root, { recursive: true, force: true });
  });
