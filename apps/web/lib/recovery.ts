import type { components } from "@orbit/api-client";

export type RecoveryView = components["schemas"]["RecoveryView"];
export type RecoveryActionState = components["schemas"]["ActionState"];
type Action = RecoveryActionState["action"];

/** How a code host is named, and what it calls and how it numbers a change request. */
export type HostWords = { name: string; request: string; Request: string; mark: string };

const HOSTS: Record<string, HostWords> = {
  github: { name: "GitHub", request: "pull request", Request: "Pull request", mark: "#" },
  gitlab: { name: "GitLab", request: "merge request", Request: "Merge request", mark: "!" },
};
const UNKNOWN_HOST: HostWords = { name: "the code host", request: "change request", Request: "Change request", mark: "#" };

/** The words of the item's own code host. An item is never told about another one. */
export function hostWords(provider: string | null | undefined): HostWords {
  return (provider && HOSTS[provider]) || UNKNOWN_HOST;
}

/** Why the item is held, in one sentence. Unknown holds still read as a hold. */
export function holdText(hold: string | null | undefined, provider?: string | null): string | null {
  if (!hold) return null;
  const { name } = hostWords(provider);
  if (hold === "write_unconfirmed") {
    return `A write of the last attempt reached ${name} without a confirmed answer. Nothing starts until you decide what ${name} holds.`;
  }
  if (hold === "write_unrecorded") {
    return `A write to ${name} was approved for the last attempt, and its worker recorded nothing about it. ORBIT does not know what was written. Nothing starts; look at the repository yourself, then close the attempt.`;
  }
  if (hold === "operator_closed") {
    return `An operator closed the last attempt without a verification by ORBIT. Nothing starts for this item unless ${name} shows that nothing of the attempt is there.`;
  }
  return `The last attempt wrote to ${name} and did not complete. Nothing starts until you decide what ${name} holds.`;
}

/**
 * Whether the item is held after its run. The hold begins with the run's first write,
 * so a running item carries it too; that one needs no decision and keeps its own
 * actions (Cancel item).
 */
export function needsDecision(item: { recoveryHold?: string | null; status: string }): boolean {
  return Boolean(item.recoveryHold) && item.status !== "running";
}

/** The short line a queue row shows for a held item. */
export function holdLine(item: { recoveryHold?: string | null; status: string }, provider?: string | null): string | null {
  if (!needsDecision(item)) return null;
  const { name } = hostWords(provider);
  if (item.recoveryHold === "operator_closed") return "Cannot start: an operator closed the last attempt without a verification.";
  if (item.recoveryHold === "write_unrecorded") {
    return `Cannot start: a write to ${name} was approved and its worker recorded nothing about it.`;
  }
  return `Cannot start: the last attempt wrote to ${name} and needs your decision.`;
}

/** What the queue row's button to the recovery view says. A closed attempt waits for nobody. */
export function holdButton(item: { recoveryHold?: string | null }): string {
  return item.recoveryHold === "operator_closed" ? "Closure" : "Recover";
}

export function actionLabel(action: Action, provider?: string | null): string {
  const { name, request } = hostWords(provider);
  const labels: Record<Action, string> = {
    refresh: `Read ${name} again`,
    sync: "Update issue",
    reconcile: `Accept the ${request}`,
    resolve_absence: "Confirm nothing exists",
    close: "Close the attempt",
    run: "Run now",
    retry: "Retry",
    requeue: "Requeue",
  };
  return labels[action] ?? action;
}

/** Resolutions are recorded with the operator's reason. */
export function needsReason(action: Action): boolean {
  return action === "reconcile" || action === "resolve_absence" || action === "close";
}

/** What the button that records a resolution says: ORBIT reads first, and says so. */
export function confirmLabel(action: Action, provider?: string | null): string {
  return action === "close" ? "Record the closure" : `Read ${hostWords(provider).name} and record`;
}

/** An example reason, so the field shows what is worth writing down. */
export function reasonExample(action: Action, provider?: string | null): string {
  const { name, Request } = hostWords(provider);
  if (action === "reconcile") return `${Request} 12 holds the reviewed change`;
  if (action === "close") return `${Request} 12 was reviewed and merged by hand`;
  return `The push never reached ${name}`;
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

/** How the branch on the code host compares with the commit the attempt pushed. */
export function branchState(
  view: Pick<RecoveryView, "expectedSha" | "observedSha" | "checkedAt" | "branch" | "provider" | "verification">,
): string | null {
  if (!view.branch || !view.checkedAt) return null;
  // A read that failed says nothing about the branch. It is never shown as absent.
  if (!view.observedSha && view.verification === "unreadable") return "Not known: the last read failed";
  if (!view.observedSha) return `Not on ${hostWords(view.provider).name} at the last read`;
  if (!view.expectedSha) return shortSha(view.observedSha);
  return view.observedSha === view.expectedSha
    ? `${shortSha(view.observedSha)}, the commit this attempt pushed`
    : `${shortSha(view.observedSha)}, not the commit this attempt pushed`;
}

/** What the list of change requests says when it is empty. A failed read is not "none". */
export function noRequests(view: Pick<RecoveryView, "checkedAt" | "branch" | "verification">): string {
  if (!view.checkedAt || !view.branch) return "Not read.";
  return view.verification === "unreadable" ? "Not known: the last read failed." : "None at the last read.";
}

export function writeLabel(capability: string): string {
  if (capability === "repo.push") return "Push";
  if (capability === "pulls.create") return "Pull request creation";
  if (capability === "merge_requests.create") return "Merge request creation";
  return capability;
}

export function resolutionLabel(kind: string | null | undefined, provider?: string | null): string | null {
  if (kind === "reconciled") return `${hostWords(provider).Request} accepted`;
  if (kind === "absence") return "Confirmed absent";
  if (kind === "closed") return "Closed by an operator, not verified";
  return kind ?? null;
}

export function readWords(status: string | null | undefined, provider?: string | null): string | null {
  if (!status) return null;
  const { name, request, Request } = hostWords(provider);
  const words: Record<string, string> = {
    verified: `The ${request} matches this attempt`,
    missing: `No matching ${request}`,
    ambiguous: "More than one candidate",
    mismatched: `A ${request} exists but does not match`,
    stale: `The ${request} moved after the checks`,
    unreadable: `${name === "the code host" ? "The code host" : name} could not be read`,
    unsupported: "This cannot be compared",
    not_compared: `No ${request} was compared`,
  };
  void Request;
  return words[status] ?? status;
}

/** An earlier closure that a verified absence replaced. It stays on record. */
export function earlierClosure(resolution: RecoveryView["resolution"]): { reason: string; at: string | null } | null {
  const closed = (resolution?.outcome as { closed?: { reason?: unknown; at?: unknown } } | undefined)?.closed;
  if (!closed || typeof closed.reason !== "string") return null;
  return { reason: closed.reason, at: typeof closed.at === "string" ? closed.at : null };
}
