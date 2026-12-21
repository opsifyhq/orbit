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
import { installationReadiness, proposedDefaultHarness } from "@/lib/worker-readiness";

const linkClass = "shrink-0 font-medium text-primary underline-offset-4 hover:underline";

/**
 * What a run still needs on this installation: an agent, a worker that is online, a
 * default harness and, where the harness needs one, a model provider (#950 U2). It shows
 * on a new installation and on one with agents already, until every line is met; then it
 * is one quiet line. Each open line links to where it is fixed, or says who to ask.
 */
export function ReadinessSummary({ agentCount }: { agentCount: number | undefined }) {
  const readiness = useWorkerReadiness();
  const workers = useWorkers();
  const providers = useProviders();
  const canCreateAgent = useCan("agents:write");
  const canAddProvider = useCan("providers:write");
  const save = useSaveDefaultHarness();

  // Wait for the lists: a line must not flash "missing" while its answer is on the way.
  if (agentCount === undefined || workers.isLoading || !readiness.roleKnown || canCreateAgent.loading) return null;

  const { lines, ready, summary } = installationReadiness({
    agentCount,
    workers: readiness.workers,
    harnesses: readiness.harnesses,
    defaultHarness: readiness.defaultHarness,
    defaultKnown: readiness.defaultKnown,
    providerCount: providers.data?.length,
  });
  // Lines for facts that did not load are left out; with one of the three missing there is
  // nothing to claim, and an all-met partial list would read as "ready".
  if (!lines.length || (!ready && lines.every((line) => line.ok))) return null;

  if (ready) {
    return (
      <p className="flex items-start gap-2 text-[13px] text-muted-foreground">
        <StatusGlyph shape="solid" tone="success" className="mt-0.5" />
        <span className="min-w-0">{summary}</span>
      </p>
    );
  }

  const canManage = readiness.canManageWorkers;
  const proposed = readiness.defaultHarness ? null : proposedDefaultHarness(readiness.workers, readiness.harnesses);

  function fix(id: (typeof lines)[number]["id"]): ReactNode {
    if (id === "agent") {
      return canCreateAgent.allowed ? (
        <Link href="/agents/new" className={linkClass}>
          New agent
        </Link>
      ) : (
        `Ask ${whoCan("agents:write")} to create an agent.`
      );
    }
    if (id === "worker") {
      return canManage ? (
        <Link href="/workers" className={linkClass}>
          Add a worker
        </Link>
      ) : (
        `Ask ${readiness.ask} to add a worker.`
      );
    }
    if (id === "harness") {
      if (!canManage) {
        return readiness.defaultHarness
          ? `Ask ${readiness.ask} to add a worker for it.`
          : `Ask ${readiness.ask} to set a default harness.`;
      }
      if (readiness.defaultHarness) {
        return (
          <Link href="/workers" className={linkClass}>
            Add a worker
          </Link>
        );
      }
      return (
        <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
          {proposed ? (
            <Button size="sm" loading={save.isPending} onClick={() => save.mutate(proposed)}>
              Use {readiness.name(proposed)}
            </Button>
          ) : null}
          <Link href="/settings#general" className={linkClass}>
            {proposed ? "Choose another" : "Choose a default"}
          </Link>
        </span>
      );
    }
    return canAddProvider.allowed ? (
      <Link href="/models" className={linkClass}>
        Add a model provider
      </Link>
    ) : (
      `Ask ${whoCan("providers:write")} to add a model provider.`
    );
  }

  return (
    <Section
      title="What a run still needs"
      description="A run needs an agent, a worker that is online and a harness. A harness is the program a worker uses to drive the model."
    >
      <Card className="overflow-hidden">
        <ul className="divide-y">
          {lines.map((line) => (
            <li
              key={line.id}
              className="flex flex-col gap-1.5 px-4 py-3 text-[13px] sm:flex-row sm:items-center sm:justify-between sm:gap-4"
            >
              <span className="flex min-w-0 items-start gap-2">
                <StatusGlyph
                  shape={line.ok ? "solid" : "ring"}
                  tone={line.ok ? "success" : "warning"}
                  className="mt-0.5"
                  title={line.ok ? "Done" : "Still needed"}
                />
                <span className={line.ok ? "min-w-0 text-muted-foreground" : "min-w-0 font-medium text-foreground"}>
                  {line.id === "harness" && proposed
                    ? `No default harness is set. A worker is online for ${readiness.name(proposed)}, so it can be the default.`
                    : line.text}
                </span>
              </span>
              {line.ok ? null : <span className="pl-[1.375rem] text-muted-foreground sm:shrink-0 sm:pl-0">{fix(line.id)}</span>}
            </li>
          ))}
        </ul>
      </Card>
    </Section>
  );
}
