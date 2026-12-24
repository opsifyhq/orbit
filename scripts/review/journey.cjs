// What the journeys of this directory share: starting a program, waiting, and calls to the
// API. Every program writes to a log. A journey that fails prints the end of each log, and
// KEEP_LOGS=1 keeps the files.
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { mkdtempSync, openSync, readFileSync, readdirSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { basename } = require("node:path");
const { setTimeout: sleep } = require("node:timers/promises");

const TAIL = 20;

// `env` goes to every program, `tries` is how often `until` asks (every 200 ms), and
// `answers` collects the text of each answer of the API.
module.exports = ({ api, home, env: common, tries: often = 300, answers }) => {
  const children = [];
  const logs = mkdtempSync(tmpdir() + "/orbit-journey-logs-");
  process.on("exit", (code) => {
    if (code) {
      for (const file of readdirSync(logs).sort()) {
        const lines = readFileSync(logs + "/" + file, "utf8").trimEnd().split("\n");
        console.error("\n--- " + file + ", last " + Math.min(TAIL, lines.length) + " lines\n" + lines.slice(-TAIL).join("\n"));
      }
    }
    if (code && process.env.KEEP_LOGS) console.error("\nlogs kept in " + logs);
    else rmSync(logs, { recursive: true, force: true });
  });

  // Programs with the same name write to the same log.
  function start(bin, args, env, name = basename(bin)) {
    const out = openSync(logs + "/" + name + ".log", "a");
    const child = spawn(bin, args, {
      stdio: ["ignore", out, out],
      env: {
        PATH: process.cwd() + "/scripts/review:" + process.env.PATH,
        HOME: home,
        ORBIT_OUTBOUND_ALLOWED_HOSTS: "127.0.0.1",
        ...common,
        ...env,
      },
    });
    children.push(child);
    return child;
  }
  async function until(test, label, tries = often) {
    for (let i = 0; i < tries; i++) {
      const value = await test();
      if (value) return value;
      await sleep(200);
    }
    throw Error("Timeout waiting for " + label);
  }
  // Without a body this is a GET.
  async function request(path, body, method = "POST", base = api) {
    const r = await fetch(
      base + "/api/v1/" + path,
      body === undefined ? {} : { method, headers: { "content-type": "application/json" }, body: JSON.stringify(body) },
    );
    const text = await r.text();
    answers?.push(text);
    let parsed = null;
    try {
      parsed = JSON.parse(text);
    } catch {
      /* Not JSON. */
    }
    return { status: r.status, body: parsed };
  }
  async function created(path, body) {
    const r = await request(path, body);
    assert.ok(r.status < 300, path + " HTTP " + r.status + " " + JSON.stringify(r.body));
    return r.body;
  }
  return { children, logs, start, until, request, created };
};
