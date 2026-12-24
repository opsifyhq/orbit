import assert from "node:assert/strict";
import { test } from "node:test";

import { lastRun, scheduleConfig, scheduleRows, scheduleState } from "./schedule-list.ts";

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
  assert.deepEqual(scheduleState(base, undefined), { label: "On", note: null, nextRunAt: base.nextRunAt });
  // The agent is not in the list: its next run may not happen, and the row says so.
  assert.match(scheduleState(base, null).note ?? "", /could not check whether its agent is active/);
  assert.equal(scheduleState({ ...base, agentId: null, agentTeamId: "t" }, null).note, null);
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

test("a schedule leads to the last run it started, of an agent or a team", () => {
  assert.equal(lastRun(base), null);
  // The run was deleted, or its schedule only skipped so far.
  assert.equal(lastRun({ ...base, lastRunId: "r1", lastRunStatus: null }), null);
  assert.deepEqual(lastRun({ ...base, lastRunId: "r1", lastRunAt: "2026-01-01T09:00:00Z", lastRunStatus: "failed" }), {
    href: "/executions/r1",
    at: "2026-01-01T09:00:00Z",
    status: "failed",
    waiting: false,
  });
  assert.deepEqual(
    lastRun({ ...base, agentId: null, agentTeamId: "t", lastRunId: "r2", lastRunStatus: "running", lastRunWaitingForApproval: true }),
    { href: "/agent-teams/runs/r2", at: null, status: "running", waiting: true },
  );
});
