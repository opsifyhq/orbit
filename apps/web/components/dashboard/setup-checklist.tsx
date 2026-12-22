"use client";

import Link from "next/link";
import type { ReactNode } from "react";

import { useCan } from "@/components/role-gate";
import { useWorkerReadiness } from "@/components/worker-readiness";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Section } from "@/components/ui/section";
import { StatusGlyph } from "@/components/ui/status";
import { useSaveDefaultHarness } from "@/lib/default-harness";
import { useProviders, useWorkers } from "@/lib/queries";
import { whoCan } from "@/lib/role-can";
import { installationReadiness, onlineHarnesses, proposedDefaultHarness, type ReadinessLine } from "@/lib/worker-readiness";

const linkClass = "inline-flex min-h-6 items-center font-medium text-primary underline-offset-4 hover:underline";

const TITLES: Record<ReadinessLine["id"], string> = {
  worker: "Worker",
  provider: "Model",
  agent: "Agent",
  run: "First run",
};

/**
 * The one setup checklist (#966): worker, model, agent, first run. It goes away when all is
 * in place and comes back when no worker is online. Each open line links to the action, or
 * says who can do it.
 */
export function SetupChecklist({ agentCount, hasRun }: { agentCount: number | undefined; hasRun: boolean | undefined }) {
  const readiness = useWorkerReadiness();
  const workers = useWorkers();
  const providers = useProviders();
  const canCreateAgent = useCan("agents:write");
  const canAddProvider = useCan("providers:write");
  const canStartWork = useCan("executions:create");
  const save = useSaveDefaultHarness();

  // Wait for the lists: a line must not flash "missing" while its answer is on the way.
  if (agentCount === undefined || workers.isLoading || providers.isLoading || !readiness.roleKnown || canCreateAgent.loading) {
    return null;
  }

  const { lines, complete } = installationReadiness({
    agentCount,
    hasRun,
    workers: readiness.workers,
    harnesses: readiness.harnesses,
    defaultHarness: readiness.defaultHarness,
    defaultKnown: readiness.defaultKnown,
    providerCount: providers.data?.length,
  });
  // With a list that did not load there may be nothing open to show, and nothing to claim.
  if (complete || lines.every((line) => line.ok)) return null;

  const canManage = readiness.canManageWorkers;
  const anyOnline = onlineHarnesses(readiness.workers).length > 0;
  const proposed = readiness.defaultHarness ? null : proposedDefaultHarness(readiness.workers, readiness.harnesses);

  function action(line: ReadinessLine): ReactNode {
    if (line.id === "worker") {
      if (!canManage) return `Ask ${readiness.ask} to ${anyOnline && !readiness.defaultHarness ? "set a default harness" : "add a worker"}.`;
      if (!anyOnline) {
        return (
          <Button asChild size="sm">
            <Link href="/workers?add=1">Add a worker</Link>
          </Button>
        );
      }
      return (
        <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
          {proposed ? (
            <Button size="sm" loading={save.isPending} onClick={() => save.mutate(proposed)}>
              Use {readiness.name(proposed)}
            </Button>
          ) : null}
          {readiness.defaultHarness ? (
            <Link href="/workers?add=1" className={linkClass}>
              Add a worker
            </Link>
          ) : null}
          <Link href="/settings" className={linkClass}>
            {proposed ? "Choose another" : "Choose a default"}
          </Link>
        </span>
      );
    }
    if (line.id === "provider") {
      return canAddProvider.allowed ? (
        <Link href="/models" className={linkClass}>
          Add a model provider
        </Link>
      ) : (
        `Ask ${whoCan("providers:write")} to add a model provider.`
      );
    }
    if (line.id === "agent") {
      return canCreateAgent.allowed ? (
        <Link href="/agents/new" className={linkClass}>
          New agent
        </Link>
      ) : (
        `Ask ${whoCan("agents:write")} to create an agent.`
      );
    }
    if (!agentCount) return "Needs an agent first.";
    return canStartWork.allowed ? (
      <Link href="/work" className={linkClass}>
        Start work
      </Link>
    ) : (
      `Ask ${whoCan("executions:create")} to start work.`
    );
  }

  return (
    <Section
      title={hasRun ? "Before the next run" : "Get your first agent running"}
      description="A worker is the program that does an agent's work. It uses a harness, such as OpenCode or Claude Code, to drive the model."
    >
      <Card className="overflow-hidden">
        <ol className="divide-y">
          {lines.map((line) => (
            <li key={line.id} className="flex flex-col gap-2 px-4 py-3 text-[13px] sm:flex-row sm:items-center sm:justify-between sm:gap-4">
              <span className="flex min-w-0 items-start gap-2.5">
                <StatusGlyph
                  shape={line.optional ? "dashed" : line.ok ? "solid" : "ring"}
                  tone={line.optional ? "neutral" : line.ok ? "success" : "warning"}
                  className="mt-0.5"
                  title={line.optional ? "Optional" : line.ok ? "Done" : "Still needed"}
                />
                <span className="min-w-0">
                  <span className="block text-sm font-medium">{TITLES[line.id]}</span>
                  <span className="block text-muted-foreground">{line.text}</span>
                </span>
              </span>
              {line.ok ? null : <span className="pl-6 text-muted-foreground sm:max-w-[45%] sm:shrink-0 sm:pl-0">{action(line)}</span>}
            </li>
          ))}
        </ol>
      </Card>
    </Section>
  );
}
