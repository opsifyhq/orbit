"use client";

import Link from "next/link";
import { useEffect, useRef } from "react";
import { useQuery } from "@tanstack/react-query";

import { useCan } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { StatusGlyph } from "@/components/ui/status";
import { api } from "@/lib/api";
import { queryKeys, unwrap, useDefaultHarness, useHarnesses, useMeta, useWorkerProfiles, useWorkers } from "@/lib/queries";
import { whoCan } from "@/lib/role-can";
import {
  ACTIVE_EXECUTION_STATUSES,
  blockingRunState,
  concurrencyRefusalSentence,
  runsInTheWay,
  type StartRefusal,
  harnessLabel,
  harnessWorkerNote,
  noWorkerSentence,
  noWorkerTitle,
  onlyOnlineHarness,
  workerCheck,
  workerNextStep,
  workerOnlineSentence,
  type WorkerCheck,
} from "@/lib/worker-readiness";
import { relativeTime } from "@/lib/utils";

/**
 * Which workers are online, for every screen that starts a run (#950 U2). The answers
 * come from `lib/worker-readiness`; this only loads the lists and the role.
 */
export function useWorkerReadiness() {
  const workers = useWorkers();
  // A worker started from a worker setup limited to some agents takes only their runs.
  const setups = useWorkerProfiles();
  // A failed read keeps the old list in `data`: then the setups are not known.
  const knownSetups = setups.isError ? undefined : setups.data;
  // A worker from a setup made after the list was read: read the list again, once per setup.
  const asked = useRef(new Set<string>());
  const refetchSetups = setups.refetch;
  useEffect(() => {
    if (!workers.data || !knownSetups) return;
    const missing = workers.data
      .map((worker) => worker.profileId)
      .filter((id): id is string => Boolean(id) && !knownSetups.some((setup) => setup.id === id) && !asked.current.has(id!));
    if (!missing.length) return;
    for (const id of missing) asked.current.add(id);
    void refetchSetups();
  }, [workers.data, knownSetups, refetchSetups]);
  const harnesses = useHarnesses();
  const { defaultHarness, known: defaultKnown } = useDefaultHarness();
  // Worker setups are changed with the same permission as settings.
  const canManage = useCan("settings:write");
  const ask = whoCan("settings:write");
  // Undefined until known, and on an older API: then nothing is said about it.
  const meta = useMeta().data;
  const launcher: boolean | undefined = meta?.features.workerLauncher;
  return {
    /** Whether ORBIT can start workers itself on this installation. */
    launcher,
    /** Where its launcher starts workers, when the installation says. */
    launcherTarget: meta?.launcherTarget,
    /** Where someone who can manage workers gets one online for this harness. */
    nextStep: (harness?: string | null, placement?: string | null, agentId?: string | null) =>
      workerNextStep({ launcher, setups: knownSetups, harness, placement, agentId }),
    /** The one harness that can run this agent now, when it has none and no default is set. */
    onlyHarness: (placement?: string | null, agentId?: string | null) =>
      onlyOnlineHarness(workers.data, harnesses.data, placement, { agentId, setups: knownSetups }),
    /** Undefined until the worker list has loaded: "not known", never "no worker". */
    workers: workers.data,
    /** Undefined until the worker setups have loaded, or when they cannot be read. */
    setups: knownSetups,
    harnesses: harnesses.data,
    defaultHarness,
    defaultKnown,
    canManageWorkers: canManage.allowed,
    /** True once the role is known, so "ask an Owner" never flashes at an Owner. */
    roleKnown: !canManage.loading,
    ask,
    /**
     * With `agentId`, only workers whose setup takes that agent's runs count, and the
     * answer is "unknown" when that cannot be read. Without one (a team), every worker counts.
     */
    check: (harness: string | null | undefined, placement?: string | null, agentId?: string | null): WorkerCheck =>
      workerCheck(workers.data, harness, placement, { agentId, setups: knownSetups }),
    note: (harness: string, placement?: string | null, agentId?: string | null) =>
      harnessWorkerNote(workers.data, harness, placement, { agentId, setups: knownSetups }),
    name: (harness: string | null | undefined) => harnessLabel(harness, harnesses.data),
    /** A fresh answer for the moment of submit; undefined when the list cannot be read. */
    refetchWorkers: async () => {
      const fresh = await workers.refetch();
      // A failed read keeps the old list in `data`: that is not a fresh answer.
      return fresh.isError ? undefined : fresh.data;
    },
    /** The same for the worker setups. */
    refetchSetups: async () => {
      const fresh = await setups.refetch();
      return fresh.isError ? undefined : fresh.data;
    },
  };
}

/**
 * Whether a worker can take a run on this harness now, said before submit. One quiet
 * line when one is online; a warning that says what happens and who can fix it when not.
 */
export function WorkerStatus({
  check,
  startsOne,
  agentId,
  placement,
  className,
}: {
  check: WorkerCheck;
  /** This screen starts a worker itself after submit, for a role that may. */
  startsOne?: boolean;
  agentId?: string | null;
  placement?: string | null;
  className?: string;
}) {
  const readiness = useWorkerReadiness();
  if (check.state === "online") {
    return (
      <p className={`flex items-center gap-2 text-[13px] text-muted-foreground ${className ?? ""}`}>
        <StatusGlyph shape="solid" tone="success" />
        {workerOnlineSentence(check.harness, check.count, readiness.harnesses)}
      </p>
    );
  }
  if (check.state !== "offline" || !readiness.roleKnown) return null;
  const step = readiness.nextStep(check.harness, placement, agentId);
  return (
    <Callout
      tone="warning"
      className={className}
      title={noWorkerTitle(check.harness, readiness.harnesses)}
      action={
        readiness.canManageWorkers ? (
          <Button asChild size="sm" variant="outline">
            <Link href={step.href}>{step.label}</Link>
          </Button>
        ) : undefined
      }
    >
      {noWorkerSentence({ canManageWorkers: readiness.canManageWorkers, ask: readiness.ask, startsOne, launcher: readiness.launcher })}
    </Callout>
  );
}

/**
 * The agent's limit refused a run. Stays on screen, says it in a sentence and links to
 * the runs that are in the way; their own pages carry Cancel.
 */
export function ConcurrencyNotice({
  agentId,
  agentName,
  refusal,
  className,
}: {
  agentId: string;
  agentName: string;
  refusal: StartRefusal;
  className?: string;
}) {
  const canCancel = useCan("executions:cancel");
  const blocking = useQuery({
    // An executions list key, so every change to executions refreshes it.
    queryKey: queryKeys.executions({ agentId, status: ACTIVE_EXECUTION_STATUSES, limit: 50, blocking: true }),
    queryFn: async () =>
      unwrap(
        await api.GET("/api/v1/executions", {
          params: { query: { agentId, status: ACTIVE_EXECUTION_STATUSES, limit: 50 } },
        }),
      ).items,
    refetchInterval: 10_000,
  });
  const runs = runsInTheWay(blocking.data ?? [], refusal);
  // The refusal can land below the fold of a dialog or a long form: bring it into view.
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    box.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, []);
  return (
    <div ref={box}>
    <Callout tone="danger" className={className} title="This run was not started">
      <p>{concurrencyRefusalSentence(agentName, refusal)}</p>
      {runs.length ? (
        <ul className="mt-2 space-y-1.5">
          {runs.map((run) => (
            <li key={run.id} className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
              <span className="min-w-0">
                {blockingRunState(run.status, run.waitingForApproval)}, created {relativeTime(run.createdAt)}
              </span>
              <Link
                href={`/executions/${run.id}`}
                className="font-medium text-primary underline-offset-4 hover:underline"
              >
                {canCancel.allowed ? "Open it to cancel" : "Open it"}
              </Link>
            </li>
          ))}
        </ul>
      ) : blocking.isLoading ? (
        <p className="mt-2">Looking for the run that is in the way.</p>
      ) : blocking.isError ? (
        <p className="mt-2">
          The run that is in the way could not be loaded.{" "}
          <Link href={`/executions?agent=${agentId}&status=active`} className="font-medium text-primary underline-offset-4 hover:underline">
            Open this agent&apos;s executions
          </Link>
        </p>
      ) : (
        <p className="mt-2">Nothing is in the way any more. Try again.</p>
      )}
      {runs.length && !canCancel.allowed && !canCancel.loading ? (
        <p className="mt-2">{canCancel.reason("cancel an execution")}</p>
      ) : null}
    </Callout>
    </div>
  );
}
