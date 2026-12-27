import assert from "node:assert/strict";
import test from "node:test";

import { canStopTeamRun, launchEndActions, resumableSession } from "./run-controls.ts";

test("a team run can be stopped only while running and with executions:cancel", () => {
  assert.equal(canStopTeamRun("running", ["executions:cancel"]), true);
  assert.equal(canStopTeamRun("running", ["executions:read"]), false);
  assert.equal(canStopTeamRun("running", undefined), false);
  for (const status of ["succeeded", "failed", "cancelled", "timed_out"]) {
    assert.equal(canStopTeamRun(status, ["executions:cancel"]), false, status);
  }
});

test("a team run of a team the caller may only look at cannot be stopped", () => {
  assert.equal(canStopTeamRun("running", ["executions:cancel"], false), false);
  assert.equal(canStopTeamRun("running", ["executions:cancel"], true), true);
});

test("archive and delete are offered for ended launches with settings:write", () => {
  const write = ["settings:write"];
  assert.deepEqual(launchEndActions({ status: "running" }, write), { archive: false, remove: false });
  assert.deepEqual(launchEndActions({ status: "pending" }, write), { archive: false, remove: false });
  assert.deepEqual(launchEndActions({ status: "stopped" }, write), { archive: true, remove: true });
  assert.deepEqual(launchEndActions({ status: "failed", archivedAt: null }, write), { archive: true, remove: true });
  assert.deepEqual(launchEndActions({ status: "failed", archivedAt: "2026-11-25T10:00:00Z" }, write), {
    archive: false,
    remove: true,
  });
  assert.deepEqual(launchEndActions({ status: "stopped" }, ["harnesses:read"]), { archive: false, remove: false });
});

test("the `*` wildcard grants stop, archive and delete", () => {
  // A custom role or API token may hold `*`; `/me` then returns ["*"].
  assert.equal(canStopTeamRun("running", ["*"]), true);
  assert.deepEqual(launchEndActions({ status: "stopped" }, ["*"]), { archive: true, remove: true });
});

test("a follow-up goes on with a session only on the harness that made it", () => {
  assert.equal(resumableSession("ses_1", "opencode", "opencode"), "ses_1");
  assert.equal(resumableSession("ses_1", "opencode", "claude_code"), undefined);
  assert.equal(resumableSession("ses_1", "opencode", null), undefined);
  assert.equal(resumableSession(null, "opencode", "opencode"), undefined);
});
