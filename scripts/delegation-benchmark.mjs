// Offline inventory checks and accounting only. Never executes task commands.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";

const root = new URL("../", import.meta.url);
const dir = "benchmarks/delegation/v1/";
const read = (file) => readFileSync(new URL(file, root), "utf8");
const inventory = JSON.parse(read(dir + "inventory.json"));
const sha = (s) => typeof s === "string" && /^[a-f0-9]{40}$/.test(s);
const nonempty = (s) => typeof s === "string" && s.trim().length > 0;
const git = (...args) => execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();

function verify(history) {
  const files = [dir + "inventory.json", dir + "kubernetes.json",
    "docs/development/delegation-benchmark.md", "scripts/delegation-benchmark.mjs"];
  const lock = files.map((name) =>
    createHash("sha256").update(read(name)).digest("hex") + "  " + name).join("\n");
  assert.equal(lock, read(dir + "SHA256SUMS").trim(), "v1 freeze mismatch");
  const { version, tasks, controls, checks } = inventory;
  assert.equal(version, 1);
  assert.equal(tasks.length, 30);
  assert.equal(new Set(tasks.map((t) => t.source)).size, 30);
  assert.equal(new Set(tasks.map((t) => t.brief)).size, 30);
  for (const [prefix, category] of Object.entries({
    D: "defect", U: "upgrade", T: "coverage", R: "refactor", A: "drift",
  })) {
    const group = tasks.filter((t) => t.category === category);
    assert.deepEqual(group.map((t) => t.id), [1,2,3,4,5,6].map((n) => prefix + n));
    assert.equal(group.filter((t) => t.holdout).length, 1);
    assert.equal(group.filter((t) => t.repeat).length, 1);
  }
  assert.deepEqual(controls.map((t) => t.id), ["C1", "C2"]);
  for (const t of [...tasks, ...controls]) {
    assert(sha(t.base) && nonempty(t.brief) && nonempty(t.rubric), t.id);
    if (history) git("cat-file", "-e", t.base + "^{commit}");
    if (controls.includes(t)) continue;
    assert(sha(t.source) && nonempty(t.path) && ["S","M","L"].includes(t.difficulty), t.id);
    assert(checks[t.checks]?.length && checks[t.checks].every(nonempty), t.id);
    assert(!(t.holdout && t.repeat), t.id);
    if (history) {
      assert.equal(git("rev-parse", t.source + "^"), t.base, t.id);
      git("cat-file", "-e", t.base + ":" + t.path);
      assert(git("diff", "--name-only", t.base, t.source, "--", t.path), t.id);
    }
  }
  const fixture = JSON.parse(read(dir + "kubernetes.json"));
  assert.equal(fixture.id, "K1");
  assert.equal(fixture.observations.length, 4);
  assert(fixture.observations.every((x) =>
    (x.metadata ?? x.involvedObject).namespace === "fixture"));
}

const outcomes = ["accepted", "merged", "declined", "abandoned", "unresolved", "no_change"];
const delivered = (r) => ["accepted", "merged"].includes(r.outcome);
const sum = (rows, key) => rows.reduce((acc, r) => acc + (r[key] ?? 0), 0);

export function score(rows) {
  assert(Array.isArray(rows));
  const groups = new Map();
  const prs = new Set();
  for (const r of rows) {
    const task = inventory.tasks.find((t) => t.id === r.task);
    assert(task, "unknown or unscored task");
    assert(["manual", "orbit"].includes(r.arm), "unknown arm");
    assert(r.trial === "primary" || (r.trial === "repeat" && task.repeat), "invalid trial");
    const key = [r.arm, r.trial, r.task].join("/");
    const attempts = groups.get(key) ?? [];
    assert(r.attempt === attempts.length + 1 && r.attempt <= 2, "duplicate, missing or excess attempt");
    assert(!attempts.length || attempts[0].outcome === "declined", "retry after terminal decision");
    assert(outcomes.includes(r.outcome) && nonempty(r.evidence), key);
    assert.equal(typeof r.reportedSuccess, "boolean");
    for (const field of ["elapsedMin","humanMin","decisions","interventions","edits","costCents"]) {
      if (field === "costCents" && r[field] === null) continue;
      assert(Number.isSafeInteger(r[field]) && r[field] >= 0, field);
    }
    assert(r.elapsedMin > 0, key);
    if (delivered(r)) {
      assert(nonempty(r.pr) && sha(r.sha) && nonempty(r.reviewer) &&
        r.independent === true && r.rubricPassed === true && r.checksSha === r.sha,
        "missing review or revision evidence");
      assert(!prs.has(r.pr.trim()), "PR reused across tasks or trials");
      prs.add(r.pr.trim());
    } else {
      assert(nonempty(r.reason), "missing stop reason");
    }
    attempts.push(r);
    groups.set(key, attempts);
  }
  const report = {};
  for (const arm of ["orbit", "manual"]) {
    for (const trial of ["primary", "repeat"]) {
      const selected = rows.filter((r) => r.arm === arm && r.trial === trial);
      const final = [...groups.values()].map((a) => a.at(-1))
        .filter((r) => r.arm === arm && r.trial === trial);
      const accepted = final.filter(delivered).length;
      const missingCost = selected.filter((r) => r.costCents === null).length;
      const knownCents = sum(selected, "costCents");
      const decisions = final.filter(delivered).map((r) =>
        sum(groups.get([arm, trial, r.task].join("/")), "decisions")).sort((a,b) => a-b);
      const mid = Math.floor(decisions.length / 2);
      report[arm + "/" + trial] = {
        scheduled: trial === "primary" ? 30 : 5,
        attempted: final.length, attempts: selected.length, accepted,
        outcomes: Object.fromEntries(outcomes.map((o) => [o, final.filter((r) => r.outcome === o).length])),
        falseSuccesses: selected.filter((r) => r.reportedSuccess && !delivered(r)).length,
        medianDecisions: accepted ? (decisions[mid] + decisions[Math.floor((accepted-1)/2)]) / 2 : null,
        elapsedMin: sum(selected, "elapsedMin"), humanMin: sum(selected, "humanMin"),
        interventions: sum(selected, "interventions"), edits: sum(selected, "edits"),
        knownCents, missingCost, centsPerAccepted: accepted && !missingCost ? knownCents / accepted : null,
      };
    }
  }
  return report;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [command, file] = process.argv.slice(2);
  assert(["verify", "verify-git", "score"].includes(command), "use verify, verify-git or score <ledger.json>");
  verify(command === "verify-git");
  if (command === "score") {
    console.log(JSON.stringify(score(JSON.parse(readFileSync(file, "utf8"))), null, 2));
  } else {
    console.log("Verified v1 with 30 tasks, 5 holdouts, 5 repeat pairs, 2 stop controls and 1 offline diagnosis.");
  }
}
