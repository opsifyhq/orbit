import assert from "node:assert/strict";
import { test } from "node:test";

import {
  actionMarkers,
  approvedButFailed,
  TIMELINE_CONTROLS_AFTER,
  githubRows,
  githubSummary,
  hasOutput,
  renderOutput,
  runIdParam,
  runTabName,
  continuedRunId,
  runContinuing,
  sessionNeighbours,
  streamWanted,
  runWhen,
  teamResultStep,
  timelineControlsShown,
  waitingForApproval,
  decisionLine,
  startedBy,
} from "./run-view.ts";

test("a short run has no timeline controls, a long or filtered one does", () => {
  assert.equal(timelineControlsShown(5), false);
  assert.equal(timelineControlsShown(TIMELINE_CONTROLS_AFTER), false);
  assert.equal(timelineControlsShown(TIMELINE_CONTROLS_AFTER + 1), true);
  // A filter that came with a link must stay reachable, and so must the way back from Everything.
  assert.equal(timelineControlsShown(5, { filtered: true }), true);
  assert.equal(timelineControlsShown(5, { showingEverything: true }), true);
});

test("a run says Started only once a worker started it", () => {
  const createdAt = "2026-01-01T10:00:00Z";
  assert.deepEqual(runWhen({ status: "running", createdAt, startedAt: "2026-01-01T10:05:00Z" }), {
    label: "Started",
    at: "2026-01-01T10:05:00Z",
    note: null,
  });
  assert.deepEqual(runWhen({ status: "queued", createdAt, startedAt: null }), {
    label: "Created",
    at: createdAt,
    note: "waiting for a worker",
  });
  assert.equal(runWhen({ status: "dispatched", createdAt }).label, "Created");
  assert.equal(runWhen({ status: "cancelled", createdAt }).note, "never started");
});

test("a run waits for approval until every request is answered", () => {
  const requested = { message: "approval requested for repo.push (approval 1)" };
  assert.equal(waitingForApproval([]), false);
  assert.equal(waitingForApproval([{ message: "dispatched to harness" }, requested]), true);
  assert.equal(waitingForApproval([requested, { message: "approval approved for repo.push" }]), false);
  assert.equal(waitingForApproval([requested, { message: "approval expired for repo.push" }, requested]), true);
  assert.equal(waitingForApproval([{ message: "approval rejected for repo.push" }]), false);
});

test("a tab is named after the agent and a short task, or the status", () => {
  assert.equal(runTabName("Release notes", "Summarise  this\nweek"), "Release notes: Summarise this week");
  assert.equal(runTabName("Release notes", "", "queued"), "Release notes: Queued");
  assert.equal(runTabName("Release notes", "", undefined), "Release notes");
  assert.equal(runTabName("", "task"), "");
  const long = runTabName("A", "x".repeat(80));
  assert.ok(long.length <= 52 && long.endsWith("…"));
});

test("the GitHub box is only for agents with a GitHub connection", () => {
  const none = { agent: "A", bound: false, directCli: false, push: "deny", createPr: "deny" };
  const broker = { agent: "B", bound: true, directCli: false, push: "require_approval", createPr: "require_approval" };
  const cli = { agent: "C", bound: false, directCli: null, push: "deny", createPr: "deny" };
  assert.deepEqual(githubRows([none]), []);
  assert.deepEqual(githubRows(undefined), []);
  assert.deepEqual(githubRows([none, broker, cli]), [broker, cli]);
  assert.equal(githubSummary([broker]), "Push and pull request needs approval");
  assert.equal(githubSummary([{ ...broker, createPr: "allow" }]), "Push needs approval, pull request allowed");
  assert.match(githubSummary([cli]), /^Direct access depends on the worker\. /);
  assert.match(githubSummary([{ ...cli, directCli: true }]), /^Direct credentials can skip approvals\. /);
  assert.equal(githubSummary([broker, { ...broker, push: "deny" }]), "2 agents, access differs");
  assert.equal(githubSummary([]), "");
});

test("output is shown as the text a person would read", () => {
  assert.equal(renderOutput("done"), "done");
  assert.equal(renderOutput({ text: "hello", other: 1 }), "hello");
  assert.equal(renderOutput({ output: { summary: "nested" } }), "nested");
  assert.equal(renderOutput(null), "");
  assert.equal(hasOutput(null), false);
  assert.equal(hasOutput({}), false);
  assert.equal(hasOutput("  "), false);
  assert.equal(hasOutput({ text: "x" }), true);
  // An agent that ended without a word: nothing to show, and no JSON in its place.
  assert.equal(hasOutput({ text: "", harness: "claude_code", sessionRef: "s1", wallTimeMs: 12 }), false);
  assert.equal(hasOutput({ text: " \n" }), false);
  assert.equal(hasOutput({ text: "", files: ["a.txt"] }), true);
});

test("a run says what it left open", () => {
  assert.deepEqual(actionMarkers({ actionNotDone: true, actionUnknown: true }, false), [
    "An action is not confirmed",
    "An action was not done",
  ]);
  // Whether an action was done is settled when the run ends; a lost answer is known at once.
  assert.deepEqual(actionMarkers({ actionNotDone: true, actionUnknown: true }, true), ["An action is not confirmed"]);
  assert.deepEqual(actionMarkers({}, false), []);
});

test("a team's newest result is its last step that finished well with an output", () => {
  const steps = [
    { status: "succeeded", output: { text: "one" }, stepIndex: 0 },
    { status: "completed", output: "two", stepIndex: 1 },
    { status: "succeeded", output: null, stepIndex: 2 },
    { status: "failed", output: "broken", stepIndex: 3 },
  ];
  assert.equal(teamResultStep(steps)?.stepIndex, 1);
  assert.equal(teamResultStep([{ status: "running", output: null, stepIndex: 0 }]), null);
});

test("runs of one session link to the run before and after", () => {
  const run = (id: string, createdAt: string, sessionRef: string | null = "s1") => ({ id, createdAt, sessionRef });
  const a = run("a", "2026-01-01T10:00:00Z");
  const b = run("b", "2026-01-01T11:00:00Z");
  const c = run("c", "2026-01-01T12:00:00Z");
  const other = run("x", "2026-01-01T10:30:00Z", "s2");
  assert.deepEqual(sessionNeighbours(b, [c, other, a, b]), { previous: a, next: c });
  assert.deepEqual(sessionNeighbours(a, [a, b, c]), { previous: null, next: b });
  assert.deepEqual(sessionNeighbours(run("n", "2026-01-01T10:00:00Z", null), [a, b]), { previous: null, next: null });
});

test("a run id from the address must look like one", () => {
  assert.equal(runIdParam("0190f3a0-1111-7222-8333-444455556666"), "0190f3a0-1111-7222-8333-444455556666");
  assert.equal(runIdParam("../agents"), null);
  assert.equal(runIdParam(null), null);
});

test("a run says who or what started it", () => {
  assert.equal(startedBy({ triggerSource: "manual", requestedByEmail: "ana@example.com" }), "ana@example.com");
  assert.equal(startedBy({ triggerSource: "schedule", requestedByEmail: "ana@example.com" }), "Schedule");
  assert.equal(startedBy({ triggerSource: "api", requestedByEmail: "ana@example.com" }), "ana@example.com with the API");
  assert.equal(startedBy({ triggerSource: "api" }), "API");
  assert.equal(startedBy({ triggerSource: "manual", requestedByEmail: null }), undefined);
});

test("a decision names the action and who took it", () => {
  const line = (status: string, decidedByEmail: string | null) =>
    decisionLine({ status, requestedAction: { capability: "notes.create" }, decidedByEmail }, () => "Create note");
  assert.equal(line("approved", "ana@example.com"), "Create note: approved by ana@example.com");
  assert.equal(line("rejected", null), "Create note: rejected");
  assert.equal(line("expired", null), "Create note: ended without an answer");
  const failed = (callOutcome: string | null, effect = "write") => ({
    status: "approved",
    requestedAction: { capability: "notes.create", effect },
    callOutcome,
  });
  assert.equal(decisionLine(failed("unknown"), () => "Create note"), "Create note: approved, not confirmed");
  assert.equal(decisionLine(failed("not_applied"), () => "Create note"), "Create note: approved, the write failed");
  assert.equal(approvedButFailed(failed("not_applied", "read")), "the read failed");
  assert.equal(approvedButFailed(failed(null)), null);
});

test("a follow-up names the run it continues, whatever its session", () => {
  const first = "019f0000-0000-7000-8000-000000000001";
  const run = (id: string, createdAt: string, input: unknown) => ({ id, createdAt, input });
  assert.equal(continuedRunId({ input: { continues: first } }), first);
  assert.equal(continuedRunId({ input: { continues: "javascript:1" } }), null);
  assert.equal(continuedRunId({ input: null }), null);
  const later = run("b", "2026-01-02T00:00:00Z", { continues: first });
  const latest = run("c", "2026-01-03T00:00:00Z", { continues: first });
  assert.equal(runContinuing(first, [latest, later, run("d", "2026-01-01T00:00:00Z", {})])?.id, "b");
  assert.equal(runContinuing(first, []), null);
});

test("the live stream stays on until it has sent the end of the run", () => {
  const read = { historyLoading: false, historyComplete: true };
  assert.equal(streamWanted({ historyLoading: true, ended: false, opened: false }), false);
  assert.equal(streamWanted({ ...read, ended: false, opened: false }), true);
  // The polled record can say that the run ended before the stream sent its last events.
  assert.equal(streamWanted({ ...read, ended: true, opened: true }), true);
  // Opened on a finished run: only a history that was not read in full needs the stream.
  assert.equal(streamWanted({ ...read, ended: true, opened: false }), false);
  assert.equal(streamWanted({ historyLoading: false, historyComplete: false, ended: true, opened: false }), true);
  assert.equal(streamWanted({ historyLoading: false, ended: true, opened: false }), false);
});
