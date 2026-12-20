// Exact-object review of GitLab commits, pushes and merge requests, end to end (#697).
//
// Run from the repository root with a built API, worker and production web app
// (`cargo build --workspace`, `pnpm --filter @orbit/web build`). It needs Docker, Git,
// Node and playwright-core with a Chromium (`CHROME=<binary>`), as browser.cjs does:
//
//   node scripts/review/gitlab-review.cjs
//
// It starts PostgreSQL in a throwaway container, the API with its real dispatcher, a
// worker with the scripted Claude Code stand-in of this directory, the web app, and a
// GitLab stand-in that serves one project in a subgroup: its REST lookups, its merge
// requests, and a real Git repository over smart HTTP. Each case is a team run held to
// a delivery binding: the worker clones the project, the stand-in agent changes files
// and asks, and a reviewer decides in a real browser at 1280 and 360 pixels.
//
// Nothing here talks to a real GitLab. It shows what ORBIT asks a reviewer, what the
// worker then does, and what reaches the stand-in, not that GitLab accepts anything.
// For the mixed-version negative control only, pass a pinned pre-#697 API
// binary as the sole argument (see ADR 0019). No browser build needed.
const olderApi = process.argv[2];
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const { mkdtempSync, rmSync, writeFileSync, existsSync } = require("node:fs");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");

const api = "http://127.0.0.1:18297";
const web = "http://127.0.0.1:13297";
const PROJECT = "sample/platform/docs";
const PROJECT_ID = 4711;
const CHECK = "node-test-v1";
const children = [];
// Every process gets an empty home. A worker whose home holds a code-host login
// (a netrc, an SSH key, a CLI login) takes no work under a completion policy (#703).
const home = require("node:fs").mkdtempSync(require("node:os").tmpdir() + "/orbit-journey-home-");
process.on("exit", () => require("node:fs").rmSync(home, { recursive: true, force: true }));
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
if (olderApi && !existsSync(olderApi)) throw Error("Missing older API binary");
const db = docker("run", "--rm", "-d", "-p", "127.0.0.1::5432", "-e", "POSTGRES_PASSWORD=fixture", "postgres:17-alpine");
const sql = (query) => docker("exec", db, "psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", query);

// The project's repository: a default branch with a readme, a file to remove and a
// passing test.
const root = mkdtempSync(require("node:os").tmpdir() + "/orbit-gitlab-review-");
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
// Somebody else commits to the default branch on the instance.
const advanceMain = () => inBare("update-ref", "refs/heads/main", inBare("commit-tree", "main^{tree}", "-p", "main", "-m", "elsewhere"));

// The stand-in. Every request is kept, so the journey can count what reached it.
const paths = [];
const merges = [];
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
  const project = "/api/v4/projects/" + encodeURIComponent(PROJECT);
  const byId = "/api/v4/projects/" + PROJECT_ID;
  if (req.method === "GET" && [project, byId].includes(url.pathname))
    return json(res, 200, { id: PROJECT_ID, path_with_namespace: PROJECT });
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
      state: "opened",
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
  if (req.method === "POST" && url.pathname === byId + "/merge_requests") {
    merges.push(JSON.parse(input.toString()));
    return json(res, 201, shown(merges.length));
  }
  if (req.method === "GET" && url.pathname.startsWith(byId + "/merge_requests/"))
    return json(res, 200, shown(Number(url.pathname.split("/").pop())));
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
    start(olderApi || "target/debug/orbit-api", [], {
      ORBIT_HTTP_ADDR: api.slice(7),
      ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
      ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
      ORBIT_EVENTS_DRIVER: "memory",
      ORBIT_SEED_DEMO: "false",
    });
  let server = apiStart();
  const ready = () => until(() => fetch(api + "/api/v1/agents").then((r) => r.ok).catch(() => false), "API");
  await ready();
  const { token } = await created("worker-tokens", { name: "gitlab-review", harnesses: ["claude_code"] });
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
    metadata: { name: "GitLab review" },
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
      autonomy: { level: 3 },
      resources: { timeoutSeconds: 180, maxConcurrentExecutions: 1 },
    },
  });
  const team = await created("agent-teams", {
    name: "GitLab review",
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
  const queue = "agent-teams/" + team.id + "/queue";
  // One queue item per case. The run is held to a delivery binding for the project.
  let issue = 0;
  const begin = async (task) => {
    issue += 1;
    const added = await created(queue, {
      items: [{ externalKey: PROJECT + "#" + issue, repository: PROJECT, payload: { task } }],
    });
    const item = (added.items ?? added)[0];
    const started = await request(queue + "/" + item.id + "/run", {});
    assert.ok(started.status < 300, JSON.stringify(started.body));
    const binding = started.body.run.input.deliveryBinding;
    assert.deepEqual([binding.version, binding.work.repository.id, binding.work.repository.path], [2, PROJECT_ID, PROJECT]);
    return started.body.run.id;
  };
  const dump = (run) => {
    console.error(sql("select status, error->>'code', left(error->>'message', 200) from executions where team_run_id='" + run + "'"));
    console.error(
      sql(
        "select level, left(message, 160) from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" +
          run +
          "' order by ev.created_at",
      ),
    );
  };
  // The next pending request of a run for one operation, with what it proposes.
  const asked = async (run, capability) => {
    const row =
      "from approvals a join executions e on e.id=a.execution_id where a.status='pending' and e.team_run_id='" +
      run +
      "' and a.requested_action->>'capability'='" +
      capability +
      "'";
    await until(() => {
      const status = sql("select status from executions where team_run_id='" + run + "'");
      if (["failed", "succeeded", "cancelled"].includes(status)) throw Error("the run ended before asking for " + capability);
      return sql("select a.id " + row);
    }, capability + " review").catch((error) => {
      dump(run);
      throw error;
    });
    const id = sql("select a.id " + row);
    const proposal = JSON.parse(sql("select a.requested_action->'proposal' from approvals a where a.id='" + id + "'"));
    // Every proposal names the project by id on this instance, for this run's attempt.
    assert.deepEqual(
      [proposal.version, proposal.repositoryId, proposal.instance, proposal.change.repository, proposal.change.operation],
      [2, PROJECT_ID, { kind: "gitlab", origin }, PROJECT, capability],
    );
    if (olderApi) assert.equal(proposal.attemptDigest, null);
    else assert.match(proposal.attemptDigest, /^[0-9a-f]{64}$/);
    return { id, proposal, change: proposal.change };
  };
  const approve = async (request_, object) => {
    const r = await request("approvals/" + request_.id + "/approve", { comment: "reviewed " + object });
    assert.equal(r.status, 200, JSON.stringify(r.body));
  };
  // After the harness the worker runs the policy's check, which the agent's autonomy
  // policy may put to a person as a shell command. The journey answers those itself.
  const ended = (run) =>
    until(async () => {
      const shell = sql(
        "select a.id from approvals a join executions e on e.id=a.execution_id where a.status='pending' and e.team_run_id='" +
          run +
          "' and a.requested_action->>'capability'='bash'",
      ).split("\n")[0];
      if (shell) await request("approvals/" + shell + "/approve", { comment: "fixture" });
      return ["failed", "succeeded", "cancelled"].includes(sql("select status from executions where team_run_id='" + run + "'"));
    }, "the end of the run").catch((error) => {
      dump(run);
      throw error;
    });
  const statusOf = (id) => sql("select status from approvals where id='" + id + "'");
  const used = (id) => sql("select requested_action ? 'consumedAt' from approvals where id='" + id + "'") === "t";
  const receives = () => paths.filter((path) => path.endsWith("/git-receive-pack")).length;

  if (olderApi) {
    const branch = "orbit/pre-697-api";
    const run = await begin("case-mr-open mr-branch=" + branch);
    const push = await asked(run, "repo.push");
    await approve(push, push.change.head);
    await ended(run);
    assert.equal(statusOf(push.id), "approved");
    assert.ok(!used(push.id));
    assert.equal(sql("select status from executions where team_run_id='" + run + "'"), "failed");
    assert.equal(
      sql("select count(*) from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" +
        run + "' and ev.message like 'repo.push failed:%'"),
      "1",
    );
    assert.equal(head(branch), null);
    assert.equal(receives(), 0);
    assert.equal(merges.length, 0);
    return;
  }
  start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13297"], {
    ORBIT_API_INTERNAL_URL: api,
  });
  await until(() => fetch(web + "/approvals").then((r) => r.ok).catch(() => false), "web");

  const { chromium } = require("playwright-core");
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  try {
    for (const width of [1280, 360]) {
      const page = await browser.newPage({ viewport: { width, height: 820 } });
      page.setDefaultTimeout(9000);
      const button = (name) => page.getByRole("button", { name, exact: true });
      const read = page.getByRole("checkbox", { name: /I read the whole change/ });
      // A decision is asked once (#950): the card's button opens a question that takes
      // the note, and its button of the same name decides.
      const decide = async (target, name, text) => {
        await target.getByRole("button", { name, exact: true }).click();
        const dialog = target.getByRole("dialog");
        if (text) await dialog.getByRole("textbox").fill(text);
        await dialog.getByRole("button", { name, exact: true }).click();
      };
      const shot = async (name) => {
        if (process.env.SHOTS) await page.screenshot({ path: process.env.SHOTS + "/" + width + "-" + name + ".png", fullPage: true });
      };
      const fits = async () =>
        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, "page scrolls sideways");
      // What every GitLab review shows: the project by path, id and instance, and the
      // change itself.
      const shown = async (title) => {
        await page.goto(web + "/approvals");
        await page.getByText(title, { exact: true }).first().waitFor();
        await page
          .getByRole("definition")
          .filter({ hasText: PROJECT + " · project " + PROJECT_ID + " on " + origin })
          .waitFor();
        await page.getByText("New intro.", { exact: true }).waitFor();
        await page.getByText("Old intro.", { exact: true }).waitFor();
        await page.getByText("remove me", { exact: true }).waitFor();
        await page.getByText("Deleted", { exact: true }).first().waitFor();
        await fits();
      };
      const confirm = async () => {
        assert.ok(await button("Approve").isDisabled());
        await read.check();
        await decide(page, "Approve");
      };
      const history = async (pattern) => {
        await page.goto(web + "/approvals");
        await page.getByText("Nothing is waiting for you").waitFor();
        await page.getByText(pattern).first().waitFor();
      };

      // 1. Commit, push and merge request, each reviewed in the browser.
      {
        const branch = "orbit/full-" + width;
        console.log(width, "commit, push and merge request");
        const before = merges.length;
        const run = await begin("case-mr-full mr-branch=" + branch);
        const commit = await asked(run, "repo.commit");
        await shown("Commit changes: Fix the intro");
        await page.getByText(/Approving creates one commit on orbit\/full-\d+ in the agent's checkout/).waitFor();
        await page.getByText(commit.change.tree, { exact: true }).first().waitFor();
        await confirm();
        const push = await asked(run, "repo.push");
        // The push is for the commit made from exactly the reviewed tree.
        assert.equal(push.change.tree, commit.change.tree);
        assert.equal(head(branch), null);
        await shown("Push branch " + branch);
        await page.getByText("Approving pushes exactly this commit to " + branch + " on " + PROJECT + ".").waitFor();
        // The policy's check has not run on this commit yet, and the review says so.
        await page.getByText("Required checks", { exact: true }).waitFor();
        await page.getByText("No result", { exact: true }).first().waitFor();
        await shot("gitlab-push");
        await confirm();
        const merge = await asked(run, "merge_requests.create");
        assert.equal(head(branch), push.change.head);
        assert.deepEqual(
          [merge.change.head, merge.change.tree, merge.change.baseSha, merge.change.base, merge.change.branch],
          [push.change.head, push.change.tree, head("main"), "main", branch],
        );
        // The reviewer reads the actual diff of the merge request.
        const review = (await request("approvals/" + merge.id + "/review")).body;
        assert.deepEqual(
          [review.codeHost, review.instance, review.repositoryId, review.operation, review.evidenceComplete],
          ["gitlab", origin, PROJECT_ID, "merge_requests.create", true],
        );
        assert.ok(review.evidence.files.some((file) => file.path === "README.md" && file.patch.includes("+New intro.")));
        assert.equal(merges.length, before);
        await shown("Open merge request: Fix the intro");
        await page
          .getByText("Approving opens a merge request from " + branch + " into main on " + PROJECT + ". It does not merge it.")
          .waitFor();
        await page.getByText("Source branch", { exact: true }).waitFor();
        await page.getByText("Target branch", { exact: true }).waitFor();
        await page.getByText(merge.change.head, { exact: true }).first().waitFor();
        await shot("gitlab-merge-request");
        await confirm();
        await until(() => merges.length === before + 1, "the merge request");
        assert.deepEqual(merges.at(-1), { title: "Fix the intro", source_branch: branch, target_branch: "main" });
        await ended(run);
        for (const request_ of [commit, push, merge]) assert.ok(used(request_.id), "every approval was used once");
        await history(/used by the agent · reviewed [0-9a-f]{12}/);
        await shot("gitlab-history");
      }

      // 2. A binary file cannot be shown: the web confirmation is not offered, and a
      // refusal leaves the instance untouched.
      {
        const branch = "orbit/binary-" + width;
        console.log(width, "binary file, refused");
        const run = await begin("case-mr-binary mr-branch=" + branch);
        const [pushes, opened] = [receives(), merges.length];
        await asked(run, "repo.push");
        await shown("Push branch " + branch);
        await page.getByText("Binary content cannot be shown here.").first().waitFor();
        assert.equal(await read.count(), 0);
        await page.getByLabel("Confirm the commit SHA you inspected").waitFor();
        await decide(page, "Reject", "binary not reviewed");
        await ended(run);
        assert.deepEqual([head(branch), receives(), merges.length], [null, pushes, opened]);
        await history(/“binary not reviewed”/);
      }

      // 3. HEAD moves while the request waits: approved, never used, nothing pushed.
      {
        const branch = "orbit/moved-" + width;
        console.log(width, "changed HEAD");
        const signal = require("node:os").tmpdir() + "/orbit-gitlab-review-moved-" + width;
        const run = await begin("case-mr-moved mr-branch=" + branch + " signal-" + signal);
        const pushes = receives();
        const push = await asked(run, "repo.push");
        writeFileSync(signal, "");
        await until(() => !existsSync(signal), "moved HEAD");
        await shown("Push branch " + branch);
        await confirm();
        await ended(run);
        assert.equal(statusOf(push.id), "approved");
        assert.ok(!used(push.id));
        assert.deepEqual([head(branch), receives()], [null, pushes]);
        await history(/not used by the agent/);
      }

      // 4. The target branch moves on the instance after the merge request was asked
      // for: the approval is not used and no merge request is opened.
      {
        const branch = "orbit/target-" + width;
        console.log(width, "changed target branch");
        const run = await begin("case-mr-open mr-branch=" + branch);
        const push = await asked(run, "repo.push");
        await approve(push, push.change.head);
        const merge = await asked(run, "merge_requests.create");
        const opened = merges.length;
        advanceMain();
        assert.notEqual(head("main"), merge.change.baseSha);
        await shown("Open merge request: Fix the intro");
        await confirm();
        await ended(run);
        assert.equal(statusOf(merge.id), "approved");
        assert.ok(!used(merge.id));
        assert.equal(merges.length, opened);
        await history(/not used by the agent/);
      }

      // 5. Two reviewers at once: the second is told what the first decided.
      {
        const branch = "orbit/race-" + width;
        console.log(width, "concurrent reviewers");
        const run = await begin("case-mr-open mr-branch=" + branch);
        const push = await asked(run, "repo.push");
        await approve(push, push.change.head);
        const merge = await asked(run, "merge_requests.create");
        const opened = merges.length;
        const second = await browser.newPage({ viewport: { width, height: 820 } });
        await shown("Open merge request: Fix the intro");
        await second.goto(web + "/approvals");
        await second.getByRole("checkbox", { name: /I read the whole change/ }).check();
        await Promise.all([page.waitForResponse((r) => r.url().endsWith("/reject")), decide(page, "Reject", "not this one")]);
        await decide(second, "Approve");
        await second.getByText(/approval was already rejected by /).first().waitFor();
        await second.close();
        await ended(run);
        assert.equal(statusOf(merge.id), "rejected");
        assert.equal(merges.length, opened);
        await history(/“not this one”/);
      }

      // 6. The request expires: nothing is opened.
      {
        const branch = "orbit/expired-" + width;
        console.log(width, "expiry");
        const run = await begin("case-mr-open mr-branch=" + branch);
        const push = await asked(run, "repo.push");
        await approve(push, push.change.head);
        const merge = await asked(run, "merge_requests.create");
        const opened = merges.length;
        sql("update approvals set expires_at=now() where id='" + merge.id + "'");
        await ended(run);
        assert.equal(statusOf(merge.id), "expired");
        assert.equal(merges.length, opened);
      }

      // 7. The API restarts while the request waits: the same request is still the
      // one to decide, and it is used once.
      if (width === 1280) {
        const branch = "orbit/restart-" + width;
        console.log(width, "restart");
        const run = await begin("case-mr-open mr-branch=" + branch);
        const push = await asked(run, "repo.push");
        await approve(push, push.change.head);
        const merge = await asked(run, "merge_requests.create");
        const opened = merges.length;
        server.kill("SIGKILL");
        await require("node:events").once(server, "exit");
        await sleep(600);
        server = apiStart();
        await ready();
        assert.equal(statusOf(merge.id), "pending");
        await shown("Open merge request: Fix the intro");
        await confirm();
        await until(() => merges.length === opened + 1, "the merge request after the restart");
        await ended(run);
        assert.ok(used(merge.id));
        assert.equal(merges.at(-1).source_branch, branch);
      }
      await page.close();
    }
  } finally {
    await browser.close();
  }

  // What reached the stand-in: one merge request per approved and current request,
  // each for the reviewed commit, and never a merge, an approval or a pipeline.
  assert.deepEqual(
    merges.map((merge) => merge.source_branch).sort(),
    ["orbit/full-1280", "orbit/full-360", "orbit/restart-1280"],
  );
  for (const merge of merges) assert.match(head(merge.source_branch), /^[0-9a-f]{40}$/);
  assert.ok(!paths.some((path) => /\/merge$|\/approve$|pipelines|statuses/.test(path)), JSON.stringify(paths));
  console.log("merge requests opened:", merges.map((merge) => merge.source_branch).join(" "));
  console.log("no merge, approval, pipeline or status request reached the stand-in");
}

main()
  .then(() => console.log("GitLab review journey passed"))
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
