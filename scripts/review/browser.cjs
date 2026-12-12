// Run from the repository root with a built API, worker and production web app.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");
const api = "http://127.0.0.1:18266";
const web = "http://127.0.0.1:13266";
const children = [];
const writes = [];
const outcomes = [];
const docker = (...args) =>
  execFileSync("docker", args, { encoding: "utf8" }).trim();
const db = docker(
  "run",
  "--rm",
  "-d",
  "-p",
  "127.0.0.1::5432",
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
const github = createServer(async (req, res) => {
  if (req.url.startsWith("/sample/docs.git/")) return remote.handle(req, res);
  let body = "";
  for await (const chunk of req) body += chunk;
  if (req.url.startsWith("/repos/sample/docs/issues")) {
    if (req.method !== "GET")
      outcomes.push([req.method, req.url, JSON.parse(body)]);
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
    const name = decodeURIComponent(req.url.split("/").pop());
    res.writeHead(200, { "Content-Type": "application/json" });
    return res.end(JSON.stringify({
      name, commit: { sha: revision(name), commit: { tree: { sha: "c".repeat(40) } } },
    }));
  }
  if (req.method !== "POST" || req.url !== "/repos/sample/docs/pulls")
    return res.writeHead(404).end();
  const proposed = JSON.parse(body);
  writes.push([req.url, proposed]);
  if (drop && req.method === "POST") return res.destroy();
  res.writeHead(201, { "Content-Type": "application/json" });
  res.end(
    JSON.stringify({
      number: 1,
      // GitHub's database id. The worker needs it to confirm the creation (#657).
      id: 2900000001,
      html_url: "https://github.com/sample/docs/pull/1",
      head: { ref: proposed.head, sha: revision("review"), repo: { full_name: "sample/docs" } },
      base: { ref: "main", sha: revision("main"), repo: { full_name: "sample/docs" } },
    }),
  );
});
function start(bin, args, env) {
  const child = spawn(bin, args, {
    stdio: "ignore",
    env: {
      PATH: process.cwd() + "/scripts/review:" + process.env.PATH,
      HOME: process.env.HOME,
      ORBIT_OUTBOUND_ALLOWED_HOSTS: "127.0.0.1",
      ...env,
    },
  });
  children.push(child);
  return child;
}
async function until(test, label) {
  for (let i = 0; i < 150; i++) {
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
                body: "ORBIT agent team completed this issue.\n\nLinked changes:\n- https://github.com/sample/docs/pull/1\n",
              },
            ],
          ]
        : [];
      expected.push([
        "PATCH",
        issue,
        { labels: [success ? "agent-done" : "agent-failed"] },
      ]);
      assert.deepEqual(outcomes.splice(0), expected);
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
          await button(decision).click();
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
      const note = page.getByLabel("Note");
      for (const scenario of ["push", "binary", "moved", "race"]) {
        console.log(width, scenario);
        const branch = scenario + "-" + width;
        if (scenario === "race") {
          const run = await asked("Open PR");
          const second = await browser.newPage({ viewport: { width, height: 820 } });
          await page.goto(web + "/approvals");
          await second.goto(web + "/approvals");
          await second
            .getByLabel("Confirm the commit SHA you inspected")
            .fill(revision("review"));
          await note.fill("not this one");
          await Promise.all([
            page.waitForResponse((r) => r.url().endsWith("/reject")),
            button("Reject").click(),
          ]);
          await second.getByRole("button", { name: "Approve", exact: true }).click();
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
          await note.fill("binary not reviewed");
          await button("Reject").click();
          await ended(run.id, "failed");
          assert.equal(remote.head(branch), null);
          await page.getByText(/“binary not reviewed”/).first().waitFor();
          continue;
        }
        assert.equal(await typed.count(), 0);
        // Keyboard only: confirm, add a note, approve.
        await read.focus();
        await page.keyboard.press("Space");
        await note.focus();
        await page.keyboard.type("looks right");
        await button("Approve").focus();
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
      await page.close();
    }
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
