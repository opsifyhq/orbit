import assert from "node:assert/strict";
import { test } from "node:test";

import {
  actionLabel,
  branchState,
  canRefresh,
  confirmLabel,
  earlierClosure,
  holdButton,
  holdLine,
  holdText,
  hostWords,
  noRequests,
  needsDecision,
  needsReason,
  offered,
  readWords,
  reasonExample,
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
  for (const hold of ["write_unconfirmed", "write_attempted", "write_unrecorded", "operator_closed", "something new"]) {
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
  assert.match(holdText("write_unrecorded", "gitlab")!, /recorded nothing about it/);
  assert.match(holdText("operator_closed", "gitlab")!, /unless GitLab shows that nothing of the attempt is there/);
  // A closed attempt waits for nobody: the row says so and its button is not "Recover".
  assert.match(holdLine({ recoveryHold: "operator_closed", status: "failed" }, "gitlab")!, /an operator closed/);
  assert.equal(holdButton({ recoveryHold: "operator_closed" }), "Closure");
  assert.equal(holdButton({ recoveryHold: "write_attempted" }), "Recover");
});

test("every sentence uses the item's own code host and never the other one", () => {
  const actions = ["refresh", "sync", "reconcile", "resolve_absence", "close", "run", "retry", "requeue"] as const;
  const holds = ["write_unconfirmed", "write_attempted", "write_unrecorded", "operator_closed"];
  const reads = ["verified", "missing", "ambiguous", "mismatched", "stale", "unreadable", "unsupported", "not_compared"];
  const said = (provider: string | undefined) => [
    ...actions.flatMap((action) => [actionLabel(action, provider), confirmLabel(action, provider), reasonExample(action, provider)]),
    ...holds.flatMap((hold) => [holdText(hold, provider)!, holdLine({ recoveryHold: hold, status: "failed" }, provider)!]),
    ...reads.map((status) => readWords(status, provider)!),
    ...["reconciled", "absence", "closed"].map((kind) => resolutionLabel(kind, provider)!),
    branchState({ branch: "b", checkedAt: "2026-01-01T00:00:00Z", expectedSha: null, observedSha: null, provider })!,
  ];
  for (const [provider, own, other] of [
    ["github", /GitHub/, /GitLab|[Mm]erge request/],
    ["gitlab", /GitLab/, /GitHub|[Pp]ull request/],
  ] as const) {
    const all = said(provider);
    assert.ok(all.some((sentence) => own.test(sentence)));
    for (const sentence of all) assert.doesNotMatch(sentence, other, sentence);
  }
  // Without a known code host nothing names one.
  for (const sentence of said(undefined)) assert.doesNotMatch(sentence, /GitHub|GitLab|[Pp]ull request|[Mm]erge request/, sentence);
  assert.deepEqual(hostWords("gitlab"), { name: "GitLab", request: "merge request", Request: "Merge request", mark: "!" });
  assert.equal(hostWords("github").mark, "#");
  // What GitHub items were shown before is unchanged.
  assert.equal(actionLabel("refresh", "github"), "Read GitHub again");
  assert.equal(actionLabel("reconcile", "github"), "Accept the pull request");
  assert.equal(confirmLabel("reconcile", "github"), "Read GitHub and record");
  assert.equal(reasonExample("resolve_absence", "github"), "The push never reached GitHub");
  assert.equal(confirmLabel("close", "gitlab"), "Record the closure");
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
  for (const action of ["refresh", "sync", "reconcile", "resolve_absence", "close", "run", "retry", "requeue"] as const) {
    assert.notEqual(actionLabel(action), action);
    assert.equal(needsReason(action), action === "reconcile" || action === "resolve_absence" || action === "close");
  }
});

test("the branch is compared with the pushed commit only after a read", () => {
  const sha = "a".repeat(40);
  const other = "b".repeat(40);
  const base = { branch: "orbit/issue", checkedAt: "2026-01-01T00:00:00Z", expectedSha: sha, provider: "github" };
  assert.equal(branchState({ ...base, checkedAt: null, observedSha: sha }), null);
  assert.equal(branchState({ ...base, branch: null, observedSha: sha }), null);
  assert.equal(branchState({ ...base, observedSha: null }), "Not on GitHub at the last read");
  assert.match(branchState({ ...base, observedSha: sha })!, /^a{12}, the commit this attempt pushed$/);
  assert.match(branchState({ ...base, observedSha: other })!, /^b{12}, not the commit/);
  assert.equal(branchState({ ...base, expectedSha: null, observedSha: other }), "b".repeat(12));
  assert.equal(shortSha(undefined), "");
  // A read that failed is never shown as an absence, of the branch or of its requests.
  assert.equal(branchState({ ...base, observedSha: null, verification: "unreadable" }), "Not known: the last read failed");
  assert.match(branchState({ ...base, observedSha: sha, verification: "unreadable" })!, /the commit this attempt pushed/);
  assert.equal(noRequests({ ...base, verification: "unreadable" }), "Not known: the last read failed.");
  assert.equal(noRequests({ ...base, verification: "missing" }), "None at the last read.");
  assert.equal(noRequests({ ...base, checkedAt: null }), "Not read.");
  assert.equal(noRequests({ ...base, branch: null }), "Not read.");
});

test("writes, reads and resolutions have plain words and unknown values pass through", () => {
  assert.equal(writeLabel("repo.push"), "Push");
  assert.equal(writeLabel("pulls.create"), "Pull request creation");
  assert.equal(writeLabel("other"), "other");
  assert.equal(writeLabel("merge_requests.create"), "Merge request creation");
  assert.equal(resolutionLabel("reconciled", "github"), "Pull request accepted");
  assert.equal(resolutionLabel("closed", "gitlab"), "Closed by an operator, not verified");
  assert.equal(resolutionLabel("absence"), "Confirmed absent");
  assert.equal(resolutionLabel(null), null);
  assert.equal(readWords("missing", "github"), "No matching pull request");
  assert.equal(readWords("unreadable", "gitlab"), "GitLab could not be read");
  assert.equal(readWords("unreadable"), "The code host could not be read");
  assert.equal(readWords("new"), "new");
  assert.equal(readWords(null), null);
});

test("a closure that a verified absence replaced stays visible", () => {
  assert.equal(earlierClosure(undefined), null);
  assert.equal(earlierClosure({ outcome: {} } as never), null);
  assert.deepEqual(
    earlierClosure({ outcome: { closed: { reason: "merged by hand", at: "2026-12-01T10:00:00Z" } } } as never),
    { reason: "merged by hand", at: "2026-12-01T10:00:00Z" },
  );
});
