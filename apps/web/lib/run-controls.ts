// Which stop / archive / delete controls the web app offers. The API enforces the same
// rules; these only keep the UI from offering an action the server will refuse.

import { hasPermission } from "./access.ts";

/** A team run can be stopped while it is running, by a caller who may cancel executions and use its team. */
export function canStopTeamRun(
  status: string,
  permissions: readonly string[] | undefined,
  /** The team's own `canUse`; undefined while it loads. */
  canUse?: boolean,
): boolean {
  return status === "running" && canUse !== false && hasPermission(permissions, "executions:cancel");
}

/**
 * The session a follow-up goes on with. A session belongs to the harness that made it:
 * another harness cannot open it and the run would fail.
 */
export function resumableSession(
  sessionRef: string | null | undefined,
  madeBy: string | undefined,
  runsOn: string | null | undefined,
): string | undefined {
  return sessionRef && madeBy && madeBy === runsOn ? sessionRef : undefined;
}

const ENDED_LAUNCH = new Set(["stopped", "failed"]);

export type LaunchView = "active" | "history" | "archived";

/** Archive and delete exist only for ended launches and need settings:write. */
export function launchEndActions(
  launch: { status: string; archivedAt?: string | null },
  permissions: readonly string[] | undefined,
): { archive: boolean; remove: boolean } {
  const allowed = ENDED_LAUNCH.has(launch.status) && hasPermission(permissions, "settings:write");
  return { archive: allowed && !launch.archivedAt, remove: allowed };
}
