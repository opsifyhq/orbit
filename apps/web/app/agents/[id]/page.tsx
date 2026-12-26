"use client";

export const dynamic = "force-dynamic";

import { useCan } from "@/components/role-gate";
import { useWorkerReadiness } from "@/components/worker-readiness";
import { agentRunBlockers } from "@/lib/worker-readiness";
import { whoCan } from "@/lib/role-can";
import { Status, StatusGlyph, executionStatusMeta } from "@/components/ui/status";
import { LoadFailure } from "@/components/load-failure";
import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Archive,
  Copy,
  Download,
  Ellipsis,
  Pause,
  Pencil,
  Play,
  RotateCcw,
  Trash2,
  Zap,
  Infinity as InfinityIcon,
} from "lucide-react";
import { toast } from "sonner";

import { A2aPublish } from "@/components/a2a-publish";
import { AgentMemoryTab } from "@/components/agents/agent-memory-tab";
import { approvalModeLabel } from "@/components/agents/approval-mode";
import { exportResource } from "@/components/export-resource-button";
import { RunAgentDialog } from "@/components/agents/run-agent-dialog";
import { PendingChanges } from "@/components/changes/pending-changes";
import { VersionHistory } from "@/components/changes/version-history";
import { LinkedOutputs } from "@/components/outputs/linked-outputs";
import { SelfLearningProposals } from "@/components/self-learning-proposals";
import { ExecutionListHeader, ExecutionRow, executionTask } from "@/components/executions/execution-row";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { DescriptionList } from "@/components/ui/description-list";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { EmptyState } from "@/components/ui/empty-state";
import { LoadError, StaleNotice } from "@/components/ui/load-error";
import { Markdown } from "@/components/ui/markdown";
import { PageHeader } from "@/components/ui/page-header";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { describeAgent } from "@/lib/agent-starting-points";
import { Skeleton } from "@/components/ui/skeleton";
import { AgentStatusBadge, WAITING_FOR_APPROVAL } from "@/components/ui/status-badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { api } from "@/lib/api";
import { errorStatus, request } from "@/lib/http";
import { copyText } from "@/lib/browser";
import { agentSpecSchema, hasUnsupportedNetwork } from "@orbit/contracts";
import { queryKeys, unwrap, useAgent, useAgentVersions, useExecutions, useOutputs, useSkills } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import { useHashTab } from "@/lib/use-hash-tab";
import { useConfirmAgentDelete } from "@/components/agents/use-confirm-agent-delete";
import { deleteFailureMessage } from "@/lib/delete-impact";
import { canRestartRuntime, runtimePhase, runtimeReason, runtimeTone } from "@/lib/runtime-phase";
import { formatDateTime, formatDuration, formatTimeout, isTerminalStatus, relativeTime, titleCase } from "@/lib/utils";
import type { ExecutionRecord } from "@/lib/types";
import { autonomyName, brandName, capabilityLabel, cronDescription } from "@/lib/presentation";

const AGENT_TABS = ["overview", "executions", "versions", "memory", "definition"] as const;
type AgentTab = (typeof AGENT_TABS)[number];

/** "#configuration" was the Definition tab's old hash; links to it still open the tab. */
const AGENT_TAB_ALIASES = { configuration: "definition" } as const;

export default function AgentDetailPage() {
  const params = useParams<{ id: string }>();
  const agentId = params.id;
  const router = useRouter();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const confirmAgentDelete = useConfirmAgentDelete();
  // What this role may do to the agent. Buttons for the rest are not shown (#950 U7).
  const agent = useAgent(agentId);
  // Also what the platform allows on this agent: an Operator cannot change one they do
  // not own.
  const canWrite = useCan("agents:write", agent.data?.canManage);
  const canRun = useCan("executions:create", agent.data?.canUse, "use");
  // Somebody who may use the agent but not change it proposes the change instead.
  const canPropose = canWrite.notMine && agent.data?.canUse === true;
  // Running 24/7 changes the agent for everybody, so the platform asks to manage it as well.
  const canKeepRunning = useCan("executions:create", agent.data?.canManage).allowed;
  const canStopRunning = useCan("executions:cancel", agent.data?.canManage).allowed;
  const readiness = useWorkerReadiness();
  const skillList = useSkills();
  const outputs = useOutputs();
  const versions = useAgentVersions(agentId);
  const executions = useExecutions({ agentId, limit: 20 });
  // The browser tab carries the agent's name, so two agent tabs can be told apart.
  useResourceTitle(agent.data?.name, "Agents");
  // Arriving from Create shows once what the agent can do and offers a first run. The
  // flag is taken out of the address, so a reload or a shared link does not repeat it.
  const [justCreated, setJustCreated] = useState(false);
  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    if (params.get("created") !== "1") return;
    setJustCreated(true);
    params.delete("created");
    const query = params.toString();
    window.history.replaceState(
      null,
      "",
      `${window.location.pathname}${query ? `?${query}` : ""}${window.location.hash}`,
    );
  }, []);

  // The open tab lives in the URL hash so a link or reload returns to it.
  const [tab, selectTab] = useHashTab<AgentTab>(AGENT_TABS, "overview", AGENT_TAB_ALIASES);

  const runtime = useQuery({
    queryKey: ["agent-runtime", agentId],
    queryFn: () =>
      request<{
        id: string;
        status: string;
        phase?: string | null;
        phaseReason?: string | null;
        restartedAt?: string | null;
        lastHeartbeatAt: string;
        lastExecutionId?: string | null;
        lastError?: string | null;
        consecutiveFailures?: number;
        instance?: { workerId: string; state: string; since: string } | null;
      } | null>(`/api/v1/agents/${agentId}/runtime`).catch((error) => {
        // No runtime is the normal case (404); anything else must not look like it.
        if (errorStatus(error) === 404) return null;
        throw error;
      }),
    // Only a running 24/7 agent changes on its own; an idle one is refreshed by Start.
    refetchInterval: (query) => (query.state.data ? 10_000 : false),
    retry: false,
  });
  const startRuntime = useMutation({
    mutationFn: () =>
      request(`/api/v1/agents/${agentId}/runtime`, {
        method: "POST",
        body: JSON.stringify({}),
      }),
    onSuccess: () => {
      toast.success("24/7 runtime started");
      void queryClient.invalidateQueries({ queryKey: ["agent-runtime", agentId] });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  async function keepRunning() {
    const confirmed = await confirm({
      title: "Keep this agent running?",
      description:
        "ORBIT runs this agent again and again on a worker, day and night, and keeps its session. It uses a worker's capacity until you stop it. An ordinary run does not need this.",
      confirmLabel: "Keep running",
    });
    if (confirmed) startRuntime.mutate();
  }
  const stopRuntime = useMutation({
    mutationFn: () =>
      request(`/api/v1/agents/${agentId}/runtime/stop`, { method: "POST" }),
    onSuccess: () => {
      toast.success("24/7 runtime stopping");
      void queryClient.invalidateQueries({ queryKey: ["agent-runtime", agentId] });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const restartRuntime = useMutation({
    mutationFn: () =>
      request(`/api/v1/agents/${agentId}/runtime/restart`, { method: "POST" }),
    onSuccess: () => {
      toast.success("24/7 runtime restarted");
      void queryClient.invalidateQueries({ queryKey: ["agent-runtime", agentId] });
      void queryClient.invalidateQueries({ queryKey: ["executions"] });
    },
    onError: (error) => {
      toast.error(errorMessage(error));
      void queryClient.invalidateQueries({ queryKey: ["agent-runtime", agentId] });
    },
  });

  const lifecycle = useMutation({
    // Restoring an archived agent is an activation; it keeps its own name in the UI.
    mutationFn: async (action: "activate" | "pause" | "restore") =>
      unwrap(
        await api.POST(
          action === "pause"
            ? "/api/v1/agents/{agent_id}/pause"
            : "/api/v1/agents/{agent_id}/activate",
          { params: { path: { agent_id: agentId } } },
        ),
      ),
    onSuccess: (_, action) => {
      toast.success(
        action === "pause" ? "Agent paused" : action === "restore" ? "Agent restored" : "Agent activated",
      );
      void queryClient.invalidateQueries({ queryKey: queryKeys.agent(agentId) });
      void queryClient.invalidateQueries({ queryKey: queryKeys.agents() });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const remove = useMutation({
    mutationFn: async (hard: boolean) =>
      unwrap(
        await api.DELETE("/api/v1/agents/{agent_id}", {
          params: { path: { agent_id: agentId }, query: { hard } },
        }),
      ),
    onSuccess: (_, hard) => {
      toast.success(hard ? "Agent deleted" : "Agent archived");
      void queryClient.invalidateQueries({ queryKey: queryKeys.agents() });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      // Not read again here: this page is about to close, and a deleted agent is gone.
      void queryClient.invalidateQueries({ queryKey: queryKeys.agent(agentId), refetchType: "none" });
      router.push("/agents");
    },
    onError: (error) => toast.error(deleteFailureMessage("agent", error, errorMessage(error))),
  });

  if (agent.isLoading) {
    return (
      <div className="space-y-6">
        <Skeleton className="h-5 w-20" />
        <Skeleton className="h-10 w-72" />
        <Skeleton className="h-9 w-full max-w-md" />
        <Skeleton className="h-72 rounded-xl" />
      </div>
    );
  }

  if (!agent.data) {
    return (
      <LoadFailure
        noun="agent"
        error={agent.error}
        back={{ href: "/agents", label: "Back to agents" }}
        onRetry={() => void agent.refetch()}
        retrying={agent.isFetching}
      />
    );
  }

  const data = agent.data;
  // Restarting stops the runtime and starts it again, so it needs both.
  const canRestart = canKeepRunning && canStopRunning;
  const parsedSpec = agentSpecSchema.safeParse(data.spec);
  if (!parsedSpec.success) {
    return (
      <div className="space-y-6">
        <PageHeader title={data.name} back={{ href: "/agents", label: "Agents" }} />
        <EmptyState
          title="This agent's configuration cannot be shown"
          description={parsedSpec.error.issues
            .map((issue) => `${issue.path.join(".")}: ${issue.message}`)
            .join("; ")}
          action={
            canWrite.allowed ? (
              <Button asChild>
                <Link href={`/agents/${data.id}/edit`}>Open Agent Studio</Link>
              </Button>
            ) : undefined
          }
        />
      </div>
    );
  }

  const spec = parsedSpec.data;
  const unsupportedCap = spec.resources.maxOutputTokens != null;
  const unsupportedNetwork = hasUnsupportedNetwork(spec.resources.network);
  const blocked = unsupportedNetwork || unsupportedCap;
  const autonomy = spec.autonomy;
  const archived = data.status === "archived";
  const defaultTask = data.spec.runDefaults?.task ?? undefined;
  const yaml = data.definitionYaml || "";
  // Whether a run started now would be picked up, and what is missing if not (#950 U2).
  const runState = agentRunBlockers({
    agentHarness: spec.harness?.type,
    defaultHarness: readiness.defaultHarness,
    defaultKnown: readiness.defaultKnown,
    workers: readiness.workers,
    harnesses: readiness.harnesses,
    model: spec.model,
    placement: spec.harness?.placement,
    scope: { agentId: data.id, setups: readiness.setups },
    scheduled: data.status === "active" && spec.triggers.some((trigger) => trigger.type === "schedule"),
  });
  const workerStep = readiness.nextStep(runState.harness, spec.harness?.placement, data.id);
  const runWorkers = readiness.check(runState.harness, spec.harness?.placement, data.id);
  const firstSchedule = spec.triggers.find((trigger) => trigger.type === "schedule");
  const abilities = describeAgent(spec, {
    connectorName: brandName,
    scheduleText: firstSchedule?.type === "schedule" ? cronDescription(firstSchedule.cron, firstSchedule.timezone) : undefined,
  });
  const canRunNow = !archived && !blocked && canRun.allowed;

  async function pauseAgent() {
    const confirmed = await confirm({
      title: `Pause ${data.name}?`,
      description:
        "Its schedules are skipped and a 24/7 runtime stops until you resume it. Runs that are already queued or running go on: cancel those on their own page. It can still be run by hand or in an agent team.",
      confirmLabel: "Pause agent",
    });
    if (confirmed) lifecycle.mutate("pause");
  }

  async function archiveAgent() {
    const confirmed = await confirm({
      title: `Archive ${data.name}?`,
      description:
        "Triggers stop, it can no longer run or be edited, and it moves to the Archived filter. Its versions and execution history are kept, and you can restore it later.",
      confirmLabel: "Archive agent",
      destructive: true,
    });
    if (confirmed) remove.mutate(false);
  }

  async function restartAgentRuntime() {
    const confirmed = await confirm({
      title: "Restart the 24/7 runtime?",
      description:
        "The run in progress is cancelled and the next one starts right away. A harness instance kept alive for this agent is replaced by a new one, and the count of failed runs is cleared.",
      confirmLabel: "Restart",
    });
    if (confirmed) restartRuntime.mutate();
  }

  async function deleteAgent() {
    if (await confirmAgentDelete({ id: agentId, name: data.name })) remove.mutate(true);
  }

  const showsBlockers = !archived && !blocked && readiness.roleKnown && runState.blockers.length > 0;
  const blockerList = (
    <ul className="space-y-1">
      {runState.blockers.map((blocker) => (
        <li key={blocker.code}>
          {blocker.title}{" "}
          {blocker.fix === "agent" ? (
            canWrite.allowed ? (
              <Link href={`/agents/${data.id}/edit`} className="font-medium text-primary underline-offset-4 hover:underline">
                Open Agent Studio
              </Link>
            ) : canWrite.loading ? null : (
              `Ask ${whoCan("agents:write")} to change the agent.`
            )
          ) : readiness.canManageWorkers ? (
            <Link
              href={blocker.fix === "workers" ? workerStep.href : "/settings"}
              className="font-medium text-primary underline-offset-4 hover:underline"
            >
              {blocker.fix === "workers" ? workerStep.label : "Set a default harness"}
            </Link>
          ) : blocker.fix === "workers" ? (
            `Ask ${readiness.ask} to add a worker.`
          ) : (
            `Ask ${readiness.ask} to set a default harness.`
          )}
        </li>
      ))}
    </ul>
  );

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/agents", label: "Agents" }}
        title={data.name}
        description={data.description || undefined}
        meta={
          <>
            <AgentStatusBadge status={data.status} />
            <span className="text-[13px] text-muted-foreground">
              Version {data.currentVersion}, updated {relativeTime(data.updatedAt)}
            </span>
          </>
        }
        actions={
          <>
            {!archived && !blocked && canRun.allowed ? (
              <RunAgentDialog
                agentId={data.id}
                agentName={data.name}
                defaultTask={defaultTask}
                agentHarness={spec.harness?.type ?? null}
                agentPlacement={spec.harness?.placement}
              />
            ) : null}
            {data.status === "active" && !runtime.isError && runtime.data && canStopRunning ? (
              <Button variant="outline" loading={stopRuntime.isPending} onClick={() => stopRuntime.mutate()}>
                Stop 24/7
              </Button>
            ) : null}
            {!archived && (canWrite.allowed || canPropose) ? (
              <Button asChild variant="outline">
                <Link href={`/agents/${data.id}/edit`}>
                  <Pencil /> {canWrite.allowed ? "Edit" : "Propose a change"}
                </Link>
              </Button>
            ) : null}
            {!canWrite.allowed ? null : data.status === "active" ? (
              <Button variant="outline" onClick={() => void pauseAgent()} loading={lifecycle.isPending}>
                <Pause /> Pause
              </Button>
            ) : data.status === "paused" ? (
              <Button variant="outline" onClick={() => lifecycle.mutate("activate")} loading={lifecycle.isPending}>
                <Zap /> Resume
              </Button>
            ) : archived ? (
              <Button onClick={() => lifecycle.mutate("restore")} loading={lifecycle.isPending}>
                <RotateCcw /> Restore agent
              </Button>
            ) : null}
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="outline" size="icon" aria-label="More actions">
                  <Ellipsis />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                {data.status === "active" && !runtime.isError && !runtime.data && canKeepRunning ? (
                  <DropdownMenuItem disabled={blocked || startRuntime.isPending} onSelect={() => void keepRunning()}>
                    <InfinityIcon /> Keep running (24/7)
                  </DropdownMenuItem>
                ) : null}
                <DropdownMenuItem onSelect={() => void exportResource("agents", data.id, data.name)}>
                  <Download /> Export as YAML
                </DropdownMenuItem>
                {canWrite.allowed ? <DropdownMenuSeparator /> : null}
                {!canWrite.allowed ? null : archived ? (
                  <DropdownMenuItem destructive onSelect={() => void deleteAgent()}>
                    <Trash2 /> Delete permanently
                  </DropdownMenuItem>
                ) : (
                  <DropdownMenuItem destructive onSelect={() => void archiveAgent()}>
                    <Archive /> Archive agent
                  </DropdownMenuItem>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
          </>
        }
      />

      {canRun.notMine && !archived ? (
        <p className="text-[13px] text-muted-foreground">{canRun.reason("run this agent")}</p>
      ) : null}

      <PendingChanges resource="agent" id={agentId} />

      {justCreated ? (
        <Callout
          tone="info"
          title={`${data.name} is created`}
          action={
            <Button size="sm" variant="ghost" onClick={() => setJustCreated(false)}>
              Dismiss
            </Button>
          }
        >
          <p>What it can do now:</p>
          <ul className="mt-1 list-disc space-y-0.5 pl-4">
            {abilities.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
          {showsBlockers ? (
            <div className="mt-2">
              <p>Before its first run:</p>
              <div className="mt-1 pl-4">{blockerList}</div>
            </div>
          ) : null}
          <p className="mt-2">
            {data.status !== "draft"
              ? null
              : canRunNow && !showsBlockers
                ? "Give it a first task with Run agent. It is a draft: activate it when its triggers should fire."
                : "It is a draft: its triggers only fire once it is active."}
          </p>
        </Callout>
      ) : null}

      {unsupportedNetwork ? (
        <Callout tone="warning" title="Runs blocked by unsupported network restrictions">
          Enforce outbound restrictions on the worker infrastructure before removing the saved
          network policy in Agent Studio under Autonomy and limits → Run limits.
        </Callout>
      ) : null}
      {unsupportedCap ? (
        <Callout tone="warning" title="Runs blocked by an unsupported output token cap">
          No harness enforces the saved limit of {spec.resources.maxOutputTokens} tokens across a run.
          To run without a cap, remove it in Agent Studio under Autonomy and limits → Run limits and save a new version.
        </Callout>
      ) : null}

      {data.status === "paused" ? (
        <Callout tone="warning" title="This agent is paused">
          Its schedules are skipped and it does not run 24/7. A run that was already queued or running goes on, and
          {canRun.allowed ? " you can still run it by hand or in an agent team." : " it can still be run by hand or in an agent team."}
        </Callout>
      ) : null}

      {archived || blocked || !readiness.roleKnown || (justCreated && showsBlockers) ? null : showsBlockers ? (
        <Callout
          tone="warning"
          title={
            runState.blockers.some((blocker) => blocker.code !== "no_harness")
              ? "This agent cannot run yet"
              : "A run of this agent has to pick a harness"
          }
        >
          {blockerList}
        </Callout>
      ) : data.status !== "paused" && runState.ready && runWorkers.state === "online" ? (
        <p className="flex items-center gap-2 text-[13px] text-muted-foreground">
          <StatusGlyph shape="solid" tone="success" />
          Ready to run on {readiness.name(runWorkers.harness)}:{" "}
          {runWorkers.count === 1 ? "a worker is online." : `${runWorkers.count} workers are online.`}
        </p>
      ) : null}

      {data.status === "draft" && !blocked && !justCreated ? (
        <Callout
          tone="info"
          title="This agent is a draft"
          action={
            canWrite.allowed ? (
              <Button size="sm" variant="outline" onClick={() => lifecycle.mutate("activate")} loading={lifecycle.isPending}>
                <Zap /> Activate
              </Button>
            ) : undefined
          }
        >
          {canRun.allowed ? "You can run it by hand to test it. " : ""}Its triggers only fire once it is active.
        </Callout>
      ) : null}

      {archived ? (
        <Callout tone="neutral" title="This agent is archived">
          It cannot run or be edited until {canWrite.allowed || canWrite.loading ? "you restore it" : "it is restored"}. Its execution history is still available, and its
          definition can be exported and used to create a new agent.
        </Callout>
      ) : null}

      {runtime.isError ? (
        <Callout tone="warning" title="Could not check whether this agent is running 24/7">
          {errorMessage(runtime.error)}
        </Callout>
      ) : null}
      {runtime.data ? (
        <Callout
          tone={runtimeTone(runtimePhase(runtime.data))}
          title={`24/7 runtime · ${titleCase(runtimePhase(runtime.data))}`}
          action={
            runtime.data.lastExecutionId || (canRestart && canRestartRuntime(runtime.data)) ? (
              <>
                {runtime.data.lastExecutionId ? (
                  <Button asChild size="sm" variant="outline">
                    <Link href={`/executions/${runtime.data.lastExecutionId}`}>Open last run</Link>
                  </Button>
                ) : null}
                {canRestart && canRestartRuntime(runtime.data) ? (
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={blocked}
                    loading={restartRuntime.isPending}
                    onClick={() => void restartAgentRuntime()}
                  >
                    <RotateCcw /> Restart
                  </Button>
                ) : null}
              </>
            ) : undefined
          }
        >
          {runtimeReason(runtime.data) ? `${runtimeReason(runtime.data)} ` : ""}
          Heartbeat {relativeTime(runtime.data.lastHeartbeatAt)}
          {runtime.data.restartedAt ? ` · restarted ${relativeTime(runtime.data.restartedAt)}` : ""}
          {runtime.data.lastError ? ` · ${runtime.data.lastError}` : ""}
          {runtime.data.consecutiveFailures && !runtime.data.phase
            ? ` · ${runtime.data.consecutiveFailures} consecutive failed ${runtime.data.consecutiveFailures === 1 ? "run" : "runs"}, retrying with backoff`
            : ""}. This runtime creates
          the next execution when the previous one finishes and resumes its session.
          {runtime.data.instance
            ? ` A harness instance is kept alive on worker ${runtime.data.instance.workerId} (${runtime.data.instance.state}, since ${relativeTime(runtime.data.instance.since)}).`
            : ""}
        </Callout>
      ) : null}

      <Tabs value={tab} onValueChange={selectTab}>
        <TabsList>
          <TabsTrigger value="overview">Overview</TabsTrigger>
          <TabsTrigger value="executions">
            Executions
            {executions.data?.total ? (
              <span className="tabular text-xs text-muted-foreground">{executions.data.total}</span>
            ) : null}
          </TabsTrigger>
          <TabsTrigger value="versions">
            Versions
            {versions.data?.length ? (
              <span className="tabular text-xs text-muted-foreground">{versions.data.length}</span>
            ) : null}
          </TabsTrigger>
          <TabsTrigger value="memory">Memory</TabsTrigger>
          <TabsTrigger value="definition">Definition</TabsTrigger>
        </TabsList>

        <TabsContent value="overview">
          <div className="grid gap-5 lg:grid-cols-[minmax(0,1fr)_21rem]">
            <div className="space-y-5">
              <Card>
                <CardHeader>
                  <CardTitle as="h2">Instructions</CardTitle>
                </CardHeader>
                <CardContent className="space-y-4">
                  {spec.instructions.system ? (
                    <Markdown className="max-h-96 overflow-auto">{spec.instructions.system}</Markdown>
                  ) : (
                    <p className="text-sm text-muted-foreground">No instructions yet.</p>
                  )}
                  {spec.instructions.constraints.length > 0 ? (
                    <div className="border-t pt-4">
                      <p className="mb-2 text-[13px] font-medium">Constraints</p>
                      <ul className="list-outside list-disc space-y-1 pl-5 text-[13px] text-muted-foreground">
                        {spec.instructions.constraints.map((constraint) => (
                          <li key={constraint}>{constraint}</li>
                        ))}
                      </ul>
                    </div>
                  ) : null}
                </CardContent>
              </Card>

              <Card>
                <CardHeader>
                  <CardTitle as="h2">Triggers</CardTitle>
                </CardHeader>
                <CardContent>
                  {data.triggers.length === 0 ? (
                    <p className="text-sm text-muted-foreground">
                      This agent only runs when someone starts it.
                      {canWrite.allowed ? (
                        <>
                          {" "}
                          Add a schedule in{" "}
                          {archived ? (
                            "Agent Studio"
                          ) : (
                            <Link href={`/agents/${data.id}/edit`} className="font-medium text-primary underline-offset-4 hover:underline">
                              Agent Studio
                            </Link>
                          )}
                          .
                        </>
                      ) : null}
                    </p>
                  ) : (
                    <ul className="divide-y">
                      {data.triggers.map((trigger) => (
                        <li key={trigger.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2.5 first:pt-0 last:pb-0">
                          <Badge variant="secondary">{titleCase(trigger.kind)}</Badge>
                          <span className="min-w-0 flex-1 basis-44 text-sm">
                            <span className="block truncate">
                              {trigger.kind === "schedule"
                                ? cronDescription(
                                    String((trigger.config as { cron?: string }).cron ?? ""),
                                    (trigger.config as { timezone?: string | null }).timezone,
                                  )
                                : trigger.kind === "event"
                                  ? String((trigger.config as { subject?: string }).subject ?? "")
                                  : trigger.kind === "webhook"
                                    ? "Inbound webhook"
                                    : "Started by hand"}
                            </span>
                            {(trigger.config as { task?: string }).task ? (
                              <span className="mt-0.5 line-clamp-2 text-[13px] text-muted-foreground">
                                {(trigger.config as { task?: string }).task}
                              </span>
                            ) : null}
                          </span>
                          <span className="text-[13px] text-muted-foreground">
                            {trigger.enabled && data.status !== "active"
                              ? `Skipped while ${data.status}`
                              : trigger.enabled
                              ? trigger.nextRunAt
                                ? `Next ${formatDateTime(trigger.nextRunAt)}`
                                : "Enabled"
                              : "Paused"}
                          </span>
                        </li>
                      ))}
                    </ul>
                  )}
                </CardContent>
              </Card>
            </div>

            <div className="space-y-5">
              <Card>
                <CardHeader>
                  <CardTitle as="h2">Runtime</CardTitle>
                </CardHeader>
                <CardContent>
                  <DescriptionList
                    items={[
                      {
                        label: "Harness",
                        value: spec.harness ? brandName(spec.harness.type) : "Chosen per run",
                      },
                      spec.harness && { label: "Placement", value: titleCase(spec.harness.placement) },
                      {
                        label: "Model sign-in",
                        value: spec.model.management === "platform" ? "A model provider in ORBIT" : "The harness's own account",
                      },
                      { label: "Provider", value: spec.model.provider ?? "Harness default" },
                      { label: "Model", value: spec.model.model ?? "Harness default" },
                      {
                        label: "Skills",
                        value: spec.skills.length ? (
                          <span className="inline-flex flex-wrap justify-end gap-x-2 gap-y-0.5">
                            {spec.skills.map((slug) => {
                              const skill = skillList.data?.find((item) => item.slug === slug);
                              return skill ? (
                                <Link key={slug} href={`/skills/${skill.id}`} className="text-primary underline-offset-4 hover:underline">
                                  {skill.name}
                                </Link>
                              ) : (
                                <span
                                  key={slug}
                                  title={skillList.data ? "Not visible to you, or removed" : undefined}
                                >
                                  {slug}
                                </span>
                              );
                            })}
                          </span>
                        ) : (
                          "None"
                        ),
                      },
                    ]}
                  />
                </CardContent>
              </Card>

              <Card>
                <CardHeader>
                  <CardTitle as="h2">Autonomy and limits</CardTitle>
                </CardHeader>
                <CardContent>
                  <DescriptionList
                    items={[
                      { label: "Autonomy", value: `${autonomyName(autonomy.level)} (level ${autonomy.level})` },
                      { label: "Approval", value: approvalModeLabel(autonomy.approvalMode) },
                      {
                        label: "Rate limit",
                        value: autonomy.maxExecutionsPerHour
                          ? `${autonomy.maxExecutionsPerHour} per hour`
                          : "Unlimited",
                      },
                      { label: "Concurrent runs", value: String(spec.resources.maxConcurrentExecutions) },
                      { label: "Timeout", value: formatTimeout(spec.resources.timeoutSeconds) },
                    ]}
                  />
                </CardContent>
              </Card>

              <Card>
                <CardHeader>
                  <CardTitle as="h2">Connectors</CardTitle>
                </CardHeader>
                <CardContent>
                  {spec.connectors.length === 0 ? (
                    <p className="text-sm text-muted-foreground">
                      No external services granted.
                      {canWrite.allowed && !archived ? (
                        <>
                          {" "}
                          <Link href={`/agents/${data.id}/edit#connectors`} className="font-medium text-primary underline-offset-4 hover:underline">
                            Give it a connection
                          </Link>
                        </>
                      ) : null}
                    </p>
                  ) : (
                    <ul className="space-y-3">
                      {spec.connectors.map((connector) => (
                        <li key={connector.connector}>
                          <p className="text-sm font-medium">{brandName(connector.connector)}</p>
                          <div className="mt-1.5 flex flex-wrap gap-1">
                            {connector.capabilities.length ? (
                              connector.capabilities.map((capability) => (
                                <Badge key={capability} variant="outline" title={capability}>
                                  {capabilityLabel(capability)}
                                </Badge>
                              ))
                            ) : (
                              <span className="text-[13px] text-muted-foreground">Read-only defaults</span>
                            )}
                          </div>
                        </li>
                      ))}
                    </ul>
                  )}
                </CardContent>
              </Card>

              <A2aPublish kind="agent" id={data.id} enabled={data.a2aEnabled} canManage={data.canManage} />

              <LinkedOutputs query={outputs} scope="agent" id={agentId} />
              <SelfLearningProposals resourceType="agent" resourceId={agentId} />
            </div>
          </div>
        </TabsContent>

        <TabsContent value="executions" className="space-y-4">
          <StaleNotice what="This list" query={executions} />
          {executions.isLoading ? (
            <Card className="overflow-hidden">
              {Array.from({ length: 3 }).map((_, index) => (
                <div key={index} className="border-b px-5 py-3.5 last:border-b-0">
                  <Skeleton className="h-9" />
                </div>
              ))}
            </Card>
          ) : executions.data?.items.length ? (
            <Card className="overflow-hidden">
              <ExecutionListHeader showAgent={false} />
              {executions.data.items.map((execution) =>
                execution.teamRunId ? (
                  <TeamStepRow key={execution.id} execution={execution} teamRunId={execution.teamRunId} />
                ) : (
                  <ExecutionRow key={execution.id} execution={execution} showAgent={false} />
                ),
              )}
              {executions.data.total > executions.data.items.length ? (
                <p className="px-5 py-3 text-[13px] text-muted-foreground">
                  The newest {executions.data.items.length} of {executions.data.total}.{" "}
                  <Link href={`/executions?agent=${agentId}&view=all`} className="font-medium text-primary underline-offset-4 hover:underline">
                    All executions
                  </Link>
                </p>
              ) : null}
            </Card>
          ) : executions.isLoadingError ? (
            <LoadError title="Executions could not be loaded" query={executions} />
          ) : (
            <EmptyState
              icon={<Play />}
              title="This agent has not run yet"
              description={
                canRun.allowed || canRun.loading
                  ? "Run it with a task to see the timeline, output and usage here."
                  : "Its timeline, output and usage appear here after a run."
              }
              action={
                archived || canRun.loading ? undefined : !canRun.allowed ? (
                  <p className="text-[13px] text-muted-foreground">{canRun.reason("run agents")}</p>
                ) : (
                  <RunAgentDialog
                agentId={data.id}
                agentName={data.name}
                defaultTask={defaultTask}
                agentHarness={spec.harness?.type ?? null}
                agentPlacement={spec.harness?.placement}
              />
                )
              }
            />
          )}
        </TabsContent>

        <TabsContent value="versions">
          {versions.isLoadingError ? (
            <LoadError title="The versions could not be loaded" query={versions} />
          ) : (
            <VersionHistory
              resource="agent"
              resourceId={data.id}
              currentVersion={data.currentVersion}
              versions={versions.data ?? []}
              loading={versions.isLoading}
              canRestore={!archived && canWrite.allowed}
              canPropose={!archived && canPropose}
            />
          )}
        </TabsContent>

        <TabsContent value="memory">
          <AgentMemoryTab agentId={agentId} canManage={data.canManage} />
        </TabsContent>

        <TabsContent value="definition">
          <Card>
            <CardHeader className="flex-row items-center justify-between gap-3">
              <div>
                <CardTitle as="h2">Definition</CardTitle>
                <p className="mt-0.5 text-[13px] text-muted-foreground">
                  Portable YAML, schema <span className="font-mono text-xs">orbit.io/v1</span>
                </p>
              </div>
              <div className="flex gap-2">
                {/* Downloading is "Export as YAML" in the header menu. */}
                <Button
                  variant="outline"
                  size="sm"
                  disabled={!yaml}
                  onClick={async () => {
                    if (await copyText(yaml)) toast.success("Definition copied");
                    else toast.error("Copying is not available in this browser");
                  }}
                >
                  <Copy /> Copy
                </Button>
              </div>
            </CardHeader>
            <CardContent>
              <pre className="code-block max-h-[560px]">{yaml || "# definition unavailable"}</pre>
            </CardContent>
          </Card>
        </TabsContent>
      </Tabs>
    </div>
  );
}

/**
 * An execution that ran as a step of a team run. It was started by the team run, not by
 * hand, so it says so and links the run. The row cannot be one link like `ExecutionRow`
 * (links do not nest), so the task and the team run are separate links.
 */
function TeamStepRow({ execution, teamRunId }: { execution: ExecutionRecord; teamRunId: string }) {
  // A worker keeps a run that waits for a person "running".
  const waits = execution.waitingForApproval && !isTerminalStatus(execution.status);
  const status = waits ? WAITING_FOR_APPROVAL : executionStatusMeta(execution.status);
  return (
    <div className="border-b transition-colors [container-type:inline-size] last:border-b-0 hover:bg-muted/50">
      <div className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 px-4 py-3 sm:px-5 [@container(min-width:32rem)]:grid-cols-[10.5rem_minmax(0,1fr)_auto]">
        <Status meta={status} className="hidden [@container(min-width:32rem)]:inline-flex" />
        <span aria-hidden className="[@container(min-width:32rem)]:hidden">
          <Status meta={status} hideLabel className="h-4 w-4" />
        </span>
        <div className="min-w-0">
          <Link
            href={`/executions/${execution.id}`}
            className="block truncate text-sm font-medium underline-offset-4 hover:underline"
          >
            {executionTask(execution) || "Execution"}
          </Link>
          <p className="truncate text-[13px] text-muted-foreground">
            <span className="[@container(min-width:32rem)]:hidden">{status.label} · </span>
            <Link
              href={`/agent-teams/runs/${teamRunId}`}
              className="font-medium text-primary underline-offset-4 hover:underline"
            >
              Team run
            </Link>
          </p>
        </div>
        <div className="tabular shrink-0 text-right text-[13px] text-muted-foreground">
          <p>{relativeTime(execution.createdAt)}</p>
          <p className="hidden text-xs [@container(min-width:32rem)]:block">
            {execution.startedAt ? formatDuration(execution.startedAt, execution.finishedAt) : "Not started"}
          </p>
        </div>
      </div>
    </div>
  );
}
