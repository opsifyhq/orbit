import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { score } from "./delegation-benchmark.mjs";

const sample = JSON.parse(readFileSync(new URL("../benchmarks/delegation/v1/sample.json", import.meta.url)));
const [declined, accepted, manual, repeat] = sample;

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
  assert.throws(() => score([manual, { ...manual, task: "R1" }]), /reused/);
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

test("the full schedule caps primary credit at 30 with five separate repeats", () => {
  const { tasks } = JSON.parse(readFileSync(new URL("../benchmarks/delegation/v1/inventory.json", import.meta.url)));
  const rows = tasks.flatMap(({ id, repeat }) => {
    const row = { ...manual, task: id, pr: "primary-" + id };
    return repeat ? [row, { ...row, trial: "repeat", pr: "repeat-" + id }] : [row];
  });
  const result = score(rows);
  assert.equal(result["manual/primary"].accepted, 30);
  assert.equal(result["manual/repeat"].accepted, 5);
  assert.equal(result["orbit/primary"].accepted, 0);
});
