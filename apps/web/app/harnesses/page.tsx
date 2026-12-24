"use client";

import Link from "next/link";
import { Check, Cpu, ExternalLink, Minus } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadError } from "@/components/ui/load-error";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { WorkerPages } from "@/components/workers/worker-pages";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { Status, type StatusMeta } from "@/components/ui/status";
import { useHarnesses, useWorkers } from "@/lib/queries";
import { LearnMore } from "@/components/settings/shared";
import { HARNESS_NAMES } from "@/lib/harness-names";
import { humanizeIdentifier } from "@/lib/presentation";
import { cn, plural, relativeTime } from "@/lib/utils";

/** What each harness is, for someone who has not used it. The API's own text is technical. */
const PLAIN: Record<string, string> = {
  mock: "Simulates a run, for testing. It does no real work.",
  opencode: "The OpenCode coding agent. It can use a model provider you set up in ORBIT, or its own.",
  pi: "The Pi coding agent.",
  claude_code: "The Claude Code coding agent. It uses its own login or API key, not a model provider from ORBIT.",
};

/** The health the API reports, as a glyph and a word. Unrecognised values stay neutral. */
function healthMeta(status: string): StatusMeta {
  const value = status.toLowerCase();
  if (["healthy", "ok", "ready", "live", "available"].includes(value)) {
    return { label: "Healthy", tone: "success", shape: "solid" };
  }
  if (["degraded", "stale", "warning"].includes(value)) {
    return { label: humanizeIdentifier(value), tone: "warning", shape: "alert" };
  }
  if (["unhealthy", "failed", "failing", "down", "error"].includes(value)) {
    return { label: humanizeIdentifier(value), tone: "danger", shape: "cross" };
  }
  if (["no_workers", "offline", "idle"].includes(value)) {
    return { label: humanizeIdentifier(value), tone: "neutral", shape: "dashed" };
  }
  return { label: value === "unknown" ? "Unknown" : humanizeIdentifier(value), tone: "neutral", shape: "ring" };
}

export default function HarnessesPage() {
  const harnesses = useHarnesses();
  const workers = useWorkers();
  const live = (workers.data ?? []).filter((worker) => worker.live);
  const liveCount = live.length;
  // "OpenCode on 2, Pi on 1": which harnesses the live workers offer.
  const offered = (() => {
    const counts = new Map<string, number>();
    for (const worker of live) for (const kind of worker.harnesses) counts.set(kind, (counts.get(kind) ?? 0) + 1);
    return [...counts.entries()].map(([kind, count]) => `${HARNESS_NAMES[kind] ?? humanizeIdentifier(kind)} on ${count}`).join(", ");
  })();

  const all = harnesses.data ?? [];
  // Ready ones first; the mock harness, which only simulates a run, last.
  const usable = all
    .filter((harness) => harness.implementationStatus === "available")
    .sort((a, b) => rank(a.kind) - rank(b.kind));
  const notUsable = all.filter((harness) => harness.implementationStatus !== "available").map((harness) => harness.name);
  function rank(kind: string) {
    return (kind === "mock" ? 2 : 0) + (online(kind) ? 0 : 1);
  }
  function online(kind: string) {
    return live.some((worker) => worker.harnesses.includes(kind));
  }
  const readyNames = usable.filter((harness) => harness.kind !== "mock" && online(harness.kind)).map((harness) => harness.name);

  return (
    <div className="space-y-6">
      <PageHeader
        title="Harnesses"
        description="A harness is the program a worker uses to drive the model: it reads the agent's instructions, calls the model and uses the tools. A run needs a worker that offers the chosen harness."
      />
      <WorkerPages />

      {harnesses.data && workers.data ? (
        readyNames.length ? (
          <Callout tone="info" title={`Ready here: ${readyNames.join(", ")}`}>
            A worker that offers {readyNames.length === 1 ? "it" : "them"} is online, so agents can run.
          </Callout>
        ) : (
          <Callout
            tone="warning"
            title="No harness is ready yet"
            action={
              <Button asChild size="sm" variant="outline">
                <Link href="/workers">Open Workers</Link>
              </Button>
            }
          >
            {online("mock")
              ? "Only the mock harness has a worker. It simulates a run, for testing. Real work needs a worker for another harness."
              : "ORBIT supports the harnesses below, but no worker that offers one is online."}
          </Callout>
        )
      ) : null}

      {harnesses.isLoading ? (
        <div className="grid gap-3 sm:grid-cols-2">
          {Array.from({ length: 4 }).map((_, index) => (
            <Skeleton key={index} className="h-64 rounded-xl" />
          ))}
        </div>
      ) : harnesses.isError ? (
        <LoadError title="Harnesses could not be loaded" query={harnesses} />
      ) : !harnesses.data?.length ? (
        <EmptyState
          icon={<Cpu />}
          title="No harnesses registered"
          description="Harness adapters are registered by the platform. None were reported."
        />
      ) : (
        <>
          <div className="grid items-start gap-3 sm:grid-cols-2">
            {usable.map((harness) => {
              const capabilities = (harness.descriptor?.capabilities ?? {}) as Record<string, unknown>;
              const flags = [
                ["Sessions", capabilities.supportsSessions],
                ["Resume", capabilities.supportsResume],
                ["Streaming", capabilities.supportsStreaming],
                ["Cancel", capabilities.supportsCancel],
                ["Long-running", capabilities.supportsInstances],
                ["Harness providers", capabilities.harnessManagedProviders],
                ["Platform providers", capabilities.supportsPlatformProviders],
                ["Usage reporting", capabilities.supportsUsageReporting],
              ] as const;
              const modes = harness.descriptor?.capabilities?.executionModes ?? [];
              const timeout = harness.descriptor?.capabilities?.maxTimeoutSeconds;
              const ready = online(harness.kind);
              const state: StatusMeta = !harness.enabled
                ? { label: "Turned off", tone: "neutral", shape: "dashed" }
                : ready
                  ? { label: "Ready", tone: "success", shape: "solid" }
                  : { label: "No worker online", tone: "neutral", shape: "dashed" };
              return (
                <Card key={harness.kind} className="p-5">
                  <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
                    <h2 className="text-[15px] font-semibold">{harness.name}</h2>
                    {workers.data ? <Status meta={state} /> : null}
                  </div>
                  <p className="mt-2 text-sm text-muted-foreground">
                    {PLAIN[harness.kind] ?? harness.description}
                  </p>
                  {harness.descriptor?.docsUrl ? (
                    <a
                      href={harness.descriptor.docsUrl}
                      target="_blank"
                      rel="noreferrer"
                      className="mt-3 inline-flex items-center gap-1 text-[13px] font-medium text-primary hover:underline"
                    >
                      {harness.name} documentation <ExternalLink className="h-3.5 w-3.5" aria-hidden />
                      <span className="sr-only">(opens in a new tab)</span>
                    </a>
                  ) : null}
                  <details className="mt-3 border-t pt-3">
                    <summary className="cursor-pointer text-[13px] font-medium text-muted-foreground hover:text-foreground">
                      Technical details<span className="sr-only"> of {harness.name}</span>
                    </summary>
                    {PLAIN[harness.kind] ? (
                      <p className="mt-3 break-words text-[13px] text-muted-foreground">{harness.description}</p>
                    ) : null}
                    <ul
                      aria-label={`${harness.name} capabilities`}
                      className="mt-3 grid grid-cols-1 gap-x-4 gap-y-1.5 min-[420px]:grid-cols-2"
                    >
                      {flags.map(([label, enabled]) => (
                        <li
                          key={label}
                          className={cn("flex items-center gap-2 text-[13px]", !enabled && "text-muted-foreground")}
                        >
                          {enabled ? (
                            <Check className="h-4 w-4 shrink-0 text-success" aria-hidden />
                          ) : (
                            <Minus className="h-4 w-4 shrink-0 opacity-60" aria-hidden />
                          )}
                          <span>
                            {label}
                            <span className="sr-only">{enabled ? ": supported" : ": not supported"}</span>
                          </span>
                        </li>
                      ))}
                    </ul>
                    <dl className="mt-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-[13px]">
                      <dt className="text-muted-foreground">Name in the API</dt>
                      <dd className="break-all font-mono text-xs leading-5">{harness.kind}</dd>
                      {modes.length ? (
                        <>
                          <dt className="text-muted-foreground">Runs as</dt>
                          <dd>{modes.map(humanizeIdentifier).join(", ")}</dd>
                        </>
                      ) : null}
                      {timeout ? (
                        <>
                          <dt className="text-muted-foreground">Longest run</dt>
                          <dd>{timeout} s</dd>
                        </>
                      ) : null}
                      <dt className="text-muted-foreground">Health</dt>
                      <dd className="flex flex-wrap items-center gap-x-1.5">
                        <Status meta={healthMeta(harness.health.status)} />
                        {harness.health.reportedAt ? <span>{relativeTime(harness.health.reportedAt)}</span> : null}
                      </dd>
                    </dl>
                  </details>
                </Card>
              );
            })}
          </div>
          <p className="text-[13px] text-muted-foreground">
            {notUsable.length ? `Not usable yet: ${notUsable.join(", ")}. ` : null}
            <LearnMore doc="guide/harnesses#implementation-status">How each harness is tested</LearnMore>
          </p>
        </>
      )}

      {/* The workers themselves are listed on Workers; here only how many are there. */}
      <Section
        title="Workers"
        description="Harness health comes from the workers that offer each harness."
      >
        {workers.isError ? (
          <LoadError title="Workers could not be loaded" query={workers} />
        ) : (
          <p className="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm">
            <span className="tabular">
              {workers.data
                ? liveCount
                  ? `${plural(liveCount, "live worker")} reporting in${offered ? `: ${offered}` : ""}.`
                  : "No live workers are reporting in."
                : "Checking workers…"}
            </span>
            <Link href="/workers" className="text-[13px] font-medium text-primary hover:underline">
              Open Workers
            </Link>
          </p>
        )}
      </Section>

    </div>
  );
}
