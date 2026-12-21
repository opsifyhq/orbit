// Run from the repository root with a built API, worker and production web app.
const { chromium } = require("playwright-core");
const { execFileSync, spawn } = require("node:child_process");
const { createServer } = require("node:http");
const assert = require("node:assert/strict");
const { setTimeout: sleep } = require("node:timers/promises");
const api = "http://127.0.0.1:18266";
const web = "http://127.0.0.1:13266";
const children = [];
const requests = [];
const docker = (...args) => execFileSync("docker", args, { encoding: "utf8" }).trim();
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
  docker("exec", db, "psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", query);
const github = createServer(async (req, res) => {
  requests.push([req.method, req.url]);
  res.writeHead(200, { "content-type": "application/json" });
  res.end(
    JSON.stringify({
      number: 42,
      html_url: "https://github.com/sample/docs/issues/42",
      title: "Improve the installation guide",
      comments: 3,
      state: "open",
      body: "private fixture body",
    }),
  );
});
function start(bin, args, env) {
  const child = spawn(bin, args, {
    stdio: "ignore",
    env: {
      PATH: process.env.PATH,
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
  if (!r.ok) throw Error(path + " HTTP " + r.status + " " + (await r.json()).error?.code);
  return r.json();
}
async function main() {
  await new Promise((resolve) => github.listen(0, "127.0.0.1", resolve));
  const port = docker("port", db, "5432").split(":").pop();
  await until(() => {
    try {
      return docker("exec", db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres").includes("accepting");
    } catch {
      return false;
    }
  }, "postgres");
  const server = start("target/debug/orbit-api", [], {
    ORBIT_HTTP_ADDR: api.slice(7),
    ORBIT_DATABASE_URL: "postgres://postgres:fixture@127.0.0.1:" + port + "/postgres",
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
  const harnesses = ["mock"];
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
  await request("connections", {
    name: "Fixture",
    connectorSlug: "github",
    credential: "fixture-only",
    config: {
      baseUrl: "http://127.0.0.1:" + github.address().port,
      allowedRepositories: ["sample/docs"],
    },
  });
  start("apps/web/node_modules/.bin/next", ["start", "apps/web", "-H", "127.0.0.1", "-p", "13266"], {
    ORBIT_API_INTERNAL_URL: api,
  });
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
      page.setDefaultTimeout(18000);
      const begin = Date.now();
      await page.goto(web + "/work");
      await page.getByRole("link", { name: "Read a GitHub issue" }).click();
      const url = "https://github.com/sample/docs/issues/42";
      const field = page.getByLabel("GitHub issue URL");
      await field.fill("https://github.com/other/docs/issues/42");
      await page.getByText(/This connection excludes/).waitFor();
      await field.fill(url);
      if (width === 1280) {
        await page.getByText(/No worker with the mock harness is running/).waitFor();
        startWorker();
        await until(() => sql("select count(*) from worker_heartbeats") === "1", "worker heartbeat");
      }
      await page.reload();
      await page.locator("input[type=url]").evaluate((e) => e.focus());
      await page.waitForFunction((value) => document.querySelector("input[type=url]")?.value === value, url);
      await page
        .getByRole("button", {
          name: width === 1280 ? "Create reader and read issue" : "Read issue",
          exact: true,
        })
        .click();
      await page.getByText("Improve the installation guide", { exact: true }).waitFor();
      console.log(width, "time to result in ms", Date.now() - begin);
      assert.equal(await page.getByRole("link", { name: "sample/docs #42" }).getAttribute("href"), url);
      assert.ok(
        (await page.getByRole("link", { name: "View run history" }).getAttribute("href")).startsWith(
          "/executions/",
        ),
      );
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      assert.equal(sql("select count(*) from agents"), "1");
      assert.equal(
        sql("select count(*) from executions where output::text like '%private fixture body%'"),
        "0",
      );
      if (process.env.GUIDE_SCREENSHOTS)
        await page.screenshot({
          path: process.env.GUIDE_SCREENSHOTS + "/guide-" + width + ".png",
          fullPage: true,
        });
      await page.close();
    }
    assert.deepEqual(requests, [
      ["GET", "/repos/sample/docs/issues/42"],
      ["GET", "/repos/sample/docs/issues/42"],
    ]);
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
