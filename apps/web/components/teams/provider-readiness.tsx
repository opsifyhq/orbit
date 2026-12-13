"use client";

import Link from "next/link";
import { RotateCw } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { errorMessage } from "@orbit/api-client";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { DescriptionList } from "@/components/ui/description-list";
import { Skeleton } from "@/components/ui/skeleton";
import {
  codeHostName,
  decisionView,
  permissionView,
  problemText,
  profileLabel,
  readinessState,
  workerReason,
  type ProviderReadiness,
} from "@/lib/readiness";
import { getReadiness } from "@/lib/teams";

/**
 * Whether a team's GitHub or GitLab work can start, checked before it does: the
 * instance, what the credential may do there, which check needs which tool, and
 * which worker may take the work. Renders nothing for a team without such a source.
 */
export function ProviderReadinessPanel({ teamId, enabled }: { teamId: string; enabled: boolean }) {
  const readiness = useQuery({
    queryKey: ["team-readiness", teamId],
    queryFn: () => getReadiness(teamId),
    enabled,
    // Workers come and go; the code host is asked again with each look.
    refetchInterval: 60_000,
  });
  if (!enabled) return null;
  if (readiness.isLoading) {
    return (
      <Card>
        <CardHeader>
          <CardTitle as="h2">Readiness</CardTitle>
        </CardHeader>
        <CardContent>
          <Skeleton className="h-24" />
        </CardContent>
      </Card>
    );
  }
  if (readiness.isError || !readiness.data) {
    return (
      <Callout
        tone="danger"
        title="Readiness could not be checked"
        action={
          <Button size="sm" variant="outline" onClick={() => void readiness.refetch()}>
            Try again
          </Button>
        }
      >
        {errorMessage(readiness.error)}
      </Callout>
    );
  }
  return (
    <ProviderReadinessCard
      view={readiness.data}
      checking={readiness.isFetching}
      onCheck={() => void readiness.refetch()}
    />
  );
}

/** The card itself, without data loading. */
export function ProviderReadinessCard({
  view,
  checking,
  onCheck,
}: {
  view: ProviderReadiness;
  checking: boolean;
  onCheck: () => void;
}) {
  if (!view.codeHost) return null;
  const host = codeHostName(view.codeHost);
  const state = readinessState(view);
  const profile = profileLabel(view.profile);
  const permission = permissionView(view.permission.status);
  const blocking = view.problems.filter((problem) => problem.blocking);
  const notes = view.problems.filter((problem) => !problem.blocking);
  return (
    <Card>
      <CardHeader className="gap-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <CardTitle as="h2">Readiness</CardTitle>
            <Badge variant={state.tone}>{state.label}</Badge>
          </div>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label="Check readiness again"
            title="Check again"
            loading={checking}
            onClick={onCheck}
          >
            <RotateCw />
          </Button>
        </div>
        <p className="break-words text-sm text-muted-foreground">{state.summary}</p>
      </CardHeader>
      <CardContent className="space-y-4">
        {blocking.length ? (
          <ul className="space-y-2" aria-label="What to fix">
            {blocking.map((problem) => (
              <li
                key={problem.code + problem.message}
                className="break-words rounded-lg border border-warning/40 bg-warning/10 px-3 py-2 text-[13px]"
              >
                {problemText(problem, view)}
              </li>
            ))}
          </ul>
        ) : null}
        <DescriptionList
          items={[
            {
              label: `${host} instance`,
              value: view.host ?? "Not set on the connection",
              mono: Boolean(view.host),
            },
            view.target ? { label: "Reads", value: view.target, mono: true } : null,
            view.scope.length ? { label: "Connection allows", value: view.scope.join(", "), mono: true } : null,
            {
              label: "Access",
              value: (
                <span className="inline-flex flex-wrap items-center justify-end gap-1.5">
                  {view.permission.access ? <span>{view.permission.access}</span> : null}
                  <Badge variant={permission.tone}>{permission.label}</Badge>
                </span>
              ),
            },
            profile ? { label: "Profile", value: profile.label } : null,
            view.checks.length
              ? {
                  label: "Required checks",
                  value: view.checks
                    .map((check) => (check.runtime ? `${check.id} (needs ${check.runtime})` : `${check.id} (unknown)`))
                    .join(", "),
                }
              : null,
          ]}
        />
        {permission.label !== "Sufficient" && view.permission.detail ? (
          <p className="break-words text-[13px] text-muted-foreground">{view.permission.detail}</p>
        ) : null}
        {profile ? <p className="break-words text-[13px] text-muted-foreground">{profile.detail}</p> : null}

        {view.capabilities.length ? (
          <section aria-label="What the agent may do">
            <h3 className="mb-1.5 text-[13px] font-medium">What the first agent may do on {host}</h3>
            <ul className="divide-y rounded-lg border">
              {view.capabilities.map((capability) => {
                const decision = decisionView(capability.decision);
                return (
                  <li key={capability.capability} className="flex items-center justify-between gap-3 px-3 py-2">
                    <span className="min-w-0 break-all font-mono text-xs">{capability.capability}</span>
                    <Badge variant={decision.tone} className="shrink-0">
                      {decision.label}
                    </Badge>
                  </li>
                );
              })}
            </ul>
          </section>
        ) : null}

        {view.profile ? (
          <section aria-label="Workers">
            <h3 className="mb-1.5 text-[13px] font-medium">Workers</h3>
            {view.workers.length ? (
              <ul className="divide-y rounded-lg border">
                {view.workers.map((worker) => {
                  const reason = workerReason(worker, view.codeHost);
                  return (
                    <li key={worker.workerId} className="space-y-1 px-3 py-2">
                      <div className="flex items-center justify-between gap-3">
                        <span className="min-w-0 truncate font-mono text-xs" title={worker.workerId}>
                          {worker.workerId}
                        </span>
                        <Badge variant={worker.eligible ? "success" : "secondary"} className="shrink-0">
                          {worker.eligible ? "May take it" : "Will not take it"}
                        </Badge>
                      </div>
                      <p className="break-words text-xs text-muted-foreground">
                        {[worker.profile, worker.version ? `v${worker.version}` : "version unknown"]
                          .filter(Boolean)
                          .join(" · ")}
                      </p>
                      {reason ? <p className="break-words text-[13px]">{reason}</p> : null}
                    </li>
                  );
                })}
              </ul>
            ) : (
              <p className="text-[13px] text-muted-foreground">
                No worker has reported in.{" "}
                <Link className="underline" href="/workers">
                  Workers
                </Link>
              </p>
            )}
          </section>
        ) : null}

        {notes.length ? (
          <ul className="space-y-1.5 border-t pt-3 text-[13px] text-muted-foreground" aria-label="Notes">
            {notes.map((problem) => (
              <li key={problem.code + problem.message} className="break-words">
                {problemText(problem, view)}
              </li>
            ))}
          </ul>
        ) : null}
      </CardContent>
    </Card>
  );
}
