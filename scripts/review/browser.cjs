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
const github = createServer(async (req, res) => {
  let body = "";
  for await (const chunk of req) body += chunk;
  if (req.method === "POST") writes.push([req.url, JSON.parse(body)]);
  res.writeHead(201, { "Content-Type": "application/json" });
  res.end(
    JSON.stringify({
      number: 1,
      html_url: "https://github.com/sample/docs/pull/1",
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
  const server = start("target/debug/orbit-api", [], {
    ORBIT_HTTP_ADDR: api.slice(7),
    ORBIT_DATABASE_URL:
      "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
    ORBIT_DEV_AUTH_ALLOW_ANONYMOUS: "true",
    ORBIT_EVENTS_DRIVER: "memory",
    ORBIT_SEED_DEMO: "false",
  });
  await until(
    () =>
      fetch(api + "/api/v1/agents")
        .then((r) => r.ok)
        .catch(() => false),
    "API",
  );
  assert.equal(server.exitCode, null);
  const harnesses = ["claude_code"];
  const { token } = await request("worker-tokens", {
    name: "browser",
    harnesses,
  });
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
          capabilities: ["pulls.create"],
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
        await page.getByText("sample/docs", { exact: true }).waitFor();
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
        } else await button(decision).click();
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
    docker("stop", "-t", "1", db);
  });
