import assert from "node:assert/strict";
import { test } from "node:test";

import {
  actionLabel,
  branchState,
  canRefresh,
  holdLine,
  holdText,
  needsDecision,
  needsReason,
  offered,
  readWords,
  resolutionLabel,
  shortSha,
  unavailable,
  writeLabel,
  type RecoveryActionState,
} from "./recovery.ts";

const state = (action: RecoveryActionState["action"], allowed: boolean): RecoveryActionState => ({
  action,
  allowed,
  detail: `${action} detail`,
});

test("a hold always reads as a hold, and no hold reads as nothing", () => {
  assert.equal(holdText(null), null);
  assert.equal(holdLine({ status: "failed" }), null);
  for (const hold of ["write_unconfirmed", "write_attempted", "something new"]) {
    assert.match(holdText(hold)!, /Nothing starts/);
    for (const status of ["failed", "cancelled", "pending"]) {
      assert.match(holdLine({ recoveryHold: hold, status })!, /Cannot start/);
      assert.equal(needsDecision({ recoveryHold: hold, status }), true);
    }
    // The hold begins with the first write. A running item keeps its own actions.
    assert.equal(holdLine({ recoveryHold: hold, status: "running" }), null);
    assert.equal(needsDecision({ recoveryHold: hold, status: "running" }), false);
  }
  assert.match(holdText("write_unconfirmed")!, /without a confirmed answer/);
});

test("only allowed actions become buttons and the rest keep their reasons", () => {
  const view = {
    actions: [state("refresh", true), state("sync", false), state("reconcile", true), state("retry", false)],
  };
  assert.deepEqual(offered(view).map((a) => a.action), ["reconcile"]);
  assert.deepEqual(unavailable(view).map((a) => a.action), ["sync", "retry"]);
  assert.equal(canRefresh(view)?.allowed, true);
  assert.equal(unavailable(view)[1].detail, "retry detail");
});

test("resolutions need a reason and every action has words", () => {
  for (const action of ["refresh", "sync", "reconcile", "resolve_absence", "run", "retry", "requeue"] as const) {
    assert.notEqual(actionLabel(action), action);
    assert.equal(needsReason(action), action === "reconcile" || action === "resolve_absence");
  }
});

test("the branch is compared with the pushed commit only after a read", () => {
  const sha = "a".repeat(40);
  const other = "b".repeat(40);
  const base = { branch: "orbit/issue", checkedAt: "2026-01-01T00:00:00Z", expectedSha: sha };
  assert.equal(branchState({ ...base, checkedAt: null, observedSha: sha }), null);
  assert.equal(branchState({ ...base, branch: null, observedSha: sha }), null);
  assert.equal(branchState({ ...base, observedSha: null }), "Not on GitHub at the last read");
  assert.match(branchState({ ...base, observedSha: sha })!, /^a{12}, the commit this attempt pushed$/);
  assert.match(branchState({ ...base, observedSha: other })!, /^b{12}, not the commit/);
  assert.equal(branchState({ ...base, expectedSha: null, observedSha: other }), "b".repeat(12));
  assert.equal(shortSha(undefined), "");
});

test("writes, reads and resolutions have plain words and unknown values pass through", () => {
  assert.equal(writeLabel("repo.push"), "Push");
  assert.equal(writeLabel("pulls.create"), "Pull request creation");
  assert.equal(writeLabel("other"), "other");
  assert.equal(resolutionLabel("reconciled"), "Pull request accepted");
  assert.equal(resolutionLabel("absence"), "Confirmed absent");
  assert.equal(resolutionLabel(null), null);
  assert.equal(readWords("missing"), "No matching pull request");
  assert.equal(readWords("new"), "new");
  assert.equal(readWords(null), null);
});
