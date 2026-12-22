"use client";

import { useEffect, useRef, useState } from "react";
import { useRouter } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Play } from "lucide-react";
import { toast } from "sonner";

import { ActionNotice } from "@/components/action-notice";
import { GithubPreview } from "@/components/github-preview";
import { useCan } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { CheckboxField } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { teamMode } from "@/components/teams/team-parts";
import { randomId } from "@/lib/browser";
import { showsRepositoryField } from "@/lib/code-host";
import { autonomyName } from "@/lib/presentation";
import { queryKeys, useHarnesses } from "@/lib/queries";
import { startTeamRun } from "@/lib/teams";
import type { AgentTeam } from "@/lib/types";
import { useCodeHost } from "@/lib/use-code-host";
import { errorMessage } from "@orbit/api-client";

/** Start a run of a team. On success it opens the run page, which follows the steps live. */
export function RunTeamDialog({
  team,
  size,
  variant,
}: {
  team: AgentTeam;
  size?: "sm" | "default";
  variant?: "default" | "outline";
}) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const harnesses = useHarnesses();
  // Skipping approval is for a role that decides approvals; the API refuses it from anyone else.
  const canAutoApprove = useCan("approvals:decide");
  const [open, setOpen] = useState(false);
  const [task, setTask] = useState("");
  const [repository, setRepository] = useState("");
  const [harness, setHarness] = useState("");
  const [autoApprove, setAutoApprove] = useState(false);
  // Identifies this attempt to start a run: a retry or a double click returns the first
  // run. Renewed when the dialog opens and whenever what is being started changes.
  const runKey = useRef(randomId());
  const taskRef = useRef<HTMLTextAreaElement>(null);
  // A refused start stays in the dialog until the next try; a toast would be gone too soon.
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    runKey.current = randomId();
  }, [open, task, repository, harness, autoApprove]);
  // General work first: the repository is asked only of a team that can reach GitHub or
  // GitLab. Asked while the dialog is open; a field that holds a value always shows.
  const codeHost = useCodeHost({ team: open ? team : undefined });
  const showRepository = showsRepositoryField(repository, codeHost);
  const fixedAutonomy = team.definition.autonomy?.mode === "fixed";
  const fixedLevel = team.definition.autonomy?.level ?? 2;

  const missingTask = !task.trim() && !team.definition.instructions;

  function reset(next: boolean) {
    if (next) {
      // Blank runs the team's goal; the goal is shown as the placeholder.
      setTask("");
      setRepository(team.definition.repository ?? "");
      setHarness("");
      setAutoApprove(false);
      setFailure(null);
    }
    setOpen(next);
  }

  const run = useMutation({
    mutationFn: () =>
      startTeamRun(team.id, task.trim(), repository, autoApprove, harness || undefined, runKey.current),
    onSuccess: (result) => {
      toast.success("Run started");
      setOpen(false);
      void queryClient.invalidateQueries({ queryKey: queryKeys.teamRuns });
      void queryClient.invalidateQueries({ queryKey: queryKeys.executions() });
      router.push(`/agent-teams/runs/${result.run.id}`);
    },
    onMutate: () => setFailure(null),
    onError: (error) => setFailure(errorMessage(error)),
  });

  return (
    <Dialog open={open} onOpenChange={reset}>
      <DialogTrigger asChild>
        <Button size={size} variant={variant}>
          <Play /> Run
        </Button>
      </DialogTrigger>
      <DialogContent
        className="max-w-2xl"
        // The task comes first and takes the focus; everything else can stay as it is.
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          taskRef.current?.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle>Run {team.name}</DialogTitle>
          <DialogDescription>
            {teamMode(team) === "workflow"
              ? "Every step receives the task, with the output of the steps that led to it."
              : teamMode(team) === "native"
                ? "The primary agent receives the task and hands parts of it to its subagents."
                : "The primary agent receives the task. Later agents receive the previous output."}
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          <Field
            label="Task for this run"
            htmlFor="run-task"
            optional={Boolean(team.definition.instructions)}
            hint={team.definition.instructions ? "Leave blank to run the team's goal." : undefined}
          >
            <Textarea
              id="run-task"
              ref={taskRef}
              className="min-h-24"
              value={task}
              onChange={(event) => setTask(event.target.value)}
              placeholder={team.definition.instructions || "Team goal"}
            />
          </Field>
          <div className="grid gap-4 sm:grid-cols-2">
            {showRepository ? (
              <Field
                label="Repository"
                htmlFor="run-repo"
                optional
                hint="Leave blank to use the team's repository or the connection's default."
              >
                <Input
                  id="run-repo"
                  className="font-mono"
                  value={repository}
                  onChange={(event) => setRepository(event.target.value)}
                  placeholder="For example: owner/repo"
                />
              </Field>
            ) : null}
            <Field label="Harness" htmlFor="run-harness">
              <Select id="run-harness" value={harness} onChange={(event) => setHarness(event.target.value)}>
                <option value="">Team or agent default</option>
                {(harnesses.data ?? [])
                  .filter((item) => item.enabled && item.implementationStatus === "available")
                  .map((item) => (
                    <option key={item.kind} value={item.kind}>
                      {item.name}
                      {item.kind === "mock" ? " (for testing)" : ""}
                    </option>
                  ))}
              </Select>
            </Field>
          </div>
          <div className="space-y-2">
            {fixedAutonomy ? (
              <Callout tone="neutral" title={`Team autonomy: ${autonomyName(fixedLevel)} (level ${fixedLevel})`}>
                This team runs every step and native subagent at the level configured on the team.
              </Callout>
            ) : !canAutoApprove.allowed ? (
              canAutoApprove.loading ? null : (
                <p className="text-[13px] text-muted-foreground">
                  {canAutoApprove.reason("auto-approve writes for a run")}
                </p>
              )
            ) : (
              <CheckboxField
                title="Auto-approve writes for this run"
                description={
                  teamMode(team) === "workflow"
                    ? "Only applies to steps whose agent is Level 3 or higher. It never raises an agent's autonomy."
                    : "Only applies when the primary agent is Level 3 or higher. It never raises the agent's autonomy."
                }
                checked={autoApprove}
                onChange={(event) => setAutoApprove(event.target.checked)}
              />
            )}
            {!fixedAutonomy && autoApprove ? (
              <Callout tone="warning" title="Auto-approve skips human review">
                Bound writes run without approval. Capability allowlists still apply. Use it only for trusted
                repositories and tested agents.
              </Callout>
            ) : null}
          </div>
          {open ? <GithubPreview teamId={team.id} autoApprove={autoApprove} /> : null}
        </div>
        {failure ? (
          <ActionNotice title="The run was not started" onDismiss={() => setFailure(null)}>
            {failure}
          </ActionNotice>
        ) : null}
        {missingTask ? (
          <p className="text-[13px] text-muted-foreground">
            Enter a task to start the run. This team has no goal of its own to run.
          </p>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={() => setOpen(false)}>
            Cancel
          </Button>
          <Button
            onClick={() => run.mutate()}
            loading={run.isPending}
            disabled={missingTask}
          >
            <Play /> Start run
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
