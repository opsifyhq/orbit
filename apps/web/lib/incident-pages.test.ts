import assert from "node:assert/strict";
import test from "node:test";
import { recentIncidents, recentTransitions } from "./incident-pages.ts";

test("incident pages preserve fractions, sort ties by ID and reject a repeated page during upgrades", () => {
  const second = "2026-01-01T00:00:00";
  const updates = [
    { id: "a", recordedAt: second + ".001001Z" },
    { id: "c", recordedAt: second + ".001Z" },
    { id: "b", recordedAt: second + ".001Z" },
    { id: "d", recordedAt: second + "Z" },
  ];
  assert.equal(recentIncidents(updates), updates);
  assert.throws(() => recentIncidents(updates.toReversed()), /order/);
  assert.throws(() => recentIncidents([updates[2], updates[1]]), /order/);
  assert.throws(() => recentIncidents(updates, { beforeTime: updates[0].recordedAt, beforeId: "a" }), /order/);
});

test("incident history rejects ascending versions and cursor repeats from legacy replicas", () => {
  const page = [{ version: 2 }, { version: 1 }];
  assert.equal(recentTransitions(page, 3), page);
  assert.throws(() => recentTransitions(page, 2), /order/);
  assert.throws(() => recentTransitions(page.toReversed()), /order/);
  assert.deepEqual(recentTransitions([], 1), []);
});
