import assert from "node:assert/strict";
import { test } from "node:test";

import { expectsPlan, hasOutstanding, operationLabel, queueSyncBadge, syncDetail, syncView, type IssueSync } from "./issue-sync.ts";

const base: IssueSync = {
  teamRunId: "r",
  operation: "labels",
  outcome: "done",
  repository: "acme/app",
  issue: 7,
  state: "pending",
  attempts: 2,
  updatedAt: "2026-01-01T00:00:00Z",
};

test("every state has words and only an up-to-date issue reads as success", () => {
  for (const state of ["pending", "synchronized", "failed", "needs_review"]) {
    const view = syncView(state);
    assert.ok(view?.label, state);
    assert.equal(view.tone === "success", state === "synchronized", state);
  }
  assert.equal(syncView(null), null);
  assert.equal(syncView("something new"), null);
});

test("the queue stays quiet once the issue is up to date", () => {
  assert.equal(queueSyncBadge("synchronized"), null);
  assert.equal(queueSyncBadge(undefined), null);
  assert.equal(queueSyncBadge("pending")?.label, "Updating issue");
  assert.equal(queueSyncBadge("failed")?.tone, "destructive");
  assert.equal(queueSyncBadge("needs_review")?.label, "Check the issue");
});

test("details say what happened and what a retry does", () => {
  const relative = () => "in 5 minutes";
  assert.equal(
    syncDetail({ ...base, reason: "GitHub answered 500 to the label update.", nextAttemptAt: "x" }, relative),
    "GitHub answered 500 to the label update. ORBIT tries again in 5 minutes.",
  );
  assert.match(syncDetail({ ...base, state: "failed", attempts: 5 }, relative), /stopped after 5 attempts\. Nothing was written\./);
  assert.match(syncDetail({ ...base, state: "failed", attempts: 1 }, relative), /one attempt/);
  assert.match(syncDetail({ ...base, state: "needs_review", operation: "comment" }, relative), /does not post it twice/);
  assert.match(syncDetail({ ...base, state: "needs_review" }, relative), /only ORBIT's own labels/);
  // A hold says what the issue shows and what to do: nothing about a write in doubt.
  const held = "A comment by another author carries this run's marker, and ORBIT's own comment is not on the issue. Remove that comment or the marker in it, then update the issue.";
  assert.equal(
    syncDetail({ ...base, state: "needs_review", operation: "comment", hold: "foreign_marker", reason: held }, relative),
    held,
  );
  assert.equal(syncDetail({ ...base, state: "synchronized" }, relative), "");
});

test("a retry is offered only while something is outstanding", () => {
  assert.equal(hasOutstanding([]), false);
  assert.equal(hasOutstanding([{ ...base, state: "synchronized" }]), false);
  assert.equal(hasOutstanding([{ ...base, state: "synchronized" }, { ...base, state: "failed" }]), true);
  assert.equal(operationLabel("comment"), "Completion comment");
  assert.equal(operationLabel("labels"), "Labels");
});

test("an empty list is read again only shortly after a final delivery result", () => {
  const now = Date.parse("2026-01-01T00:02:00Z");
  assert.equal(expectsPlan(0, "completed", "2026-01-01T00:01:00Z", now), true);
  assert.equal(expectsPlan(0, "completed", "2026-01-01T00:00:00Z", now), false);
  assert.equal(expectsPlan(0, "pending", "2026-01-01T00:01:00Z", now), false);
  assert.equal(expectsPlan(0, null, "2026-01-01T00:01:00Z", now), false);
  assert.equal(expectsPlan(2, "completed", "2026-01-01T00:01:00Z", now), false);
  assert.equal(expectsPlan(0, "completed", null, now), false);
});
