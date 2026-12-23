import Link from "next/link";
import { RotateCcw, Trash2 } from "lucide-react";
import { AUTONOMY_LEVELS } from "@orbit/contracts";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { CellLabel, ListRow, ROW_LINK } from "@/components/ui/resource-list";
import { ResourceAccess } from "@/components/ui/resource-access";
import { Status, executionStatusMeta } from "@/components/ui/status";
import { AgentStatusBadge } from "@/components/ui/status-badge";
import { plural, relativeTime } from "@/lib/utils";
import { brandName, autonomyName } from "@/lib/presentation";
import type { AgentSummary } from "@/lib/types";

type Activity = NonNullable<AgentSummary["activity"]>;

const IN_ROW_LINK =
  "relative z-10 rounded-sm underline-offset-4 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring";

/** A worker keeps a run "running" while it waits for a person, so the run says it itself. */
export function lastRunStatus(last: NonNullable<Activity["lastRun"]>): string {
  return last.waitingForApproval ? "awaiting_approval" : last.status;
}

const ACTIVE = new Set(["queued", "dispatched", "running"]);

/** "2 running · 1 needs approval · next run in 3 hours": what is happening besides the last run. */
function activityNow(activity: Activity | null | undefined): string[] {
  if (!activity) return [];
  // The last run is already shown; count only the others.
  const last = activity.lastRun ? lastRunStatus(activity.lastRun) : undefined;
  const running = activity.running - (last && ACTIVE.has(last) ? 1 : 0);
  const waiting = activity.awaitingApproval - (last === "awaiting_approval" ? 1 : 0);
  return [
    running > 0 ? `${running} more running` : null,
    waiting > 0 ? `${waiting} more ${waiting === 1 ? "needs" : "need"} approval` : null,
    activity.nextTriggerAt ? `next run ${relativeTime(activity.nextTriggerAt)}` : null,
  ].filter((part): part is string => Boolean(part));
}

/** The latest run: its status, linked to the run, and when. */
function LastRun({ activity, compact }: { activity: Activity | null | undefined; compact?: boolean }) {
  const last = activity?.lastRun;
  if (!last) {
    return <span className="text-muted-foreground">{compact ? "Never run" : "No runs yet"}</span>;
  }
  return (
    <span className={compact ? "inline-flex flex-wrap items-center gap-x-1.5" : "inline-flex min-w-0 items-center gap-1.5"}>
      <Link href={`/executions/${last.id}`} className={IN_ROW_LINK}>
        <Status meta={executionStatusMeta(lastRunStatus(last))} className={compact ? "text-xs" : undefined} />
      </Link>
      <span className={compact ? "tabular whitespace-nowrap text-muted-foreground" : "tabular truncate text-muted-foreground"}>
        {relativeTime(last.at)}
      </span>
    </span>
  );
}

/**
 * One agent in the registry. A row, not a card: agents are compared against each
 * other (status, last run), which needs aligned columns. The definition (harness,
 * autonomy, connectors) sits under the name; the columns say what the agent is doing.
 */
export function AgentRow({
  agent,
  selected,
  onSelect,
  onRestore,
  onDelete,
}: {
  agent: AgentSummary;
  selected?: boolean;
  onSelect?: (selected: boolean) => void;
  onRestore?: (agent: AgentSummary) => void;
  onDelete?: (agent: AgentSummary) => void;
}) {
  const archived = agent.status === "archived";
  const now = activityNow(agent.activity);
  const autonomy = AUTONOMY_LEVELS.find((entry) => entry.level === agent.autonomyLevel);

  return (
    <ListRow
      checkbox={
        onSelect ? (
          <Checkbox
            data-target="lg"
            aria-label={`Select ${agent.name}`}
            checked={Boolean(selected)}
            onChange={(event) => onSelect(event.target.checked)}
          />
        ) : null
      }
      name={
        <>
          <p className="flex items-center gap-2">
            <Link href={`/agents/${agent.id}`} className={ROW_LINK}>
              {agent.name}
            </Link>
            <span className="tabular shrink-0 text-xs text-muted-foreground">v{agent.currentVersion}</span>
          </p>
          {agent.description ? (
            // What the agent is for comes first and may take three lines: it says more than the
            // settings under it.
            <p className="mt-0.5 line-clamp-3 text-[13px] text-foreground/80">{agent.description}</p>
          ) : null}
          <p className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
            <span>
              <span className="sr-only">Harness: </span>
              {agent.harness ? brandName(agent.harness) : "Harness chosen per run"}
            </span>
            <span title={autonomy?.description}>
              Autonomy: <span className="text-foreground/80">{autonomyName(agent.autonomyLevel)}</span>
            </span>
            <span>{agent.connectorCount ? plural(agent.connectorCount, "connector") : "No connectors"}</span>
          </p>
          {/* Below the Last run column's width the run sits under the name. */}
          <p className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs [@container(min-width:60rem)]:hidden">
            <span className="inline-flex flex-wrap items-center gap-x-1.5">
              <span className="whitespace-nowrap text-muted-foreground">Last run</span>
              <LastRun activity={agent.activity} compact />
            </span>
            {now.map((part) => (
              <span key={part} className="text-muted-foreground">
                {part}
              </span>
            ))}
          </p>
        </>
      }
      status={<AgentStatusBadge status={agent.status} />}
      access={<ResourceAccess ownerTeamId={agent.ownerTeamId} visibility={agent.visibility} />}
      details={
        <>
          <p className="truncate">
            <CellLabel>Last run</CellLabel>
            <LastRun activity={agent.activity} />
          </p>
          {now.length ? (
            <p className="mt-0.5 truncate text-xs text-muted-foreground">{now.join(" · ")}</p>
          ) : null}
        </>
      }
      updated={
        <>
          <CellLabel>Updated</CellLabel>
          {relativeTime(agent.updatedAt)}
        </>
      }
      footer={
        archived && (onRestore || onDelete) ? (
          <>
            {onRestore ? (
              <Button size="sm" variant="outline" onClick={() => onRestore(agent)}>
                <RotateCcw /> Restore
              </Button>
            ) : null}
            {onDelete ? (
              <Button
                size="sm"
                variant="ghost"
                className="text-destructive hover:bg-destructive/10"
                onClick={() => onDelete(agent)}
              >
                <Trash2 /> Delete permanently
              </Button>
            ) : null}
          </>
        ) : null
      }
    />
  );
}
