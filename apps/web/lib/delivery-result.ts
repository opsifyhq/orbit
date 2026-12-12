import type { components } from "@orbit/api-client";

export type Delivery = components["schemas"]["Delivery"];
export type NextAction = components["schemas"]["NextAction"];
export type DeliveryResult = components["schemas"]["DeliveryResult"];
export type Requirement = components["schemas"]["Requirement"];

type Tone = "success" | "warning" | "destructive" | "secondary" | "info";

/** The delivery result in words. It is separate from how the run itself ended. */
const RESULTS: Record<Delivery, { label: string; tone: Tone }> = {
  completed: { label: "Delivered", tone: "success" },
  pending: { label: "Checking GitHub", tone: "info" },
  incomplete: { label: "Nothing delivered", tone: "secondary" },
  partial: { label: "Partly delivered", tone: "warning" },
  validation_failed: { label: "Checks failed", tone: "destructive" },
  rejected: { label: "Rejected by a reviewer", tone: "destructive" },
  cancelled: { label: "Cancelled", tone: "secondary" },
  uncertain: { label: "Write unconfirmed", tone: "warning" },
};

export function deliveryView(result: string | null | undefined) {
  return result && result in RESULTS ? RESULTS[result as Delivery] : null;
}

const NEXT: Record<NextAction, string> = {
  none: "",
  wait: "ORBIT is still reading GitHub. Nothing to do yet.",
  requeue: "Nothing reached GitHub. Requeue the item once the cause is fixed.",
  inspect_remote:
    "Something reached GitHub. Look at the branch and its pull requests before starting this again.",
  review_checks: "A required check failed on the pushed commit. Fix it before starting this again.",
  review_rejection: "A reviewer refused a required step. Decide whether this task should run again.",
  reconcile_writes:
    "A write to GitHub has no confirmed result. Check the repository first; do not start this again until you know what was written.",
};

/** What the operator can safely do next, or an empty string when nothing is needed. */
export function nextStep(action: string | null | undefined, retry = false): string {
  if (retry) return "Nothing was written, so ORBIT queued another attempt.";
  return action && action in NEXT ? NEXT[action as NextAction] : "";
}

const REQUIREMENTS: Record<string, string> = {
  execution: "Run finished",
  answer: "Final answer stored",
  no_task_writes: "No writes to GitHub",
  write_accounting: "Every write confirmed",
  approved_revision: "Authorized commit",
  push: "Commit pushed",
  pull_request: "Pull request verified",
  issue_link: "Closes the issue",
};

export function requirementLabel(id: string): string {
  if (id.startsWith("check:")) return `Check ${id.slice(6)}`;
  return REQUIREMENTS[id] ?? id;
}

const STATES: Record<Requirement["state"], { label: string; tone: Tone }> = {
  satisfied: { label: "Met", tone: "success" },
  failed: { label: "Not met", tone: "destructive" },
  missing: { label: "No proof", tone: "warning" },
  not_checked: { label: "Not checked", tone: "secondary" },
};

export function requirementState(state: string) {
  return STATES[state as Requirement["state"]] ?? { label: state, tone: "secondary" as Tone };
}

/** True when the run ended well but the delivery did not, the case a reader must not miss. */
export function ranButNotDelivered(runStatus: string, result: string | null | undefined): boolean {
  return runStatus === "succeeded" && !!result && result !== "completed" && result !== "pending";
}
