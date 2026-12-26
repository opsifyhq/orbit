// Run from the repository root with a built API, worker and production web app.
const { chromium } = require("playwright-core");
const { createServer } = require("node:http");
const assert = require("node:assert/strict");
const journey = require("./review/journey.cjs");
const { docker } = journey;
const api = "http://127.0.0.1:18266";
const web = "http://127.0.0.1:13266";
const requests = [];
const db = journey.postgres();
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
const { children, start, until, created: request } = journey({
  api,
  home: process.env.HOME,
  env: { PATH: process.env.PATH },
  tries: 150,
});
async function main() {
  await new Promise((resolve) => github.listen(0, "127.0.0.1", resolve));
  const port = docker("port", db, "5432").split(":").pop();
  await until(() => journey.postgresReady(db), "postgres");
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
