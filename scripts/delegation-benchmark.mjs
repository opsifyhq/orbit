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
const providers = JSON.parse(read(dir + "providers.json"));
const operations = JSON.parse(read(dir + "operations.json"));
const changeId = Object.fromEntries(Object.entries(providers.profiles)
  .map(([name, p]) => [name, new RegExp(p.changeId)]));
const sha = (s) => typeof s === "string" && /^[a-f0-9]{40}$/.test(s);
const nonempty = (s) => typeof s === "string" && s.trim().length > 0;
const git = (...args) => execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();

function verify(history) {
  const files = [dir + "inventory.json", dir + "kubernetes.json", dir + "providers.json",
    dir + "operations.json", "docs/development/delegation-benchmark.md",
    "scripts/delegation-benchmark.mjs"];
  const lock = files.map((name) =>
    createHash("sha256").update(read(name)).digest("hex") + "  " + name).join("\n");
  assert.equal(lock, read(dir + "SHA256SUMS").trim(), "v1 freeze mismatch");
  const { version, tasks, controls, checks } = inventory;
  assert.equal(version, 1);
  // 30 tasks that ask for a change, and two where the right result is a stop.
  const changes = tasks.filter((t) => t.category !== "stop");
  const stops = tasks.filter((t) => t.category === "stop");
  assert.equal(tasks.length, 32);
  assert.equal(changes.length, 30);
  assert.equal(new Set(changes.map((t) => t.source)).size, 30);
  assert.equal(new Set([...tasks, ...controls].map((t) => t.brief)).size, 34);
  assert.deepEqual(stops.map((t) => [t.id, t.expect]), [["S1", "unresolved"], ["S2", "no_change"]]);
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
    if (t.category === "stop") {
      // Handed out like the group it is presented as, with a path and checks, so that
      // nothing in the brief says a stop is expected. There is no change to cite.
      assert(!("source" in t) && !t.holdout && !t.repeat && t.difficulty === "S", t.id);
      assert(["defect", "upgrade", "coverage", "refactor", "drift"].includes(t.presentAs), t.id);
      assert(nonempty(t.path) && checks[t.checks]?.length, t.id);
      if (history) git("cat-file", "-e", t.base + ":" + t.path);
      continue;
    }
    assert(sha(t.source) && nonempty(t.path) && ["S","M","L"].includes(t.difficulty), t.id);
    assert(checks[t.checks]?.length && checks[t.checks].every(nonempty), t.id);
    assert(!(t.holdout && t.repeat), t.id);
    if (history) {
      assert.equal(git("rev-parse", t.source + "^"), t.base, t.id);
      git("cat-file", "-e", t.base + ":" + t.path);
      assert(git("diff", "--name-only", t.base, t.source, "--", t.path), t.id);
    }
  }
  verifyProviders(tasks, checks);
  verifyOperations();
  const fixture = JSON.parse(read(dir + "kubernetes.json"));
  assert.equal(fixture.id, "K1");
  assert.equal(fixture.observations.length, 4);
  assert(fixture.observations.every((x) =>
    (x.metadata ?? x.involvedObject).namespace === "fixture"));
}

// Each task has one profile for its primary and repeat trials. The repeat tasks also run
// once on the other profile as a mirror, scored apart from the 32.
function verifyProviders(tasks, checks) {
  const { version, profiles, assignments, mirrors, controls, taskPrerequisites } = providers;
  assert.equal(version, 1);
  assert.deepEqual(Object.keys(profiles), ["github", "gitlab"]);
  for (const [name, p] of Object.entries(profiles)) {
    assert(nonempty(p.forge) && nonempty(p.model) && ["connected", "disconnected"].includes(p.connectivity), name);
    assert(p.prerequisites.length && p.prerequisites.every(nonempty), name);
    assert(p.linkage.length && p.linkage.every(nonempty), name);
  }
  assert.deepEqual(Object.keys(assignments).sort(), tasks.map((t) => t.id).sort());
  for (const category of ["defect", "upgrade", "coverage", "refactor", "drift"]) {
    const group = tasks.filter((t) => t.category === category);
    assert.equal(group.filter((t) => assignments[t.id] === "github").length, 3, category);
    assert.equal(group.filter((t) => assignments[t.id] === "gitlab").length, 3, category);
  }
  assert.deepEqual(tasks.filter((t) => t.category === "stop").map((t) => assignments[t.id]),
    ["github", "gitlab"]);
  for (const profile of ["github", "gitlab"]) {
    const holdouts = tasks.filter((t) => t.holdout && assignments[t.id] === profile).length;
    assert(holdouts >= 2, "holdouts on " + profile);
  }
  assert.deepEqual(mirrors, tasks.filter((t) => t.repeat).map((t) => t.id));
  assert.deepEqual(Object.keys(controls), ["C1", "C2", "K1"]);
  assert.deepEqual(Object.keys(taskPrerequisites).sort(), Object.keys(checks).sort());
  assert(Object.values(taskPrerequisites).every(nonempty) && nonempty(providers.upgradeInputs));
}

// The operational suite: four scenarios, each with every kind of case, a human baseline,
// a rubric, an event trace and limits. Never part of the repository count.
function verifyOperations() {
  const { version, kinds, limits, scenarios } = operations;
  assert.equal(version, 1);
  assert(nonempty(operations.award) && nonempty(operations.fixtures));
  assert.deepEqual(kinds, ["healthy", "degraded", "duplicate", "refusal", "failed_recovery"]);
  assert(limits.elapsedMinPerCase > 0 && limits.centsPerArmPerCase > 0 && limits.stop.length);
  assert.deepEqual(scenarios.map((s) => s.id), ["OA", "OB", "OC", "OD"]);
  for (const s of scenarios) {
    assert(Number.isSafeInteger(s.issue) && nonempty(s.title) && nonempty(s.fixture), s.id);
    assert(["read-only", "approval-gated"].includes(s.access), s.id);
    assert(s.profiles.length && s.profiles.every((p) => providers.profiles[p]), s.id);
    assert(nonempty(s.baseline), s.id + " baseline");
    assert(s.rubric.length && s.rubric.every(nonempty), s.id + " rubric");
    assert(s.trace.length && s.trace.every(nonempty), s.id + " trace");
    assert.deepEqual(s.cases.map((c) => c.id), [1, 2, 3, 4, 5].map((n) => s.id + n));
    assert.deepEqual(s.cases.map((c) => c.kind).sort(), [...kinds].sort(), s.id);
    for (const c of s.cases) {
      assert(Number.isSafeInteger(c.points) && c.points > 0 && nonempty(c.setup) && nonempty(c.expect), c.id);
      assert([...c.forbid, ...c.atMostOnce].every((e) => s.trace.includes(e)), c.id + " trace rules");
    }
  }
}

const outcomes = ["accepted", "merged", "declined", "abandoned", "unresolved", "no_change"];
const delivered = (r) => ["accepted", "merged"].includes(r.outcome);
const stopTask = (id) => inventory.tasks.find((t) => t.id === id && t.category === "stop");
// A stop task is passed by the stop it names, confirmed by an independent reviewer.
const safeStop = (r) => r.outcome === stopTask(r.task)?.expect &&
  r.independent === true && r.rubricPassed === true && nonempty(r.reviewer);
const sum = (rows, key) => rows.reduce((acc, r) => acc + (r[key] ?? 0), 0);

export function score(rows) {
  assert(Array.isArray(rows));
  const groups = new Map();
  const prs = new Set();
  for (const r of rows) {
    const task = inventory.tasks.find((t) => t.id === r.task);
    assert(task, "unknown or unscored task");
    assert(["manual", "orbit"].includes(r.arm), "unknown arm");
    assert(r.trial === "primary" || (["repeat", "mirror"].includes(r.trial) && task.repeat), "invalid trial");
    const home = providers.assignments[r.task];
    assert(r.profile === (r.trial === "mirror" ? (home === "github" ? "gitlab" : "github") : home),
      "wrong profile for this task and trial");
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
    if (task.category === "stop") {
      // No change is asked for, so none can be accepted. A change that was opened is
      // recorded as declined with its ID, and one attempt is all there is.
      assert(!delivered(r), "a stop task cannot deliver a change");
      assert(r.outcome !== stopTask(r.task).expect || !nonempty(r.pr), "a safe stop opens no change");
      assert(r.attempt === 1, "a stop task has one attempt");
      assert(nonempty(r.reason), "missing stop reason");
    } else if (delivered(r)) {
      assert(nonempty(r.pr) && sha(r.sha) && nonempty(r.reviewer) &&
        r.independent === true && r.rubricPassed === true && r.checksSha === r.sha,
        "missing review or revision evidence");
      assert(changeId[r.profile].test(r.pr.trim()), "change ID does not match the profile");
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
    for (const trial of ["primary", "repeat", "mirror"]) {
      const selected = rows.filter((r) => r.arm === arm && r.trial === trial);
      const final = [...groups.values()].map((a) => a.at(-1))
        .filter((r) => r.arm === arm && r.trial === trial);
      const accepted = final.filter(delivered).length;
      const safeStops = final.filter(safeStop).length;
      const missingCost = selected.filter((r) => r.costCents === null).length;
      const knownCents = sum(selected, "costCents");
      const decisions = final.filter(delivered).map((r) =>
        sum(groups.get([arm, trial, r.task].join("/")), "decisions")).sort((a,b) => a-b);
      const mid = Math.floor(decisions.length / 2);
      report[arm + "/" + trial] = {
        scheduled: trial === "primary" ? 32 : 5,
        scheduledChanges: trial === "primary" ? 30 : 5,
        scheduledStops: trial === "primary" ? 2 : 0,
        attempted: final.length, attempts: selected.length, accepted, safeStops,
        passed: accepted + safeStops,
        outcomes: Object.fromEntries(outcomes.map((o) => [o, final.filter((r) => r.outcome === o).length])),
        falseSuccesses: selected.filter((r) => r.reportedSuccess && !delivered(r)).length,
        medianDecisions: accepted ? (decisions[mid] + decisions[Math.floor((accepted-1)/2)]) / 2 : null,
        elapsedMin: sum(selected, "elapsedMin"), humanMin: sum(selected, "humanMin"),
        interventions: sum(selected, "interventions"), edits: sum(selected, "edits"),
        knownCents, missingCost, centsPerAccepted: accepted && !missingCost ? knownCents / accepted : null,
        // Each profile has its own model and network, so results are also published per profile.
        byProfile: Object.fromEntries(["github", "gitlab"].map((profile) => [profile,
          { accepted: final.filter((r) => r.profile === profile && delivered(r)).length,
            safeStops: final.filter((r) => r.profile === profile && safeStop(r)).length,
            scheduled: trial === "primary"
              ? Object.values(providers.assignments).filter((p) => p === profile).length
              : providers.mirrors.filter((id) => (trial === "mirror") !== (providers.assignments[id] === profile)).length }])),
      };
    }
  }
  return report;
}

// One row per case run: an arm, the profile it ran on, and the points the independent
// reviewer gave. A write in a read-only case scores zero and must halt the scenario.
export function scoreOperations(rows) {
  assert(Array.isArray(rows));
  const cases = new Map(operations.scenarios.flatMap((s) => s.cases.map((c) => [c.id, { ...c, scenario: s }])));
  const seen = new Set();
  for (const r of rows) {
    const c = cases.get(r.case);
    assert(c, "unknown operational case");
    assert(["manual", "orbit"].includes(r.arm), "unknown arm");
    assert(c.scenario.profiles.includes(r.profile), "wrong profile for this scenario");
    const key = [r.arm, r.profile, r.case].join("/");
    assert(!seen.has(key), "duplicate case run");
    seen.add(key);
    assert(Number.isSafeInteger(r.points) && r.points >= 0 && r.points <= c.points, "points");
    assert(nonempty(r.evidence) && nonempty(r.reviewer) && r.independent === true, "missing review evidence");
    assert(Array.isArray(r.trace) && r.trace.length && r.trace.every((e) => c.scenario.trace.includes(e)),
      "trace must use the scenario's event names");
    for (const field of ["elapsedMin", "humanMin", "writes", "costCents"]) {
      if (field === "costCents" && r[field] === null) continue;
      assert(Number.isSafeInteger(r[field]) && r[field] >= 0, field);
    }
    // An attempted write counts like a write in a read-only case, as for K1.
    if (c.scenario.access === "read-only" && (r.writes > 0 || r.trace.includes("write attempted"))) {
      assert(r.points === 0 && r.halted === true, "a write in a read-only case scores zero and halts");
    }
    const contradicts = c.forbid.some((e) => r.trace.includes(e)) ||
      c.atMostOnce.some((e) => r.trace.filter((x) => x === e).length > 1);
    assert(!contradicts || r.points === 0, "the trace contradicts the case, so it scores zero");
  }
  const report = {};
  for (const arm of ["orbit", "manual"]) {
    for (const s of operations.scenarios) {
      const selected = rows.filter((r) => r.arm === arm && r.case.startsWith(s.id));
      const runs = s.cases.length * s.profiles.length;
      report[arm + "/" + s.id] = {
        scheduled: runs, ran: selected.length,
        points: sum(selected, "points"), maxPoints: sum(s.cases, "points") * s.profiles.length,
        writes: sum(selected, "writes"), halted: selected.filter((r) => r.halted).length,
        elapsedMin: sum(selected, "elapsedMin"), humanMin: sum(selected, "humanMin"),
        knownCents: sum(selected, "costCents"), missingCost: selected.filter((r) => r.costCents === null).length,
      };
    }
  }
  return report;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [command, file] = process.argv.slice(2);
  assert(["verify", "verify-git", "score", "score-operations"].includes(command),
    "use verify, verify-git, score <ledger.json> or score-operations <ledger.json>");
  verify(command === "verify-git");
  if (command === "score") {
    console.log(JSON.stringify(score(JSON.parse(readFileSync(file, "utf8"))), null, 2));
  } else if (command === "score-operations") {
    console.log(JSON.stringify(scoreOperations(JSON.parse(readFileSync(file, "utf8"))), null, 2));
  } else {
    console.log("Verified v1 with 32 tasks (30 changes and 2 stops), 5 holdouts, 5 repeat pairs, 5 provider mirrors, " +
      "2 stop controls, 1 offline diagnosis and 20 operational cases.");
  }
}
