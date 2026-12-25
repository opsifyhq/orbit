"use client";

import type { components } from "@orbit/api-client";
import { request } from "./http";
import { type NewItemAccess, withNewItemAccess } from "./resource-save";
import type { Workflow } from "./workflow";
import type {
  AgentTeam,
  TeamRun,
  TeamRunDetail,
  TeamRepository,
  WorkSource,
} from "./types";

/** A model override on the team or on one step (provider and model names). */
export type TeamModel = { provider?: string | null; model?: string | null; management?: string | null };

export type TeamStepInput = { agentId: string; model?: TeamModel | null };

/** Team triggers are schedules; webhook/event delivery is a later slice. */
export type TeamTrigger = { type: "schedule"; cron: string; timezone?: string; task?: string };

/** Optional explicit team-wide autonomy; `follow_primary` is the server default. */
export type TeamAutonomy = {
  mode: "follow_primary" | "fixed";
  level?: number | null;
  approvalMode?: "auto" | "always" | "writes" | null;
  /** Server-recorded elevations (read-only; recomputed on every save). */
  elevations?: { agentId: string; baseline: { level: number; approvalMode?: "auto" | "always" | "writes" } }[];
};

export function listAgentTeams(): Promise<AgentTeam[]> {
  return request<{ items: AgentTeam[] }>("/api/v1/agent-teams?limit=500").then(
    (page) => page.items,
  );
}

export function getAgentTeam(teamId: string): Promise<AgentTeam> {
  return request<AgentTeam>(`/api/v1/agent-teams/${teamId}`);
}

/**
 * Create/update body. On update, fields left out keep their stored value and `null`
 * clears an optional field, so a cleared form field must be sent as `null`.
 */
export type TeamInput = {
  name: string;
  description: string;
  mode: "pipeline" | "native" | "workflow";
  /** The graph, for mode "workflow". `steps` is then derived by the API. */
  workflow?: Workflow | null;
  instructions: string;
  repository?: string | null;
  branch?: string | null;
  workSource?: WorkSource | null;
  repositories?: TeamRepository[];
  workerProfileId?: string | null;
  autoLaunch?: boolean;
  skills: string[];
  model?: TeamModel | null;
  harness?: string | null;
  connectionIds: string[];
  /** Native teams only: give helper agents their own connector bindings. */
  nativeSubagentConnections?: boolean;
  envMappingIds: string[];
  triggers: TeamTrigger[];
  timeoutSeconds?: number | null;
  autonomy?: TeamAutonomy | null;
  steps: TeamStepInput[];
  /**
   * Update only: the team's `updatedAt` as loaded. The API refuses the save with 409 when
   * someone else changed the team since.
   */
  expectedUpdatedAt?: string;
};

export function createAgentTeam(input: TeamInput, access?: NewItemAccess): Promise<AgentTeam> {
  return request<AgentTeam>(withNewItemAccess("/api/v1/agent-teams", access), {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function updateAgentTeam(
  teamId: string,
  input: TeamInput,
): Promise<AgentTeam> {
  return request<AgentTeam>(`/api/v1/agent-teams/${teamId}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  });
}

export function deleteAgentTeam(teamId: string): Promise<void> {
  return request<void>(`/api/v1/agent-teams/${teamId}`, { method: "DELETE" });
}

/**
 * Start a run. Pass the same `idempotencyKey` for a retry or a double click of one attempt:
 * the API then returns the run the first request created instead of starting a second.
 */
export function startTeamRun(
  teamId: string,
  task: string,
  repository?: string,
  autoApprove = false,
  harness?: string,
  idempotencyKey?: string,
): Promise<TeamRunDetail> {
  return request<TeamRunDetail>(`/api/v1/agent-teams/${teamId}/runs`, {
    method: "POST",
    headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
    body: JSON.stringify({
      task,
      payload: repository?.trim() ? { repository: repository.trim() } : {},
      autoApprove,
      harness: harness || undefined,
    }),
  });
}

/** The generated schema types `input` as `unknown`; the web view uses the stricter local shape. */
export type TeamRunPage = { items: TeamRun[]; nextCursor?: string | null; total: number };

export function listTeamRuns(
  options: { archived?: boolean; teamId?: string; limit?: number; cursor?: string; q?: string } = {},
): Promise<TeamRunPage> {
  const params = new URLSearchParams();
  if (options.archived !== undefined) params.set("archived", String(options.archived));
  if (options.teamId) params.set("teamId", options.teamId);
  if (options.limit) params.set("limit", String(options.limit));
  if (options.cursor) params.set("cursor", options.cursor);
  if (options.q) params.set("q", options.q);
  const query = params.toString();
  return request<TeamRunPage>(`/api/v1/team-runs${query ? `?${query}` : ""}`);
}

/** The most run ids one request may name. */
const RUN_IDS_PER_REQUEST = 100;

/** The named runs, without what makes a run large (its definition and output). */
export async function listTeamRunsById(ids: readonly string[]): Promise<TeamRun[]> {
  const requests = [];
  for (let start = 0; start < ids.length; start += RUN_IDS_PER_REQUEST) {
    const named = ids.slice(start, start + RUN_IDS_PER_REQUEST).join(",");
    requests.push(request<TeamRunPage>(`/api/v1/team-runs?ids=${named}&details=false`));
  }
  return (await Promise.all(requests)).flatMap((page) => page.items);
}

export function getTeamRun(runId: string): Promise<TeamRunDetail> {
  return request<TeamRunDetail>(`/api/v1/team-runs/${runId}`);
}

/**
 * Start a fresh run from a terminal team run's input and definition snapshot. The same
 * `idempotencyKey` returns the run the first request created.
 */
export function rerunTeamRun(runId: string, idempotencyKey: string): Promise<TeamRunDetail> {
  return request<TeamRunDetail>(`/api/v1/team-runs/${runId}/rerun`, {
    method: "POST",
    headers: { "idempotency-key": idempotencyKey },
  });
}

/** Stop a running team run and the step executions still live in it. */
export function cancelTeamRun(runId: string): Promise<TeamRunDetail> {
  return request<TeamRunDetail>(`/api/v1/team-runs/${runId}/cancel`, { method: "POST", body: "{}" });
}

/**
 * Decide a workflow step that needs attention: choose the outcome it did not report,
 * or run it again. Both are recorded in the audit log with the caller.
 */
export function chooseStepOutcome(runId: string, stepId: string, outcome: string): Promise<TeamRunDetail> {
  return request<TeamRunDetail>(`/api/v1/team-runs/${runId}/steps/${stepId}/outcome`, {
    method: "POST",
    body: JSON.stringify({ outcome }),
  });
}

export function retryTeamStep(runId: string, stepId: string): Promise<TeamRunDetail> {
  return request<TeamRunDetail>(`/api/v1/team-runs/${runId}/steps/${stepId}/retry`, { method: "POST", body: "{}" });
}

export type IssueSync = components["schemas"]["IssueSync"];

/**
 * What stands between a team's GitHub or GitLab work source and work that can start:
 * the instance, what the credential may do there, the checks and the workers. Reads
 * the code host once and changes nothing.
 */
export function getReadiness(teamId: string): Promise<components["schemas"]["ProviderReadiness"]> {
  return request<components["schemas"]["ProviderReadiness"]>(`/api/v1/agent-teams/${teamId}/readiness`);
}

/** Whether the run's source issue shows its outcome, one entry per operation. */
export function getIssueSync(runId: string): Promise<IssueSync[]> {
  return request<IssueSync[]>(`/api/v1/team-runs/${runId}/issue-sync`);
}

/** Write the outstanding comment and labels now. Starts no run and writes nothing else. */
export function retryIssueSync(runId: string): Promise<IssueSync[]> {
  return request<IssueSync[]>(`/api/v1/team-runs/${runId}/issue-sync/retry`, { method: "POST", body: "{}" });
}

export type QueueRecovery = components["schemas"]["RecoveryView"];

/** What ORBIT recorded about an item's last attempt and what GitHub held at the last read. */
export function getQueueRecovery(teamId: string, itemId: string): Promise<QueueRecovery> {
  return request<QueueRecovery>(`/api/v1/agent-teams/${teamId}/queue/${itemId}/recovery`);
}

/** Read GitHub again. Writes nothing and changes neither the item nor its result. */
export function refreshQueueRecovery(teamId: string, itemId: string): Promise<QueueRecovery> {
  return request<QueueRecovery>(`/api/v1/agent-teams/${teamId}/queue/${itemId}/recovery/refresh`, {
    method: "POST",
    body: "{}",
  });
}

/** Record a resolution. GitHub is read inside the call; no run starts. */
export function resolveQueueRecovery(
  teamId: string,
  itemId: string,
  kind: "reconciled" | "absence" | "closed",
  reason: string,
): Promise<QueueRecovery> {
  return request<QueueRecovery>(`/api/v1/agent-teams/${teamId}/queue/${itemId}/recovery/resolve`, {
    method: "POST",
    body: JSON.stringify({ kind, reason }),
  });
}

export type TeamQueueItem = components["schemas"]["TeamQueueItem"];

export function listTeamQueue(teamId: string): Promise<TeamQueueItem[]> {
  return request<{ items: TeamQueueItem[] }>(`/api/v1/agent-teams/${teamId}/queue?limit=500`).then(
    (page) => page.items,
  );
}

/** A queue item as `enqueue` returns it: `created` is false when its key was already queued. */
export type EnqueuedItem = components["schemas"]["EnqueuedItem"];

export function enqueueTeamItems(
  teamId: string,
  items: Array<{ externalKey: string; repository?: string; payload?: Record<string, unknown> }>,
): Promise<EnqueuedItem[]> {
  return request<EnqueuedItem[]>(`/api/v1/agent-teams/${teamId}/queue`, {
    method: "POST",
    body: JSON.stringify({ items }),
  });
}

export function runTeamQueueItem(
  teamId: string,
  itemId: string,
): Promise<TeamRunDetail> {
  return request<TeamRunDetail>(
    `/api/v1/agent-teams/${teamId}/queue/${itemId}/run`,
    { method: "POST", body: "{}" },
  );
}

export function retryTeamQueueItem(
  teamId: string,
  itemId: string,
): Promise<TeamQueueItem> {
  return request<TeamQueueItem>(
    `/api/v1/agent-teams/${teamId}/queue/${itemId}/retry`,
    { method: "POST", body: "{}" },
  );
}

export function requeueTeamQueueItem(
  teamId: string,
  itemId: string,
): Promise<TeamQueueItem> {
  return request<TeamQueueItem>(
    `/api/v1/agent-teams/${teamId}/queue/${itemId}/requeue`,
    { method: "POST", body: "{}" },
  );
}

/** Decide a source claim that is not confirmed: check it again, or vouch for it. */
export function resolveTeamQueueClaim(
  teamId: string,
  itemId: string,
  action: "recheck" | "confirm",
): Promise<TeamQueueItem> {
  return request<TeamQueueItem>(
    `/api/v1/agent-teams/${teamId}/queue/${itemId}/claim`,
    { method: "POST", body: JSON.stringify({ action }) },
  );
}

/** A pending item whose claim at the work source is not confirmed cannot start. */
export function claimUnconfirmed(item: TeamQueueItem): boolean {
  return (
    item.status === "pending" &&
    (item.claimState === "claiming" || item.claimState === "ambiguous")
  );
}

export function cancelTeamQueueItem(
  teamId: string,
  itemId: string,
): Promise<TeamQueueItem> {
  return request<TeamQueueItem>(
    `/api/v1/agent-teams/${teamId}/queue/${itemId}/cancel`,
    { method: "POST", body: "{}" },
  );
}
