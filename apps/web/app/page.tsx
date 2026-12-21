"use client";

import Link from "next/link";
import { ArrowRight, Bot, Boxes, Play, Plus, Server, Timer } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError } from "@/components/ui/load-error";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusGlyph } from "@/components/ui/status";
import { AgentStatusBadge } from "@/components/ui/status-badge";
import { ReadinessSummary } from "@/components/dashboard/readiness-summary";
import { StatStrip } from "@/components/dashboard/stat-strip";
import { UsageChart } from "@/components/dashboard/usage-chart";
import { ExecutionRow } from "@/components/executions/execution-row";
import { useCan } from "@/components/role-gate";
import { useAgents, useDashboard } from "@/lib/queries";
import { whoCan } from "@/lib/role-can";
import { plural, relativeTime } from "@/lib/utils";

export default function OverviewPage() {
  const dashboard = useDashboard();
  // Archived agents are not "your agents": ask for the current ones, not six of anything.
  const agents = useAgents({ limit: 6, status: "current" });
  // What this role can start from here. The rest is not offered (#950 U7).
  const canCreateAgent = useCan("agents:write");
  const canStartWork = useCan("executions:create");
  const canDecide = useCan("approvals:decide");
  const canChangeSettings = useCan("settings:write");
  const summary = dashboard.data?.summary;
  const usage =
    ((dashboard.data?.usage ?? {}) as { days?: Array<{ day: string; executions: number }> }).days ??
    [];
  const firstRun = summary ? summary.totalAgents === 0 : false;
  const currentAgents = agents.data?.items ?? [];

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

      {dashboard.isError ? (
        <LoadError title="The overview could not be loaded" query={dashboard} />
      ) : null}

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

      {dashboard.isLoading || !summary ? (
        <Skeleton className="h-[212px] rounded-xl lg:h-[108px]" />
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
              detail: summary.runningExecutions > 0 ? "Live executions" : "Nothing is running",
              href: "/executions?status=active",
            },
            {
              label: "Executions, last 24 h",
              value: summary.executions24h,
              detail:
                summary.executions24h === 0
                  ? "None started"
                  : summary.failedExecutions24h === 0
                    ? "None failed"
                    : `${summary.executions24h - summary.failedExecutions24h} did not fail`,
              href: "/executions",
            },
            {
              label: "Failed, last 24 h",
              value: summary.failedExecutions24h,
              tone: summary.failedExecutions24h > 0 ? "danger" : "default",
              detail: summary.failedExecutions24h > 0 ? "Open to see why" : "No failures",
              href: "/executions?status=failed",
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

      {/* An agent, a worker, a harness and a model: what is in place and what is not. It
          also carries the default harness, which used to be a banner of its own. */}
      <ReadinessSummary agentCount={summary?.totalAgents} />

      {firstRun ? (
        <GettingStarted
          canCreateAgent={canCreateAgent.allowed}
          canStartWork={canStartWork.allowed}
          canManageWorkers={canChangeSettings.allowed}
        />
      ) : null}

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
          <Card className="p-4 sm:p-5">
            <UsageChart days={usage} />
          </Card>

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

/** First-run path. Numbered because the order matters: nothing runs without an agent. */
function GettingStarted({
  canCreateAgent,
  canStartWork,
  canManageWorkers,
}: {
  canCreateAgent: boolean;
  canStartWork: boolean;
  canManageWorkers: boolean;
}) {
  // A step this role cannot take keeps its explanation and loses its button.
  const steps = [
    {
      icon: Bot,
      title: "Create an agent",
      body: "Guided setup asks a few questions and drafts it for you, or set everything yourself. It starts as a draft you can test.",
      href: "/agents/new",
      cta: "New agent",
      allowed: canCreateAgent,
    },
    {
      icon: Boxes,
      title: "Connect what it needs",
      body: "Add a model provider and any connectors. Credentials are encrypted and never shown again.",
      href: "/models",
      cta: "Model providers",
      allowed: true,
    },
    {
      icon: Server,
      title: "Add a worker",
      body: canManageWorkers
        ? "A worker runs the agent with a harness, such as OpenCode or Claude Code. Nothing runs until one is online."
        : `A worker runs the agent with a harness, such as OpenCode or Claude Code. Nothing runs until one is online. Ask ${whoCan("settings:write")} to add one.`,
      href: "/workers",
      cta: "Workers",
      allowed: canManageWorkers,
    },
    {
      icon: Play,
      title: "Start work",
      body: "Hand the agent a task and watch the execution stream in live.",
      href: "/work",
      cta: "Start work",
      allowed: canStartWork,
    },
  ];
  return (
    <Section title="Get your first agent running">
      <ol className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        {steps.map((step, index) => (
          <li key={step.title} className="flex flex-col gap-3 rounded-xl border bg-card p-4 sm:p-5">
            <span className="tabular text-[13px] text-muted-foreground">Step {index + 1}</span>
            <div className="space-y-1">
              <p className="flex items-center gap-2 text-[15px] font-semibold">
                <step.icon className="h-4 w-4 text-primary" /> {step.title}
              </p>
              <p className="text-[13px] text-muted-foreground">{step.body}</p>
            </div>
            {step.allowed ? (
              <Button asChild variant="outline" size="sm" className="mt-auto self-start">
                <Link href={step.href}>
                  {step.cta} <ArrowRight />
                </Link>
              </Button>
            ) : null}
          </li>
        ))}
      </ol>
    </Section>
  );
}
