/**
 * The rows of the Schedules page. Kept free of imports so plain `node --test` can load it.
 */
export interface ScheduleTrigger {
  id: string;
  kind: string;
  agentId?: string | null;
  agentTeamId?: string | null;
  config: unknown;
  enabled: boolean;
  nextRunAt?: string | null;
  lastRunId?: string | null;
  lastRunAt?: string | null;
  lastRunStatus?: string | null;
  lastRunWaitingForApproval?: boolean;
}

export interface ScheduleState {
  label: "On" | "Paused" | "Skipped";
  /** Why it does not run although it is on. */
  note: string | null;
  /** The next run, only when there will be one. */
  nextRunAt: string | null;
}

/**
 * A schedule that is on still does nothing while its agent is not active. `undefined` is an
 * agent still loading, `null` one that could not be read.
 */
export function scheduleState(trigger: ScheduleTrigger, agentStatus: string | null | undefined): ScheduleState {
  if (!trigger.enabled) return { label: "Paused", note: null, nextRunAt: null };
  if (trigger.agentId && agentStatus === null) {
    return {
      label: "On",
      note: "ORBIT could not check whether its agent is active. Nothing starts while it is not.",
      nextRunAt: trigger.nextRunAt ?? null,
    };
  }
  if (trigger.agentId && agentStatus && agentStatus !== "active") {
    return { label: "Skipped", note: `The agent is ${agentStatus === "draft" ? "a draft" : agentStatus}, so nothing starts.`, nextRunAt: null };
  }
  return { label: "On", note: null, nextRunAt: trigger.nextRunAt ?? null };
}

/** The latest run a schedule started, when it still exists. */
export function lastRun(trigger: ScheduleTrigger): { href: string; at: string | null; status: string; waiting: boolean } | null {
  if (!trigger.lastRunId || !trigger.lastRunStatus) return null;
  return {
    href: `${trigger.agentTeamId ? "/agent-teams/runs" : "/executions"}/${trigger.lastRunId}`,
    at: trigger.lastRunAt ?? null,
    status: trigger.lastRunStatus,
    waiting: Boolean(trigger.lastRunWaitingForApproval),
  };
}

/** Schedules only, the soonest first and the ones that will not run last. */
export function scheduleRows<T extends ScheduleTrigger>(
  triggers: readonly T[],
  statusOf: (agentId: string) => string | null | undefined,
): { trigger: T; state: ScheduleState }[] {
  return triggers
    .filter((trigger) => trigger.kind === "schedule")
    .map((trigger) => ({ trigger, state: scheduleState(trigger, trigger.agentId ? statusOf(trigger.agentId) : undefined) }))
    .sort((a, b) => {
      const at = (row: { state: ScheduleState }) =>
        row.state.nextRunAt ? Date.parse(row.state.nextRunAt) : Number.MAX_SAFE_INTEGER;
      return at(a) - at(b);
    });
}

export function scheduleConfig(config: unknown): { cron: string; timezone: string | null; task: string } {
  const value = (config && typeof config === "object" ? config : {}) as Record<string, unknown>;
  return {
    cron: typeof value.cron === "string" ? value.cron : "",
    timezone: typeof value.timezone === "string" ? value.timezone : null,
    task: typeof value.task === "string" ? value.task : "",
  };
}
