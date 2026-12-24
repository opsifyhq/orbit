import assert from "node:assert/strict";
import { test } from "node:test";

import type { ExecutionEventRecord } from "@/lib/types";
import { actionCounts, describeEvent, runActions, runAgainWords } from "./execution-events.ts";

function status(message: string, payload: Record<string, unknown> = {}): ExecutionEventRecord {
  return {
    id: 1,
    seq: 1,
    orgId: "org",
    executionId: "execution",
    kind: "status",
    level: "info",
    message,
    data: payload,
    createdAt: "2026-01-01T10:00:00Z",
  };
}

test("old broker events no longer claim GitHub tools", () => {
  const view = describeEvent(status("policy-enforcing tool broker ready (0 GitHub tools)"));
  assert.equal(view.title, "0 connector tools made available to the agent");
  assert.equal(view.detail, undefined);
});

test("a rerun waits like any other run, and a cancelled run did not fail", () => {
  const rerun = describeEvent(
    status("execution queued as rerun of 0b7c6f9e-1d2a-4c55-9a77-1f00aa11bb22; waiting for a opencode worker"),
  );
  assert.equal(rerun.title, "Queued, waiting for an OpenCode worker");
  assert.equal(rerun.tone, "muted");
  const cancelled = describeEvent(status("execution finished with status cancelled"));
  assert.equal(cancelled.title, "Cancelled");
  assert.equal(cancelled.tone, "muted");
  assert.equal(describeEvent(status("execution finished with status timed_out")).tone, "danger");
});

test("broker events list the tools that were made available", () => {
  const view = describeEvent(
    status("policy-enforcing tool broker ready (2 connector tools)", {
      broker: "orbit",
      tools: 2,
      connectors: ["exchange"],
      toolNames: ["exchange_mail_search", "exchange_mail_mark_read"],
    }),
  );
  assert.equal(view.title, "2 connector tools made available to the agent");
  assert.equal(view.detail, "exchange_mail_search, exchange_mail_mark_read");
});

test("auto mode events show classifier rationale without exposing arguments", () => {
  const view = describeEvent({
    ...status("Auto mode allowed a tool call", {
      source: "auto_mode",
      outcome: "allow",
      decisionSource: "model",
      reason: "read-only command",
      risk: "low",
      tokens: 42,
      model: "reviewer",
    }),
    kind: "log",
  });
  assert.equal(view.label, "Auto mode");
  assert.equal(view.title, "Auto mode allowed a tool call");
  assert.match(view.detail ?? "", /read-only command/);
  assert.match(view.detail ?? "", /model reviewer/);
  assert.equal(view.badge?.text, "Allowed");
});

test("memory retrieved and stored events show counts and previews", () => {
  const retrieved = describeEvent({
    ...status("memory retrieved: 2 entries (42 bytes)", {
      source: "memory",
      event: "retrieved",
      count: 2,
      bytes: 42,
      entries: [
        { id: "a", kind: "preference", bytes: 20, preview: "Report amounts in EUR" },
        { id: "b", kind: "summary", bytes: 22, preview: "Last run saw pod-1 unhealthy" },
      ],
    }),
    kind: "log",
  });
  assert.equal(retrieved.label, "Memory");
  assert.equal(retrieved.badge?.text, "Retrieved");
  assert.match(retrieved.detail ?? "", /preference: Report amounts in EUR/);
  assert.match(retrieved.detail ?? "", /summary: Last run saw pod-1 unhealthy/);

  const stored = describeEvent({
    ...status("memory stored: run summary (30 bytes)", {
      source: "memory",
      event: "stored",
      kind: "summary",
      bytes: 30,
      preview: "Task: check pods\nOutcome: all healthy",
    }),
    kind: "log",
  });
  assert.equal(stored.badge?.text, "Stored");
  assert.match(stored.detail ?? "", /Task: check pods/);
});

test("a long value is cut between words and says so", () => {
  const event = {
    kind: "tool_call",
    message: "issues.update executed",
    data: { capability: "issues.update", arguments: { title: "Update the release notes ".repeat(10) } },
  } as unknown as Parameters<typeof describeEvent>[0];
  const detail = describeEvent(event).detail ?? "";
  assert.match(detail, /^title: Update the release notes .*(Update|the|release|notes)…$/);
});

/** One connector call as the worker records it. */
function call(seq: number, payload: Record<string, unknown>, message = "issues.comment"): ExecutionEventRecord {
  const failed = "error" in payload;
  return {
    ...status(message, {
      capability: "issues.comment",
      effect: "write",
      callHash: "a",
      arguments: { owner: "example", repo: "docs", number: 42, body: "Hello" },
      ...payload,
    }),
    seq,
    kind: "tool_call",
    level: failed ? "error" : "info",
  };
}
const NAME = "Comment on issue #42 in example/docs";

test("a failed write says whether it may have been applied", () => {
  const lost = describeEvent(call(1, { error: "timed out", callOutcome: "unknown" }));
  assert.equal(lost.title, `Not confirmed: ${NAME}`);
  assert.deepEqual(lost.badge, { text: "Unknown", tone: "warning" });
  assert.match(lost.detail ?? "", /may have been applied\. Check the target/);

  const refused = describeEvent(call(1, { error: "GitHub answered 403", callOutcome: "not_applied" }));
  assert.equal(refused.title, `Not done: ${NAME}`);
  assert.deepEqual(refused.badge, { text: "Failed", tone: "danger" });
  assert.equal(refused.detail, "GitHub answered 403");

  // From before the worker said it.
  assert.equal(describeEvent(call(1, { error: "timed out" })).title, `Not done: ${NAME}`);
});

test("a write done after approval is approved, not asking for approval", () => {
  const badge = (decision: string) => describeEvent(call(1, { decision })).badge;
  assert.deepEqual(badge("require_approval"), { text: "Approved", tone: "success" });
  assert.deepEqual(badge("allow"), { text: "Allowed", tone: "success" });
});

test("a run counts what it applied, did not do and could not confirm", () => {
  const counts = (events: ExecutionEventRecord[], ended = true) => actionCounts(runActions(events), ended);
  const none = "No outside change was made through ORBIT.";
  const lost = { error: "x", callOutcome: "unknown" };
  const refused = { error: "x", callOutcome: "not_applied" };

  assert.equal(counts([]), none);
  assert.equal(counts([], false), null);
  assert.equal(counts([call(1, { decision: "allow", effect: "read" })]), none);
  assert.equal(counts([call(1, { decision: "allow" })]), "Actions through ORBIT: 1 applied.");
  assert.equal(counts([call(1, refused)]), `${none} 1 action was not done.`);
  assert.equal(
    counts([call(1, { decision: "allow" }), call(2, refused), call(3, { ...lost, callHash: "b" })]),
    "Actions through ORBIT: 1 applied, 1 not done, 1 not confirmed.",
  );
  // The same call worked later: a retry, not something left undone.
  assert.equal(counts([call(1, refused), call(2, { decision: "allow" })]), "Actions through ORBIT: 1 applied.");
  // A rejection is one thing not done, although the call that asked for it failed too.
  const rejected = [
    call(1, {}, "approval requested for issues.comment (approval 1)"),
    call(2, {}, "approval rejected for issues.comment"),
    call(3, { ...refused, approvalRefused: true, error: "requires approval; request rejected" }),
  ];
  assert.equal(counts(rejected), `${none} 1 action was not done.`);
  // An older worker did not say what became of the write, so neither does the page.
  assert.equal(counts([call(1, { error: "timed out" })]), null);
});

test("running again asks first when the run changed something or may have", () => {
  const words = (...events: ExecutionEventRecord[]) => runAgainWords(runActions(events))?.description;
  const lost = { error: "x", callOutcome: "unknown" };
  assert.equal(words(), undefined);
  assert.equal(words(call(1, { error: "x", callOutcome: "not_applied" })), undefined);
  assert.equal(words(call(1, { decision: "allow" })), `This run already did: ${NAME}. A new run can do it a second time.`);
  assert.equal(
    words(call(1, lost), call(2, lost)),
    `Not confirmed: ${NAME}, and 1 more. It may have been applied, so check the target first. A new run can do it a second time.`,
  );
  // Nothing in a history that was not read says nothing about what the run changed.
  assert.match(
    runAgainWords(runActions([]), false)?.description ?? "",
    /^ORBIT could not read all of this run's history, so it cannot say what the run changed\. A new run can do it a second time\.$/,
  );
  assert.match(
    runAgainWords(runActions([call(1, { decision: "allow" })]), false)?.description ?? "",
    /could not read all of .* This run already did: /,
  );
  // Without a repository the arguments say what it was.
  assert.match(
    words(call(1, { capability: "notes.create", arguments: { title: "Summary" } })) ?? "",
    /title: Summary\. A new run/,
  );
});
