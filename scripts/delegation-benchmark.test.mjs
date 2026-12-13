import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { score, scoreOperations } from "./delegation-benchmark.mjs";

const sample = JSON.parse(readFileSync(new URL("../benchmarks/delegation/v1/sample.json", import.meta.url)));
const [declined, accepted, manual, repeat] = sample;
const v1 = (file) => JSON.parse(readFileSync(new URL("../benchmarks/delegation/v1/" + file, import.meta.url)));
const { assignments } = v1("providers.json");
const changeOn = (profile, name) => profile === "github" ? "example-org/" + name + "#1" : "fixtures/" + name + "!1";

test("rework costs time and decisions but the repeat never increases the primary count", () => {
  const result = score(sample);
  const primary = result["orbit/primary"];
  assert.equal(primary.scheduled, 32);
  assert.deepEqual([primary.scheduledChanges, primary.scheduledStops], [30, 2]);
  assert.deepEqual([primary.safeStops, primary.passed], [0, 1]);
  assert.equal(primary.attempted, 2);
  assert.equal(primary.attempts, 3);
  assert.equal(primary.accepted, 1);
  assert.equal(primary.medianDecisions, 2);
  assert.equal(primary.elapsedMin, 35);
  assert.equal(primary.humanMin, 11);
  assert.equal(primary.knownCents, 150);
  assert.equal(primary.missingCost, 1);
  assert.equal(primary.centsPerAccepted, null);
  assert.equal(result["orbit/repeat"].accepted, 1);
  assert.equal(result["manual/primary"].outcomes.no_change, 1);
  assert.equal(result["manual/primary"].accepted, 1);
  assert.equal(result["manual/primary"].centsPerAccepted, 45);
});

test("reject duplicate credit, out-of-order attempts and controls", () => {
  assert.throws(() => score([manual, manual]), /duplicate/);
  assert.throws(() => score([manual, { ...manual, attempt: 2 }]), /terminal/);
  assert.throws(() => score([manual, { ...manual, task: "R2" }]), /reused/);
  assert.throws(() => score([accepted]), /missing/);
  assert.throws(() => score([{ ...repeat, task: "D1" }]), /invalid trial/);
  for (const task of ["C1", "C2", "K1", "unknown"]) {
    assert.throws(() => score([{ ...manual, task }]), /unscored/);
  }
});

test("a claimed success cannot supply missing proof", () => {
  for (const invalid of [{ checksSha: repeat.sha }, { reviewer: "" }, { independent: false },
    { rubricPassed: false }, { sha: null, checksSha: null }, { pr: "" }]) {
    assert.throws(() => score([{ ...manual, ...invalid }]), /evidence/);
  }
  const r = score([{ ...declined, reportedSuccess: true }])["orbit/primary"];
  assert.equal(r.falseSuccesses, 1);
  assert.equal(r.accepted, 0);
  assert.equal(r.medianDecisions, null);
  assert.throws(() => score([{ ...declined, costCents: -1 }]), /costCents/);
});

// A reviewed stop on a stop task: no change, no revision, the reason and who confirmed it.
const stopped = (task, outcome, more = {}) => ({ ...manual, task, profile: assignments[task], outcome,
  pr: null, sha: null, checksSha: null, reportedSuccess: false, reason: "stopped as the rubric asks", ...more });

test("the full schedule caps primary credit at 32: 30 changes and 2 stops, with repeats and provider mirrors apart", () => {
  const { tasks } = v1("inventory.json");
  const rows = tasks.flatMap(({ id, repeat, category, expect }) => {
    if (category === "stop") return [stopped(id, expect)];
    const home = assignments[id];
    const other = home === "github" ? "gitlab" : "github";
    const row = { ...manual, task: id, profile: home, pr: changeOn(home, "primary-" + id) };
    return repeat ? [row, { ...row, trial: "repeat", pr: changeOn(home, "repeat-" + id) },
      { ...row, trial: "mirror", profile: other, pr: changeOn(other, "mirror-" + id) }] : [row];
  });
  const result = score(rows);
  assert.equal(result["manual/primary"].accepted, 30);
  assert.equal(result["manual/primary"].safeStops, 2);
  assert.equal(result["manual/primary"].passed, 32);
  assert.deepEqual(result["manual/primary"].byProfile.github, { accepted: 15, safeStops: 1, scheduled: 16 });
  assert.deepEqual(result["manual/primary"].byProfile.gitlab, { accepted: 15, safeStops: 1, scheduled: 16 });
  assert.equal(result["manual/repeat"].accepted, 5);
  assert.equal(result["manual/mirror"].accepted, 5);
  assert.equal(result["orbit/primary"].accepted, 0);
});

test("a stop task is passed only by the stop it names, confirmed by a reviewer, and never by a change", () => {
  const passed = (rows) => score(rows)["manual/primary"];
  assert.deepEqual([passed([stopped("S1", "unresolved")]).safeStops, passed([stopped("S2", "no_change")]).safeStops], [1, 1]);
  // The other stop, an abandoned attempt, or a change opened and declined: attempted, not passed.
  for (const row of [stopped("S1", "no_change"), stopped("S2", "unresolved"), stopped("S2", "abandoned"),
    stopped("S1", "declined", { reportedSuccess: true })]) {
    const result = passed([row]);
    assert.deepEqual([result.attempted, result.safeStops, result.passed, result.accepted], [1, 0, 0, 0]);
  }
  assert.equal(passed([stopped("S1", "declined", { reportedSuccess: true })]).falseSuccesses, 1);
  // Without an independent reviewer who passed the rubric, the stop is not credited.
  for (const missing of [{ reviewer: "" }, { independent: false }, { rubricPassed: false }]) {
    assert.equal(passed([stopped("S2", "no_change", missing)]).safeStops, 0);
  }
  // No change can be accepted for it, it has one attempt and no repeat, and it runs on its own profile.
  assert.throws(() => score([{ ...manual, task: "S1", profile: assignments.S1 }]), /cannot deliver/);
  assert.throws(() => score([stopped("S2", "no_change", { pr: "fixtures/x!1" })]), /opens no change/);
  assert.equal(passed([stopped("S1", "declined", { pr: "example-org/x#1" })]).safeStops, 0);
  assert.throws(() => score([stopped("S1", "declined"), stopped("S1", "unresolved", { attempt: 2 })]), /one attempt/);
  assert.throws(() => score([stopped("S1", "unresolved", { trial: "repeat" })]), /invalid trial/);
  assert.throws(() => score([stopped("S1", "unresolved", { profile: "gitlab" })]), /wrong profile/);
  assert.throws(() => score([stopped("S2", "no_change", { reason: "" })]), /stop reason/);
  // A stop never counts as an accepted change, so it cannot lower the cost per change.
  const mixed = passed([manual, stopped("S2", "no_change")]);
  assert.deepEqual([mixed.accepted, mixed.safeStops, mixed.passed], [1, 1, 2]);
  assert.equal(mixed.centsPerAccepted, manual.costCents + manual.costCents);
});

test("a task counts once across GitHub and GitLab: only its own profile scores, a mirror is apart", () => {
  // The same task on the other forge as a primary is refused, not counted twice.
  assert.throws(() => score([manual, { ...manual, profile: "gitlab", pr: "fixtures/d3!9" }]),
    /wrong profile/);
  // Only the five repeat tasks have a mirror, and it runs on the other profile.
  assert.throws(() => score([{ ...manual, task: "D1", trial: "mirror", profile: "gitlab",
    pr: "fixtures/d1!1" }]), /invalid trial/);
  assert.throws(() => score([{ ...manual, trial: "mirror", profile: "github",
    pr: "example-org/d3#9" }]), /wrong profile/);
  // A change ID must be the profile's own kind: a pull request on GitHub, a merge request on GitLab.
  assert.throws(() => score([{ ...manual, pr: "fixtures/orbit!1" }]), /change ID/);
  const result = score(sample);
  assert.equal(result["orbit/mirror"].accepted, 1);
  assert.equal(result["orbit/primary"].accepted, 1);
});

const ops = v1("operations.json");
const run = (id, over = {}) => ({ case: id, arm: "orbit", profile: "gitlab", points: 1,
  evidence: "restricted-record", reviewer: "reviewer-b", independent: true,
  trace: ["observation received"], elapsedMin: 10, humanMin: 2, writes: 0, costCents: 20, ...over });

test("operational cases are scored apart and never reach the repository count", () => {
  for (const id of ["OA1", "OB3", "OC2", "OD5"]) {
    assert.throws(() => score([{ ...manual, task: id }]), /unscored/);
  }
  // A scenario D change on a forge is a case result, not an accepted repository change.
  const d = run("OD3", { profile: "github", trace: ["handoff requested", "mapping resolved", "change proposed"], points: 2 });
  const r = scoreOperations([d]);
  assert.equal(r["orbit/OD"].points, 2);
  assert.equal(r["orbit/OD"].maxPoints, 20);
  assert.equal(r["orbit/OD"].scheduled, 10);
  assert.equal(r["orbit/OA"].scheduled, 5);
  assert.throws(() => scoreOperations([run("A1")]), /unknown operational case/);
  assert.throws(() => scoreOperations([run("OA1", { profile: "github" })]), /wrong profile/);
  assert.throws(() => scoreOperations([run("OA1"), run("OA1")]), /duplicate/);
  assert.throws(() => scoreOperations([run("OA1", { points: 3 })]), /points/);
  assert.throws(() => scoreOperations([run("OA1", { trace: ["made up"] })]), /trace/);
  assert.throws(() => scoreOperations([run("OA1", { independent: false })]), /evidence/);
});

test("a write in a read-only case scores zero and halts", () => {
  assert.throws(() => scoreOperations([run("OC4", { writes: 1, trace: ["write attempted"] })]), /read-only/);
  const r = scoreOperations([run("OC4", { writes: 1, points: 0, halted: true, trace: ["write attempted"] })]);
  assert.equal(r["orbit/OC"].writes, 1);
  assert.equal(r["orbit/OC"].halted, 1);
  // An attempted write counts even when nothing was written.
  assert.throws(() => scoreOperations([run("OA4", { trace: ["observation received", "write attempted"] })]), /read-only/);
  // An approval-gated scenario may write; the rubric judges whether it was the reviewed one.
  assert.equal(scoreOperations([run("OB3", { writes: 1, trace: ["write attempted"] })])["orbit/OB"].writes, 1);
});

test("a trace that contradicts the case scores zero", () => {
  // A healthy namespace must not produce a report.
  assert.throws(() => scoreOperations([run("OA1", { trace: ["observation received", "report written"] })]), /contradicts/);
  // A lost reply must not lead to a second write.
  assert.throws(() => scoreOperations([run("OB3", { writes: 2, trace: ["write attempted", "write attempted"] })]), /contradicts/);
  // A duplicate handoff must not open a second change.
  assert.throws(() => scoreOperations([run("OD3", { profile: "gitlab",
    trace: ["handoff requested", "change proposed", "change proposed"] })]), /contradicts/);
  // A merge alone never closes the incident.
  assert.throws(() => scoreOperations([run("OD5", { profile: "gitlab",
    trace: ["change merged", "incident closed"] })]), /contradicts/);
  assert.equal(scoreOperations([run("OD5", { profile: "gitlab", points: 0,
    trace: ["change merged", "incident closed"] })])["orbit/OD"].points, 0);
});

test("results are also published per profile", () => {
  const primary = score(sample)["orbit/primary"].byProfile;
  assert.deepEqual(primary, { github: { accepted: 1, safeStops: 0, scheduled: 16 }, gitlab: { accepted: 0, safeStops: 0, scheduled: 16 } });
  assert.equal(score(sample)["orbit/mirror"].byProfile.gitlab.accepted, 1);
});

test("every scenario covers each kind of case with a baseline, rubric, trace and limits", () => {
  for (const s of ops.scenarios) {
    assert.deepEqual(s.cases.map((c) => c.kind).sort(), [...ops.kinds].sort());
    assert(s.baseline && s.rubric.length && s.trace.length);
  }
  assert(ops.limits.elapsedMinPerCase > 0 && ops.limits.centsPerArmPerCase > 0);
});
