// Holds and operator recovery for GitLab attempts, end to end (#702).
//
// Run from the repository root with a built API, worker and production web app
// (`cargo build --workspace`, `pnpm --filter @orbit/web build`). It needs Docker, Git,
// Node and playwright-core with a Chromium (`CHROME=<binary>`), as browser.cjs does:
//
//   node scripts/review/gitlab-recovery.cjs
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher and
// background loops, a worker with the scripted Claude Code stand-in of this directory,
// the web app, and the GitLab stand-in of gitlab-delivery.cjs: one project in a
// subgroup, read by project id, with a real bare Git repository over smart HTTP. Two
// attempts push a branch and create a merge request whose answer never arrives.
//
// It shows that such an item starts nothing on any route, across an API restart, with
// a partly readable project and with two operators at once; that a closure records
// what a person said without a claim by ORBIT and opens nothing; that only an absence
// GitLab shows allows new work; and that recovery never writes to the instance.
//
// Two more attempts push and make no merge request: the harness of one fails, and
// the item of the other is cancelled in the browser while its run works. Both are
// held like the first two, whatever the item's own status is.
//
// Nothing here talks to a real GitLab. An attempt whose worker recorded nothing about
// an approved write (a worker from before write receipts) cannot be produced with the
// current worker; the API tests cover it.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const { mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18302";
const web = "http://127.0.0.1:13302";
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
const root = mkdtempSync(require("node:os").tmpdir() + "/orbit-gitlab-recovery-");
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
// The credential may read the project and its branches, not its merge requests.
let denied = false;
// Merge requests a person closed on the instance.
const closed = new Set();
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
    // The commit is the branch's. Once the branch is deleted this stand-in shows none,
    // the harder case for ORBIT: a closed merge request must still count as closed.
    const sha = head(body.source_branch);
    return {
      id: 9000 + iid,
      iid,
      title: body.title,
      description: body.description ?? null,
      state: closed.has(iid) ? "closed" : "opened",
      created_at: body.at,
      project_id: PROJECT_ID,
      source_project_id: PROJECT_ID,
      target_project_id: PROJECT_ID,
      source_branch: body.source_branch,
      target_branch: body.target_branch,
      sha,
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
    if (denied) return json(res, 403, { message: "403 Forbidden" });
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
  const { token } = await created("worker-tokens", { name: "gitlab-recovery", harnesses: ["claude_code"] });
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
  // A team whose policy allows the writes without a review.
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
    return { id: made.id, queue: "agent-teams/" + made.id + "/queue" };
  };
  const { id: teamId, queue } = await team("GitLab recovery", { level: 4, approvalMode: "auto" });
  start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13302"], {
    ORBIT_API_INTERNAL_URL: api,
  });
  await until(() => fetch(web + "/approvals").then((r) => r.ok).catch(() => false), "web");

  // One queue item per case. The run is held to a delivery binding for the project.
  let issue = 0;
  const begin = async (task) => {
    issue += 1;
    const added = await created(queue, {
      items: [{ externalKey: PROJECT + "#" + issue, repository: PROJECT, payload: { task: task.replace("ISSUE", issue) } }],
    });
    const item = (added.items ?? added)[0];
    const started = await request(queue + "/" + item.id + "/run", {});
    assert.ok(started.status < 300, JSON.stringify(started.body));
    const binding = started.body.run.input.deliveryBinding;
    assert.deepEqual([binding.version, binding.work.repository.id, binding.work.issue], [2, PROJECT_ID, issue]);
    return { run: started.body.run.id, issue, item: item.id };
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

  const runs = () => Number(sql("select count(*) from team_runs where team_id='" + teamId + "'"));
  const view = async (item) => {
    const r = await request(queue + "/" + item + "/recovery");
    assert.equal(r.status, 200, JSON.stringify(r.body));
    return r.body;
  };
  const allowed = (shown) => shown.actions.filter((action) => action.allowed).map((action) => action.action);
  // Every route that could start the item again refuses, in GitLab's words, and the
  // dispatcher, which runs for real here, starts nothing either.
  const refused = async (t) => {
    const before = runs();
    for (const path of [queue + "/" + t.item + "/run", queue + "/" + t.item + "/retry", queue + "/" + t.item + "/requeue", "team-runs/" + t.run + "/rerun"]) {
      const r = await request(path, {});
      assert.equal(r.status, 409, path + " " + JSON.stringify(r.body));
      assert.match(r.body.error.message, /GitLab/, path);
      assert.doesNotMatch(r.body.error.message, /GitHub|pull request/, path);
    }
    await sleep(1500);
    assert.equal(runs(), before, "a held item started a run");
  };

  // Two attempts. Each pushes its branch and creates a merge request; the instance
  // makes it and the answer is lost.
  console.log("two attempts whose merge request answer is lost");
  const a = await begin("case-mr-open mr-branch=orbit/lost-a mr-closes=ISSUE");
  // The item is held from the first recorded write, while its run still works.
  await until(() => sql("select coalesce(recovery_hold, '') from team_queue_items where id='" + a.item + "'") !== "", "the hold of the running item");
  assert.equal(sql("select status from team_queue_items where id='" + a.item + "'"), "running");
  await ended(a.run);
  const b = await begin("case-mr-open mr-branch=orbit/lost-b mr-closes=ISSUE");
  await ended(b.run);
  for (const t of [a, b]) {
    assert.deepEqual(
      receipts(t.run).map((r) => [r.intent.capability, r.confirmation !== null]),
      [
        ["repo.push", true],
        ["merge_requests.create", false],
      ],
    );
    const shown = await view(t.item);
    assert.deepEqual(
      [shown.provider, shown.hold, shown.item.status, shown.issue, shown.pulls.length, shown.pulls[0].state, shown.links.length],
      ["gitlab", "write_unconfirmed", "failed", t.issue, 1, "open", 0],
    );
    assert.equal(shown.observedSha, shown.expectedSha);
    assert.deepEqual(allowed(shown), ["refresh", "resolve_absence", "close"]);
    await refused(t);
  }
  assert.equal(merges.length, 2, "each creation was sent once");
  // From here on nothing may be written to the instance until a person retries.
  const quiet = requests.length;

  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  const row = (page, t) => page.locator("li", { hasText: PROJECT + "#" + t.issue });
  const open = async (width, t, button, title) => {
    const page = await browser.newPage({ viewport: { width, height: 820 } });
    page.setDefaultTimeout(9000);
    await page.goto(web + "/agent-teams/" + teamId + "#queue");
    // Keyboard only: open the recovery view from the queue row.
    await row(page, t).getByRole("button", { name: button, exact: true }).focus();
    await page.keyboard.press("Enter");
    await page.getByRole("heading", { name: title + " " + PROJECT + "#" + t.issue }).waitFor();
    await page.getByRole("heading", { name: /^What GitLab holds/ }).waitFor();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
    assert.ok(overflow <= 1, "the page is " + overflow + "px wider than the window");
    return page;
  };
  // Nothing an operator reads about a GitLab item names another code host.
  const ownWords = async (page) => {
    const text = await page.getByRole("dialog").innerText();
    assert.match(text, /GitLab/);
    assert.doesNotMatch(text, /GitHub|[Pp]ull request/, "a GitLab item does not speak of GitHub");
  };
  const shot = async (page, name) => {
    if (!process.env.SHOTS) return;
    // The dialog slides in; wait for it to rest.
    await sleep(450);
    await page.screenshot({ path: process.env.SHOTS + "/gitlab-recovery-" + name + ".png" });
  };
  const choose = async (page, action, reason, confirm) => {
    await page.getByRole("button", { name: action, exact: true }).focus();
    await page.keyboard.press("Enter");
    await page.getByLabel("Reason").waitFor();
    await page.keyboard.type(reason);
    await page.getByRole("button", { name: confirm, exact: true }).focus();
  };
  try {
    // The recovery view of the first item, at a desktop and a phone width.
    console.log("the recovery view, an absence that is refused, and a partly readable project");
    for (const width of [1280, 360]) {
      const page = await open(width, a, "Recover", "Recover");
      await row(page, a).getByText("Cannot start: the last attempt wrote to GitLab and needs your decision.").waitFor();
      await page.getByText("!1", { exact: true }).waitFor();
      await page.getByText(/the commit this attempt pushed/).waitFor();
      await page.getByText(/Merge request creation to orbit\/lost-a/).waitFor();
      // No merge request is accepted as the delivery, and the view says why.
      await page.getByText("Accept the merge request is not available").waitFor();
      await page.getByText(/ORBIT cannot verify a delivery on GitLab yet/).waitFor();
      assert.equal(await page.getByRole("button", { name: "Accept the merge request", exact: true }).count(), 0);
      await ownWords(page);
      await shot(page, width + "-held");
      if (width === 1280) {
        // The merge request is there: an absence is refused, and nothing has to be
        // deleted to leave this view.
        await choose(page, "Confirm nothing exists", "nothing was created", "Read GitLab and record");
        await page.keyboard.press("Enter");
        await page.getByText("Nothing was changed").waitFor();
        await page.getByText(/1 open or merged merge request\(s\) of the branch orbit\/lost-a exist/).waitFor();
        await page.getByText(/nothing has to be deleted/).waitFor();
        await page.getByRole("button", { name: "Back", exact: true }).click();
        // The credential loses sight of the merge requests. What is still readable
        // decides nothing.
        denied = true;
        await page.getByRole("button", { name: "Read GitLab again", exact: true }).click();
        await page.getByText(/GitLab answered 403 for the merge requests/).first().waitFor();
        await choose(page, "Confirm nothing exists", "the branch is all I can see", "Read GitLab and record");
        await page.keyboard.press("Enter");
        await page.getByText(/GitLab could not be read, so nothing was resolved/).waitFor();
        // What was not read is not shown as absent.
        await page.getByRole("button", { name: "Back", exact: true }).click();
        await page.getByText("Not known: the last read failed", { exact: true }).waitFor();
        await page.getByText("Not known: the last read failed.", { exact: true }).waitFor();
        assert.equal(await page.getByText(/None at the last read|Not on GitLab/).count(), 0);
        await ownWords(page);
        await shot(page, "1280-partial");
        // The credential sees the merge requests again, and so does the view.
        denied = false;
        await page.getByRole("button", { name: "Read GitLab again", exact: true }).click();
        await page.getByText("!1", { exact: true }).waitFor();
      }
      await page.close();
    }
    assert.equal((await view(a.item)).hold, "write_unconfirmed");

    // The hold is a row in PostgreSQL: it survives the API.
    console.log("API restart");
    server.kill("SIGKILL");
    await require("node:events").once(server, "exit");
    await sleep(600);
    server = apiStart();
    await ready();
    for (const t of [a, b]) {
      assert.equal((await view(t.item)).hold, "write_unconfirmed");
      await refused(t);
    }

    // Two operators close the first attempt at the same moment. One closure exists.
    console.log("two operators, one closure");
    const close = () => request(queue + "/" + a.item + "/recovery/resolve", { kind: "closed", reason: "merge request 1 was reviewed and merged by hand" });
    const both = await Promise.all([close(), close()]);
    assert.deepEqual(both.map((r) => r.status).sort(), [200, 409], JSON.stringify(both.map((r) => r.body)));
    let shown = await view(a.item);
    assert.deepEqual(
      [shown.hold, shown.item.status, shown.resolution.kind, shown.resolution.outcome.verifiedByOrbit, shown.resolution.outcome.remote.read],
      ["operator_closed", "failed", "closed", false, true],
    );
    assert.deepEqual(shown.resolution.outcome.remote.branches.map((branch) => [branch.branch, branch.openOrMerged]), [["orbit/lost-a", [1]]]);
    assert.equal(sql("select count(*) from team_run_resolutions where team_run_id='" + a.run + "'"), "1");
    // A closure opens nothing: only reading and a verified absence remain.
    assert.deepEqual(allowed(shown), ["refresh", "resolve_absence"]);
    await refused(a);

    // The second attempt is closed by a person on a phone, with the keyboard.
    console.log("closure at 360px");
    let page = await open(360, b, "Recover", "Recover");
    await choose(page, "Close the attempt", "merge request 2 is ours and stays open for review", "Record the closure");
    await page.getByText(/ORBIT verifies nothing, writes nothing to GitLab and does not start this item again/).waitFor();
    await shot(page, "360-close");
    await page.keyboard.press("Enter");
    await page.getByText("Closed by an operator, not verified").first().waitFor();
    await page.getByRole("heading", { name: "Closed attempt of " + PROJECT + "#" + b.issue }).waitFor();
    await page.getByText("Close the attempt is not available").waitFor();
    await ownWords(page);
    assert.ok((await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)) <= 1);
    await shot(page, "360-closed");
    await page.close();
    assert.equal(
      sql("select count(*) from audit_logs where action='team_queue.recovery_resolved' and metadata->>'kind'='closed'"),
      "2",
      "each closure is in the audit log once",
    );
    await refused(b);
    // The queue says that these items wait for nobody and start nothing.
    page = await open(360, a, "Closure", "Closed attempt of");
    await row(page, a).getByText("Cannot start: an operator closed the last attempt without a verification.").waitFor();
    assert.equal(await page.getByRole("button", { name: "Recover", exact: true }).count(), 0);
    await page.close();

    // Everything since the attempts ended was a read.
    const since = requests.slice(quiet);
    assert.deepEqual(since.filter((line) => !line.startsWith("GET ")), [], "recovery wrote to the instance");
    assert.ok(since.filter((line) => line.includes("/merge_requests")).length >= 6, "recovery read the merge requests");
    assert.deepEqual(labels.get(a.issue), labels.get(b.issue), "the issues were left alike");

    // A person closes the first merge request and deletes its branch on the instance.
    // Now GitLab shows that nothing is there, and that replaces the closure.
    console.log("verified absence after a closure, then one retry");
    page = await open(1280, a, "Closure", "Closed attempt of");
    await choose(page, "Confirm nothing exists", "closed and deleted in the project", "Read GitLab and record");
    await page.keyboard.press("Enter");
    await page.getByText(/1 open or merged merge request\(s\) of the branch orbit\/lost-a exist/).waitFor();
    await page.getByRole("button", { name: "Back", exact: true }).click();
    closed.add(1);
    inBare("update-ref", "-d", "refs/heads/orbit/lost-a");
    await choose(page, "Confirm nothing exists", "closed and deleted in the project", "Read GitLab and record");
    await page.keyboard.press("Enter");
    await page.getByText("Confirmed absent").first().waitFor().catch(async (error) => {
      console.error(await page.getByRole("alert").allInnerTexts());
      throw error;
    });
    await page.getByText(/Closed by an operator before that, without a verification/).waitFor();
    await ownWords(page);
    await shot(page, "1280-absent");
    const before = runs();
    await page.getByRole("button", { name: "Retry", exact: true }).focus();
    await page.keyboard.press("Enter");
    await page.getByRole("heading", { name: "Closed attempt of " + PROJECT + "#" + a.issue }).waitFor({ state: "detached" });
    await page.close();
    shown = await view(a.item);
    assert.deepEqual([shown.hold ?? null, shown.resolution.kind, shown.resolution.outcome.closed.reason], [null, "absence", "merge request 1 was reviewed and merged by hand"]);
    // One new run, started once. It inherits no approval and no receipt, and its own
    // writes hold the item again.
    await request(queue + "/" + a.item + "/run", {});
    await until(() => runs() === before + 1, "the new run");
    const next = sql("select team_run_id from team_queue_items where id='" + a.item + "'");
    assert.notEqual(next, a.run);
    assert.equal((await request("team-runs/" + a.run + "/rerun", {})).status, 409, "the resolved run is not run again beside it");
    await ended(next);
    await sleep(1500);
    assert.equal(runs(), before + 1, "the retry started one run");
    assert.equal(receipts(next).length, 2);
    assert.equal((await view(a.item)).hold, "write_unconfirmed");
    // The other item is still closed, and still starts nothing.
    assert.equal((await view(b.item)).hold, "operator_closed");
    await refused(b);

    // A harness that breaks after its push, and an item somebody cancels while its
    // run still works. Neither made a merge request, and both left a branch.
    console.log("a run that failed and a run that was cancelled, each after its push");
    const c = await begin("case-mr-fail mr-branch=orbit/failed-c");
    await ended(c.run);
    const d = await begin("case-mr-wait mr-branch=orbit/cancelled-d");
    await until(() => receipts(d.run).some((r) => r.confirmation !== null), "the confirmed push");
    assert.equal(sql("select status from executions where team_run_id='" + d.run + "'"), "running");
    // Cancelled from the queue with the keyboard, while the run works.
    page = await browser.newPage({ viewport: { width: 1280, height: 820 } });
    page.setDefaultTimeout(9000);
    await page.goto(web + "/agent-teams/" + teamId + "#queue");
    await page.getByRole("button", { name: "More actions for " + PROJECT + "#" + d.issue }).focus();
    await page.keyboard.press("Enter");
    await page.getByRole("menuitem", { name: "Cancel item" }).focus();
    await page.keyboard.press("Enter");
    // The row does not offer the item again: it asks for a decision.
    await row(page, d).getByText("The run was cancelled.").waitFor();
    await row(page, d).getByText("Cannot start: the last attempt wrote to GitLab and needs your decision.").waitFor();
    await row(page, d).getByRole("button", { name: "Recover", exact: true }).waitFor();
    await row(page, c).getByText("The run ended as failed.").waitFor();
    await row(page, c).getByText("Cannot start: the last attempt wrote to GitLab and needs your decision.").waitFor();
    await shot(page, "1280-failed-and-cancelled");
    await page.close();
    await until(() => sql("select status from executions where team_run_id='" + d.run + "'") === "cancelled", "the cancelled execution");
    const ending = { [c.item]: ["failed", "failed", "partial"], [d.item]: ["cancelled", "cancelled", "cancelled"] };
    for (const t of [c, d]) {
      shown = await view(t.item);
      // A push that arrived and nothing after it: an attempted write, held whatever
      // the item's own status is.
      assert.deepEqual(
        [shown.hold, shown.item.status, shown.attempts[0].status, shown.attempts[0].delivery, shown.pulls.length],
        ["write_attempted", ...ending[t.item], 0],
      );
      assert.deepEqual(
        receipts(t.run).map((r) => [r.intent.capability, r.confirmation !== null]),
        [["repo.push", true]],
      );
      assert.equal(shown.observedSha, shown.expectedSha);
      assert.deepEqual(allowed(shown), ["refresh", "resolve_absence", "close"]);
      await refused(t);
    }
    for (const [t, result, branch] of [
      [c, "partial: The run ended as failed.", "orbit/failed-c"],
      [d, "cancelled: The run was cancelled.", "orbit/cancelled-d"],
    ]) {
      for (const width of [1280, 360]) {
        page = await open(width, t, "Recover", "Recover");
        await page.getByText(result, { exact: true }).waitFor();
        await page.getByText(new RegExp("Push to " + branch + " at ")).waitFor();
        await page.getByText(/the commit this attempt pushed/).waitFor();
        await page.getByText("No matching merge request. This attempt recorded no merge request creation.").waitFor();
        await page.getByText("None at the last read.", { exact: true }).waitFor();
        for (const action of ["Run now", "Retry", "Requeue"]) await page.getByText(action + " is not available").waitFor();
        await ownWords(page);
        await shot(page, width + (t === c ? "-failed" : "-cancelled"));
        if (width === 1280) {
          // The branch is still there, so nothing is recorded as absent.
          await choose(page, "Confirm nothing exists", "the run never finished", "Read GitLab and record");
          await page.keyboard.press("Enter");
          await page.getByText("Nothing was changed").waitFor();
          await page.getByText(new RegExp("the branch " + branch + " exists at [0-9a-f]+; a new attempt would not push over it")).waitFor();
          await page.getByText(/nothing has to be deleted/).waitFor();
        }
        await page.close();
      }
      assert.equal((await view(t.item)).hold, "write_attempted");
    }
    // Somebody deletes the failed attempt's branch in the project. GitLab now shows
    // that nothing is there, and the item may be started again.
    inBare("update-ref", "-d", "refs/heads/orbit/failed-c");
    page = await open(1280, c, "Recover", "Recover");
    await choose(page, "Confirm nothing exists", "the branch was deleted in the project", "Read GitLab and record");
    await page.keyboard.press("Enter");
    await page.getByText("Confirmed absent").first().waitFor();
    await page.close();
    shown = await view(c.item);
    assert.deepEqual([shown.hold ?? null, shown.resolution.kind, shown.item.status], [null, "absence", "failed"]);
    // The cancelled attempt's branch stays. A person closes the attempt; the item
    // stays cancelled and starts nothing.
    const closedD = await request(queue + "/" + d.item + "/recovery/resolve", { kind: "closed", reason: "the branch is kept for the next attempt by hand" });
    assert.equal(closedD.status, 200, JSON.stringify(closedD.body));
    shown = await view(d.item);
    assert.deepEqual([shown.hold, shown.item.status, shown.resolution.outcome.verifiedByOrbit], ["operator_closed", "cancelled", false]);
    await refused(d);
  } finally {
    await browser.close();
  }
  assert.deepEqual(merges.map((merge) => merge.source_branch), ["orbit/lost-a", "orbit/lost-b", "orbit/lost-a"]);
  assert.ok(!requests.some((line) => /\/merge$|\/approve$|pipelines|statuses|^(PUT|DELETE) .*merge_requests/.test(line)));
  console.log("requests during recovery:", requests.length - quiet, "| merge requests created:", merges.length);
}

main()
  .then(() => console.log("GitLab recovery journey passed"))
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
