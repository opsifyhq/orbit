/**
 * Pure helpers for how one run is shown (#950 U5): what leads the page, which words say
 * when it started, and when the timeline needs its filters. Free of React, so
 * `node --test` can load it.
 */

import { isTerminalStatus } from "./utils.ts";

/** A run with more events than this gets the timeline's filters, view switch and search. */
export const TIMELINE_CONTROLS_AFTER = 12;

/**
 * Whether the timeline shows its controls. A short run reads top to bottom without them.
 * The count is every event of the run, not the ones on screen, so filtering a long run
 * never hides the way back. A filter from a link, or the Everything view, keeps them too.
 */
export function timelineControlsShown(
  totalEvents: number,
  state: { filtered?: boolean; showingEverything?: boolean } = {},
): boolean {
  return totalEvents > TIMELINE_CONTROLS_AFTER || Boolean(state.filtered) || Boolean(state.showingEverything);
}

export interface RunWhen {
  /** The word before the time: "Started 2 minutes ago", "Created 1 hour ago". */
  label: "Started" | "Created";
  /** The time the label is about. */
  at: string;
  /** What to add after the time for a run no worker has started. */
  note: string | null;
}

/**
 * When a run started, in words that are true. A run is "Started" only once a worker has
 * started it; until then it was created and is waiting, and a run that ended without ever
 * starting says so.
 */
export function runWhen(run: {
  status: string;
  createdAt: string;
  startedAt?: string | null;
}): RunWhen {
  if (run.startedAt) return { label: "Started", at: run.startedAt, note: null };
  const note =
    run.status === "queued"
      ? "waiting for a worker"
      : run.status === "dispatched"
        ? "a worker picked it up and has not started it yet"
        : isTerminalStatus(run.status)
          ? "never started"
          : "not started yet";
  return { label: "Created", at: run.createdAt, note };
}

/**
 * Whether the page of a run keeps the live stream open. A finished run needs none, unless its
 * history was too long to read in full: then the stream replays the rest. A stream that was
 * opened stays on after the record says that the run ended, because its last events can still
 * be on their way; the stream closes by itself when all of them are sent.
 */
export function streamWanted(run: {
  /** The first read of the events is not finished. */
  historyLoading: boolean;
  /** Undefined while that read has no answer, or failed. */
  historyComplete?: boolean;
  ended: boolean;
  /** This page opened the stream of this run before. */
  opened: boolean;
}): boolean {
  if (run.opened) return true;
  return !run.historyLoading && (!run.ended || run.historyComplete === false);
}

const APPROVAL_EVENT = /^approval (requested|approved|rejected|expired)\b/i;

/**
 * Whether a run is waiting for a person right now, read from its events. A worker keeps
 * the run "running" while it waits, so the status alone does not say. Every request is
 * answered by one approved, rejected or expired event.
 */
export function waitingForApproval(events: ReadonlyArray<{ message: string }>): boolean {
  let open = 0;
  for (const event of events) {
    const state = APPROVAL_EVENT.exec(event.message.trim())?.[1]?.toLowerCase();
    if (state === "requested") open += 1;
    else if (state) open = Math.max(0, open - 1);
  }
  return open > 0;
}

/** Status words for a browser tab, where there is no room for a badge. */
const TAB_STATUS: Record<string, string> = {
  queued: "Queued",
  dispatched: "Starting",
  running: "Running",
  awaiting_approval: "Waiting for approval",
  succeeded: "Succeeded",
  failed: "Failed",
  timed_out: "Timed out",
  cancelled: "Cancelled",
  rejected: "Rejected",
};

/**
 * The name of a run in a browser tab: who ran and a short task, or its status when no
 * task was recorded. "Release notes: Summarise this week's…".
 */
export function runTabName(name: string | null | undefined, task: string | null | undefined, status?: string): string {
  const who = (name ?? "").trim();
  if (!who) return "";
  const line = (task ?? "").replace(/\s+/g, " ").trim();
  const short = line.length > 48 ? `${line.slice(0, 47).trimEnd()}…` : line;
  const what = short || (status ? (TAB_STATUS[status] ?? "") : "");
  return what && what !== who ? `${who}: ${what}` : who;
}

export interface GithubPreviewRow {
  agent: string;
  bound: boolean;
  /** `false` when no GitHub credential reaches the worker; `true` or unknown otherwise. */
  directCli?: boolean | null;
  push: string;
  createPr: string;
}

/** The agents of a run that have a GitHub connection. The rest have nothing to show. */
export function githubRows<T extends Pick<GithubPreviewRow, "bound" | "directCli">>(rows: readonly T[] | undefined): T[] {
  return (rows ?? []).filter((row) => row.bound || row.directCli !== false);
}

const DECISION_WORDS: Record<string, string> = {
  allow: "allowed",
  deny: "not allowed",
  require_approval: "needs approval",
};

/**
 * One line for the collapsed GitHub box: what a write will meet, and the warning that must
 * not be hidden by collapsing it.
 */
export function githubSummary(rows: readonly GithubPreviewRow[]): string {
  if (!rows.length) return "";
  // Enabled is a fact; unknown (no worker setup chosen yet) is said as that, not as a warning.
  const warning = rows.some((row) => row.directCli === true)
    ? "Direct credentials can skip approvals"
    : rows.some((row) => row.directCli !== false)
      ? "Direct access depends on the worker"
      : null;
  const first = rows[0];
  const same = rows.every((row) => row.push === first.push && row.createPr === first.createPr);
  const writes = !same
    ? `${rows.length} agents, access differs`
    : first.push === first.createPr
      ? `Push and pull request ${DECISION_WORDS[first.push] ?? first.push}`
      : `Push ${DECISION_WORDS[first.push] ?? first.push}, pull request ${DECISION_WORDS[first.createPr] ?? first.createPr}`;
  return warning ? `${warning}. ${writes}` : writes;
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** A run id taken from the page address, or null when it is not one. */
export function runIdParam(value: string | null | undefined): string | null {
  return value && UUID.test(value) ? value : null;
}

/** The run a follow-up says it continues, as the API keeps it with the run. */
export function continuedRunId(run: { input?: unknown }): string | null {
  const input = run.input as { continues?: unknown } | null | undefined;
  return typeof input?.continues === "string" ? runIdParam(input.continues) : null;
}

/** The first run that says it continues this one. */
export function runContinuing<T extends { id: string; input?: unknown; createdAt: string }>(
  id: string,
  others: readonly T[],
): T | null {
  return (
    others
      .filter((other) => continuedRunId(other) === id)
      .sort((a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt))[0] ?? null
  );
}

/**
 * The runs before and after this one in the same harness session. A follow-up resumes the
 * session of the run it continues, so two runs that share one belong together. This links
 * runs from before the API kept `input.continues`.
 */
export function sessionNeighbours<T extends { id: string; sessionRef?: string | null; createdAt: string }>(
  run: { id: string; sessionRef?: string | null; createdAt: string },
  others: readonly T[],
): { previous: T | null; next: T | null } {
  if (!run.sessionRef) return { previous: null, next: null };
  const same = others
    .filter((other) => other.id !== run.id && other.sessionRef === run.sessionRef)
    .sort((a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt));
  const at = Date.parse(run.createdAt);
  const earlier = same.filter((other) => Date.parse(other.createdAt) <= at);
  const later = same.filter((other) => Date.parse(other.createdAt) > at);
  return { previous: earlier.at(-1) ?? null, next: later[0] ?? null };
}

/** The text a person would read in a run's output, with the raw JSON as the fallback. */
export function renderOutput(value: unknown): string {
  if (typeof value === "string") return value;
  if (value === null || value === undefined) return "";
  if (typeof value !== "object") return String(value);

  // Prefer the field a person would read.
  const obj = value as Record<string, unknown>;
  for (const key of ["text", "output", "result", "message", "summary", "content", "answer", "response"]) {
    if (typeof obj[key] === "string" && (obj[key] as string).trim()) {
      return obj[key] as string;
    }
  }
  if (obj.output && typeof obj.output === "object") {
    const nested = renderOutput(obj.output);
    if (nested !== JSON.stringify(obj.output)) return nested;
  }
  if (Array.isArray(value)) {
    return value.map((item) => (typeof item === "string" ? item : renderOutput(item))).join("\n\n");
  }
  return JSON.stringify(value, null, 2);
}

/** What a harness adds to its answer about itself. */
const OUTPUT_BOOKKEEPING = ["sessionRef", "harness", "wallTimeMs"];

/** True when an output holds something to show: not null, not empty, not a blank answer. */
export function hasOutput(value: unknown): boolean {
  if (value === null || value === undefined) return false;
  if (typeof value === "string") return value.trim() !== "";
  if (Array.isArray(value)) return value.length > 0;
  if (typeof value === "object") {
    return Object.entries(value).some(
      ([key, item]) => !OUTPUT_BOOKKEEPING.includes(key) && (key !== "text" || hasOutput(item)),
    );
  }
  return true;
}

/**
 * Where a team run's result is read while the run has no output of its own (it is filled
 * in when the run ends): the last step that finished well and returned something.
 */
export function teamResultStep<T extends { status: string; output?: unknown; stepIndex: number }>(
  steps: readonly T[],
): T | null {
  const done = steps.filter(
    (step) => (step.status === "succeeded" || step.status === "completed") && hasOutput(step.output),
  );
  return done.length ? done[done.length - 1] : null;
}

/**
 * Who or what started a run: "ana@example.com", "Schedule", "ana@example.com with the API".
 * Undefined when it was not recorded.
 */
export function startedBy(run: { triggerSource?: string | null; requestedByEmail?: string | null }): string | undefined {
  const person = run.requestedByEmail?.trim();
  switch (run.triggerSource) {
    case "schedule":
      return "Schedule";
    case "webhook":
      return "Webhook";
    case "connector_event":
      return "Event from a connection";
    case "agent_event":
      return "Another agent";
    case "api":
      return person ? `${person} with the API` : "API";
    default:
      return person || undefined;
  }
}

/** What a run left open, for its header and its row in a list. */
export function actionMarkers(run: { actionNotDone?: boolean; actionUnknown?: boolean }, active: boolean): string[] {
  return [
    run.actionUnknown ? "An action is not confirmed" : null,
    run.actionNotDone && !active ? "An action was not done" : null,
  ].filter((marker): marker is string => marker !== null);
}

/** What became of an approved action that failed: "the write failed", "not confirmed". */
export function approvedButFailed(approval: { callOutcome?: string | null; requestedAction: unknown }): string | null {
  if (approval.callOutcome === "unknown") return "not confirmed";
  if (approval.callOutcome !== "not_applied") return null;
  const effect = (approval.requestedAction as { effect?: unknown } | null)?.effect;
  return effect === "read" ? "the read failed" : "the write failed";
}

/** "Create note: approved by ana@example.com". One line per answered request of a run. */
export function decisionLine(
  approval: { status: string; requestedAction: unknown; decidedByEmail?: string | null; callOutcome?: string | null },
  label: (capability: string) => string,
): string {
  const capability = (approval.requestedAction as { capability?: unknown } | null)?.capability;
  const action = typeof capability === "string" ? label(capability) : "Action";
  const who = approval.decidedByEmail ? ` by ${approval.decidedByEmail}` : "";
  const failed = approvedButFailed(approval);
  if (approval.status === "approved") return `${action}: approved${who}${failed ? `, ${failed}` : ""}`;
  if (approval.status === "rejected") return `${action}: rejected${who}`;
  return `${action}: ended without an answer`;
}
