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
  unverified: { label: "Not verified", tone: "warning" },
};

/** The code host a result is about, in the words its users know. */
export type CodeHostWords = { name: string; change: string };

const HOSTS: Record<string, CodeHostWords> = {
  github: { name: "GitHub", change: "pull request" },
  gitlab: { name: "GitLab", change: "merge request" },
};

/** Words for a code host. Version 1 results name none: they are GitHub's. */
export function codeHostWords(codeHost: unknown): CodeHostWords {
  return (typeof codeHost === "string" && HOSTS[codeHost]) || HOSTS.github;
}

/** The label of a result. "Checking …" names the code host that is being read. */
export function deliveryLabel(result: string | null | undefined, codeHost?: unknown): string {
  const view = deliveryView(result);
  if (!view) return "";
  return result === "pending" ? `Checking ${codeHostWords(codeHost).name}` : view.label;
}

export function deliveryView(result: string | null | undefined) {
  return result && result in RESULTS ? RESULTS[result as Delivery] : null;
}

const NEXT: Record<NextAction, (host: CodeHostWords) => string> = {
  none: () => "",
  wait: (host) => `ORBIT is still reading ${host.name}. Nothing to do yet.`,
  requeue: (host) => `Nothing reached ${host.name}. Requeue the item once the cause is fixed.`,
  inspect_remote: (host) =>
    `Something reached ${host.name}. Look at the branch and its ${host.change}s before starting this again.`,
  review_checks: () => "A required check failed on the pushed commit. Fix it before starting this again.",
  review_rejection: () => "A reviewer refused a required step. Decide whether this task should run again.",
  reconcile_writes: (host) =>
    `A write to ${host.name} has no confirmed result. Check the repository first; do not start this again until you know what was written.`,
};

/** `inspect_remote` for a result nobody can verify: ORBIT does not know what was written. */
const UNVERIFIED_NEXT = (host: CodeHostWords) =>
  `ORBIT cannot verify this on ${host.name} yet. Look at the issue, the branch and its ${host.change}s yourself before starting this again.`;

/** What the operator can safely do next, or an empty string when nothing is needed. */
export function nextStep(
  action: string | null | undefined,
  retry = false,
  codeHost?: unknown,
  result?: string | null,
): string {
  if (retry) return "Nothing was written, so ORBIT queued another attempt.";
  const host = codeHostWords(codeHost);
  if (result === "unverified" && action === "inspect_remote") return UNVERIFIED_NEXT(host);
  return action && action in NEXT ? NEXT[action as NextAction](host) : "";
}

const REQUIREMENTS: Record<string, (host: CodeHostWords) => string> = {
  execution: () => "Run finished",
  answer: () => "Final answer stored",
  no_task_writes: (host) => `No writes to ${host.name}`,
  write_accounting: () => "Every write confirmed",
  approved_revision: () => "Authorized commit",
  push: () => "Commit pushed",
  pull_request: (host) => `${host.change[0].toUpperCase()}${host.change.slice(1)} verified`,
  issue_link: () => "Closes the issue",
  guarantees: (host) => `Verification available on ${host.name}`,
};

export function requirementLabel(id: string, codeHost?: unknown): string {
  if (id.startsWith("check:")) return `Check ${id.slice(6)}`;
  return REQUIREMENTS[id]?.(codeHostWords(codeHost)) ?? id;
}

/** The code host a stored result names in its evidence, if it names one. */
export function resultCodeHost(delivery: { evidence?: unknown } | null | undefined): string | undefined {
  const evidence = delivery?.evidence;
  if (evidence && typeof evidence === "object" && "codeHost" in evidence) {
    const value = (evidence as { codeHost?: unknown }).codeHost;
    return typeof value === "string" ? value : undefined;
  }
  return undefined;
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
