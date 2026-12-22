import assert from "node:assert/strict";
import { test } from "node:test";

import { scheduleConfig, scheduleRows, scheduleState } from "./schedule-list.ts";

const base = { id: "1", kind: "schedule", agentId: "a", config: {}, enabled: true, nextRunAt: "2026-01-02T09:00:00Z" };

test("a schedule promises a next run only when there will be one", () => {
  assert.deepEqual(scheduleState(base, "active"), { label: "On", note: null, nextRunAt: base.nextRunAt });
  assert.equal(scheduleState({ ...base, enabled: false }, "active").nextRunAt, null);
  for (const status of ["paused", "draft", "archived"]) {
    const state = scheduleState(base, status);
    assert.equal(state.label, "Skipped");
    assert.equal(state.nextRunAt, null);
    assert.match(state.note ?? "", new RegExp(status));
  }
  // The agent list has not loaded: nothing is claimed about the agent.
  assert.equal(scheduleState(base, undefined).label, "On");
});

test("the soonest comes first, other triggers are left out", () => {
  const rows = scheduleRows(
    [
      { ...base, id: "off", enabled: false },
      { ...base, id: "late", nextRunAt: "2026-01-03T09:00:00Z" },
      { ...base, id: "soon" },
      { ...base, id: "hook", kind: "webhook" },
    ],
    () => "active",
  );
  assert.deepEqual(rows.map((row) => row.trigger.id), ["soon", "late", "off"]);
});

test("a config that is not an object reads as empty", () => {
  assert.deepEqual(scheduleConfig(null), { cron: "", timezone: null, task: "" });
  assert.deepEqual(scheduleConfig({ cron: "0 9 * * *", task: "x" }), { cron: "0 9 * * *", timezone: null, task: "x" });
});
