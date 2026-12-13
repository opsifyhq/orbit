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
  assert.equal(primary.scheduled, 30);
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

test("the full schedule caps primary credit at 30, with repeats and provider mirrors apart", () => {
  const { tasks } = v1("inventory.json");
  const rows = tasks.flatMap(({ id, repeat }) => {
    const home = assignments[id];
    const other = home === "github" ? "gitlab" : "github";
    const row = { ...manual, task: id, profile: home, pr: changeOn(home, "primary-" + id) };
    return repeat ? [row, { ...row, trial: "repeat", pr: changeOn(home, "repeat-" + id) },
      { ...row, trial: "mirror", profile: other, pr: changeOn(other, "mirror-" + id) }] : [row];
  });
  const result = score(rows);
  assert.equal(result["manual/primary"].accepted, 30);
  assert.equal(result["manual/repeat"].accepted, 5);
  assert.equal(result["manual/mirror"].accepted, 5);
  assert.equal(result["orbit/primary"].accepted, 0);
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
  assert.deepEqual(primary, { github: { accepted: 1, scheduled: 15 }, gitlab: { accepted: 0, scheduled: 15 } });
  assert.equal(score(sample)["orbit/mirror"].byProfile.gitlab.accepted, 1);
});

test("every scenario covers each kind of case with a baseline, rubric, trace and limits", () => {
  for (const s of ops.scenarios) {
    assert.deepEqual(s.cases.map((c) => c.kind).sort(), [...ops.kinds].sort());
    assert(s.baseline && s.rubric.length && s.trace.length);
  }
  assert(ops.limits.elapsedMinPerCase > 0 && ops.limits.centsPerArmPerCase > 0);
});
