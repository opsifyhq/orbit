import type { components } from "@orbit/api-client";

export type IssueSync = components["schemas"]["IssueSync"];
export type SyncState = components["schemas"]["SyncState"];

type Tone = "success" | "warning" | "destructive" | "secondary" | "info";

/** Whether the source issue shows the run's outcome. Separate from delivery. */
const STATES: Record<SyncState, { label: string; tone: Tone }> = {
  synchronized: { label: "Up to date", tone: "success" },
  pending: { label: "Updating", tone: "info" },
  failed: { label: "Not updated", tone: "destructive" },
  needs_review: { label: "Check the issue", tone: "warning" },
};

export function syncView(state: string | null | undefined) {
  return state && state in STATES ? STATES[state as SyncState] : null;
}

/** The queue shows the issue's state only while it still needs something. */
export function queueSyncBadge(state: string | null | undefined) {
  const view = syncView(state);
  if (!view || state === "synchronized") return null;
  const label = { pending: "Updating issue", failed: "Issue not updated", needs_review: "Check the issue" }[
    state as Exclude<SyncState, "synchronized">
  ];
  return { label, tone: view.tone };
}

export function operationLabel(operation: string): string {
  return operation === "comment" ? "Completion comment" : operation === "labels" ? "Labels" : operation;
}

/** What happened and what happens next for one operation, in one sentence or two. */
export function syncDetail(sync: IssueSync, relative: (at: string) => string): string {
  const reason = sync.reason ?? "";
  switch (sync.state) {
    case "synchronized":
      return reason;
    case "pending":
      return [reason, sync.nextAttemptAt ? `ORBIT tries again ${relative(sync.nextAttemptAt)}.` : ""]
        .filter(Boolean)
        .join(" ");
    case "failed":
      return [reason, `ORBIT stopped after ${attempts(sync.attempts)}. Nothing was written.`].filter(Boolean).join(" ");
    case "needs_review":
      // Held for what the issue shows: the reason says what to do, and no write is
      // in doubt, so the sentence about an unconfirmed write would mislead.
      if (sync.hold) return reason;
      return [
        reason,
        sync.operation === "comment"
          ? "The comment may or may not be on the issue. A retry looks for it first and does not post it twice."
          : "The labels may be partly changed. A retry reads the issue first and changes only ORBIT's own labels.",
      ]
        .filter(Boolean)
        .join(" ");
    default:
      return reason;
  }
}

function attempts(count: number): string {
  return count === 1 ? "one attempt" : `${count} attempts`;
}

/** True when an operator's retry has something to do. */
export function hasOutstanding(operations: IssueSync[]): boolean {
  return operations.some((operation) => operation.state !== "synchronized");
}

/**
 * True while an empty list may still fill: the delivery result is final, and the run
 * ended less than two minutes ago. Runs without a source issue stay empty for good.
 */
export function expectsPlan(
  operations: number,
  delivery: string | null | undefined,
  finishedAt: string | null | undefined,
  now: number,
): boolean {
  if (operations > 0 || !delivery || delivery === "pending" || !finishedAt) return false;
  const age = now - new Date(finishedAt).getTime();
  return Number.isFinite(age) && age < 120_000;
}
