"use client";

import { scrollBehavior } from "@/lib/motion";
import { LoadFailure } from "@/components/load-failure";
import { useCallback, useMemo, useRef, useState } from "react";
import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { ChevronDown, ExternalLink, RotateCw, Square } from "lucide-react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { ActionNotice } from "@/components/action-notice";
import { DataPanel } from "@/components/executions/data-panel";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { DeliveryBadge, DeliveryPanel } from "@/components/teams/delivery-result";
import { IssueSyncPanel } from "@/components/teams/issue-sync";
import { StepNumber, agentLookup, teamMode } from "@/components/teams/team-parts";
import { WorkflowView } from "@/components/teams/workflow/workflow-view";
import type { TeamStep } from "@/lib/types";
import type { Workflow } from "@/lib/workflow";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { DescriptionList } from "@/components/ui/description-list";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { ExecutionStatusBadge } from "@/components/ui/status-badge";
import { useConfirm } from "@/components/ui/confirm";
import { queryKeys, useAgentTeam, useAllAgents, useMe, useTeamRun } from "@/lib/queries";
import { hasOutput, runTabName, teamResultStep } from "@/lib/run-view";
import { ranButNotDelivered, resultCodeHost } from "@/lib/delivery-result";
import { ownerOnlySentence } from "@/lib/role-can";
import { canStopTeamRun } from "@/lib/run-controls";
import { cancelTeamRun, chooseStepOutcome, rerunTeamRun, retryTeamStep } from "@/lib/teams";
import { cn, formatDateTime, formatDuration, relativeTime } from "@/lib/utils";
import { hasPermission } from "@/lib/access";
import { randomId } from "@/lib/browser";
import { rerunProblem, wasRefused } from "@/lib/http";

const DONE_STEP = new Set(["succeeded", "completed"]);

/** How long something took (or has been running), in the app's one duration format. */
function duration(start?: string | null, end?: string | null): string | null {
  if (!start) return null;
  const ms = (end ? new Date(end).getTime() : Date.now()) - new Date(start).getTime();
  if (!Number.isFinite(ms) || ms < 0) return null;
  return formatDuration(start, end);
}

/** A pipeline step has no start of its own: its execution's counts. */
const stepStart = (step: TeamStep) => step.startedAt ?? step.executionStartedAt;

/** One team run: progress, each step and its execution. Refreshes until the run ends. */
export default function TeamRunPage() {
  const params = useParams<{ runId: string }>();
  const router = useRouter();
  const run = useTeamRun(params.runId);
  const team = useAgentTeam(run.data?.run.teamId ?? "");
  const agents = useAllAgents();
  const me = useMe();
  const confirm = useConfirm();
  const queryClient = useQueryClient();
  // What was refused or failed and needs the person: it stays until dismissed or retried.
  const [problem, setProblem] = useState<{ title: string; message: string } | null>(null);
  useResourceTitle(
    run.data
      ? runTabName(team.data?.name ?? "Agent team", String(run.data.run.input.task ?? ""), run.data.run.status)
      : null,
    "Team runs",
  );
  // Kept while it is not known whether a run was started, so pressing again finds that run.
  const rerunKey = useRef(randomId());
  const rerun = useMutation({
    mutationFn: () => rerunTeamRun(params.runId, rerunKey.current),
    onSuccess: (detail) => {
      rerunKey.current = randomId();
      queryClient.setQueryData(queryKeys.teamRun(detail.run.id), detail);
      toast.success("New run started");
      void queryClient.invalidateQueries({ queryKey: queryKeys.teamRuns });
      void queryClient.invalidateQueries({ queryKey: queryKeys.executions() });
      router.push(`/agent-teams/runs/${detail.run.id}`);
    },
    onMutate: () => setProblem(null),
    onError: (error) => {
      if (wasRefused(error)) rerunKey.current = randomId();
      setProblem(rerunProblem(error));
    },
  });
  const stop = useMutation({
    mutationFn: () => cancelTeamRun(params.runId),
    onSuccess: (detail) => {
      queryClient.setQueryData(queryKeys.teamRun(params.runId), detail);
      toast.success("Run stopped");
    },
    onMutate: () => setProblem(null),
    onError: (error) => setProblem({ title: "The run was not stopped", message: errorMessage(error) }),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.teamRuns });
      void queryClient.invalidateQueries({ queryKey: queryKeys.executions() });
    },
  });
  // A step that finished without an outcome waits for one of two decisions.
  const decide = useMutation({
    mutationFn: ({ stepId, outcome }: { stepId: string; outcome?: string }) =>
      outcome ? chooseStepOutcome(params.runId, stepId, outcome) : retryTeamStep(params.runId, stepId),
    onSuccess: (detail, { outcome }) => {
      queryClient.setQueryData(queryKeys.teamRun(params.runId), detail);
      toast.success(outcome ? `Outcome set to "${outcome}"` : "Step started again");
    },
    onMutate: () => setProblem(null),
    onError: (error) => setProblem({ title: "Your decision on the step was not recorded", message: errorMessage(error) }),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.teamRuns });
      void queryClient.invalidateQueries({ queryKey: queryKeys.executions() });
    },
  });
  const agentName = useMemo(() => agentLookup(agents.data?.items ?? []), [agents.data]);
  const workflowAgentName = useMemo(() => (id: string) => agentName(id).name, [agentName]);
  // Selecting a step on the graph points at its latest row in the list.
  const [highlighted, setHighlighted] = useState<number | null>(null);
  const showStep = useCallback((stepIndex: number) => {
    setHighlighted(stepIndex);
    document.getElementById(`team-step-${stepIndex}`)?.scrollIntoView({ block: "center", behavior: scrollBehavior() });
  }, []);

  if (run.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-80" />
        <Skeleton className="h-64 rounded-xl" />
      </div>
    );
  }
  if (!run.data) {
    return (
      <LoadFailure
        noun="run"
        error={run.error}
        back={{ href: "/agent-teams/runs", label: "Back to runs" }}
        onRetry={() => void run.refetch()}
        retrying={run.isFetching}
      />
    );
  }

  const { run: detail, steps } = run.data;
  const task = String(detail.input.task ?? "") || "Agent team run";
  const repository = (detail.input.payload as { repository?: string } | undefined)?.repository;
  const done = steps.filter((step) => DONE_STEP.has(step.status)).length;
  // A pipeline creates each step when the previous one finishes. Show the agents still to
  // come from the team definition, so the whole line-up and the real total are visible.
  // A workflow run draws the graph it was started with, even if the team changed since.
  const snapshot = detail.input.definition as { mode?: string; workflow?: Workflow | null } | undefined;
  const workflow = snapshot?.mode === "workflow" ? (snapshot.workflow ?? null) : null;
  const planned =
    team.data && teamMode(team.data) === "pipeline" && !detail.finishedAt ? (team.data.definition.steps ?? []) : [];
  const upcoming = planned.slice(steps.length);
  const totalSteps = steps.length + upcoming.length;
  const teamName = team.data?.name ?? "Agent team";
  const total = duration(detail.createdAt, detail.finishedAt);
  const live = steps.filter((step) => !step.finishedAt && step.executionId).length;
  const waiting = steps.filter((step) => step.status === "needs_attention");
  const ended = Boolean(detail.finishedAt);
  // The team's result: its own output, else what the last finished step returned.
  const ownOutput = hasOutput(detail.output) ? detail.output : null;
  // The run's own output is filled in when it ends. Until then, and for a run that ended
  // without one, the newest result is the output of the last step that finished well.
  const resultStep = ownOutput ? null : teamResultStep(steps);
  const stepOutput = resultStep?.output ?? null;
  const result = ownOutput ?? stepOutput;
  const firstStart = steps.map(stepStart).find(Boolean);
  const noStepYet = !firstStart && !steps.some((step) => DONE_STEP.has(step.status));
  // Steps whose agent asked a person and waits for the answer.
  const asking = ended ? [] : steps.filter((step) => step.waitingForApproval && step.executionId);

  async function confirmStop() {
    const confirmed = await confirm({
      title: "Stop this run?",
      description: `The run ends as cancelled${
        live ? ` and ${live === 1 ? "its running step execution is" : `its ${live} running step executions are`} cancelled` : ""
      }. Steps that have not started will not run. This cannot be undone.`,
      confirmLabel: "Stop run",
      destructive: true,
    });
    if (confirmed) stop.mutate();
  }

  async function confirmOutcome(stepId: string, stepName: string, outcome: string) {
    const confirmed = await confirm({
      title: `Set the outcome to "${outcome}"?`,
      description: `"${stepName}" finished without reporting an outcome. The run continues as if it had reported "${outcome}". Your choice is recorded in the audit log and cannot be undone.`,
      confirmLabel: "Set outcome",
    });
    if (confirmed) decide.mutate({ stepId, outcome });
  }

  async function confirmRetry(stepId: string, stepName: string) {
    const confirmed = await confirm({
      title: "Run this step again?",
      description: `The agent of "${stepName}" does its work again. Anything it already changed outside ORBIT, such as a comment or a push, may be changed a second time. Your choice is recorded in the audit log.`,
      confirmLabel: "Run again",
    });
    if (confirmed) decide.mutate({ stepId });
  }

  // Choosing a step's outcome or running it again starts work, like a new run.
  const canUseTeam = team.data?.canUse;
  const canRun = hasPermission(me.data?.permissions, "executions:create") && canUseTeam !== false;
  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/agent-teams/runs", label: "Team runs" }}
        actions={
          canStopTeamRun(detail.status, me.data?.permissions, canUseTeam) ? (
            <Button variant="destructive" loading={stop.isPending} onClick={() => void confirmStop()}>
              <Square /> Stop run
            </Button>
          ) : canRun &&
            ["succeeded", "failed", "cancelled"].includes(detail.status) ? (
            <Button loading={rerun.isPending} onClick={() => rerun.mutate()}>
              <RotateCw /> Run again
            </Button>
          ) : undefined
        }
        title={<span className="line-clamp-3">{task}</span>}
        meta={
          <>
            <ExecutionStatusBadge status={detail.status} waitingForApproval={asking.length > 0} />
            <DeliveryBadge result={detail.delivery?.result} codeHost={resultCodeHost(detail.delivery)} />
            <span className="text-[13px] text-muted-foreground">
              {firstStart ? `Started ${relativeTime(firstStart)}` : `Created ${relativeTime(detail.createdAt)}`}
              {noStepYet && !ended ? ", no step has started yet" : total ? `, ${ended ? "took" : "running for"} ${total}` : ""}
            </span>
          </>
        }
      />

      {canUseTeam === false && hasPermission(me.data?.permissions, "executions:create") ? (
        <p className="text-[13px] text-muted-foreground">
          {ownerOnlySentence("stop, repeat or decide runs of this agent team", "use")}
        </p>
      ) : null}

      {problem ? (
        <ActionNotice title={problem.title} onDismiss={() => setProblem(null)}>
          {problem.message}
        </ActionNotice>
      ) : null}

      {asking.map((step) => (
        <Callout
          key={step.id}
          tone="warning"
          title={`Paused: "${step.name}" waits for approval`}
          action={
            <Button asChild size="sm" variant="outline">
              <Link href={`/executions/${step.executionId}`}>Open the step</Link>
            </Button>
          }
        >
          Its agent asked to change something outside ORBIT. The step goes on when someone approves or rejects the
          request.
        </Callout>
      ))}

      {waiting.length && detail.status === "running" ? (
        <Callout
          tone="warning"
          title={waiting.length === 1 ? `"${waiting[0].name}" needs a decision` : `${waiting.length} steps need a decision`}
        >
          {waiting.length === 1 ? "It" : "Each"} finished without the outcome the workflow needs to go on. Choose the
          outcome or run the step again in the list of steps below. The run waits up to 24 hours, then fails.
        </Callout>
      ) : null}

      {detail.status === "cancelled" ? (
        <Callout tone="neutral" title="The run was stopped">
          {detail.error === "cancelled by operator" ? "Someone cancelled it before it finished." : detail.error}
        </Callout>
      ) : detail.error ? (
        <Callout tone="danger" title="The run failed">
          {detail.error}
        </Callout>
      ) : null}

      {ranButNotDelivered(detail.status, detail.delivery?.result) ? (
        <Callout
          tone="warning"
          title={
            detail.delivery?.result === "unverified"
              ? "The run finished, but ORBIT cannot verify what it delivered"
              : "The run finished, but the work was not delivered"
          }
        >
          {detail.delivery?.reason}
        </Callout>
      ) : null}

      {/* The result leads, like the Output of one execution. */}
      {result !== null && result !== undefined ? (
        <Card className="min-w-0 overflow-hidden">
          <DataPanel
            title={!ended ? "Result so far" : detail.status === "succeeded" ? "Result" : "Last output before the run ended"}
            value={result}
            markdown
            empty=""
          />
          {stepOutput && resultStep ? (
            <p className="border-t px-4 py-2.5 text-[13px] text-muted-foreground sm:px-5">
              From step {resultStep.stepIndex + 1}, {resultStep.name}
              {ended ? ", the last step that finished." : ". Later steps may still change it."}{" "}
              {resultStep.executionId ? (
                <Link
                  href={`/executions/${resultStep.executionId}`}
                  className="font-medium text-primary underline-offset-4 hover:underline"
                >
                  Open execution
                </Link>
              ) : null}
            </p>
          ) : null}
        </Card>
      ) : ended && detail.status === "succeeded" ? (
        <Card>
          <CardContent className="py-4 text-sm text-muted-foreground">
            This run returned no result text. Open a step below to read what its agent did.
          </CardContent>
        </Card>
      ) : null}

      {detail.delivery ? <DeliveryPanel delivery={detail.delivery} /> : null}

      <IssueSyncPanel
        runId={detail.id}
        finished={["succeeded", "failed", "cancelled"].includes(detail.status)}
        delivery={detail.delivery?.result}
        finishedAt={detail.finishedAt}
        canRetry={canRun}
      />

      {workflow ? (
        <Card>
          <CardHeader>
            <CardTitle as="h2">Workflow</CardTitle>
            <p className="text-[13px] text-muted-foreground">
              Coloured steps have run; a dashed step or line was not reached{detail.finishedAt ? "" : " yet"}. Select a
              step to find it in the list below.
            </p>
          </CardHeader>
          <CardContent>
            <WorkflowView
              workflow={workflow}
              agentName={workflowAgentName}
              steps={steps}
              failed={detail.status === "failed"}
              onSelectStep={showStep}
            />
          </CardContent>
        </Card>
      ) : null}

      <div className="grid gap-5 lg:grid-cols-[minmax(0,1fr)_20rem] [&>*]:min-w-0">
        <Card>
          <CardHeader className="gap-3">
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <CardTitle as="h2">{workflow ? "Steps, in the order they started" : "Steps"}</CardTitle>
              <p className="tabular text-[13px] text-muted-foreground">
                {done} of {totalSteps} {totalSteps === 1 ? "step" : "steps"} done
              </p>
            </div>
            <div
              hidden={Boolean(workflow)}
              role="progressbar"
              aria-label="Steps done"
              aria-valuemin={0}
              aria-valuemax={totalSteps}
              aria-valuenow={done}
              className="h-1.5 overflow-hidden rounded-full bg-muted"
            >
              <div
                className="h-full bg-primary transition-[width]"
                style={{ width: `${totalSteps ? (done / totalSteps) * 100 : 0}%` }}
              />
            </div>
          </CardHeader>
          <CardContent className="p-0 sm:p-0">
            {steps.length ? (
              <ol className="divide-y border-t">
                {steps.map((step) => {
                  const took = duration(stepStart(step), step.finishedAt);
                  const node = workflow?.nodes.find((candidate) => candidate.id === step.nodeId);
                  const waits = step.status === "needs_attention" && detail.status === "running";
                  // A chosen outcome carries no data and no artifacts, so a step that
                  // hands on either can only be run again.
                  const choices =
                    waits && !node?.outputSchema && !node?.artifacts?.length ? (node?.outcomes ?? []) : [];
                  return (
                    <li
                      key={step.id}
                      id={`team-step-${step.stepIndex}`}
                      className={cn(
                        "flex scroll-mt-24 flex-wrap items-center gap-x-3 gap-y-2 px-4 py-3.5 transition-colors sm:px-5",
                        highlighted === step.stepIndex && "bg-accent/60",
                      )}
                    >
                      <div className="flex min-w-[min(100%,14rem)] flex-1 items-start gap-3">
                        <StepNumber n={step.stepIndex + 1} className="mt-0.5" />
                        <div className="min-w-0 space-y-0.5">
                          <p className="flex flex-wrap items-center gap-2 text-sm font-medium">
                            <Link href={`/agents/${step.agentId}`} className="min-w-0 break-words hover:text-primary hover:underline">
                              {step.name}
                            </Link>
                            {workflow ? (
                              <>
                                {step.attempt > 1 ? <Badge variant="secondary">Run {step.attempt}</Badge> : null}
                                {step.outcome ? <Badge>{step.outcome}</Badge> : null}
                              </>
                            ) : step.stepIndex === 0 ? (
                              <Badge>Primary</Badge>
                            ) : null}
                          </p>
                          <p className="text-xs text-muted-foreground empty:hidden">
                            {[
                              workflow ? agentName(step.agentId).name : null,
                              took ? `${step.finishedAt ? "Took" : "Running for"} ${took}` : null,
                              step.outcome && step.reportedVia === "tool"
                                ? step.reportedData
                                  ? "Outcome and data reported with the tool"
                                  : "Outcome reported with the tool"
                                : step.outcome && step.reportedVia === "operator"
                                  ? "Outcome chosen by a person"
                                  : step.outcome && step.reportedVia === "text"
                                  ? "Outcome read from the answer"
                                  : !step.outcome && step.reportedOutcome
                                    ? `Reported "${step.reportedOutcome}" before it ended`
                                    : null,
                              step.skills.length ? `${step.skills.length} ${step.skills.length === 1 ? "skill" : "skills"}` : null,
                            ]
                              .filter(Boolean)
                              .join(" · ")}
                          </p>
                          {step.error ? (
                            <p className={cn("break-words text-[13px]", waits ? "text-muted-foreground" : "text-destructive")}>
                              {step.error}
                            </p>
                          ) : null}
                        </div>
                      </div>
                      <div className="ml-9 flex flex-wrap items-center gap-2 sm:ml-auto">
                        <ExecutionStatusBadge status={step.status} waitingForApproval={step.waitingForApproval} />
                        {choices.length && canRun ? (
                          <DropdownMenu>
                            <DropdownMenuTrigger asChild>
                              <Button size="sm" disabled={decide.isPending}>
                                Choose outcome <ChevronDown />
                              </Button>
                            </DropdownMenuTrigger>
                            <DropdownMenuContent align="end">
                              {choices.map((outcome) => (
                                <DropdownMenuItem
                                  key={outcome}
                                  onSelect={() => void confirmOutcome(step.id, step.name, outcome)}
                                >
                                  {outcome}
                                </DropdownMenuItem>
                              ))}
                            </DropdownMenuContent>
                          </DropdownMenu>
                        ) : null}
                        {waits && canRun ? (
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={decide.isPending}
                            onClick={() => void confirmRetry(step.id, step.name)}
                          >
                            <RotateCw /> Run again
                          </Button>
                        ) : null}
                        {step.executionId ? (
                          <Button asChild size="sm" variant="outline">
                            <Link href={`/executions/${step.executionId}`}>
                              Open execution <ExternalLink />
                            </Link>
                          </Button>
                        ) : null}
                      </div>
                    </li>
                  );
                })}
                {upcoming.map((step, index) => (
                  <li key={`upcoming-${index}`} className="flex items-center gap-3 px-4 py-3.5 text-muted-foreground sm:px-5">
                    <StepNumber n={steps.length + index + 1} className="border-dashed bg-transparent" />
                    <span className="min-w-0 flex-1 truncate text-sm">{agentName(step.agentId).name}</span>
                    <span className="text-xs">Up next</span>
                  </li>
                ))}
              </ol>
            ) : (
              <p className="border-t px-5 py-4 text-sm text-muted-foreground">No steps have been created yet.</p>
            )}
          </CardContent>
        </Card>

        <Card>
          <CardHeader>
            <CardTitle as="h2">Details</CardTitle>
          </CardHeader>
          <CardContent>
            <DescriptionList
              items={[
                {
                  label: "Team",
                  value: (
                    <Link href={`/agent-teams/${detail.teamId}`} className="text-primary hover:underline">
                      {teamName}
                    </Link>
                  ),
                },
                repository ? { label: "Repository", value: repository, mono: true } : null,
                { label: "Created", value: formatDateTime(detail.createdAt) },
                firstStart ? { label: "Started", value: formatDateTime(firstStart) } : null,
                detail.finishedAt ? { label: "Finished", value: formatDateTime(detail.finishedAt) } : null,
                detail.input.autoApprove === true ? { label: "Approvals", value: "Auto-approved" } : null,
              ]}
            />
          </CardContent>
        </Card>
      </div>
    </div>
  );
}
