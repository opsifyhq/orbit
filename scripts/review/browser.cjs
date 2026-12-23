// Run from the repository root with a built API, worker and production web app.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");
const api = "http://127.0.0.1:18266";
const web = "http://127.0.0.1:13266";
const children = [];
// Every process gets an empty home. A worker whose home holds a code-host login
// (a netrc, an SSH key, a CLI login) takes no work under a completion policy (#703).
const home = require("node:fs").mkdtempSync(require("node:os").tmpdir() + "/orbit-journey-home-");
process.on("exit", () => require("node:fs").rmSync(home, { recursive: true, force: true }));
const writes = [];
const outcomes = [];
const docker = (...args) =>
  execFileSync("docker", args, { encoding: "utf8" }).trim();
// A port that stays the same when the container is restarted (#701).
const dbPort = require("node:child_process")
  .execFileSync(process.execPath, [
    "-e",
    "const s=require('node:net').createServer();s.listen(0,'127.0.0.1',()=>{console.log(s.address().port);s.close()})",
  ])
  .toString()
  .trim();
const db = docker(
  "run",
  "--rm",
  "-d",
  "-p",
  "127.0.0.1:" + dbPort + ":5432",
  "-e",
  "POSTGRES_PASSWORD=fixture",
  "postgres:17-alpine",
);
const sql = (query) =>
  docker(
    "exec",
    db,
    "psql",
    "-XAt",
    "-v",
    "ON_ERROR_STOP=1",
    "-U",
    "postgres",
    "-c",
    query,
  );
const remote = require("./git.cjs");
const revision = (name) => (name === "main" ? "a" : "b").repeat(40);
let drop = false;
// The policy pass (#663): issues with labels and comments, pull requests per branch,
// and what happens to the next creation: "after" loses the answer of a pull request
// that was created, "before" loses the request itself.
const issues = new Map();
const pulls = [];
let lose = null;
// #701: the account the token writes as, and a completion comment that is stored
// while its answer is lost.
const WRITER = 4100;
let loseComment = false;
let commentPosts = 0;
const json = (res, status, value) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(value));
};
function tracked(req, res, body) {
  const match = req.url.match(
    /^\/repos\/sample\/docs\/issues\/(\d+)(?:\/(labels|comments)(?:\/([^?]+))?)?(?:\?.*)?$/,
  );
  if (!match || Number(match[1]) < 2) return false;
  const number = Number(match[1]);
  if (!issues.has(number)) issues.set(number, { labels: ["ready"], comments: [] });
  const issue = issues.get(number);
  const labels = () => issue.labels.map((name) => ({ name }));
  if (match[2] === "labels") {
    if (req.method === "POST")
      for (const name of JSON.parse(body).labels)
        if (!issue.labels.includes(name)) issue.labels.push(name);
    if (req.method === "DELETE")
      issue.labels = issue.labels.filter((name) => name !== decodeURIComponent(match[3]));
    json(res, 200, labels());
  } else if (match[2] === "comments") {
    if (req.method === "POST") {
      commentPosts++;
      issue.comments.push({
        id: issue.comments.length + 1,
        body: JSON.parse(body).body,
        user: { id: WRITER },
        created_at: new Date().toISOString(),
      });
      if (loseComment) {
        loseComment = false;
        res.writeHead(502).end();
      } else json(res, 201, issue.comments.at(-1));
    } else json(res, 200, issue.comments);
  } else
    json(res, 200, {
      number,
      state: "open",
      title: "Issue " + number,
      html_url: "https://github.com/sample/docs/issues/" + number,
      labels: labels(),
    });
  return true;
}
// A pull request's page is on the instance the connection points at, as on a real
// host: a link to any other host is not shown in the completion comment.
const pullUrl = (number) =>
  "http://127.0.0.1:" + github.address().port + "/sample/docs/pull/" + number;
const github = createServer(async (req, res) => {
  if (req.url.startsWith("/sample/docs.git/")) return remote.handle(req, res);
  let body = "";
  for await (const chunk of req) body += chunk;
  if (tracked(req, res, body)) return;
  if (req.method === "GET" && req.url === "/user") return json(res, 200, { id: WRITER });
  if (req.method === "POST" && req.url === "/graphql") {
    const { branch } = JSON.parse(body).variables;
    const head = remote.head(branch);
    const repository = { nameWithOwner: "sample/docs" };
    const nodes = pulls
      .filter((pull) => pull.head === branch)
      .map((pull) => ({
        number: pull.number,
        fullDatabaseId: String(pull.id),
        state: "OPEN",
        createdAt: pull.createdAt,
        baseRefName: "main",
        headRefName: pull.head,
        headRefOid: pull.sha,
        baseRepository: repository,
        headRepository: repository,
        closingIssuesReferences: {
          totalCount: pull.issue ? 1 : 0,
          nodes: pull.issue ? [{ number: pull.issue, repository }] : [],
        },
      }));
    return json(res, 200, {
      data: {
        repository: {
          ...repository,
          branch: head ? { target: { oid: head } } : null,
          pullRequests: { totalCount: nodes.length, nodes },
        },
      },
    });
  }
  if (req.url.startsWith("/repos/sample/docs/issues")) {
    if (req.method !== "GET")
      outcomes.push([req.method, req.url, body ? JSON.parse(body) : null]);
    res.writeHead(200, { "Content-Type": "application/json" });
    return res.end(
      JSON.stringify(
        req.url.includes("/issues/1")
          ? { number: 1, labels: [{ name: "agent-in-progress" }] }
          : [],
      ),
    );
  }
  if (req.url.startsWith("/repos/sample/docs/branches/")) {
    const name = decodeURIComponent(req.url.split("/branches/").pop());
    res.writeHead(200, { "Content-Type": "application/json" });
    // A branch the remote holds is reported with its real commit and tree.
    const sha = remote.head(name) ?? revision(name);
    return res.end(JSON.stringify({
      name, commit: { sha, commit: { tree: { sha: remote.tree(sha) ?? "c".repeat(40) } } },
    }));
  }
  if (req.method !== "POST" || req.url !== "/repos/sample/docs/pulls")
    return res.writeHead(404).end();
  const proposed = JSON.parse(body);
  writes.push([req.url, proposed]);
  if (drop && req.method === "POST") return res.destroy();
  if (proposed.head.startsWith("orbit/")) {
    const fate = lose;
    lose = null;
    if (fate === "before") return res.destroy();
    const pull = {
      number: 100 + pulls.length,
      id: 2900000100 + pulls.length,
      head: proposed.head,
      sha: remote.head(proposed.head),
      // The issue GitHub lists as closed by it, when the description names one.
      issue: Number(proposed.body.match(/#(\d+)/)?.[1] ?? 0),
      createdAt: new Date().toISOString(),
    };
    pulls.push(pull);
    if (fate === "after") return res.destroy();
    return json(res, 201, {
      number: pull.number,
      id: pull.id,
      html_url: pullUrl(pull.number),
      head: { ref: pull.head, sha: pull.sha, repo: { full_name: "sample/docs" } },
      base: { ref: "main", sha: revision("main"), repo: { full_name: "sample/docs" } },
    });
  }
  res.writeHead(201, { "Content-Type": "application/json" });
  res.end(
    JSON.stringify({
      number: 1,
      // GitHub's database id. The worker needs it to confirm the creation (#657).
      id: 2900000001,
      html_url: pullUrl(1),
      head: { ref: proposed.head, sha: remote.head(proposed.head) ?? revision("review"), repo: { full_name: "sample/docs" } },
      base: { ref: proposed.base, sha: remote.head(proposed.base) ?? revision("main"), repo: { full_name: "sample/docs" } },
    }),
  );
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
async function until(test, label) {
  for (let i = 0; i < (process.env.HOLD ? 450 : 150); i++) {
    if (await test()) return;
    await sleep(200);
  }
  throw Error("Timeout waiting for " + label);
}
async function request(path, body) {
  const r = await fetch(
    api + "/api/v1/" + path,
    body === undefined
      ? {}
      : {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(body),
        },
  );
  if (!r.ok)
    throw Error(
      path + " HTTP " + r.status + " " + (await r.json()).error?.code,
    );
  return r.json();
}
async function main() {
  await new Promise((resolve) => github.listen(0, "127.0.0.1", resolve));
  const port = docker("port", db, "5432").split(":").pop();
  await until(() => {
    try {
      return docker(
        "exec",
        db,
        "pg_isready",
        "-h",
        "127.0.0.1",
        "-U",
        "postgres",
      ).includes("accepting");
    } catch {
      return false;
    }
  }, "postgres");
  const apiStart = (binary = "target/debug/orbit-api") =>
    start(binary, [], {
      ORBIT_HTTP_ADDR: api.slice(7),
      ORBIT_DATABASE_URL:
        "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
      ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
      ORBIT_EVENTS_DRIVER: "memory",
      ORBIT_SEED_DEMO: "false",
    });
  let server = apiStart(process.env.PREVIOUS_ORBIT_API);
  const ready = () =>
    until(
      () =>
        fetch(api + "/api/v1/agents")
          .then((r) => r.ok)
          .catch(() => false),
      "API",
    );
  await ready();
  assert.equal(server.exitCode, null);
  const harnesses = ["claude_code"];
  const { token } = await request("worker-tokens", {
    name: "browser",
    harnesses,
  });
  const startWorker = () =>
    start("target/debug/orbit-worker", [], {
      ORBIT_API_URL: api,
      ORBIT_WORKER_TOKEN: token,
      ORBIT_WORKER_HARNESSES: harnesses.join(","),
      ORBIT_WORKER_POLL_MS: "150",
    });
  const connection = await request("connections", {
    name: "Fixture",
    connectorSlug: "github",
    credential: "fixture-only",
    config: {
      baseUrl: "http://127.0.0.1:" + github.address().port,
      cloneBaseUrl: "http://127.0.0.1:" + github.address().port,
      defaultRepository: "sample/docs",
      allowedRepositories: ["sample/docs"],
    },
  });
  const agent = await request("agents", {
    apiVersion: "orbit.io/v1",
    kind: "Agent",
    metadata: { name: "Browser review" },
    spec: {
      harness: { type: "claude_code", executionMode: "on_demand", config: {} },
      model: { management: "harness" },
      instructions: { system: "Review fixture" },
      connectors: [
        {
          connector: "github",
          connectionId: connection.id,
          capabilities: ["pulls.create", "repo.push"],
        },
      ],
      triggers: [],
      autonomy: { level: 3 },
      resources: { timeoutSeconds: 60, maxConcurrentExecutions: 1 },
    },
  });
  if (process.env.PREVIOUS_ORBIT_API) {
    // Preserve the actual agent, worker token, encrypted connection and database.
    // The candidate API must migrate them before the worker can complete any case.
    server.kill();
    await require("node:events").once(server, "exit");
    server = apiStart();
    await ready();
    assert.equal(server.exitCode, null);
    assert.equal((await request("agents/" + agent.id)).id, agent.id);
    console.log("Upgraded the previous API database");
  }
  const worker = startWorker();
  if (process.env.HOLD) return held({ connection, agent });
  if (process.env.RECOVERY) {
    const restart = async () => {
      server.kill("SIGKILL");
      await require("node:events").once(server, "exit");
      await sleep(600);
      server = apiStart();
      await ready();
    };
    for (const mode of [
      "refuse-shell",
      "refuse-push",
      "restart",
      "lost-response",
      "lost-worker",
    ]) {
      console.log(mode);
      const team = await request("agent-teams", {
        name: mode,
        mode: "pipeline",
        instructions: "case-" + mode,
        workSource: {
          enabled: true,
          provider: "github",
          connectionId: connection.id,
          repository: "sample/docs",
          pollSeconds: 3600,
        },
        steps: [{ agentId: agent.id }],
      });
      const path = "agent-teams/" + team.id + "/queue";
      const [item] = await request(path, {
        items: [
          { externalKey: "sample/docs#1", payload: { task: "case-" + mode } },
        ],
      });
      const row = "from team_queue_items where id='" + item.id + "'";
      sql(
        "update team_queue_items set max_attempts=3 where id='" + item.id + "'",
      );
      await request(path + "/" + item.id + "/run", {});
      const pending =
        "select a.id from approvals a join executions e on e.id=a.execution_id where a.status='pending' and e.team_run_id=(select team_run_id " +
        row +
        ")";
      await until(() => sql(pending), "pending");
      const id = sql(pending);
      if (mode === "restart") await restart();
      assert.equal(sql(pending), id);
      drop = mode === "lost-response";
      const before = writes.length;
      const refused = mode.startsWith("refuse-");
      const proposal = () => sql(
        "select requested_action->'proposal'->>'head' from approvals where id='" + id + "'",
      );
      const sha = proposal();
      if (!refused) {
        assert.match(sha, /^[0-9a-f]{40}$/);
        if (mode !== "lost-worker") assert.equal(sha, revision(mode));
      }
      await request("approvals/" + id + (refused ? "/reject" : "/approve"),
        refused ? {} : { comment: "reviewed " + sha });

      if (refused) {
        await until(
          () =>
            sql(
              "select status from executions where team_run_id=(select team_run_id " +
                row +
                ")",
            ) === "succeeded",
          "normal harness exit",
        );
        await restart();
      } else if (mode === "lost-worker") {
        await until(
          () =>
            sql(
              "select count(*) from execution_events where message='GitHub write confirmed' and data->>'capability'='repo.push'",
            ) === "1",
          "push",
        );
        assert.ok(remote.verify(sha));
        worker.kill("SIGKILL");
        await require("node:events").once(worker, "exit");
        sql(
          "update worker_heartbeats set last_heartbeat_at=now()-interval '3 minutes'; update executions set started_at=now()-interval '30 seconds' where status='running'",
        );
        await restart();
      } else if (drop) {
        await until(() => writes.length === before + 1, "PR created");
        await restart();
      } else {
        await until(() => sql(pending), "changed arguments");
        const changed = sql(pending);
        assert.notEqual(changed, id);
        assert.equal(writes.length, before + 1);
        await request("approvals/" + changed + "/reject", {});
      }
      await until(
        () =>
          sql("select status " + row) ===
          (mode === "restart" ? "succeeded" : "failed"),
        "reconciliation",
      );
      const issue = "/repos/sample/docs/issues/1";
      const success = mode === "restart";
      const expected = success
        ? [
            [
              "POST",
              issue + "/comments",
              {
                body: "ORBIT agent team completed this issue.\n\nLinked changes:\n- " + pullUrl(1) + "\n",
              },
            ],
          ]
        : [];
      // Labels change by name (#700): one request adds the outcome label, one takes
      // the claim label off. The list as a whole is never written. A completed issue
      // loses the claim label first and gets the done label last, after the comment:
      // the done label marks the whole outcome as written.
      const add = ["POST", issue + "/labels", { labels: [success ? "agent-done" : "agent-failed"] }];
      const remove = ["DELETE", issue + "/labels/agent-in-progress", null];
      assert.deepEqual(
        outcomes.splice(0),
        success ? [remove, ...expected, add] : [add, remove],
      );
      if (refused) {
        assert.match(
          sql("select error " + row),
          mode === "refuse-shell" ? /rejected bash/ : /rejected repo\.push/,
        );
        assert.equal(remote.pushes(), 0);
      } else if (!success) assert.match(sql("select error " + row), /Inspect/);
      assert.equal(
        writes.length - before,
        refused || mode === "lost-worker" ? 0 : 1,
      );
      console.log(mode, "terminal, PR count", writes.length - before);
    }
    startWorker();
    await sleep(800);
    assert.deepEqual(
      writes.map(([, body]) => body.head),
      ["restart", "lost-response"],
    );
    return;
  }
  start(
    "apps/web/node_modules/.bin/next",
    ["start", "apps/web", "-H", "127.0.0.1", "-p", "13266"],
    { ORBIT_API_INTERNAL_URL: api },
  );
  await until(
    () =>
      fetch(web + "/approvals")
        .then((r) => r.ok)
        .catch(() => false),
    "web",
  );
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  try {
    for (const width of [1280, 360]) {
      const page = await browser.newPage({ viewport: { width, height: 820 } });
      page.setDefaultTimeout(9000);
      const button = (name) => page.getByRole("button", { name, exact: true });
      // A decision is asked once (#950): the card's button opens a question that takes
      // the note, and its button of the same name decides.
      const decide = async (target, name, text) => {
        await target.getByRole("button", { name, exact: true }).click();
        const dialog = target.getByRole("dialog");
        if (text) await dialog.getByRole("textbox").fill(text);
        await dialog.getByRole("button", { name, exact: true }).click();
      };
      for (const decision of ["Approve", "Reject", "Expire", "Cancel"]) {
        console.log(width, decision);
        const before = writes.length;
        const { id } = await request("agents/" + agent.id + "/executions", {
          task: "Open PR",
        });
        const approval = "from approvals where execution_id='" + id + "'";
        await until(async () => {
          const run = await request("executions/" + id);
          if (run.status === "failed")
            throw Error("failed before approval " + run.error?.kind);
          return sql("select status " + approval) === "pending";
        }, "approval");
        const aid = sql("select id " + approval);
        await page.goto(web + "/approvals");
        await page.getByRole("definition").filter({ hasText: /^sample\/docs$/ }).waitFor();
        await page
          .getByText("Open pull request: Improve docs", { exact: true })
          .first()
          .waitFor();
        assert.equal(
          await page.evaluate(
            () => document.documentElement.scrollWidth <= innerWidth,
          ),
          true,
        );
        assert.equal(writes.length, before);
        if (decision === "Expire")
          sql("update approvals set expires_at=now() where id='" + aid + "'");
        else if (decision === "Cancel") {
          await page.goto(web + "/executions/" + id);
          await button("Cancel").first().click();
          await button("Cancel execution").click();
        } else {
          if (decision === "Approve") {
            const field = page.getByLabel("Confirm the commit SHA you inspected");
            assert.ok(await button("Approve").isDisabled());
            await field.fill("e".repeat(40));
            assert.ok(await button("Approve").isDisabled());
            await field.fill(revision("review"));
          }
          await decide(page, decision);
        }
        const expected = {
          Approve: "succeeded",
          Reject: "failed",
          Expire: "failed",
          Cancel: "cancelled",
        }[decision];
        await until(
          async () => (await request("executions/" + id)).status === expected,
          expected,
        );
        await page.goto(web + "/approvals");
        await page.reload();
        assert.equal((await request("executions/" + id)).status, expected);
        await page.getByText("Nothing is waiting for you").waitFor();
        assert.equal(await button("Approve").count(), 0);
        const stale = await fetch(
          api + "/api/v1/approvals/" + aid + "/approve",
          {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: "{}",
          },
        );
        assert.equal(stale.status, 409);
        assert.equal(
          sql("select status " + approval),
          { Approve: "approved", Reject: "rejected" }[decision] ?? "expired",
        );
        assert.equal(writes.length, before + Number(decision === "Approve"));
        if (decision === "Approve") {
          const [path, body] = writes.at(-1);
          assert.equal(path, "/repos/sample/docs/pulls");
          assert.deepEqual(
            [body.title, body.head, body.base],
            ["Improve docs", "review", "main"],
          );
          assert.equal(
            sql(
              "select count(*) from audit_logs where action='tool.call.approved' and metadata->>'approvalId'='" +
                aid +
                "'",
            ),
            "1",
          );
        }
      }
      // #659: decide from the web view alone. A real change is pushed by the fixture
      // agent; the reviewer reads the diff here and the remote must end at that commit.
      const shot = async (name) => {
        if (process.env.SHOTS)
          await page.screenshot({
            path: process.env.SHOTS + "/" + width + "-" + name + ".png",
            fullPage: true,
          });
      };
      const fits = async () =>
        assert.equal(
          await page.evaluate(
            () => document.documentElement.scrollWidth <= innerWidth,
          ),
          true,
          "page scrolls sideways",
        );
      const asked = async (task) => {
        const { id } = await request("agents/" + agent.id + "/executions", { task });
        const approval = "from approvals where execution_id='" + id + "'";
        await until(async () => {
          const run = await request("executions/" + id);
          if (run.status === "failed")
            throw Error("failed before approval " + run.error?.kind);
          return sql("select status " + approval) === "pending";
        }, "approval");
        return {
          id,
          aid: sql("select id " + approval),
          sha: sql("select requested_action->'proposal'->>'head' " + approval),
          approval,
        };
      };
      const ended = async (id, status) => {
        await until(
          async () => (await request("executions/" + id)).status === status,
          status,
        );
        await page.goto(web + "/approvals");
        await page.getByText("Nothing is waiting for you").waitFor();
      };
      const read = page.getByRole("checkbox", { name: /I read the whole change/ });
      const typed = page.getByLabel("Confirm the commit SHA you inspected");
      for (const scenario of ["push", "binary", "moved", "race", "pull"]) {
        console.log(width, scenario);
        const branch = scenario + "-" + width;
        if (scenario === "pull") {
          // #697: a pull request whose commits are real. The fixture pushes a change and
          // proposes it against a base the remote holds, so the reviewer reads the
          // actual diff of the pull request, not the "no diff" path.
          const origin = "http://127.0.0.1:" + github.address().port;
          const run = await asked("case-web-pull branch-" + branch + " remote-" + origin);
          await request("approvals/" + run.aid + "/approve", { comment: "reviewed " + run.sha });
          const opening =
            "select id from approvals where execution_id='" + run.id + "' and status='pending' and requested_action->>'capability'='pulls.create'";
          await until(() => sql(opening), "the pull request review");
          const aid = sql(opening);
          const review = await request("approvals/" + aid + "/review");
          assert.deepEqual(
            [review.operation, review.branch, review.base, review.head, review.baseSha, review.evidenceComplete],
            ["pulls.create", branch, "base-" + branch, remote.head(branch), remote.head("base-" + branch), true],
          );
          assert.ok(review.evidence.files.some((file) => file.path === "README.md" && file.patch.includes("+New intro.")));
          const before = writes.length;
          await page.goto(web + "/approvals");
          await page.getByText("Open pull request: Improve docs", { exact: true }).first().waitFor();
          await page.getByText(new RegExp("Approving opens a pull request from " + branch + " into base-" + branch + " on sample/docs")).waitFor();
          await page.getByText("Head branch", { exact: true }).waitFor();
          await page.getByText("New intro.", { exact: true }).waitFor();
          await page.getByText("Old intro.", { exact: true }).waitFor();
          await page.getByText("remove me", { exact: true }).waitFor();
          await page.getByText(/Same content as guide\.md/).waitFor();
          await page.getByText(run.sha, { exact: true }).first().waitFor();
          await fits();
          await shot("pull-request");
          assert.equal(await typed.count(), 0);
          assert.ok(await button("Approve").isDisabled());
          await read.check();
          await decide(page, "Approve");
          await ended(run.id, "succeeded");
          assert.equal(writes.length, before + 1);
          const [, body] = writes.at(-1);
          assert.deepEqual([body.title, body.head, body.base], ["Improve docs", branch, "base-" + branch]);
          assert.equal(remote.head(branch), run.sha);
          continue;
        }
        if (scenario === "race") {
          const run = await asked("Open PR");
          const second = await browser.newPage({ viewport: { width, height: 820 } });
          await page.goto(web + "/approvals");
          await second.goto(web + "/approvals");
          await second
            .getByLabel("Confirm the commit SHA you inspected")
            .fill(revision("review"));
          await Promise.all([
            page.waitForResponse((r) => r.url().endsWith("/reject")),
            decide(page, "Reject", "not this one"),
          ]);
          await decide(second, "Approve");
          // The second reviewer is told what actually happened, by whom.
          await second.getByText(/approval was already rejected by /).first().waitFor();
          await second.close();
          await ended(run.id, "failed");
          assert.equal(sql("select status " + run.approval), "rejected");
          await page.getByText(/“not this one”/).first().waitFor();
          continue;
        }
        const signal = require("node:os").tmpdir() + "/orbit-review-moved-" + branch;
        const run = await asked(
          "case-web-" + scenario + " branch-" + branch + " signal-" + signal,
        );
        assert.match(run.sha, /^[0-9a-f]{40}$/);
        if (scenario === "moved") {
          // Only now, with the request pending, does the fixture move HEAD.
          require("node:fs").writeFileSync(signal, "");
          await until(() => !require("node:fs").existsSync(signal), "moved HEAD");
        }
        await page.goto(web + "/approvals");
        await page.getByText("Push branch " + branch, { exact: true }).first().waitFor();
        // Resolved target, both sides of the edit, the removal, the move and the folded
        // generated file, without a terminal.
        await page.getByRole("definition").filter({ hasText: /^sample\/docs$/ }).waitFor();
        await page.getByText("New intro.", { exact: true }).waitFor();
        await page.getByText("Old intro.", { exact: true }).waitFor();
        await page.getByText("remove me", { exact: true }).waitFor();
        await page.getByText("Deleted", { exact: true }).first().waitFor();
        await page.getByText(/Same content as guide\.md/).waitFor();
        assert.equal(await page.getByText("lockfileVersion: 9").count(), 0);
        await page.locator("summary").filter({ hasText: "pnpm-lock.yaml" }).focus();
        await page.keyboard.press("Enter");
        await page.getByText("lockfileVersion: 9", { exact: true }).waitFor();
        await page.getByText(run.sha, { exact: true }).first().waitFor();
        await fits();
        await shot(scenario);
        assert.ok(await button("Approve").isDisabled());
        assert.equal(sql("select count(*) from execution_events where data::text like '%New intro%' or message like '%New intro%'"), "0");
        if (scenario === "binary") {
          // A binary file cannot be shown, so the web confirmation is not offered.
          await page.getByText("Binary content cannot be shown here.").first().waitFor();
          assert.equal(await read.count(), 0);
          await typed.waitFor();
          await decide(page, "Reject", "binary not reviewed");
          await ended(run.id, "failed");
          assert.equal(remote.head(branch), null);
          await page.getByText(/“binary not reviewed”/).first().waitFor();
          continue;
        }
        assert.equal(await typed.count(), 0);
        // Keyboard only: confirm, ask to approve, add a note in the question, approve.
        await read.focus();
        await page.keyboard.press("Space");
        // Wait until the confirmation has enabled the button; nothing is clicked.
        await button("Approve").click({ trial: true });
        await button("Approve").focus();
        await page.keyboard.press("Enter");
        await page.getByRole("dialog").getByRole("textbox").waitFor();
        // The note field has the focus when the question opens.
        await page.keyboard.type("looks right");
        await page.keyboard.press("Tab");
        await page.keyboard.press("Tab");
        await page.keyboard.press("Enter");
        if (scenario === "moved") {
          // HEAD moved after the request: the approval is granted but never used.
          await ended(run.id, "failed");
          assert.equal(sql("select status " + run.approval), "approved");
          assert.equal(remote.head(branch), null);
          await page.getByText(/not used by the agent/).first().waitFor();
        } else {
          await ended(run.id, "succeeded");
          assert.equal(remote.head(branch), run.sha);
          await page.getByText(/used by the agent · reviewed [0-9a-f]{12} · “looks right”/).first().waitFor();
          await shot("history");
        }
      }
      await limits(page, width);
      await page.close();
    }
  } finally {
    await browser.close();
  }
}
// A limit typed in Connection Studio is stored as typed, or Save stops at its field.
async function limits(page, width) {
  console.log(width, "connection limits");
  const stored = (id, key) => JSON.parse(sql("select config->'" + key + "' from connections where id='" + id + "'") || "null");
  const save = (name) => page.getByRole("button", { name, exact: true }).filter({ visible: true }).click();
  const repositories = page.getByLabel(/^Allowed repositories/);
  const other = page.getByLabel(/^Default repository/);
  await page.goto(web + "/connections/new?connector=github#account");
  await page.getByLabel("Name", { exact: true }).fill("Limited " + width);
  await repositories.fill("sample/docs");
  await other.fill("sample/docs");
  await page.goto(web + "/connections/new?connector=github#capabilities");
  await page.getByRole("checkbox", { name: /^Get issue/ }).check();
  await save("Create connection");
  await page.waitForURL(/connections\/[0-9a-f-]{36}$/);
  const id = page.url().split("/").pop();
  assert.deepEqual(stored(id, "allowedRepositories"), ["sample/docs"]);

  const edit = async (text) => {
    await page.goto(web + "/connections/" + id + "/edit#account");
    await repositories.fill(text);
    // Changing another field once cleared the error and kept the stored list.
    await other.fill("sample/app");
    await save("Save changes");
  };
  await edit('["sample/app"');
  await page.getByText(/^Allowed repositories: This is not a complete list/).waitFor();
  assert.equal(await repositories.inputValue(), '["sample/app"');
  await edit("sample");
  await page.getByText("repository 'sample' must be owner/repo", { exact: true }).waitFor();
  assert.deepEqual(stored(id, "allowedRepositories"), ["sample/docs"]);
  await edit("sample/docs, sample/app");
  await page.getByText("sample/docs, sample/app").waitFor();
  assert.deepEqual(stored(id, "allowedRepositories"), ["sample/docs", "sample/app"]);
  await edit("");
  await page.getByText("Any repository", { exact: true }).waitFor();
  assert.equal(stored(id, "allowedRepositories"), null);

  // The Namespaces field once undid a change made in Advanced.
  const cluster = await request("connections", {
    name: "Cluster " + width,
    connectorSlug: "kubernetes",
    credential: "fixture-only",
    scopes: ["pods.list"],
    config: { authMode: "service_account", apiServer: "https://127.0.0.1", namespaces: ["one", "two"] },
  });
  await page.goto(web + "/connections/" + cluster.id + "/edit#advanced");
  const config = page.getByLabel("Config", { exact: true });
  await config.fill(JSON.stringify({ ...JSON.parse(await config.inputValue()), namespaces: ["one"] }));
  await save("Save changes");
  await page.waitForURL(/connections\/[0-9a-f-]{36}$/);
  assert.deepEqual(stored(cluster.id, "namespaces"), ["one"]);
}
// #663: an attempt under a completion policy wrote to GitHub and did not complete.
// Real API, worker and broker; the stand-in loses an answer or a request.
async function held({ connection }) {
  remote.seed();
  // This agent works in a checkout of the repository, as a policy run does.
  const agent = await request("agents", {
    apiVersion: "orbit.io/v1",
    kind: "Agent",
    metadata: { name: "Policy delivery" },
    spec: {
      harness: { type: "claude_code", executionMode: "on_demand", config: {} },
      model: { management: "harness" },
      instructions: { system: "Policy fixture" },
      connectors: [
        {
          connector: "github",
          connectionId: connection.id,
          capabilities: ["repo.checkout", "repo.push", "pulls.create"],
        },
      ],
      triggers: [],
      autonomy: { level: 3 },
      resources: { timeoutSeconds: 60, maxConcurrentExecutions: 1 },
    },
  });
  start(
    "apps/web/node_modules/.bin/next",
    ["start", "apps/web", "-H", "127.0.0.1", "-p", "13266"],
    { ORBIT_API_INTERNAL_URL: api },
  );
  await until(
    () =>
      fetch(web + "/approvals")
        .then((r) => r.ok)
        .catch(() => false),
    "web",
  );
  const post = async (path, body = {}) => {
    const r = await fetch(api + "/api/v1/" + path, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    return [r.status, await r.json().catch(() => null)];
  };
  const begin = async (name, issue, variant = "") => {
    const team = await request("agent-teams", {
      name,
      mode: "pipeline",
      instructions: "policy",
      workSource: {
        enabled: true,
        provider: "github",
        connectionId: connection.id,
        repository: "sample/docs",
        pollSeconds: 3600,
        completionPolicy: {
          version: "v1",
          goal: {
            kind: "tested_pull_request",
            baseBranch: "main",
            headPrefix: "orbit/",
            requiredChecks: ["node-test-v1"],
          },
        },
      },
      steps: [{ agentId: agent.id }],
    });
    const branch = "orbit/issue-" + issue;
    const queue = "agent-teams/" + team.id + "/queue";
    const [item] = await request(queue, {
      items: [
        {
          externalKey: "sample/docs#" + issue,
          repository: "sample/docs",
          payload: { task: "case-policy policy-branch=" + branch + " policy-closes=" + issue + variant },
        },
      ],
    });
    sql("update team_queue_items set max_attempts=3 where id='" + item.id + "'");
    const row = async () =>
      (await request(queue + "?limit=200")).items.find((i) => i.id === item.id);
    // Approve what the attempt asks for, as a reviewer who read it, until it ends.
    const attempt = async (beforePull) => {
      const started = await request(queue + "/" + item.id + "/run", {});
      const run = started.run.id;
      const pending =
        "select a.id from approvals a join executions e on e.id=a.execution_id where a.status='pending' and e.team_run_id='" +
        run +
        "'";
      await until(async () => {
        const id = sql(pending).split("\n")[0];
        if (id && beforePull) {
          // The push is done and the pull request waits for its approval.
          const capability = sql(
            "select requested_action->>'capability' from approvals where id='" + id + "'",
          );
          if (capability === "pulls.create") {
            await beforePull();
            beforePull = null;
          }
        }
        if (id) {
          const sha = sql(
            "select requested_action->'proposal'->>'head' from approvals where id='" + id + "'",
          );
          await post("approvals/" + id + "/approve", { comment: "reviewed " + sha });
        }
        // An unconfirmed write keeps the result open for two minutes in case its
        // confirmation still arrives. The journey does not wait that long.
        sql("update team_runs set finished_at=now()-interval '10 minutes' where id='" + run + "' and finished_at is not null");
        return ["succeeded", "failed"].includes((await row()).status);
      }, "the attempt of issue " + issue).catch(async (error) => {
        console.error(JSON.stringify(await row()));
        // What the run reached, without payloads.
        console.error(
          sql("select status, error->>'code', error->>'message' from executions where team_run_id='" + run + "'"),
        );
        console.error(
          sql("select level, left(message, 160) from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" + run + "' order by ev.created_at desc limit 12"),
        );
        console.error(sql("select a.status, requested_action->>'capability' from approvals a join executions e on e.id=a.execution_id where e.team_run_id='" + run + "'"));
        throw error;
      });
      return run;
    };
    return { team, branch, queue, item, row, attempt, issue };
  };
  // What a person does on GitHub: edit the description so it closes the issue.
  const link = (t) => {
    pulls.find((pull) => pull.head === t.branch).issue = t.issue;
  };
  const refusedEverywhere = async (t, run) => {
    const [requests, created] = [writes.length, pulls.length];
    for (const path of [
      t.queue + "/" + t.item.id + "/run",
      t.queue + "/" + t.item.id + "/retry",
      t.queue + "/" + t.item.id + "/requeue",
      "team-runs/" + run + "/rerun",
    ]) {
      const [status, body] = await post(path);
      assert.equal(status, 409, path);
      assert.match(body.error.message, /GitHub/);
    }
    // The worker is running and the work source is on: nothing starts by itself either.
    await sleep(2500);
    assert.deepEqual([writes.length, pulls.length], [requests, created]);
    assert.equal(
      sql("select count(*) from team_runs where input->>'queueItemId'='" + t.item.id + "'"),
      "1",
    );
  };
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  const open = async (width, t) => {
    const page = await browser.newPage({ viewport: { width, height: 820 } });
    page.setDefaultTimeout(9000);
    await page.goto(web + "/agent-teams/" + t.team.id + "#queue");
    // Keyboard only from here: open the recovery view from the queue row.
    const recover = page.getByRole("button", { name: "Recover", exact: true });
    await recover.focus();
    await page.keyboard.press("Enter");
    await page.getByRole("heading", { name: "Recover sample/docs#" + t.issue }).waitFor();
    await page.getByRole("heading", { name: /^What GitHub holds/ }).waitFor();
    assert.equal(
      await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
      true,
      "page scrolls sideways",
    );
    return page;
  };
  const shot = async (page, name) => {
    if (process.env.SHOTS)
      await page.screenshot({ path: process.env.SHOTS + "/hold-" + name + ".png" });
  };
  const resolve = async (page, action, reason) => {
    await page.getByRole("button", { name: action, exact: true }).focus();
    await page.keyboard.press("Enter");
    await page.getByLabel("Reason").waitFor();
    await page.keyboard.type(reason);
    await page.getByRole("button", { name: "Read GitHub and record", exact: true }).focus();
    await page.keyboard.press("Enter");
  };
  try {
    // 1. The pull request was created, its answer was lost, and it does not link the
    // issue, so GitHub cannot settle it. Recovered in the browser.
    console.log("lost answer, browser");
    let t = await begin("hold-lost", 2, " policy-unlinked");
    lose = "after";
    let run = await t.attempt();
    assert.equal((await t.row()).status, "failed");
    assert.equal((await t.row()).recoveryHold, "write_unconfirmed");
    assert.equal(pulls.filter((p) => p.head === t.branch).length, 1);
    await refusedEverywhere(t, run);
    let page = await open(1280, t);
    await page.getByText("#100").first().waitFor();
    await page.getByText(/the commit this attempt pushed/).waitFor();
    await page.getByText(/Pull request creation to orbit\/issue-2/).waitFor();
    // Absence is refused while the pull request exists, and the refusal stays visible.
    await resolve(page, "Confirm nothing exists", "nothing there");
    await page.getByText("Nothing was changed").waitFor();
    await page.getByText(/1 open or merged pull request\(s\) of the branch orbit\/issue-2 exist/).waitFor();
    await page.getByRole("button", { name: "Back", exact: true }).click();
    // As it stands the pull request is not what was authorized: it closes no issue.
    await resolve(page, "Accept the pull request", "pull request 100 is the reviewed change");
    await page.getByText(/GitHub does not list issue #2 as closed by this pull request/).waitFor();
    await shot(page, "1280-refused");
    assert.equal((await t.row()).recoveryHold, "write_unconfirmed");
    link(t);
    // #701: the completion comment this reconciliation posts arrives, and its answer
    // is lost.
    loseComment = true;
    await page.getByRole("button", { name: "Read GitHub and record", exact: true }).focus();
    await page.keyboard.press("Enter");
    await page.getByText("Pull request accepted").first().waitFor().catch(async (error) => {
      console.error(await page.getByRole("alert").allInnerTexts());
      throw error;
    });
    await shot(page, "1280-reconciled");
    await page.close();
    let row = await t.row();
    assert.deepEqual([row.status, row.recoveryHold ?? null, row.resolution], ["succeeded", null, "reconciled"]);
    await until(() => issues.get(2).labels.includes("agent-done"), "the issue label");
    assert.equal(issues.get(2).labels.includes("agent-failed"), false);
    // #701: who wrote the completion comment. The labels are done; the comment is on
    // the issue and ORBIT has no answer for it.
    const operation = async (name) =>
      (await request("team-runs/" + run + "/issue-sync")).find((entry) => entry.operation === name);
    await until(async () => (await operation("comment"))?.state === "pending", "the unconfirmed comment");
    assert.equal((await operation("comment")).reason, "GitHub answered 502 to the comment.");
    assert.equal((await operation("labels")).state, "synchronized");
    assert.deepEqual([issues.get(2).comments.length, commentPosts], [1, 1]);
    // #701: PostgreSQL restarts while the comment is unconfirmed. The operation is
    // still there afterwards, nothing was posted again, and from here to the end of
    // the repairs this run, which delivered, pushes nothing and opens nothing.
    const delivered = [remote.pushes(), pulls.length, writes.length];
    const attempts = (await operation("comment")).attempts;
    docker("restart", "-t", "2", db);
    await until(() => {
      try {
        return docker("exec", db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres").includes("accepting");
      } catch {
        return false;
      }
    }, "postgres after the restart");
    await until(async () => {
      try {
        return (await operation("comment"))?.state === "pending";
      } catch {
        return false;
      }
    }, "the comment operation after the restart");
    assert.ok((await operation("comment")).attempts >= attempts);
    assert.equal((await operation("labels")).state, "synchronized");
    assert.deepEqual([issues.get(2).comments.length, commentPosts], [1, 1]);
    console.log("PostgreSQL restarted: the comment is still unconfirmed and was not posted again");
    // Somebody repeats the comment, marker included, under another account, and the
    // original is gone. That is not ORBIT's comment: it is held, shown with what to
    // do, and not answered with a second comment.
    const own = issues.get(2).comments[0];
    issues.get(2).comments = [{ ...own, id: 900, user: { id: 5 } }];
    for (const width of [1280, 360]) {
      const view = await browser.newPage({ viewport: { width, height: 820 } });
      view.setDefaultTimeout(9000);
      await view.goto(web + "/agent-teams/runs/" + run);
      await view.getByRole("heading", { name: "Source issue" }).waitFor();
      await view.getByRole("button", { name: "Update issue" }).click();
      await view.getByText(/A comment by another author carries this run's marker/).waitFor();
      await view.getByText("Check the issue").first().waitFor();
      assert.equal(await view.getByText(/may or may not be on the issue/).count(), 0);
      assert.equal(await view.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await view.getByRole("heading", { name: "Source issue" }).scrollIntoViewIfNeeded();
      await shot(view, width + "-comment-held");
      await view.close();
    }
    // The page showed the hold before the second "Update issue" was clicked, and that
    // click clears the hold until its attempt has read the issue again: wait for it.
    await until(async () => (await operation("comment")).hold === "foreign_marker", "the held comment");
    assert.deepEqual([issues.get(2).comments.length, commentPosts], [1, 1]);
    // The copy is removed. The repair posts the one comment, as the writer.
    issues.get(2).comments = [];
    const repaired = await browser.newPage({ viewport: { width: 360, height: 820 } });
    repaired.setDefaultTimeout(9000);
    await repaired.goto(web + "/agent-teams/runs/" + run);
    await repaired.getByRole("button", { name: "Update issue" }).click();
    await until(async () => (await operation("comment"))?.state === "synchronized", "the repaired comment");
    await repaired.getByRole("button", { name: "Update issue" }).waitFor({ state: "detached" });
    assert.equal(await repaired.getByText("Check the issue").count(), 0);
    await repaired.getByRole("heading", { name: "Source issue" }).scrollIntoViewIfNeeded();
    await shot(repaired, "360-comment-repaired");
    await repaired.close();
    assert.equal(commentPosts, 2);
    assert.equal(issues.get(2).comments.length, 1);
    assert.equal(issues.get(2).comments[0].user.id, WRITER);
    assert.match(issues.get(2).comments[0].body, /#100/);
    console.log("completion comment: lost answer, a copy by another author held at 1280 and 360, repaired with one comment");
    assert.deepEqual([remote.pushes(), pulls.length, writes.length], delivered, "the delivered run pushed or opened something again");
    assert.equal(pulls.filter((p) => p.head === t.branch).length, 1);
    assert.equal(
      sql("select count(*) from audit_logs where action='team_queue.recovery_resolved' and metadata->>'itemId'='" + t.item.id + "'"),
      "1",
    );

    // 2. The same loss, recovered through the API alone.
    console.log("lost answer, API");
    t = await begin("hold-api", 3, " policy-unlinked");
    lose = "after";
    let midRun = false;
    run = await t.attempt(async () => {
      // Mid-run, after the push: the hold exists already, and the row is still an
      // ordinary running item with Cancel item, not one that asks for a decision.
      assert.equal((await t.row()).status, "running");
      assert.equal((await t.row()).recoveryHold, "write_unconfirmed");
      const live = await browser.newPage({ viewport: { width: 1280, height: 820 } });
      live.setDefaultTimeout(9000);
      await live.goto(web + "/agent-teams/" + t.team.id + "#queue");
      const more = live.getByRole("button", { name: "More actions for sample/docs#3" });
      await more.waitFor();
      assert.equal(await live.getByRole("button", { name: "Recover", exact: true }).count(), 0);
      assert.equal(await live.getByText(/needs your decision/).count(), 0);
      await more.focus();
      await live.keyboard.press("Enter");
      await live.getByRole("menuitem", { name: "Cancel item" }).waitFor();
      await live.close();
      midRun = true;
    });
    assert.ok(midRun);
    await refusedEverywhere(t, run);
    assert.equal((await post(t.queue + "/" + t.item.id + "/recovery/resolve", { kind: "reconciled", reason: "looks fine" }))[0], 409);
    link(t);
    const recovery = t.queue + "/" + t.item.id + "/recovery";
    const view = await request(recovery);
    assert.equal(view.hold, "write_unconfirmed");
    assert.equal(view.pulls.length, 1);
    assert.equal(view.expectedSha, remote.head(t.branch));
    assert.equal(view.observedSha, view.expectedSha);
    assert.equal((await post(recovery + "/resolve", { kind: "reconciled", reason: "" }))[0], 400);
    const [first, second] = await Promise.all([
      post(recovery + "/resolve", { kind: "reconciled", reason: "the pull request is the work" }),
      post(recovery + "/resolve", { kind: "reconciled", reason: "the pull request is the work" }),
    ]);
    assert.deepEqual([first[0], second[0]].sort(), [200, 409]);
    assert.equal((await t.row()).status, "succeeded");
    assert.equal(pulls.filter((p) => p.head === t.branch).length, 1);

    // 3. The creation request never arrived. The branch is there, so absence is refused
    // until it is removed; then one new attempt creates exactly one pull request.
    console.log("lost request, 360px");
    t = await begin("hold-absent", 4);
    lose = "before";
    run = await t.attempt();
    assert.equal((await t.row()).recoveryHold, "write_unconfirmed");
    assert.equal(pulls.filter((p) => p.head === t.branch).length, 0);
    await refusedEverywhere(t, run);
    page = await open(360, t);
    await page.getByText("None at the last read.").waitFor();
    await resolve(page, "Confirm nothing exists", "the request never arrived");
    await page.getByText(/the branch orbit\/issue-4 exists at/).waitFor();
    await shot(page, "360-branch");
    assert.equal((await t.row()).recoveryHold, "write_unconfirmed");
    remote.remove(t.branch);
    await page.getByRole("button", { name: "Read GitHub and record", exact: true }).focus();
    await page.keyboard.press("Enter");
    await page.getByText("Confirmed absent").first().waitFor();
    assert.equal(
      await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
      true,
    );
    await shot(page, "360-absent");
    row = await t.row();
    assert.deepEqual([row.status, row.recoveryHold ?? null, row.resolution], ["failed", null, "absence"]);
    // Resolving started nothing.
    await sleep(1500);
    assert.equal(sql("select count(*) from team_runs where input->>'queueItemId'='" + t.item.id + "'"), "1");
    await page.getByRole("button", { name: "Retry", exact: true }).focus();
    await page.keyboard.press("Enter");
    await page.getByRole("heading", { name: "Recover sample/docs#4" }).waitFor({ state: "detached" });
    await page.close();
    // The new attempt asks for its own approvals; the first attempt's are not reused.
    const approvals = () =>
      sql("select count(*) from approvals a join executions e on e.id=a.execution_id join team_runs r on r.id=e.team_run_id where r.input->>'queueItemId'='" + t.item.id + "'");
    const before = Number(approvals());
    const again = await t.attempt();
    assert.notEqual(again, run);
    assert.equal(Number(approvals()), before * 2);
    if ((await t.row()).status !== "succeeded") {
      console.error(JSON.stringify(await t.row()));
      console.error(sql("select level, left(message, 200) from execution_events ev join executions e on e.id=ev.execution_id where e.team_run_id='" + again + "' order by ev.created_at desc limit 10"));
      console.error(sql("select delivery from team_runs where id='" + again + "'"));
    }
    assert.equal((await t.row()).status, "succeeded");
    assert.equal(pulls.filter((p) => p.head === t.branch).length, 1);
    // The absence allowed one new start, which this was: the old run cannot be run again.
    assert.equal((await post("team-runs/" + run + "/rerun"))[0], 409);
    assert.equal(pulls.filter((p) => p.head === t.branch).length, 1);
    // The first attempt keeps its receipts and its resolution.
    assert.notEqual(sql("select count(*) from github_write_receipts w join executions e on e.id=w.execution_id where e.team_run_id='" + run + "'"), "0");
    const after = await request(t.queue + "/" + t.item.id + "/recovery");
    assert.deepEqual(after.attempts.map((a) => a.resolution ?? null), ["absence", null]);
    // Every attempt ran the required check on its own commit, and it passed.
    assert.equal(
      sql("select string_agg(c.report->>'result', ',') from execution_checks c where c.phase='final'"),
      "passed,passed,passed,passed",
    );
    console.log("pull requests per branch", pulls.map((p) => p.head).sort().join(" "));
  } finally {
    await browser.close();
  }
}
main()
  .catch((e) => {
    console.error(e.message);
    process.exitCode = 1;
  })
  .finally(() => {
    for (const child of children.reverse()) child.kill();
    github.close();
    remote.close();
    docker("stop", "-t", "1", db);
  });
