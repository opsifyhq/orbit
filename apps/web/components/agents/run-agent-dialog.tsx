"use client";

import { useRouter } from "next/navigation";
import { useEffect, useRef, useState } from "react";
import { Play } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { ActionNotice } from "@/components/action-notice";
import { GithubPreview } from "@/components/github-preview";
import { ConcurrencyNotice, WorkerStatus, useWorkerReadiness } from "@/components/worker-readiness";
import { Button } from "@/components/ui/button";
import { Disclosure } from "@/components/ui/disclosure";
import { Select } from "@/components/ui/select";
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
import { Textarea } from "@/components/ui/textarea";
import { api } from "@/lib/api";
import { randomId } from "@/lib/browser";
import { unwrap, useAgent, useDefaultHarness, useHarnesses } from "@/lib/queries";
import { resumableSession } from "@/lib/run-controls";
import { startWorkerFor } from "@/lib/start-worker";
import { concurrencyRefusal, effectiveHarness, liveWorkerCount, type StartRefusal } from "@/lib/worker-readiness";
import { errorMessage } from "@orbit/api-client";

export function RunAgentDialog({
  agentId,
  agentName,
  disabled,
  defaultTask,
  agentHarness: givenAgentHarness,
  agentPlacement,
  previousOutput,
  sessionRef,
  followUp,
  continues,
  triggerVariant,
}: {
  agentId: string;
  agentName: string;
  disabled?: boolean;
  defaultTask?: string;
  /**
   * The harness stored on the agent, if it has one (older agents do). Leave it out when the
   * caller does not have the agent (a follow-up from an execution): the dialog looks it up.
   */
  agentHarness?: string | null;
  /** Where the agent's own harness is placed, when it pins one: only workers there take its runs. */
  agentPlacement?: string | null;
  /** Output of the run this dialog follows up on. */
  previousOutput?: unknown;
  /** Resume the harness session of the run this dialog follows up on. */
  sessionRef?: string | null;
  followUp?: boolean;
  /**
   * The run a follow-up continues. Its harness is used again without asking, as long as a
   * worker for it is online, and the new run's page links back to it.
   */
  continues?: { id: string; harness: string; placement?: string | null };
  triggerVariant?: "default" | "outline";
}) {
  const router = useRouter();
  const canChangeSettings = useCan("settings:write").allowed;
  const [open, setOpen] = useState(false);
  const [task, setTask] = useState(
    defaultTask ?? "Follow your configured instructions.",
  );
  const [payloadText, setPayloadText] = useState(() =>
    previousOutput === undefined
      ? "{}"
      : JSON.stringify({ previousOutput }, null, 2),
  );
  const [idempotencyKey, setIdempotencyKey] = useState(() => randomId());
  const [submitting, setSubmitting] = useState(false);
  // Null until the person picks a harness here; a follow-up then keeps the one it continues.
  const [harnessChoice, setHarness] = useState<string | null>(null);
  // The same request sent again is one run; a changed one is another. The harness picked here
  // counts, not the one derived from the polled worker list: that would renew a retry's key.
  useEffect(() => setIdempotencyKey(randomId()), [open, task, payloadText, harnessChoice]);
  const [changingHarness, setChangingHarness] = useState(false);
  const [taskError, setTaskError] = useState<string | null>(null);
  const [payloadError, setPayloadError] = useState<string | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  // A refusal the person has to act on stays in the dialog until the next try.
  const [failure, setFailure] = useState<string | null>(null);
  const taskRef = useRef<HTMLTextAreaElement>(null);
  const harnesses = useHarnesses();
  const { defaultHarness, known: defaultKnown } = useDefaultHarness();
  const readiness = useWorkerReadiness();
  // The run this dialog refused because the agent's limit was reached; shown until the next try.
  const [limit, setLimit] = useState<StartRefusal | null>(null);
  // Without the agent's harness from the caller, read it from the agent while the dialog is open.
  const lookedUp = useAgent(open && givenAgentHarness === undefined ? agentId : undefined);
  const lookedUpHarness = (
    lookedUp.data?.spec as { harness?: { type?: string; placement?: string } | null } | undefined
  )?.harness;
  const agentHarness = givenAgentHarness !== undefined ? givenAgentHarness : (lookedUpHarness?.type ?? null);
  const placement = givenAgentHarness !== undefined ? agentPlacement : lookedUpHarness?.placement;
  const harnessName = (kind: string) =>
    harnesses.data?.find((item) => item.kind === kind)?.name ?? kind;
  // Harness is chosen per run. Without one on the agent or an organization
  // default, the run cannot start, so the choice is required up front.
  const fallbackHarness = agentHarness || defaultHarness;
  // A follow-up runs on the harness of the run it continues, unless another is picked here.
  const continuedHarness =
    harnessChoice === null && continues?.harness && continues.harness !== fallbackHarness ? continues.harness : "";
  // With one harness that can run it now there is nothing to choose: it is picked already.
  const onlyHarness =
    harnessChoice === null && defaultKnown && !fallbackHarness && !continuedHarness
      ? (readiness.onlyHarness(placement, agentId) ?? "")
      : "";
  const harness = harnessChoice ?? (continuedHarness || onlyHarness);
  const mustChooseHarness = defaultKnown && !fallbackHarness && !harness;
  // The same check Start work makes: is a worker for this run's harness online now?
  const runHarness = effectiveHarness({ chosen: harness, agentHarness, defaultHarness });
  const workerState = readiness.check(runHarness, continues?.placement ?? placement, agentId);
  // The harness is not asked again for a follow-up while a worker for it is online.
  const keepsHarness =
    Boolean(continues) && !changingHarness && harnessChoice === null && workerState.state !== "offline" && !mustChooseHarness;
  const optionLabel = (name: string, kind: string) => {
    const notes = [kind === "mock" ? "for testing" : null, readiness.note(kind, placement, agentId)?.toLowerCase()].filter(Boolean);
    return notes.length ? `${name} (${notes.join(", ")})` : name;
  };

  async function run() {
    setFailure(null);
    if (!task.trim()) {
      setTaskError(followUp ? "Enter what you want to ask next." : "Enter a task for the agent.");
      taskRef.current?.focus();
      return;
    }
    let payload: unknown = null;
    try {
      payload = payloadText.trim() ? JSON.parse(payloadText) : null;
    } catch {
      // The field is inside Advanced: open it so the message is seen where it applies.
      setPayloadError("The payload is not valid JSON. Correct it or clear the field.");
      setAdvancedOpen(true);
      return;
    }
    setSubmitting(true);
    setLimit(null);
    try {
      const execution = unwrap(
        await api.POST("/api/v1/agents/{agent_id}/executions", {
          params: { path: { agent_id: agentId } },
          body: {
            task,
            payload,
            idempotencyKey,
            // A follow-up names the harness it continues on, even when that is the default today.
            harness: harness || (harnessChoice === null ? continues?.harness : undefined) || undefined,
            sessionRef: resumableSession(sessionRef, continues?.harness, runHarness),
            continues: continues?.id,
          },
          headers: { "idempotency-key": idempotencyKey },
        }),
      );
      // As in Start work: with no worker online for this harness, a role that may starts
      // one. The run's page says what it waits for, and who can help. Decided on a loaded
      // list only.
      const used = execution.harnessKind || runHarness;
      const liveWorkers = await readiness.refetchWorkers();
      if (used && liveWorkers && readiness.roleKnown) {
        // The setups say which agents a worker takes. Null: a worker is online, but
        // whether it takes this agent is not known. Then nothing is said and none is started.
        const profiles = await readiness.refetchSetups();
        const online = liveWorkerCount(liveWorkers, used, execution.placement, { agentId, setups: profiles });
        if (online === 0 && readiness.canManageWorkers && profiles) {
          // Started where the run is placed, the same place the check above looked.
          await startWorkerFor({ harness: used, agentId, placement: execution.placement, profiles, launcher: readiness.launcher, launcherTarget: readiness.launcherTarget });
        } else if (online === 0 && readiness.canManageWorkers) {
          toast.warning("The run is queued. ORBIT could not read the worker setups, so no worker was started.");
        }
      }
      setOpen(false);
      router.push(`/executions/${execution.id}`);
    } catch (error) {
      // The agent's limit is not a passing message: it stays in the dialog with the run in the way.
      const refusal = concurrencyRefusal(error);
      if (refusal) setLimit(refusal);
      else setFailure(errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (next) {
          setLimit(null);
          setFailure(null);
          setTaskError(null);
          setPayloadError(null);
          setChangingHarness(false);
          setHarness(null);
        }
      }}
    >
      <DialogTrigger asChild>
        <Button disabled={disabled} variant={triggerVariant}>
          <Play /> {followUp ? "Follow up" : "Run agent"}
        </Button>
      </DialogTrigger>
      <DialogContent
        // The task is what the dialog is for: start there, not on the first control.
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          taskRef.current?.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle>{followUp ? `Follow up on ${agentName}` : `Run ${agentName}`}</DialogTitle>
          <DialogDescription>
            {followUp
              ? "Ask a new question. The agent gets the previous output as context, and continues the same session when its harness can."
              : "The run is queued and picked up by a worker. Your task is sent alongside the agent's system instructions, not in place of them."}
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          <Field
            label="Task"
            htmlFor="run-task"
            hint={followUp ? "What you want to ask next." : "What the agent should do this time."}
            error={taskError ?? undefined}
          >
            <Textarea
              id="run-task"
              ref={taskRef}
              className="min-h-[130px]"
              value={task}
              onChange={(event) => {
                setTask(event.target.value);
                if (taskError) setTaskError(null);
              }}
            />
          </Field>
          {keepsHarness ? (
            <p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-[13px] text-muted-foreground">
              <span>
                Runs on <span className="font-medium text-foreground">{harnessName(runHarness ?? continues!.harness)}</span>,
                the harness of the run it continues.
              </span>
              <button
                type="button"
                className="rounded font-medium text-primary underline-offset-4 hover:underline"
                onClick={() => setChangingHarness(true)}
              >
                Change harness
              </button>
            </p>
          ) : (
          <Field
            label="Harness"
            htmlFor="run-harness"
            hint={
              fallbackHarness
                ? "Any available harness can run it. Changing it here does not change the agent."
                : onlyHarness
                  ? "The only harness with a worker online."
                : canChangeSettings
                  ? "This agent has no harness of its own and no installation default is set, so pick one for this run. A default can be set in Settings."
                  : "This agent has no harness of its own and no installation default is set, so pick one for this run. An Owner can set a default in Settings."
            }
          >
            <Select
              id="run-harness"
              value={harness}
              onChange={(event) => setHarness(event.target.value)}
              aria-invalid={mustChooseHarness || undefined}
            >
              <option value="">
                {agentHarness
                  ? optionLabel(`Agent default (${harnessName(agentHarness)})`, agentHarness)
                  : defaultHarness
                    ? optionLabel(`Installation default (${harnessName(defaultHarness)})`, defaultHarness)
                    : defaultKnown
                      ? "Choose a harness"
                      : "Default harness"}
              </option>
              {(harnesses.data ?? [])
                // The default is the first option already; listing it again would repeat it.
                .filter(
                  (item) =>
                    item.enabled && item.implementationStatus === "available" && item.kind !== fallbackHarness,
                )
                .map((item) => (
                  <option key={item.kind} value={item.kind}>
                    {optionLabel(item.name, item.kind)}
                  </option>
                ))}
            </Select>
          </Field>
          )}
          <WorkerStatus check={workerState} startsOne agentId={agentId} placement={continues?.placement ?? placement} />
          {open ? <GithubPreview agentId={agentId} /> : null}
          <Disclosure
            title="Advanced"
            summary="Payload and retry key"
            open={advancedOpen}
            onOpenChange={setAdvancedOpen}
          >
              <Field
                label="Payload"
                htmlFor="run-payload"
                optional
                error={payloadError ?? undefined}
                hint={
                  <>
                    JSON passed to connectors. X reads use <code className="font-mono">payload.query</code>,
                    then the connection&apos;s <code className="font-mono">config.query</code>, then the
                    task text.
                  </>
                }
              >
                <Textarea
                  id="run-payload"
                  className="min-h-[80px] font-mono text-base md:text-xs"
                  value={payloadText}
                  onChange={(event) => {
                    setPayloadText(event.target.value);
                    if (payloadError) setPayloadError(null);
                  }}
                  placeholder='{"query":"#ORBIT"}'
                />
              </Field>
              <p className="text-[13px] text-muted-foreground">
                Retries of this run reuse key <span className="font-mono">{idempotencyKey.slice(0, 8)}</span>,
                so it is never queued twice.
              </p>
          </Disclosure>
        </div>
        {limit ? <ConcurrencyNotice agentId={agentId} agentName={agentName} refusal={limit} /> : null}
        {failure ? (
          <ActionNotice
            title={followUp ? "The follow-up was not started" : "The run was not started"}
            onDismiss={() => setFailure(null)}
          >
            {failure}
          </ActionNotice>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={() => setOpen(false)}>
            Cancel
          </Button>
          <Button onClick={run} loading={submitting} disabled={mustChooseHarness}>
            <Play /> {followUp ? "Start follow-up" : "Run agent"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
