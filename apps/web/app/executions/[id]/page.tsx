"use client";

export const dynamic = "force-dynamic";
export const dynamicParams = true;

import { useCan } from "@/components/role-gate";
import { ConcurrencyNotice, useWorkerReadiness } from "@/components/worker-readiness";
import { aWorker, cancelDialogWords, concurrencyRefusal, rerunWithoutWorkerWords, type StartRefusal } from "@/lib/worker-readiness";
import { LoadFailure } from "@/components/load-failure";
import Link from "next/link";
import { useParams, useRouter, useSearchParams } from "next/navigation";
import { Suspense, useEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Ban, Bot, Check, Copy, CornerDownRight, RotateCw, Workflow, X } from "lucide-react";
import { toast } from "sonner";

import { executionTask, executionTitle } from "@/components/executions/execution-row";
import { ActionNotice } from "@/components/action-notice";
import { RunAgentDialog } from "@/components/agents/run-agent-dialog";
import { Badge } from "@/components/ui/badge";
import { DataPanel } from "@/components/executions/data-panel";
import { ExecutionTimeline } from "@/components/executions/execution-timeline";
import { StoredArtifacts } from "@/components/executions/stored-artifacts";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { DescriptionList } from "@/components/ui/description-list";
import { Disclosure } from "@/components/ui/disclosure";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { Status } from "@/components/ui/status";
import { ExecutionStatusBadge } from "@/components/ui/status-badge";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { api } from "@/lib/api";
import { copyText } from "@/lib/browser";
import { errorStatus, request } from "@/lib/http";
import {
  queryKeys,
  unwrap,
  useApprovals,
  useExecution,
  useExecutionEvents,
  useWorkers,
} from "@/lib/queries";
import { useExecutionStream } from "@/lib/use-execution-stream";
import { errorMessage } from "@orbit/api-client";
import {
  formatDateTime,
  formatDuration,
  formatTimeout,
  formatTokens,
  isTerminalStatus,
  plural,
  relativeTime,
  titleCase,
} from "@/lib/utils";
import { brandName, capabilityLabel, humanizeIdentifier } from "@/lib/presentation";
import { actionCounts, dispatchedModel, lastAgentMessage, runActions, runAgainWords } from "@/lib/execution-events";
import { ApprovalDetails } from "@/components/approvals/approval-details";
import { ExecutionProposals } from "@/components/execution-proposals";
import { gitReview } from "@/lib/approval-arguments";
import type { ExecutionEventRecord, ExecutionRecord } from "@/lib/types";
import { joinTools, unmetRequirement, type ToolReport } from "@/lib/worker-tools";
import { guaranteeWait } from "@/lib/readiness";
import { actionMarkers, continuedRunId, hasOutput, runContinuing, runIdParam, runTabName, runWhen, sessionNeighbours, waitingForApproval, decisionLine, startedBy } from "@/lib/run-view";

/** Reasons the runtime stopped a worker container; the run's outcome is unknown. */
const WORKER_TERMINATION_CODES = ["worker_oom", "worker_evicted", "worker_exited", "worker_lost"];

/** Outcomes the platform decided on, worded for the person reading the run. */
const PLATFORM_ERROR_TEXT = new Map<string, string>([
  [
    "worker_did_not_start",
    "A worker took this run but never started it, so ORBIT ended it. This usually means the worker could not read the run, for example because it is older than the platform, or that its container never started, for example because its image could not be pulled. Nothing ran, so the run can be retried. Its logs and launches in Workers say more.",
  ],
  [
    "worker_oom",
    "The worker container was OOMKilled. Increase the worker setup memory limit, then check for side effects before running it again.",
  ],
  [
    "worker_evicted",
    "The worker pod was evicted by the cluster (node pressure or a drain). Check for side effects before running it again.",
  ],
  [
    "worker_exited",
    "The worker container exited unexpectedly. Check its logs in Workers and any side effects before running it again.",
  ],
  [
    "worker_lost",
    "The worker running this stopped responding, restarted or was lost, so the outcome is unknown. Check whether it made any changes before running it again.",
  ],
  [
    "harness_unresponsive",
    "The worker is still online but stopped reporting this run, so the outcome is unknown. Check whether it made any changes before running it again.",
  ],
]);

export default function ExecutionDetailPage() {
  // Event filters read the URL; keep the rest of the page prerenderable.
  return (
    <Suspense fallback={<DetailSkeleton />}>
      <ExecutionDetail />
    </Suspense>
  );
}

function ExecutionDetail() {
  const params = useParams<{ id: string }>();
  const executionId = params.id;
  const router = useRouter();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  // Cancel, run again, follow up and deciding an approval show only to a role that can.
  const canCancel = useCan("executions:cancel");
  const canRun = useCan("executions:create");
  const canDecide = useCan("approvals:decide");
  const executionQuery = useExecution(executionId);
  const eventsQuery = useExecutionEvents(executionId);
  // The stream continues where the fetched page ends instead of replaying all of it.
  // If that fetch fails the stream still starts, from the beginning.
  const fetchedThrough = eventsQuery.data?.items.at(-1)?.seq ?? 0;
  const terminalFromRest = executionQuery.data
    ? isTerminalStatus(executionQuery.data.status)
    : false;
  const live = useExecutionStream(executionId, {
    // A finished run needs no live connection, unless its history was too long to read
    // in full: then the stream replays the rest and closes. Staying off when the history
    // request fails prevents a reconnect loop with no cursor to resume from.
    enabled:
      !eventsQuery.isLoading && (!terminalFromRest || eventsQuery.data?.complete === false),
    afterSeq: fetchedThrough,
  });
  const workers = useWorkers();
  const readiness = useWorkerReadiness();
  // The agent's limit refused "Run again"; it stays on the page with the run in the way.
  const [rerunLimit, setRerunLimit] = useState<StartRefusal | null>(null);

  // The stream's snapshot is only sent on connect and at the end; the polled record
  // catches changes in between. Show whichever is newer.
  const execution =
    live.execution && executionQuery.data
      ? Date.parse(executionQuery.data.updatedAt) > Date.parse(live.execution.updatedAt)
        ? executionQuery.data
        : live.execution
      : (live.execution ?? executionQuery.data);
  const events = useMemo(() => {
    const merged = new Map<number, ExecutionEventRecord>();
    for (const event of eventsQuery.data?.items ?? []) merged.set(event.seq, event);
    for (const event of live.events) merged.set(event.seq, event);
    return [...merged.values()].sort((a, b) => a.seq - b.seq);
  }, [eventsQuery.data, live.events]);
  // A worker keeps the run "running" while it waits for a person, so the events say it:
  // a request that has no answer yet. Older runs carry the status itself.
  const waitingOnPerson =
    Boolean(execution) &&
    !isTerminalStatus(execution!.status) &&
    (execution!.status === "awaiting_approval" || waitingForApproval(events));
  // Only a run that is waiting can have a pending approval: nothing to poll otherwise.
  const pendingApprovals = useApprovals("pending", {
    // The approval list is for roles that decide; anyone else reads who can, below.
    enabled: waitingOnPerson && canDecide.allowed,
    // Asked for by execution: a long org-wide queue cannot hide this run's request.
    executionId,
  });
  const pendingApproval = waitingOnPerson
    ? pendingApprovals.data?.find((approval) => approval.executionId === executionId)
    : undefined;
  // Who decided what this run asked for, for the Details card.
  const ended = Boolean(execution) && isTerminalStatus(execution!.status);
  const decidedApprovals = useApprovals("decided", {
    enabled: canDecide.allowed && events.some((event) => /^approval /.test(event.message)),
    executionId,
    refetchInterval: ended ? false : 5_000,
  });
  // The run a follow-up continues: what the run itself says, or, for older runs, a shared
  // harness session or the address the follow-up dialog opened this page with.
  const fromParam = runIdParam(useSearchParams().get("from"));
  const sessionAgentId = execution && !execution.teamRunId ? execution.agentId : undefined;
  const sessionRuns = useQuery({
    queryKey: queryKeys.executions({ agentId: sessionAgentId, limit: 50, purpose: "session" }),
    queryFn: async () =>
      unwrap(await api.GET("/api/v1/executions", { params: { query: { agentId: sessionAgentId, limit: 50 } } })).items,
    enabled: Boolean(sessionAgentId),
    staleTime: 30_000,
  });
  const neighbours = execution
    ? sessionNeighbours(execution, sessionRuns.data ?? [])
    : { previous: null, next: null };
  const continuesId = (execution && continuedRunId(execution)) ?? neighbours.previous?.id ?? (fromParam && fromParam !== executionId ? fromParam : null);
  const followedById = runContinuing(executionId, sessionRuns.data ?? [])?.id ?? neighbours.next?.id ?? null;
  // What was refused or failed and needs the person: it stays until dismissed or retried.
  const [problem, setProblem] = useState<{ title: string; message: string } | null>(null);
  // The approval decided on this page a moment ago. The run still reads "waiting" until
  // the worker reports, so the page says what was decided instead of asking again.
  const [decided, setDecided] = useState<{
    approvalId: string;
    decision: "approved" | "rejected";
    /** How many requests the run had made when this one was decided. */
    requests: number;
  } | null>(null);
  const pendingApprovalId = pendingApproval?.id;
  const approvalRequests = useMemo(
    () => events.filter((event) => /^approval requested/.test(event.message)).length,
    [events],
  );
  const approvalRequestsRef = useRef(approvalRequests);
  approvalRequestsRef.current = approvalRequests;
  useEffect(() => {
    // Forgotten once the run moves on, or when it asks for something else: another
    // request in this person's list, or a later request in the run's events.
    if (
      decided &&
      (!waitingOnPerson ||
        approvalRequests > decided.requests ||
        (pendingApprovalId && pendingApprovalId !== decided.approvalId))
    ) {
      setDecided(null);
    }
  }, [decided, waitingOnPerson, approvalRequests, pendingApprovalId]);
  const justDecided =
    decided && waitingOnPerson && (!pendingApprovalId || pendingApprovalId === decided.approvalId) ? decided : null;
  useResourceTitle(
    execution ? runTabName(executionTitle(execution), executionTask(execution), execution.status) : null,
    "Executions",
  );

  const lastSaid = useMemo(() => lastAgentMessage(events), [events]);
  const model = useMemo(() => dispatchedModel(events), [events]);
  const actions = useMemo(() => runActions(events), [events]);

  const cancel = useMutation({
    mutationFn: async () =>
      unwrap(
        await api.POST("/api/v1/executions/{execution_id}/cancel", {
          params: { path: { execution_id: executionId } },
        }),
      ),
    onSuccess: () => {
      toast.success("Cancellation requested");
      void queryClient.invalidateQueries({ queryKey: queryKeys.execution(executionId) });
      void queryClient.invalidateQueries({ queryKey: queryKeys.executions() });
    },
    onMutate: () => setProblem(null),
    onError: (error) => setProblem({ title: "The run was not cancelled", message: errorMessage(error) }),
  });

  // The API re-queues the execution with its original input and harness.
  const rerun = useMutation({
    mutationFn: async () =>
      request<{ id: string }>(`/api/v1/executions/${executionId}/rerun`, { method: "POST" }),
    onSuccess: (created) => {
      toast.success("Execution queued");
      void queryClient.invalidateQueries({ queryKey: queryKeys.executions() });
      router.push(`/executions/${created.id}`);
    },
    onMutate: () => {
      setRerunLimit(null);
      setProblem(null);
    },
    onError: (error) => {
      const refusal = concurrencyRefusal(error);
      if (refusal) setRerunLimit(refusal);
      else setProblem({ title: "The run was not started again", message: errorMessage(error) });
    },
  });

  const decideApproval = useMutation({
    mutationFn: async ({
      approvalId,
      decision,
    }: {
      approvalId: string;
      decision: "approved" | "rejected";
    }) =>
      unwrap(
        await api.POST(
          decision === "approved"
            ? "/api/v1/approvals/{approval_id}/approve"
            : "/api/v1/approvals/{approval_id}/reject",
          {
            params: { path: { approval_id: approvalId } },
            body: {},
          },
        ),
      ),
    onSuccess: (_, variables) => {
      toast.success(variables.decision === "approved" ? "Approved" : "Rejected");
      setDecided({ ...variables, requests: approvalRequestsRef.current });
      void queryClient.invalidateQueries({ queryKey: queryKeys.approvalLists });
      void queryClient.invalidateQueries({ queryKey: queryKeys.execution(executionId) });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
    },
    onMutate: () => setProblem(null),
    onError: (error) => {
      setProblem({ title: "Your decision was not recorded", message: errorMessage(error) });
      // Someone else may have decided, or the request expired: show what is true now.
      void queryClient.invalidateQueries({ queryKey: queryKeys.approvalLists });
    },
  });

  const liveStatus = live.execution?.status;
  useEffect(() => {
    if (liveStatus && isTerminalStatus(liveStatus)) {
      void queryClient.invalidateQueries({ queryKey: queryKeys.execution(executionId) });
      // The cached history ends where the page first read it; the stream holds the rest.
      // Mark it stale without rereading it now, so coming back to this run reads it whole.
      void queryClient.invalidateQueries({
        queryKey: queryKeys.executionEvents(executionId),
        refetchType: "none",
      });
      void queryClient.invalidateQueries({ queryKey: queryKeys.executions() });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      // An approved action may have failed since the decision was read.
      void queryClient.invalidateQueries({ queryKey: queryKeys.approvalLists });
    }
  }, [liveStatus, executionId, queryClient]);

  if (executionQuery.isLoading && !execution) return <DetailSkeleton />;

  if (!execution) {
    return (
      <LoadFailure
        noun="execution"
        error={executionQuery.error}
        status={errorStatus(executionQuery.error) ?? live.fatal?.status}
        message={executionQuery.error ? errorMessage(executionQuery.error) : live.fatal?.message}
        back={{ href: "/executions", label: "Back to executions" }}
        onRetry={() => void executionQuery.refetch()}
        retrying={executionQuery.isFetching}
      />
    );
  }

  const active = !isTerminalStatus(execution.status);
  const task = executionTask(execution);
  const usage = (execution.usage && typeof execution.usage === "object" ? execution.usage : {}) as {
    inputTokens?: number;
    outputTokens?: number;
  };
  const errorCode = (execution.error as { code?: string } | null)?.code;
  const errorText = !execution.error
    ? null
    : (PLATFORM_ERROR_TEXT.get(errorCode ?? "") ??
      String((execution.error as { message?: string }).message ?? "Unknown error"));

  const errorInfo = (execution.error ?? {}) as {
    kind?: string;
    retryable?: boolean;
    workerName?: string;
    restartCount?: number;
    terminatedAt?: string;
    exitCode?: number;
  };
  const terminatedByRuntime = WORKER_TERMINATION_CODES.includes(errorCode ?? "");
  const lostByWorker = terminatedByRuntime || errorCode === "harness_unresponsive";
  const terminationMeta = terminatedByRuntime
    ? [
        errorInfo.workerName ? `Worker/pod ${errorInfo.workerName}` : null,
        typeof errorInfo.exitCode === "number" ? `Exit code ${errorInfo.exitCode}` : null,
        typeof errorInfo.restartCount === "number" ? `Restarts ${errorInfo.restartCount}` : null,
        errorInfo.terminatedAt ? `Terminated ${relativeTime(errorInfo.terminatedAt)}` : null,
      ]
        .filter(Boolean)
        .join(" · ")
    : "";
  const errorMeta =
    execution.error && execution.status !== "cancelled"
    ? [
        // "execution_failed" only repeats the status already in the title.
        errorInfo.kind && errorInfo.kind !== `execution_${execution.status}`
          ? humanizeIdentifier(errorInfo.kind)
          : null,
        errorInfo.retryable === true
          ? "Running it again may succeed."
          : errorInfo.retryable === false && !lostByWorker
            ? "Running it again unchanged will fail the same way."
            : null,
        lostByWorker ? "Check for side effects before using Run again." : null,
      ]
        .filter((part): part is string => Boolean(part))
        .map((part) => (part.endsWith(".") ? part : `${part}.`))
        .join(" ")
    : "";

  // The record may be a moment behind the events, so either says it.
  const markers = actionMarkers(
    { actionNotDone: execution.actionNotDone, actionUnknown: execution.actionUnknown || actions.unknown.length > 0 },
    active,
  );
  // A long history is read by the stream: only its end says that nothing else was done.
  const historyRead =
    !active && (eventsQuery.data?.complete || Boolean(live.execution && isTerminalStatus(live.execution.status)));
  const counts = actionCounts(actions, Boolean(historyRead));

  const waitedForApproval = events.some((event) => /^approval requested/.test(event.message));

  // A run cancelled while it waited is ended by the platform with no event of its own.
  // A run a worker took and never started has its own event; this is only for one nobody took.
  const cancelledWaiting =
    execution.status === "cancelled" &&
    !execution.startedAt &&
    !errorText &&
    !events.some((event) => /dispatched to harness|worker that took|worker took/.test(event.message));

  /**
   * "Run again" repeats the task with the same harness. Ask first when this run changed
   * something, or may have, and when no worker is online to take another.
   */
  async function runAgain() {
    const repeats = runAgainWords(actions);
    if (repeats && !(await confirm(repeats))) return;
    const check = readiness.check(execution!.harnessKind, execution!.placement, execution!.agentId);
    if (check.state === "offline") {
      const confirmed = await confirm(
        rerunWithoutWorkerWords(
          check.harness,
          { canManageWorkers: readiness.canManageWorkers, ask: readiness.ask },
          readiness.harnesses,
        ),
      );
      if (!confirmed) return;
    }
    rerun.mutate();
  }

  // Workers are added and started by a role that can change settings; others read who to ask.
  const workerStep = readiness.nextStep(execution.harnessKind, execution.placement, execution.agentId);
  const workersButton = readiness.canManageWorkers ? (
    <Button asChild size="sm" variant="outline">
      <Link href={workerStep.href}>{workerStep.label}</Link>
    </Button>
  ) : undefined;

  // The notice above says what a queued run waits for; the timeline starts with its first event.
  const timeline = execution.status === "queued" && events.length <= 1 ? null : (
    <div className="space-y-2">
    {counts ? <p className="text-sm text-muted-foreground">{counts}</p> : null}
    <ExecutionTimeline
      closing={
        cancelledWaiting
          ? `Cancelled${execution.finishedAt ? ` ${relativeTime(execution.finishedAt)}` : ""} while it waited for a worker. It never started.`
          : undefined
      }
      events={events}
      active={active}
      connected={live.connected}
      status={execution.status}
      pendingApproval={waitingOnPerson}
    />
    </div>
  );

  const inputCard = (
    <Card className="overflow-hidden">
      <DataPanel title="Input" value={execution.input} preferText={task || undefined} empty="No input." />
    </Card>
  );
  const when = runWhen(execution);
  const artifacts = <StoredArtifacts executionId={execution.id} active={active} />;
  // A run that ends without a result (timeout, cancel) still said something on the way.
  const answer = hasOutput(execution.output) ? execution.output : null;
  const partial = !answer && !active ? lastSaid : null;
  const output = execution.status === "queued" ? null : (
    <Card className="min-w-0 overflow-hidden">
      <DataPanel
        title={partial ? "Last message from the agent" : "Output"}
        value={answer ?? partial}
        markdown
        empty={active ? "The answer appears here when the agent finishes." : "This run ended without an answer."}
      />
    </Card>
  );

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/executions", label: "Executions" }}
        title={executionTitle(execution)}
        description={task ? <span className="line-clamp-3">{task}</span> : "No task recorded"}
        meta={
          <>
            {waitingOnPerson ? (
              <Status meta={{ label: "Waiting for approval", tone: "warning", shape: "paused" }} />
            ) : (
              <ExecutionStatusBadge status={execution.status} />
            )}
            {markers.map((marker) => (
              <Badge key={marker} variant="warning">
                {marker}
              </Badge>
            ))}
            <Link
              href={`/agents/${execution.agentId}`}
              className="inline-flex items-center gap-1.5 text-[13px] font-medium text-foreground underline-offset-4 hover:underline"
            >
              <Bot className="h-3.5 w-3.5 text-muted-foreground" /> {execution.agentName}
            </Link>
            <span className="text-[13px] text-muted-foreground">
              {when.label} {relativeTime(when.at)}
              {when.note && execution.status !== "queued" ? `, ${when.note}` : ""}
            </span>
          </>
        }
        actions={
          active ? (
            !canCancel.allowed ? null : (
            <Button
              variant="outline"
              className="text-destructive hover:border-destructive/50 hover:bg-destructive/10"
              loading={cancel.isPending}
              onClick={async () => {
                // A run that has not started is not "running": the words follow its status.
                const confirmed = await confirm({ ...cancelDialogWords(execution.status, execution.startedAt), destructive: true });
                if (confirmed) cancel.mutate();
              }}
            >
              <Ban /> Cancel
            </Button>
            )
          ) : execution.teamRunId ? (
            // A team step ran with its team's connections and environment; on its own it
            // would not be the same run. The team run is what can be repeated.
            <Button asChild variant="outline">
              <Link href={`/agent-teams/runs/${execution.teamRunId}`}>
                <Workflow /> Open team run
              </Link>
            </Button>
          ) : task && canRun.allowed ? (
            <div className="flex flex-wrap gap-2">
              <RunAgentDialog
                agentId={execution.agentId}
                agentName={execution.agentName}
                defaultTask=""
                previousOutput={execution.output}
                sessionRef={execution.sessionRef}
                continues={{ id: execution.id, harness: execution.harnessKind, placement: execution.placement }}
                followUp
                triggerVariant="outline"
              />
              <Button variant="outline" loading={rerun.isPending} onClick={() => void runAgain()}>
                <RotateCw /> Run again
              </Button>
            </div>
          ) : null
        }
      />

      {rerunLimit ? (
        <ConcurrencyNotice agentId={execution.agentId} agentName={execution.agentName} refusal={rerunLimit} />
      ) : null}

      {problem ? (
        <ActionNotice title={problem.title} onDismiss={() => setProblem(null)}>
          {problem.message}
        </ActionNotice>
      ) : null}

      {continuesId || followedById ? (
        <p className="flex items-start gap-1.5 text-[13px] text-muted-foreground">
          <CornerDownRight className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span className="flex min-w-0 flex-wrap gap-x-4 gap-y-1">
            {continuesId ? (
              <span>
                This run continues an earlier one.{" "}
                <Link
                  href={`/executions/${continuesId}`}
                  className="font-medium text-primary underline-offset-4 hover:underline"
                >
                  Open the earlier run
                </Link>
              </span>
            ) : null}
            {followedById ? (
              <span>
                A later run continued this one.{" "}
                <Link
                  href={`/executions/${followedById}`}
                  className="font-medium text-primary underline-offset-4 hover:underline"
                >
                  Open the later run
                </Link>
              </span>
            ) : null}
          </span>
        </p>
      ) : null}

      {cancelledWaiting ? (
        <Callout tone="neutral" title="Cancelled while it waited">
          It was cancelled{execution.finishedAt ? ` ${relativeTime(execution.finishedAt)}` : ""} before a worker
          started it. Nothing was run.
        </Callout>
      ) : execution.harnessKind === "mock" ? (
        <Callout
          tone="neutral"
          title={
            execution.finishedAt
              ? "Simulated, no model was called"
              : execution.startedAt
                ? "Simulated, no model is called"
                : "This run will be simulated: no model will be called"
          }
        >
          {execution.finishedAt ? "This ran" : execution.startedAt ? "This runs" : "It is set to run"} on the mock harness. It
          shows that ORBIT works end to end, not what an agent would do; choose another harness to get real work.
        </Callout>
      ) : null}

      {waitingOnPerson && !canDecide.allowed && !canDecide.loading ? (
        <Callout tone="warning" title="Paused: waiting for approval">
          Nothing happens until someone approves or rejects the request. {canDecide.reason("decide approvals")}
        </Callout>
      ) : null}

      {justDecided ? (
        <Callout
          tone="info"
          title={
            justDecided.decision === "approved"
              ? "Approved, the agent is continuing."
              : "Rejected, the agent is told no."
          }
        />
      ) : null}

      {waitingOnPerson && canDecide.allowed && !pendingApproval && pendingApprovals.isFetched && !justDecided ? (
        // The request is not in this person's list (not theirs to see, or just decided).
        <Callout
          tone="warning"
          title="Paused: waiting for approval"
          action={
            <Button asChild size="sm" variant="outline">
              <Link href="/approvals">Open Approvals</Link>
            </Button>
          }
        >
          Nothing happens until someone approves or rejects the request.
        </Callout>
      ) : null}

      {pendingApproval && !justDecided ? (
        <Callout
          stickyAction
          tone="warning"
          title="Paused: waiting for approval"
          action={
            <div className="flex gap-2">
              <Button
                size="sm"
                variant="outline"
                className="text-destructive hover:border-destructive/50 hover:bg-destructive/10"
                loading={
                  decideApproval.isPending &&
                  decideApproval.variables?.approvalId === pendingApproval.id &&
                  decideApproval.variables?.decision === "rejected"
                }
                disabled={decideApproval.isPending}
                onClick={async () => {
                  // Asks once, as the Approvals page does (#950 U11).
                  const confirmed = await confirm({
                    title: "Reject this action?",
                    description:
                      "The agent is told no and carries on without it. This cannot be undone here. To give a reason, reject it on the Approvals page.",
                    confirmLabel: "Reject",
                    destructive: true,
                  });
                  if (confirmed) decideApproval.mutate({ approvalId: pendingApproval.id, decision: "rejected" });
                }}
              >
                <X /> Reject
              </Button>
              {gitReview(pendingApproval.requestedAction) ? (
                <Button asChild size="sm">
                  <Link href={`/approvals#approval-${pendingApproval.id}`}>Review change</Link>
                </Button>
              ) : (
                <Button
                  size="sm"
                  loading={
                    decideApproval.isPending &&
                    decideApproval.variables?.approvalId === pendingApproval.id &&
                    decideApproval.variables?.decision === "approved"
                  }
                  disabled={decideApproval.isPending}
                  onClick={async () => {
                    const confirmed = await confirm({
                      title: "Approve this action?",
                      description: "The agent carries it out as shown. This cannot be undone here.",
                      confirmLabel: "Approve",
                    });
                    if (confirmed) decideApproval.mutate({ approvalId: pendingApproval.id, decision: "approved" });
                  }}
                >
                  <Check /> Approve
                </Button>
              )}
            </div>
          }
        >
          The agent wants to{" "}
          <span className="font-medium text-foreground">
            {capabilityLabel(
              (pendingApproval.requestedAction as { capability?: string })?.capability,
            ).toLowerCase()}
          </span>
          . Nothing happens until someone approves or rejects it
          {pendingApproval.expiresAt ? `, and the request expires ${relativeTime(pendingApproval.expiresAt)}` : ""}.
          <div className="mt-3">
            <ApprovalDetails approval={pendingApproval} />
          </div>
        </Callout>
      ) : null}

      {errorText ? (
        <Callout
          tone={execution.status === "cancelled" ? "neutral" : "danger"}
          title={`Execution ${titleCase(execution.status).toLowerCase()}`}
        >
          {execution.status === "timed_out" ? (
            <p>
              It ran past the agent&apos;s {formatTimeout(execution.timeoutSeconds)} limit
              {waitedForApproval
                ? ". Time spent waiting for an approval is not counted. Raise the timeout in Agent Studio or give it a smaller task."
                : ". Raise the timeout in Agent Studio or give it a smaller task."}
            </p>
          ) : execution.status === "cancelled" ? (
            <p>It was stopped on request. Work done before that is not rolled back.</p>
          ) : (
            <>
              <p className="break-words text-foreground">{errorText}</p>
              {terminationMeta ? <p className="mt-1 text-[13px]">{terminationMeta}</p> : null}
              {errorMeta ? <p className="mt-1">{errorMeta}</p> : null}
            </>
          )}
        </Callout>
      ) : null}

      {execution.status === "queued" && guaranteeWait(execution.requiredGuarantees, workers.data ?? [])?.waiting ? (
        // A run under a completion policy that no online worker may take (#703).
        <Callout
          tone="warning"
          title="No worker may take this run"
          action={workersButton}
        >
          {guaranteeWait(execution.requiredGuarantees, workers.data ?? [])?.need}{" "}
          {guaranteeWait(execution.requiredGuarantees, workers.data ?? [])?.waiting}
        </Callout>
      ) : execution.status === "queued" ? (
        <Callout
          tone={missingToolsFor(execution, workers.data ?? []) ? "warning" : "info"}
          title={missingToolsFor(execution, workers.data ?? []) ? "No worker has the tools this run needs" : "Waiting for a worker"}
          action={workersButton}
        >
          {queuedHint(execution, workers.data ?? [], workers.isLoading, {
            canManageWorkers: readiness.canManageWorkers,
            roleKnown: readiness.roleKnown,
            ask: readiness.ask,
          })}{" "}
          {guaranteeWait(execution.requiredGuarantees, workers.data ?? [])?.need}
        </Callout>
      ) : null}

      {execution.status === "dispatched" && silentSince(execution, events) ? (
        <Callout
          tone="warning"
          title="Picked up, but not started"
          action={
            <Button asChild size="sm" variant="outline">
              <Link href="/workers">Workers</Link>
            </Button>
          }
        >
          A worker took this run {relativeTime(silentSince(execution, events)!)} and has not reported since.
          ORBIT ends it after 10 minutes without activity, or a minute after you cancel it. Its logs in Workers usually say why, for example a worker older than the platform.
        </Callout>
      ) : null}

      <div className="grid gap-5 lg:grid-cols-[minmax(0,1fr)_21rem]">
        <div className="min-w-0 space-y-5">
          {/* The result leads once there is one; while running, the timeline does. */}
          {!timeline ? (
            // Nothing happened yet: what was asked, beside the details.
            inputCard
          ) : active || !answer ? (
            <>
              {timeline}
              {output}
              {artifacts}
            </>
          ) : (
            <>
              {output}
              {artifacts}
              {timeline}
            </>
          )}
        </div>

        <div className="min-w-0 space-y-5">
          <ExecutionProposals executionId={executionId} />

          <Card>
            <CardHeader>
              <CardTitle as="h2">Details</CardTitle>
            </CardHeader>
            <CardContent>
              <DescriptionList
                items={[
                  { label: "Started by", value: startedBy(execution) ?? titleCase(execution.triggerSource) },
                  Boolean(execution.agentVersion) && {
                    label: "Agent version",
                    value: (
                      <Link href={`/agents/${execution.agentId}#versions`} className="underline-offset-4 hover:underline">
                        Version {execution.agentVersion}
                      </Link>
                    ),
                  },
                  Boolean(decidedApprovals.data?.length) && {
                    label: "Decisions",
                    value: (
                      <ul className="space-y-1">
                        {decidedApprovals.data?.map((approval) => (
                          <li key={approval.id}>{decisionLine(approval, capabilityLabel)}</li>
                        ))}
                      </ul>
                    ),
                  },
                  { label: "Harness", value: brandName(execution.harnessKind) },
                  model && { label: "Model", value: model, mono: true },
                  Boolean(execution.startedAt) && {
                    label: "Duration",
                    value: formatDuration(execution.startedAt!, execution.finishedAt),
                  },
                  Boolean(execution.startedAt) && {
                    label: "Tokens",
                    value:
                      usage.inputTokens === undefined && usage.outputTokens === undefined
                        ? active
                          ? "Reported at the end"
                          : "Not reported"
                        : `${formatTokens(usage.inputTokens)} in, ${formatTokens(usage.outputTokens)} out`,
                  },
                  { label: "Created", value: formatDateTime(execution.createdAt) },
                  Boolean(execution.startedAt) && { label: "Started", value: formatDateTime(execution.startedAt!) },
                  execution.finishedAt && { label: "Finished", value: formatDateTime(execution.finishedAt) },
                  { label: "Timeout", value: formatTimeout(execution.timeoutSeconds) },
                ]}
              />
            </CardContent>
          </Card>

          {timeline ? inputCard : null}
        </div>
      </div>

      {/* For support and debugging: everything below is about how the run was carried out. */}
      <Disclosure
        title="Technical details"
        summary={`IDs, worker, session${execution.error ? ", dispatch history and the raw error" : " and dispatch history"}`}
      >
        <DescriptionList
          items={[
            execution.workerId && { label: "Worker", value: execution.workerId, mono: true },
            execution.workerVersion && { label: "Worker version", value: execution.workerVersion, mono: true },
            execution.workerBootId && { label: "Worker boot", value: execution.workerBootId, mono: true },
            execution.lastExecutionHeartbeatAt && {
              label: "Last execution heartbeat",
              value: formatDateTime(execution.lastExecutionHeartbeatAt),
            },
            execution.executionLeaseUntil && {
              label: "Lease until",
              value: formatDateTime(execution.executionLeaseUntil),
            },
            execution.sessionRef && { label: "Session", value: execution.sessionRef, mono: true },
            execution.idempotencyKey && { label: "Idempotency key", value: execution.idempotencyKey, mono: true },
          ]}
        />
        <div className="space-y-1.5">
          <p className="text-[13px] font-medium">Execution ID</p>
          <button
            type="button"
            className="flex w-full max-w-md items-center justify-between gap-2 rounded-md border bg-subtle px-2.5 py-1.5 text-left font-mono text-xs text-muted-foreground transition-colors hover:border-border-strong hover:text-foreground"
            onClick={async () => {
              if (await copyText(execution.id)) toast.success("Execution ID copied");
              else toast.error("Copying is not available in this browser");
            }}
          >
            <span className="truncate">{execution.id}</span>
            <Copy className="h-3.5 w-3.5 shrink-0" />
            <span className="sr-only">Copy execution ID</span>
          </button>
        </div>
        <div className="grid gap-5 lg:grid-cols-2 [&>*]:min-w-0">
          <DispatchHistory executionId={execution.id} status={execution.status} />
          {execution.error ? (
            <Card className="overflow-hidden">
              <DataPanel title="Error detail" value={execution.error} rawOnly empty="" />
            </Card>
          ) : null}
        </div>
      </Disclosure>

      {live.fatal ? (
        <p className="text-[13px] text-warning">
          Live updates stopped ({live.fatal.status === 404 ? "stream not found" : live.fatal.status === 403 ? "no access to the stream" : live.fatal.message}).
          Reload the page to try again.
        </p>
      ) : live.error ? (
        <p className="text-[13px] text-warning">Reconnecting, live updates are interrupted: {live.error}</p>
      ) : null}
    </div>
  );
}


function DispatchHistory({ executionId, status }: { executionId: string; status: string }) {
  const history = useQuery({
    queryKey: ["dispatch-manifests", executionId, status],
    queryFn: async () => unwrap(await api.GET("/api/v1/executions/{execution_id}/manifests", {
      params: { path: { execution_id: executionId } },
    })),
    refetchInterval: status === "dispatched" ? 5000 : false,
  });
  return (
    <Card className="min-w-0 overflow-hidden">
      <CardHeader><CardTitle as="h2">Dispatch history</CardTitle></CardHeader>
      <CardContent className="space-y-4 text-sm">
        {history.isError ? <p>Could not load dispatch history.</p> : history.isPending ? (
          <p>Checking dispatch history…</p>
        ) : !history.data.length ? <p>No dispatch recorded.</p> : history.data.map(({ dispatchedAt, manifest }) => (
          <div key={dispatchedAt} className="space-y-2 [overflow-wrap:anywhere]">
            <p className="font-medium">{formatDateTime(dispatchedAt)}</p>
            <DescriptionList items={[
              { label: "Harness", value: manifest.harness + " · " + (manifest.harnessVersion ?? "version not recorded") },
              { label: "Model", value: manifest.model?.model ?? "Not recorded" },
              { label: "Autonomy", value: "Level " + manifest.autonomyLevel + " · " + manifest.approvalMode },
              { label: "Skills", value: String(manifest.skills.length) },
              { label: "Image digest", value: manifest.imageDigest ?? "Not recorded" },
            ]} />
            {manifest.directGithubCli || manifest.directGitlabCli ? (
              <Callout tone="warning" title="Direct CLI credentials">
                { [manifest.directGithubCli && "GitHub", manifest.directGitlabCli && "GitLab"].filter(Boolean).join(" and ") } CLI access can bypass broker approvals and audit.
              </Callout>
            ) : null}
            <details>
              <summary className="cursor-pointer">Version IDs and digests</summary>
              <pre className="mt-2 whitespace-pre-wrap break-all text-xs">{JSON.stringify(manifest, null, 2)}</pre>
            </details>
          </div>
        ))}
      </CardContent>
    </Card>
  );
}

function DetailSkeleton() {
  return (
    <div className="space-y-6">
      <Skeleton className="h-5 w-24" />
      <Skeleton className="h-10 w-80" />
      <div className="grid gap-5 lg:grid-cols-[minmax(0,1fr)_21rem]">
        <Skeleton className="h-96 rounded-xl" />
        <Skeleton className="h-72 rounded-xl" />
      </div>
    </div>
  );
}

/** When a dispatched run has gone quiet for over two minutes, the time it went quiet. */
function silentSince(execution: ExecutionRecord, events: ExecutionEventRecord[]): string | null {
  const last = events.at(-1)?.createdAt ?? execution.startedAt ?? execution.createdAt;
  if (!last) return null;
  return Date.now() - Date.parse(last) > 120_000 ? last : null;
}

/** The tools a queued run is waiting for, when no matching live worker has them all. */
function missingToolsFor(
  execution: ExecutionRecord,
  workers: Array<{ live: boolean; harnesses: string[]; target: string; tools?: ToolReport[] | null }>,
): string[] | null {
  const matching = workers.filter(
    (worker) =>
      worker.live &&
      worker.harnesses.includes(execution.harnessKind) &&
      (!execution.placement || execution.placement === "auto" || worker.target === execution.placement),
  );
  if (!matching.length) return null;
  return unmetRequirement(execution.requiredTools ?? [], matching)?.missing ?? null;
}

function queuedHint(
  execution: ExecutionRecord,
  workers: Array<{ live: boolean; harnesses: string[]; target: string; tools?: ToolReport[] | null }>,
  loading: boolean,
  role: { canManageWorkers: boolean; roleKnown: boolean; ask: string },
): string {
  const required = execution.requiredTools ?? [];
  const need = `It needs ${aWorker(brandName(execution.harnessKind))}${
    execution.placement && execution.placement !== "auto" ? ` on ${execution.placement}` : ""
  }${required.length ? ` with ${joinTools(required)}` : ""}.`;
  if (loading) return `${need} Checking which workers are online.`;
  const liveWorkers = workers.filter((worker) => worker.live);
  const matching = liveWorkers.filter(
    (worker) =>
      worker.harnesses.includes(execution.harnessKind) &&
      (!execution.placement || execution.placement === "auto" || worker.target === execution.placement),
  );
  const missing = missingToolsFor(execution, workers);
  if (missing) {
    const count = matching.length;
    const who =
      count === 1
        ? `The online ${brandName(execution.harnessKind)} worker lacks ${joinTools(missing)}.`
        : `None of the ${count} online ${brandName(execution.harnessKind)} workers has them all; the closest lacks ${joinTools(missing)}.`;
    const them = missing.length === 1 ? "it" : "them";
    const fix = role.canManageWorkers
      ? `Add ${them} to a worker setup under Extra command-line tools, or to the worker image.`
      : role.roleKnown
        ? `Ask ${role.ask} to add ${them} to a worker setup.`
        : "";
    return `${need} ${who} ${fix}`.trimEnd();
  }
  // With requirements, only workers that have every tool count as able to run it.
  const capable = matching.filter((worker) => !unmetRequirement(required, [worker]));
  if (capable.length > 0) {
    return `${need} ${capable.length} matching worker${capable.length === 1 ? " is" : "s are"} online and busy; it starts when a slot frees up.`;
  }
  if (liveWorkers.length === 0) {
    // The same words as before a run is started, without the part about Queued: it is queued.
    const fix = role.canManageWorkers
      ? ""
      : role.roleKnown
        ? `Ask ${role.ask} to add a worker.`
        : "";
    return `${need} No workers are online. ${fix}`.trimEnd();
  }
  const online = liveWorkers.map((worker) => `${worker.target}: ${worker.harnesses.map(brandName).join(", ")}`).join("; ");
  return liveWorkers.length === 1
    ? `${need} The one worker that is online cannot run it (${online}).`
    : `${need} None of the ${liveWorkers.length} online workers can run it (${online}).`;
}
