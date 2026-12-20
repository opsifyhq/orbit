"use client";

import { useRouter } from "next/navigation";
import { useState } from "react";
import { Play } from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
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
import { queuedWithoutWorkerMessage, startWorkerFor } from "@/lib/start-worker";
import { concurrencyRefusal, effectiveHarness, liveWorkerCount } from "@/lib/worker-readiness";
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
  triggerLabel,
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
  triggerLabel?: string;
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
  const [harness, setHarness] = useState("");
  const harnesses = useHarnesses();
  const { defaultHarness, known: defaultKnown } = useDefaultHarness();
  const readiness = useWorkerReadiness();
  // The run this dialog refused because the agent's limit was reached; shown until the next try.
  const [limit, setLimit] = useState<{ active: number; maximum: number } | null>(null);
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
  const mustChooseHarness = defaultKnown && !fallbackHarness && !harness;
  // The same check Start work makes: is a worker for this run's harness online now?
  const runHarness = effectiveHarness({ chosen: harness, agentHarness, defaultHarness });
  const workerState = readiness.check(runHarness, placement);
  const optionLabel = (name: string, kind: string) => {
    const note = readiness.note(kind, placement);
    return note ? `${name} (${note.toLowerCase()})` : name;
  };

  async function run() {
    if (!task.trim()) {
      toast.error("Enter a task for the agent");
      return;
    }
    let payload: unknown = null;
    try {
      payload = payloadText.trim() ? JSON.parse(payloadText) : null;
    } catch {
      toast.error("Payload must be valid JSON");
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
            harness: harness || undefined,
            sessionRef: sessionRef || undefined,
          },
          headers: { "idempotency-key": idempotencyKey },
        }),
      );
      toast.success("Execution queued");
      // As in Start work: with no worker online for this harness, a role that may starts
      // one, and anyone else reads who can. Decided on a loaded list only.
      const used = execution.harnessKind || runHarness;
      const liveWorkers = await readiness.refetchWorkers();
      if (used && liveWorkers && readiness.roleKnown) {
        const online = Boolean(liveWorkerCount(liveWorkers, used, execution.placement));
        if (!online && !readiness.canManageWorkers) {
          toast.warning(queuedWithoutWorkerMessage(used, readiness.ask));
        } else if (!online) {
          try {
            const profiles = unwrap(
              await api.GET("/api/v1/worker-profiles", { params: { query: { limit: 500 } } }),
            ).items;
            await startWorkerFor({ harness: used, agentId, target: "local", profiles });
          } catch {
            toast.warning("The run is queued. ORBIT could not read the worker setups, so no worker was started.");
          }
        }
      }
      setOpen(false);
      router.push(`/executions/${execution.id}`);
    } catch (error) {
      // The agent's limit is not a passing message: it stays in the dialog with the run in the way.
      const refusal = concurrencyRefusal(error);
      if (refusal) setLimit(refusal);
      else toast.error(errorMessage(error));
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
          setIdempotencyKey(randomId());
          setLimit(null);
        }
      }}
    >
      <DialogTrigger asChild>
        <Button disabled={disabled} variant={triggerVariant}>
          <Play /> {triggerLabel ?? (followUp ? "Follow up" : "Run agent")}
        </Button>
      </DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{followUp ? `Follow up on ${agentName}` : `Run ${agentName}`}</DialogTitle>
          <DialogDescription>
            {followUp
              ? "Ask a new question using the previous output as context. The harness session is resumed when it supports resume."
              : "The run is queued and picked up by a worker. Your task is sent alongside the agent's system instructions, not in place of them."}
          </DialogDescription>
        </DialogHeader>
        {open ? <GithubPreview agentId={agentId} /> : null}
        <div className="space-y-4">
          <Field label="Task" htmlFor="run-task" hint="What the agent should do this time.">
            <Textarea
              id="run-task"
              className="min-h-[130px]"
              value={task}
              onChange={(event) => setTask(event.target.value)}
            />
          </Field>
          <Field
            label="Harness"
            htmlFor="run-harness"
            hint={
              fallbackHarness
                ? "Any available harness can run it. Changing it here does not change the agent."
                : canChangeSettings
                  ? "This agent has no harness of its own and no organization default is set, so pick one for this run. A default can be set in Settings."
                  : "This agent has no harness of its own and no organization default is set, so pick one for this run. An Owner can set a default in Settings."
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
                    ? optionLabel(`Organization default (${harnessName(defaultHarness)})`, defaultHarness)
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
          <WorkerStatus check={workerState} startsOne />
          <Disclosure title="Advanced" summary="Payload and retry key">
              <Field
                label="Payload"
                htmlFor="run-payload"
                optional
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
                  onChange={(event) => setPayloadText(event.target.value)}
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
