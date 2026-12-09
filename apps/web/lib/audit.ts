import type { AuditLogPage, AuditLogRecord } from "./types";

/** Entries per audit log page in the web app. */
export const AUDIT_PAGE_SIZE = 25;

/**
 * Action families the audit log can be filtered by. The value is the part of the action
 * before the first dot (`agent.deleted` → `agent`); the API matches it exactly.
 */
export const AUDIT_AREAS: ReadonlyArray<{ value: string; label: string }> = [
  { value: "agent", label: "Agents" },
  { value: "team", label: "Agent teams" },
  { value: "team_run", label: "Team runs" },
  { value: "team_queue", label: "Team queue" },
  { value: "execution", label: "Executions" },
  { value: "approval", label: "Approvals" },
  { value: "connection", label: "Connections" },
  { value: "provider", label: "Model providers" },
  { value: "skill", label: "Skills" },
  { value: "trigger", label: "Triggers" },
  { value: "output", label: "Outputs" },
  { value: "env_mapping", label: "Environments" },
  { value: "tool_policy", label: "Tool policies" },
  { value: "worker", label: "Workers" },
  { value: "worker_profile", label: "Worker profiles" },
  { value: "worker_token", label: "Worker tokens" },
  { value: "api_token", label: "API tokens" },
  { value: "role", label: "Roles" },
  { value: "user", label: "Users" },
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
  entry: Pick<AuditLogRecord, "targetId" | "metadata"> & { targetType?: string | null },
): string | undefined {
  const named =
    metadataText(entry.metadata, "name") ??
    metadataText(entry.metadata, "targetName") ??
    metadataText(entry.metadata, "title") ??
    metadataText(entry.metadata, "slug") ??
    metadataText(entry.metadata, "email");
  if (named) return named;
  if (!entry.targetId) return undefined;
  const short = entry.targetId.slice(0, 8);
  const kind = entry.targetType ? entry.targetType.replace(/[._-]+/g, " ").trim().toLowerCase() : "";
  return kind ? `${kind} ${short}` : short;
}

/** Actions whose plain reading would be clumsy ("Approval approved"). */
const ACTION_LABELS: Record<string, string> = {
  "approval.approved": "Approval granted",
  "approval.rejected": "Approval rejected",
  "approval.expired": "Approval expired",
  "env_mapping.created": "Environment created",
  "env_mapping.updated": "Environment updated",
  "env_mapping.deleted": "Environment deleted",
  "license.phase_changed": "License phase changed",
};

/**
 * The row title for an audit action. `humanize` turns the identifier into words
 * (`humanizeIdentifier` from presentation); this module stays free of imports so
 * `node --test` can load it.
 */
export function auditActionLabel(action: string, humanize: (value: string) => string): string {
  return ACTION_LABELS[action] ?? humanize(action);
}

/** Metadata worth showing in the detail row, or undefined when it is empty. */
export function auditMetadataText(metadata: unknown): string | undefined {
  if (metadata === null || metadata === undefined) return undefined;
  if (typeof metadata === "object" && !Array.isArray(metadata) && !Object.keys(metadata).length) {
    return undefined;
  }
  return JSON.stringify(metadata, null, 2);
}
