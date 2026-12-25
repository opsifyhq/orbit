import type { components } from "@orbit/api-client";

export type ProviderReadiness = components["schemas"]["ProviderReadiness"];
export type WorkerReadiness = components["schemas"]["WorkerReadiness"];
export type IsolationFinding = components["schemas"]["IsolationFinding"];

type Tone = "success" | "warning" | "destructive" | "secondary" | "info";

export function codeHostName(host: string | null | undefined): string {
  return host === "gitlab" ? "GitLab" : host === "github" ? "GitHub" : "the code host";
}

/** What a guarantee means, in a few words. An unknown name is shown as it is. */
const GUARANTEES: Record<string, string> = {
  frozen_policy: "an expected result fixed before the run",
  source_pagination: "a complete scan of the source",
  claim_recovery: "a confirmed claim before work starts",
  check_receipts: "check results from the worker",
  exact_review: "review of the exact change",
  write_receipts: "a record of every write",
  remote_verification: "reading the result back from the code host",
  authoritative_issue_links: "the code host's own link to the issue",
  issue_sync: "resumable updates of the issue",
  write_recovery: "holding work after an unfinished write",
  stable_identity: "the repository's stable identity",
  broker_only_writes: "no code-host credential within the agent's reach",
};

export function guaranteeLabel(name: string): string {
  return GUARANTEES[name] ?? name.replaceAll("_", " ");
}

function list(items: string[]): string {
  if (items.length <= 1) return items[0] ?? "";
  return `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`;
}

/**
 * The one line that sums a team's readiness up. "Ready" is kept for work that can
 * start and end as verified; work that starts and cannot be verified says so.
 */
export function readinessState(view: ProviderReadiness): { label: string; tone: Tone; summary: string } {
  const host = codeHostName(view.codeHost);
  if (!view.ready) {
    const blocking = view.problems.filter((problem) => problem.blocking).length;
    return {
      label: "Setup needed",
      tone: "warning",
      summary: `${blocking === 1 ? "One thing keeps" : `${blocking} things keep`} ${host} work from starting.`,
    };
  }
  // Someone who may not see the connection gets no answer about it: not "Ready".
  if (view.problems.some((problem) => problem.code === "connection_hidden")) {
    return {
      label: "Partly checked",
      tone: "secondary",
      summary: `You may not see this team's ${host} connection, so its instance and access were not checked.`,
    };
  }
  if (!view.profile) {
    return {
      label: "Not verified",
      tone: "secondary",
      summary: "Work starts on any worker. Without a completion policy its result is not verified.",
    };
  }
  if (!view.verifiable) {
    return {
      label: "Starts, not verified",
      tone: "info",
      summary: `Work starts with no ${host} credential in the agent's reach. Its result stays below verified in this ORBIT version.`,
    };
  }
  return {
    label: "Ready",
    tone: "success",
    summary: `Work starts with no ${host} credential in the agent's reach, and its result can be verified.`,
  };
}

/**
 * A problem in the words of the page. The API names guarantees by their identifiers;
 * here the rows of the same card carry that detail.
 */
export function problemText(
  problem: { code: string; message: string; blocking?: boolean },
  view: ProviderReadiness,
): string {
  const host = codeHostName(view.codeHost);
  // The page lists the workers only for a team with a completion policy.
  if (
    problem.code === "no_worker" &&
    problem.blocking &&
    view.profile &&
    view.workers.some((worker) => worker.live)
  ) {
    return "No online worker may take this work. It waits until one can. Each worker below says what to change.";
  }
  if (problem.code === "adapter_guarantees") {
    const owed = view.missingGuarantees.filter((missing) => missing.owedBy === "adapter").length;
    return `This ORBIT version does not yet provide ${owed === 1 ? "one thing" : `${owed} things`} a verified ${host} result needs. Runs start, are policed and recorded, and their result stays below verified.`;
  }
  return problem.message;
}

export function profileLabel(profile: string | null | undefined): { label: string; detail: string } | null {
  if (profile === "issue_read")
    return { label: "Issue read", detail: "The agent is offered reads only. No push, comment or change request." };
  if (profile === "supervised_change")
    return {
      label: "Supervised change",
      detail: "Writes go through the broker, where policy and approvals apply and each one is recorded.",
    };
  return null;
}

const PERMISSION: Record<string, { label: string; tone: Tone }> = {
  sufficient: { label: "Sufficient", tone: "success" },
  insufficient: { label: "Too little", tone: "destructive" },
  refused: { label: "Refused", tone: "destructive" },
  unreadable: { label: "Unreachable", tone: "warning" },
  unknown: { label: "Unknown", tone: "warning" },
  not_checked: { label: "Not checked", tone: "secondary" },
};

export function permissionView(status: string): { label: string; tone: Tone } {
  return PERMISSION[status] ?? PERMISSION.unknown;
}

const DECISIONS: Record<string, { label: string; tone: Tone }> = {
  allow: { label: "Allowed", tone: "success" },
  require_approval: { label: "Needs approval", tone: "warning" },
  deny: { label: "Denied", tone: "secondary" },
};

export function decisionView(decision: string): { label: string; tone: Tone } {
  return DECISIONS[decision] ?? { label: decision, tone: "secondary" };
}

const FINDINGS: Record<string, string> = {
  environment: "a token in the worker's environment",
  netrc: "a netrc file",
  git_credentials: "stored Git credentials",
  ssh_key: "an SSH key",
  gh_login: "a GitHub CLI login",
  glab_login: "a GitLab CLI login",
  os_keychain: "an operating system keychain",
};

/** A worker that keeps harness instances reports that as a finding of its own kind. */
const INSTANCES = "harness_instances";

export const INSTANCES_REASON =
  "It keeps long-running harness instances, which are not given a run's Git settings. Use a worker without ORBIT_WORKER_INSTANCES for this work.";

/** The findings that are a credential in reach. */
export function credentialFindings(findings: IsolationFinding[]): IsolationFinding[] {
  return findings.filter((finding) => finding.kind !== INSTANCES);
}

export function keepsInstances(findings: IsolationFinding[]): boolean {
  return findings.some((finding) => finding.kind === INSTANCES);
}

/** One finding, as "an SSH key (~/.ssh/id_ed25519)". */
export function findingLabel(finding: IsolationFinding): string {
  return `${FINDINGS[finding.kind] ?? finding.kind} (${finding.location})`;
}

/** Why a worker may not take the work, and what to change. Empty when it may. */
export function workerReason(worker: WorkerReadiness, host: string | null | undefined): string {
  if (worker.eligible) return "";
  const name = codeHostName(host);
  const reasons: string[] = [];
  if (!worker.live) reasons.push("It is offline.");
  if (worker.notServed) reasons.push(`It ${worker.notServed}.`);
  if (worker.profileHandsOutToken) {
    reasons.push(
      `Its setup gives the agent a ${name} token. Turn that off in the setup, or use another worker for this work.`,
    );
  } else if (worker.isolation.length) {
    const found = credentialFindings(worker.isolation);
    if (found.length) {
      reasons.push(
        `It found ${list(found.map(findingLabel))} where the agent can read it. Run the worker in a home directory without it.`,
      );
    }
    if (keepsInstances(worker.isolation)) reasons.push(INSTANCES_REASON);
  } else if (worker.missingGuarantees.length && worker.declaration === "older") {
    reasons.push(OLDER_WORKER_REASON);
  } else if (worker.missingGuarantees.length && worker.declaration === "newer") {
    reasons.push(NEWER_WORKER_REASON);
  } else if (worker.missingGuarantees.length) {
    // Without a setup the cause may be in one that this person may not see.
    const advice = worker.profile
      ? "Upgrade the worker."
      : "Upgrade the worker, or ask the person who manages its setup.";
    reasons.push(
      worker.missingGuarantees.length >= 4
        ? `It declares none of what this work needs. ${advice}`
        : `It does not declare ${list(worker.missingGuarantees.map(guaranteeLabel))}. ${advice}`,
    );
  }
  if (worker.missingTools.length) {
    reasons.push(`It lacks ${list(worker.missingTools)}, which a required check starts.`);
  }
  return reasons.join(" ");
}

type DeclaringWorker = { live: boolean; guarantees?: unknown };

/**
 * The declaration version this ORBIT credits: `WORKER_GUARANTEES_VERSION` in
 * `orbit-domain`. Version 2 added the keychain test (#703). Only this version counts.
 */
export const WORKER_GUARANTEES_VERSION = 2;

const OLDER_WORKER_REASON =
  "It was built before this ORBIT version and has not run its isolation tests, so what it declares does not count. Replace it with a worker of this version. Work under a completion policy waits until then.";
const NEWER_WORKER_REASON =
  "It is newer than this API, which cannot read what it declares. Upgrade the API first, then the workers.";

function declarationVersion(worker: DeclaringWorker): number | null {
  const version = (worker.guarantees as { version?: unknown } | null | undefined)?.version;
  return typeof version === "number" ? version : null;
}

function declares(worker: DeclaringWorker, host: string, guarantee: string): boolean {
  const declared = worker.guarantees as { version?: unknown; codeHosts?: Record<string, unknown> } | null | undefined;
  const names = declared?.version === WORKER_GUARANTEES_VERSION ? declared.codeHosts?.[host] : undefined;
  return Array.isArray(names) && names.includes(guarantee);
}

/** The code hosts a worker declared it keeps credentials away from the agent for. */
export function brokerOnlyHosts(worker: DeclaringWorker): string[] {
  return ["github", "gitlab"].filter((host) => declares(worker, host, "broker_only_writes"));
}

const STORES_EVIDENCE = "worker:stores-evidence";

/** Whether a worker says it can store the artifact a run's work contract requires (#740). */
function storesEvidence(worker: DeclaringWorker): boolean {
  const declared = worker.guarantees as { version?: unknown; serves?: unknown } | null | undefined;
  return (
    declared?.version === WORKER_GUARANTEES_VERSION &&
    Array.isArray(declared.serves) &&
    declared.serves.includes("stores-evidence")
  );
}

/**
 * For a queued run that asks something of a worker, under a completion policy or for
 * the evidence of its work contract: what it asks and whether a live worker declares
 * it. Null when the run asks nothing. A worker's profile can still rule it out; the
 * team's readiness shows that.
 */
export function guaranteeWait(
  required: string[] | null | undefined,
  workers: DeclaringWorker[],
): { need: string; waiting: string | null } | null {
  const evidence = (required ?? []).includes(STORES_EVIDENCE);
  const entries = (required ?? [])
    .filter((entry) => entry !== STORES_EVIDENCE)
    .map((entry) => entry.split(":"))
    .filter((parts): parts is [string, string] => parts.length === 2)
    // What the control plane owes itself (a run from a work contract) is not a
    // worker's to declare, so no worker is waited for on its account.
    .filter(([owner]) => owner !== "control-plane");
  if (!entries.length && !evidence) return null;
  const host = entries.length ? codeHostName(entries[0][0]) : null;
  const need = [
    host
      ? `It runs under a completion policy, so only a worker that keeps ${host} credentials out of the agent's reach may take it.`
      : null,
    evidence ? "Its work contract requires a stored artifact, so only a worker that can store one may take it." : null,
  ]
    .filter(Boolean)
    .join(" ");
  const live = workers.filter((worker) => worker.live);
  if (!live.length) return { need, waiting: null };
  const covering = live.filter(
    (worker) =>
      (!evidence || storesEvidence(worker)) &&
      entries.every(([code, guarantee]) => declares(worker, code, guarantee)),
  );
  if (covering.length) return { need, waiting: null };
  // During an upgrade: workers are online, and all that declare anything are of
  // another version. Say which side to upgrade instead of the general hint.
  const versions = live.map(declarationVersion).filter((version): version is number => version !== null);
  if (versions.length && versions.every((version) => version < WORKER_GUARANTEES_VERSION)) {
    return {
      need,
      waiting:
        "The online workers were built before this ORBIT version, so what they declare does not count. This run waits until a worker of this version is online. Replace the workers.",
    };
  }
  if (versions.length && versions.every((version) => version > WORKER_GUARANTEES_VERSION)) {
    return { need, waiting: "The online workers are newer than this API. Upgrade the API first; this run waits until then." };
  }
  if (evidence && !live.some(storesEvidence)) {
    return {
      need,
      waiting:
        "No online worker can. This run waits until a worker of this ORBIT version is online. Replace the workers.",
    };
  }
  return {
    need,
    waiting: `No online worker declares that. A worker declares it when it is current and finds no ${host} token, stored login or SSH key in its home directory. The team's page shows each worker under Readiness.`,
  };
}
