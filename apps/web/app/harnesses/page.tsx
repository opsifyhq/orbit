"use client";

import Link from "next/link";
import { Check, Cpu, ExternalLink, Minus } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Callout } from "@/components/ui/callout";
import { LoadError } from "@/components/ui/load-error";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { WorkerPages } from "@/components/workers/worker-pages";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { Status, type StatusMeta } from "@/components/ui/status";
import { ImplementationBadge } from "@/components/ui/status-badge";
import { useHarnesses, useWorkers } from "@/lib/queries";
import { LearnMore } from "@/components/settings/shared";
import { HARNESS_NAMES } from "@/lib/harness-names";
import { humanizeIdentifier } from "@/lib/presentation";
import { cn, plural, relativeTime, titleCase } from "@/lib/utils";

const STATUS_ORDER = ["available", "scaffolded", "planned"] as const;

const STATUS_SECTION: Record<string, { title: string; description: string }> = {
  available: {
    title: "Supported",
    description: "ORBIT can run agents on these. The mock harness only simulates a run, for testing.",
  },
  scaffolded: {
    title: "Not ready yet",
    description: "Built, but not yet tested enough to use. ORBIT will not run these.",
  },
  planned: {
    title: "Planned",
    description: "Not built yet. Nothing can run on these.",
  },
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

function statusRank(status: string) {
  const index = STATUS_ORDER.indexOf(status as (typeof STATUS_ORDER)[number]);
  return index === -1 ? STATUS_ORDER.length : index;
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

  // Supported by ORBIT and, when workers are online, offered by at least one of them.
  const readyNames = (harnesses.data ?? [])
    .filter(
      (harness) =>
        harness.implementationStatus === "available" &&
        harness.kind !== "mock" &&
        (!liveCount || live.some((worker) => worker.harnesses.includes(harness.kind))),
    )
    .map((harness) => harness.name);

  const groups = (() => {
    const byStatus = new Map<string, NonNullable<typeof harnesses.data>>();
    for (const harness of harnesses.data ?? []) {
      const key = harness.implementationStatus;
      byStatus.set(key, [...(byStatus.get(key) ?? []), harness]);
    }
    return [...byStatus.entries()].sort((a, b) => statusRank(a[0]) - statusRank(b[0]));
  })();

  return (
    <div className="space-y-6">
      <PageHeader
        title="Harnesses"
        description="A harness is the program a worker uses to drive the model: it reads the agent's instructions, calls the model and uses the tools. A run needs a worker that offers the chosen harness."
      />
      <WorkerPages />

      {readyNames.length ? (
        <Callout tone="info" title={`Ready here: ${readyNames.join(", ")}`}>
          {liveCount
            ? "A harness is ready when ORBIT supports it and a worker that offers it is online."
            : "ORBIT supports these, but no worker is online, so nothing can run yet."}{" "}
          <LearnMore doc="guide/harnesses#implementation-status" />
        </Callout>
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
        groups.map(([status, items]) => {
          const section = STATUS_SECTION[status] ?? { title: titleCase(status), description: "" };
          return (
            <Section
              key={status}
              title={section.title}
              count={items.length}
              description={section.description}
            >
              <div className="grid gap-3 sm:grid-cols-2">
                {items.map((harness) => {
                  const capabilities = (harness.descriptor?.capabilities ?? {}) as Record<
                    string,
                    unknown
                  >;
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
                  const unavailable = harness.implementationStatus !== "available";

                  return (
                    <Card key={harness.kind} className="flex flex-col p-5">
                      <div className="flex items-start justify-between gap-3">
                        <div className="flex min-w-0 items-center gap-3">
                          <span
                            className={cn(
                              "flex h-9 w-9 shrink-0 items-center justify-center rounded-lg",
                              unavailable ? "bg-muted text-muted-foreground" : "bg-primary/10 text-primary",
                            )}
                          >
                            <Cpu className="h-5 w-5" />
                          </span>
                          <div className="min-w-0">
                            <h3 className="truncate text-[15px] font-semibold">{harness.name}</h3>
                            <p className="truncate font-mono text-xs text-muted-foreground">
                              {harness.kind}
                            </p>
                          </div>
                        </div>
                        <ImplementationBadge status={harness.implementationStatus} />
                      </div>

                      <p className="mt-3 text-sm text-muted-foreground">{harness.description}</p>

                      {modes.length || timeout ? (
                        <div className="mt-3 flex flex-wrap gap-1.5">
                          {modes.map((mode) => (
                            <Badge key={mode} variant="secondary">
                              {humanizeIdentifier(mode)}
                            </Badge>
                          ))}
                          {timeout ? <Badge variant="outline">Timeout up to {timeout} s</Badge> : null}
                        </div>
                      ) : null}

                      <ul
                        aria-label={`${harness.name} capabilities`}
                        className="mt-4 grid grid-cols-1 gap-x-4 gap-y-1.5 border-t pt-4 min-[420px]:grid-cols-2"
                      >
                        {flags.map(([label, enabled]) => (
                          <li
                            key={label}
                            className={cn(
                              "flex items-center gap-2 text-[13px]",
                              enabled ? "text-foreground" : "text-muted-foreground",
                            )}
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

                      <div className="mt-4 flex flex-wrap items-center gap-x-4 gap-y-2 border-t pt-4 text-[13px] text-muted-foreground">
                        <span>{harness.enabled ? "Enabled" : "Disabled"}</span>
                        <span
                          className="inline-flex items-center gap-1.5"
                          title={harness.health.message ?? undefined}
                        >
                          Health: <Status meta={healthMeta(harness.health.status)} />
                          {harness.health.reportedAt ? (
                            <span className="sr-only sm:not-sr-only">
                              · {relativeTime(harness.health.reportedAt)}
                            </span>
                          ) : null}
                        </span>
                        {harness.descriptor?.docsUrl ? (
                          <a
                            href={harness.descriptor.docsUrl}
                            target="_blank"
                            rel="noreferrer"
                            className="ml-auto inline-flex items-center gap-1 font-medium text-primary hover:underline"
                          >
                            Documentation <ExternalLink className="h-3.5 w-3.5" aria-hidden />
                            <span className="sr-only">(opens in a new tab)</span>
                          </a>
                        ) : null}
                      </div>
                    </Card>
                  );
                })}
              </div>
            </Section>
          );
        })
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
