import type { AuditLogPage, AuditLogRecord } from "./types";

/** Entries per audit log page in the web app. */
export const AUDIT_PAGE_SIZE = 25;

/**
 * Action families the audit log can be filtered by. The value is the part of the action
 * before the first dot (`agent.deleted` → `agent`); the API matches it exactly.
 */
export const AUDIT_AREAS: ReadonlyArray<{ value: string; label: string }> = [
  { value: "agent", label: "Agents" },
  { value: "agent_memory", label: "Agent memory" },
  { value: "runtime", label: "24/7 agents" },
  { value: "access_team", label: "Access teams" },
  { value: "team", label: "Agent teams" },
  { value: "team_run", label: "Team runs" },
  { value: "team_queue", label: "Team queue" },
  { value: "execution", label: "Executions" },
  { value: "artifact", label: "Artifacts" },
  { value: "approval", label: "Approvals" },
  { value: "auto_mode", label: "Auto mode" },
  { value: "self_learning", label: "Self-learning" },
  { value: "platform_setting", label: "Auto mode and self-learning settings" },
  { value: "composer", label: "Guided setup" },
  { value: "responsibility", label: "Responsibilities" },
  { value: "work", label: "Work of responsibilities" },
  { value: "intake_source", label: "Issue intake" },
  { value: "task", label: "Task verdicts" },
  { value: "connection", label: "Connections" },
  { value: "provider", label: "Model providers" },
  { value: "model_prices", label: "Model prices" },
  { value: "skill", label: "Skills" },
  { value: "trigger", label: "Triggers" },
  { value: "tool", label: "Agent actions" },
  { value: "output", label: "Notifications" },
  { value: "env_mapping", label: "Worker variables" },
  { value: "tool_policy", label: "Tool policies" },
  { value: "worker", label: "Workers" },
  { value: "worker_profile", label: "Worker setups" },
  { value: "worker_token", label: "Worker tokens" },
  { value: "api_token", label: "API tokens" },
  { value: "role", label: "Roles" },
  { value: "user", label: "People" },
  { value: "settings", label: "Settings" },
  { value: "resource", label: "Sharing" },
  { value: "import", label: "Imports" },
  { value: "license", label: "License" },
];

/** The cursor for the page after `page`, or undefined on the last page. */
export function auditNextCursor(page: Pick<AuditLogPage, "nextCursor">): number | undefined {
  if (!page.nextCursor) return undefined;
  const id = Number(page.nextCursor);
  return Number.isSafeInteger(id) && id > 0 ? id : undefined;
}

function metadataText(metadata: unknown, key: string): string | undefined {
  if (!metadata || typeof metadata !== "object" || Array.isArray(metadata)) return undefined;
  const value = (metadata as Record<string, unknown>)[key];
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

/**
 * What an audit entry changed, for its row: the name recorded with the entry where there is
 * one, otherwise the kind of target with the short form of its id ("connection 01a25c6f").
 * Undefined when the entry has no target.
 */
export function auditTargetLabel(
  entry: Pick<AuditLogRecord, "targetId" | "metadata"> & { targetType?: string | null; targetName?: string | null },
): string | undefined {
  const named =
    metadataText(entry.metadata, "name") ??
    metadataText(entry.metadata, "targetName") ??
    metadataText(entry.metadata, "title") ??
    metadataText(entry.metadata, "slug") ??
    metadataText(entry.metadata, "email") ??
    (entry.targetName?.trim() || undefined);
  if (named) return named;
  if (!entry.targetId) return undefined;
  const short = entry.targetId.slice(0, 8);
  const kind = entry.targetType ? auditTargetTypeLabel(entry.targetType) : "";
  return kind ? `${kind} ${short}` : short;
}

/** The action an agent asked for ("issues.create"), on rows that record one. */
export function auditCapability(entry: Pick<AuditLogRecord, "metadata">): string | undefined {
  return metadataText(entry.metadata, "capability") ?? metadataText(entry.metadata, "tool");
}

/** Actions whose plain reading would be clumsy ("Approval approved") or ambiguous ("Team created"). */
const ACTION_LABELS: Record<string, string> = {
  "approval.approved": "Approval granted",
  "approval.rejected": "Approval rejected",
  "approval.expired": "Approval expired",
  "approval.requested": "Approval requested",
  "tool.call.executed": "Action done",
  "tool.call.failed": "Action failed",
  "tool.call.denied": "Action refused by policy",
  "tool.call.approval_requested": "Action waits for approval",
  "tool.call.approved": "Action approved",
  "env_mapping.created": "Variable set created",
  "env_mapping.updated": "Variable set updated",
  "env_mapping.deleted": "Variable set deleted",
  "license.phase_changed": "License phase changed",
  "settings.oidc.update": "Sign-in settings changed",
  "settings.access.update": "Access policy changed",
  "settings.harness.update": "Default harness changed",
  "settings.approvals.updated": "Approval policy changed",
  "settings.change_review.updated": "Change review policy changed",
  // Each records a stored credential sent to its service; the pages call these a test
  // (providers) and a check (connections).
  "provider.tested": "Model provider tested",
  "connection.tested": "Connection checked",
  "access_team.created": "Access team created",
  "access_team.updated": "Access team updated",
  "access_team.deleted": "Access team deleted",
  "access_team.member_changed": "Access team membership changed",
  "team.created": "Agent team created",
  "team.updated": "Agent team updated",
  "team.deleted": "Agent team deleted",
  "team.autonomy_elevated": "Agent team autonomy raised",
  "team.a2a_enabled": "Agent team published over A2A",
  "team.a2a_disabled": "Agent team no longer published over A2A",
  "user.created": "Person added",
  "user.deactivated": "Person deactivated",
  "user.reactivated": "Person reactivated",
  "user.role_changed": "Role changed",
};

/**
 * Before access-team events had their own family they were recorded as `team.*` with
 * target type `team`; agent teams record target type `agent_team`. Those older rows read
 * as access-team actions.
 */
const LEGACY_ACCESS_TEAM_ACTIONS: Record<string, string> = {
  "team.created": "Access team created",
  "team.updated": "Access team updated",
  "team.deleted": "Access team deleted",
  "team.member_changed": "Access team membership changed",
};

/**
 * The row title for an audit action. `humanize` turns the identifier into words
 * (`humanizeIdentifier` from presentation); this module stays free of imports so
 * `node --test` can load it. Pass the entry's `targetType` so older access-team rows
 * (`team.*` on a `team` target) are not labelled as agent teams.
 */
export function auditActionLabel(
  action: string,
  humanize: (value: string) => string,
  targetType?: string | null,
  metadata?: unknown,
): string {
  // A person said no, or nobody answered: the worker records the call as failed, and it did
  // not fail.
  if (action === "tool.call.failed") {
    const ended = /requires approval; request (rejected|expired)/.exec(metadataText(metadata, "error") ?? "")?.[1];
    if (ended) return ended === "rejected" ? "Action rejected by a person" : "Action not done: nobody answered in time";
  }
  if (targetType === "team" && LEGACY_ACCESS_TEAM_ACTIONS[action]) {
    return LEGACY_ACCESS_TEAM_ACTIONS[action];
  }
  return ACTION_LABELS[action] ?? humanize(action);
}

/** Target types in words, for "on access team" in a row. */
const TARGET_TYPE_LABELS: Record<string, string> = {
  team: "access team",
  access_team: "access team",
  agent_team: "agent team",
  team_run: "agent team run",
  user: "person",
  api_token: "API token",
  env_mapping: "variable set",
  worker_profile: "worker setup",
};

/** The kind of thing an entry changed, in lower-case words ("access team", "person"). */
export function auditTargetTypeLabel(targetType: string): string {
  return TARGET_TYPE_LABELS[targetType] ?? targetType.replace(/[._-]+/g, " ").trim().toLowerCase();
}

/** Metadata worth showing in the detail row, or undefined when it is empty. */
export function auditMetadataText(metadata: unknown): string | undefined {
  if (metadata === null || metadata === undefined) return undefined;
  if (typeof metadata === "object" && !Array.isArray(metadata) && !Object.keys(metadata).length) {
    return undefined;
  }
  return JSON.stringify(metadata, null, 2);
}
