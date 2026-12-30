"use client";

import Link from "next/link";
import { ArrowRight, Play, Plus, Timer } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { Status, StatusGlyph, executionStatusMeta } from "@/components/ui/status";
import { AgentStatusBadge } from "@/components/ui/status-badge";
import { lastRunStatus } from "@/components/agents/agent-row";
import { SetupChecklist } from "@/components/dashboard/setup-checklist";
import { StatStrip } from "@/components/dashboard/stat-strip";
import { UsageChart } from "@/components/dashboard/usage-chart";
import { ExecutionRow } from "@/components/executions/execution-row";
import { useCan } from "@/components/role-gate";
import { navEntriesFor, shellReads } from "@/lib/navigation";
import { useAgents, useAttentionAgents, useDashboard, useMe } from "@/lib/queries";
import { runsHref } from "@/lib/run-filters";
import { plural, relativeTime } from "@/lib/utils";

/** "12% failed": of the runs started in the last day. */
function failedShare(failed: number, all: number): string {
  const share = Math.round((failed / all) * 100);
  return share < 1 ? "Under 1% failed" : `${Math.min(share, 100)}% failed`;
}

export default function OverviewPage() {
  const me = useMe();
  if (me.isPending) return <Skeleton className="h-64 rounded-xl" />;
  if (me.isError) return <LoadError title="Could not load your permissions" query={me} />;
  const { permissions, user } = me.data;
  const reads = shellReads(permissions);
  if (reads.activity) return <ActivityOverview showSetup={reads.setup} />;

  // A role without agents or executions still gets a useful destination after signing in.
  const pages = navEntriesFor(permissions, user.role).flatMap((entry) => entry.pages);
  return (
    <div className="space-y-6">
      <PageHeader title="Overview" description="Pages available to your role." />
      <ul className="grid gap-3 sm:grid-cols-2">
        {pages.filter((page) => page.href !== "/").map((page) => (
          <li key={page.href}>
            <Link href={page.href} className="flex items-center justify-between rounded-xl border p-4 hover:bg-muted">
              {page.label} <ArrowRight className="h-4 w-4" aria-hidden />
            </Link>
          </li>
        ))}
      </ul>
    </div>
  );
}

function ActivityOverview({ showSetup }: { showSetup: boolean }) {
  const dashboard = useDashboard();
  // Archived agents are not "your agents": ask for the current ones, not six of anything.
  const agents = useAgents({ limit: 6, status: "current" });
  // What this role can start from here. The rest is not offered (#950 U7).
  const canCreateAgent = useCan("agents:write");
  const canStartWork = useCan("executions:create");
  const canDecide = useCan("approvals:decide");
  const summary = dashboard.data?.summary;
  const usage =
    ((dashboard.data?.usage ?? {}) as { days?: Array<{ day: string; executions: number }> }).days ??
    [];
  const currentAgents = agents.data?.items ?? [];
  const attention = useAttentionAgents().data ?? [];

  return (
    <div className="space-y-7">
      <PageHeader
        title="Overview"
        description="What your agents are doing, and what needs you."
        actions={
          <>
            {canCreateAgent.allowed ? (
              <Button asChild variant="outline">
                <Link href="/agents/new">
                  <Plus /> New agent
                </Link>
              </Button>
            ) : null}
            {/* The sidebar carries Start work on desktop; phones need it here. */}
            {canStartWork.allowed ? (
              <Button asChild className="lg:hidden">
                <Link href="/work">
                  <Play /> Start work
                </Link>
              </Button>
            ) : null}
          </>
        }
      />

      {dashboard.isLoadingError ? (
        <LoadError title="The overview could not be loaded" query={dashboard} />
      ) : null}
      <StaleNotice what="This overview" query={dashboard} />

      {summary && summary.pendingApprovals > 0 ? (
        <Callout
          tone="warning"
          title={
            canDecide.allowed
              ? `${plural(summary.pendingApprovals, "action")} waiting for your approval`
              : `${plural(summary.pendingApprovals, "action")} waiting for approval`
          }
          action={
            canDecide.allowed ? (
              <Button asChild size="sm">
                <Link href="/approvals">
                  Review <ArrowRight />
                </Link>
              </Button>
            ) : undefined
          }
        >
          The executions that asked are paused until someone decides.
          {canDecide.allowed || canDecide.loading ? null : ` ${canDecide.reason("decide approvals")}`}
        </Callout>
      ) : null}

      {summary && (summary.pendingChanges ?? 0) > 0 ? (
        <Callout
          tone="warning"
          title={`${plural(summary.pendingChanges ?? 0, "change")} waiting for review`}
          action={
            <Button asChild size="sm" variant="outline">
              <Link href="/changes">
                Review <ArrowRight />
              </Link>
            </Button>
          }
        >
          Proposed changes to agents and skills take effect only when approved.
        </Callout>
      ) : null}

      {showSetup && (
        <SetupChecklist
          agentCount={summary?.totalAgents}
          hasRun={summary ? summary.recentExecutions.length > 0 : undefined}
          realRunDone={summary?.realRunDone}
          simulatedRunDone={summary?.simulatedRunDone}
        />
      )}

      {dashboard.isLoadingError ||
      (summary && !summary.totalAgents && !summary.recentExecutions.length) ? null : !summary ? (
        <Skeleton className="h-[330px] rounded-xl sm:h-[220px] xl:h-[116px]" />
      ) : (
        <StatStrip
          stats={[
            {
              label: "Running now",
              value: summary.runningExecutions,
              tone: summary.runningExecutions > 0 ? "info" : "default",
              glyph:
                summary.runningExecutions > 0 ? (
                  <StatusGlyph shape="orbiting" tone="info" className="h-5 w-5" />
                ) : null,
              detail: summary.runningExecutions > 0 ? "At work" : "Nothing is running",
              href: runsHref("running"),
            },
            {
              label: "Queued",
              value: summary.queuedExecutions ?? 0,
              detail: summary.queuedExecutions ? "Waiting for a worker" : "Nothing is queued",
              href: runsHref("queued"),
            },
            {
              label: "Waiting for approval",
              value: summary.waitingExecutions ?? 0,
              tone: summary.waitingExecutions ? "warning" : "default",
              detail: summary.waitingExecutions ? "Paused for a person" : "Nothing waits",
              href: runsHref("awaiting_approval"),
            },
            {
              label: "Executions, last 24 h",
              value: summary.executions24h,
              detail:
                summary.executions24h === 0
                  ? "None started"
                  : summary.failedExecutions24h === 0
                    ? "None failed"
                    : failedShare(summary.failedExecutions24h, summary.executions24h),
              href: runsHref("all", { period: "24h", archivedToo: true }),
            },
            {
              label: "Failed, last 24 h",
              value: summary.failedExecutions24h,
              tone: summary.failedExecutions24h > 0 ? "danger" : "default",
              detail: summary.failedExecutions24h > 0 ? "Open to see why" : "No failures",
              href: runsHref("failed", { period: "24h", archivedToo: true }),
            },
            {
              label: "Agents",
              value: summary.totalAgents,
              detail: [
                `${summary.activeAgents} active`,
                summary.draftAgents ? `${summary.draftAgents} draft` : null,
                summary.pausedAgents ? `${summary.pausedAgents} paused` : null,
              ]
                .filter(Boolean)
                .join(", "),
              href: "/agents",
            },
          ]}
        />
      )}

      <div className="grid gap-7 lg:grid-cols-[minmax(0,1fr)_20rem] lg:gap-8">
        <Section
          title="Recent executions"
          actions={
            <Button asChild variant="ghost" size="sm">
              <Link href="/executions">
                All executions <ArrowRight />
              </Link>
            </Button>
          }
        >
          <Card className="overflow-hidden">
            {dashboard.isLoading ? (
              <div>
                {Array.from({ length: 5 }).map((_, index) => (
                  <div key={index} className="border-b px-5 py-3.5 last:border-b-0">
                    <Skeleton className="h-9" />
                  </div>
                ))}
              </div>
            ) : summary?.recentExecutions.length ? (
              summary.recentExecutions.map((execution) => (
                <ExecutionRow key={execution.id} execution={execution} />
              ))
            ) : !summary ? (
              // The error with its retry is at the top of the page.
              <p className="p-4 text-sm text-muted-foreground">The recent executions could not be loaded.</p>
            ) : (
              <EmptyState
                icon={<Timer />}
                title="No executions yet"
                description={
                  canStartWork.allowed || canStartWork.loading
                    ? "Start work with an agent, or add a schedule trigger, and its executions appear here."
                    : "Executions appear here when an agent runs."
                }
                action={
                  canStartWork.allowed ? (
                    <Button asChild size="sm">
                      <Link href="/work">
                        <Play /> Start work
                      </Link>
                    </Button>
                  ) : canStartWork.loading ? undefined : (
                    <p className="text-[13px] text-muted-foreground">{canStartWork.reason("start work")}</p>
                  )
                }
                className="border-0"
              />
            )}
          </Card>
        </Section>

        <div className="space-y-7">
          {dashboard.isLoadingError ? null : (
            <Card className="p-4 sm:p-5">
              <UsageChart days={usage} />
            </Card>
          )}

          {attention.length ? (
            <Section title="Needs attention">
              <Card className="overflow-hidden">
                {attention.map((agent) => {
                  const last = agent.activity?.lastRun;
                  const status = agent.activity?.awaitingApproval ? "awaiting_approval" : last ? lastRunStatus(last) : null;
                  return (
                    <Link
                      key={agent.id}
                      href={last ? `/executions/${last.id}` : `/agents/${agent.id}`}
                      className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 border-b px-4 py-2.5 transition-colors last:border-b-0 hover:bg-muted/50 focus-visible:outline-offset-[-2px]"
                    >
                      <span className="min-w-0 truncate text-sm font-medium">{agent.name}</span>
                      {status ? <Status meta={executionStatusMeta(status)} className="text-xs" /> : null}
                    </Link>
                  );
                })}
              </Card>
            </Section>
          ) : null}

          <Section
            title="Agents"
            actions={
              <Button asChild variant="ghost" size="sm">
                <Link href="/agents">
                  All agents <ArrowRight />
                </Link>
              </Button>
            }
          >
            <Card className="overflow-hidden">
              {agents.isLoading ? (
                <div className="space-y-2 p-4">
                  {Array.from({ length: 3 }).map((_, index) => (
                    <Skeleton key={index} className="h-9" />
                  ))}
                </div>
              ) : currentAgents.length ? (
                currentAgents.slice(0, 5).map((agent) => (
                  <Link
                    key={agent.id}
                    href={`/agents/${agent.id}`}
                    className="flex items-center gap-3 border-b px-4 py-2.5 transition-colors last:border-b-0 hover:bg-muted/50 focus-visible:outline-offset-[-2px]"
                  >
                    <AgentStatusBadge status={agent.status} hideLabel className="h-4 w-4" />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-sm font-medium">{agent.name}</span>
                      <span className="block truncate text-xs text-muted-foreground">
                        Updated {relativeTime(agent.updatedAt)}
                      </span>
                    </span>
                  </Link>
                ))
              ) : agents.isLoadingError ? (
                <LoadError title="Agents could not be loaded" query={agents} />
              ) : (
                <p className="p-4 text-sm text-muted-foreground">No agents yet.</p>
              )}
            </Card>
          </Section>
        </div>
      </div>
    </div>
  );
}
