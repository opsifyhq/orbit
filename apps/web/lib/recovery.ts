import type { components } from "@orbit/api-client";

export type RecoveryView = components["schemas"]["RecoveryView"];
export type RecoveryActionState = components["schemas"]["ActionState"];
type Action = RecoveryActionState["action"];

/** Why the item is held, in one sentence. Unknown holds still read as a hold. */
export function holdText(hold: string | null | undefined): string | null {
  if (!hold) return null;
  if (hold === "write_unconfirmed") {
    return "A write of the last attempt reached GitHub without a confirmed answer. Nothing starts until you decide what GitHub holds.";
  }
  return "The last attempt wrote to GitHub and did not complete. Nothing starts until you decide what GitHub holds.";
}

/**
 * Whether the item waits for an operator. The hold begins with the run's first write,
 * so a running item carries it too; that one needs no decision and keeps its own
 * actions (Cancel item).
 */
export function needsDecision(item: { recoveryHold?: string | null; status: string }): boolean {
  return Boolean(item.recoveryHold) && item.status !== "running";
}

/** The short line a queue row shows for a held item. */
export function holdLine(item: { recoveryHold?: string | null; status: string }): string | null {
  return needsDecision(item) ? "Cannot start: the last attempt wrote to GitHub and needs your decision." : null;
}

const LABELS: Record<Action, string> = {
  refresh: "Read GitHub again",
  sync: "Update issue",
  reconcile: "Accept the pull request",
  resolve_absence: "Confirm nothing exists",
  run: "Run now",
  retry: "Retry",
  requeue: "Requeue",
};

export function actionLabel(action: Action): string {
  return LABELS[action] ?? action;
}

/** Resolutions are recorded with the operator's reason. */
export function needsReason(action: Action): boolean {
  return action === "reconcile" || action === "resolve_absence";
}

/** Actions the view offers as buttons, in the server's order. Reading again has its own place. */
export function offered(view: Pick<RecoveryView, "actions">): RecoveryActionState[] {
  return view.actions.filter((action) => action.allowed && action.action !== "refresh");
}

/** Actions that do not apply now, each with the server's reason. */
export function unavailable(view: Pick<RecoveryView, "actions">): RecoveryActionState[] {
  return view.actions.filter((action) => !action.allowed && action.action !== "refresh");
}

export function canRefresh(view: Pick<RecoveryView, "actions">): RecoveryActionState | undefined {
  return view.actions.find((action) => action.action === "refresh");
}

export function shortSha(sha: string | null | undefined): string {
  return sha ? sha.slice(0, 12) : "";
}

/** How the branch on GitHub compares with the commit the attempt pushed. */
export function branchState(view: Pick<RecoveryView, "expectedSha" | "observedSha" | "checkedAt" | "branch">): string | null {
  if (!view.branch || !view.checkedAt) return null;
  if (!view.observedSha) return "Not on GitHub at the last read";
  if (!view.expectedSha) return shortSha(view.observedSha);
  return view.observedSha === view.expectedSha
    ? `${shortSha(view.observedSha)}, the commit this attempt pushed`
    : `${shortSha(view.observedSha)}, not the commit this attempt pushed`;
}

export function writeLabel(capability: string): string {
  if (capability === "repo.push") return "Push";
  if (capability === "pulls.create") return "Pull request creation";
  return capability;
}

export function resolutionLabel(kind: string | null | undefined): string | null {
  if (kind === "reconciled") return "Pull request accepted";
  if (kind === "absence") return "Confirmed absent";
  return kind ?? null;
}

const READ_WORDS: Record<string, string> = {
  verified: "The pull request matches this attempt",
  missing: "No matching pull request",
  ambiguous: "More than one candidate",
  mismatched: "A pull request exists but does not match",
  stale: "The pull request moved after the checks",
  unreadable: "GitHub could not be read",
  unsupported: "This cannot be compared",
};

export function readWords(status: string | null | undefined): string | null {
  return status ? (READ_WORDS[status] ?? status) : null;
}
