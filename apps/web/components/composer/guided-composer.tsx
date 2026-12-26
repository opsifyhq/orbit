"use client";

import { useEffect, useMemo, useState } from "react";
import { useRouter } from "next/navigation";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { BookOpen, Bot, Sparkles, Workflow } from "lucide-react";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Checkbox } from "@/components/ui/checkbox";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Disclosure } from "@/components/ui/disclosure";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Markdown } from "@/components/ui/markdown";
import { Select } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { toAgentDefinitionBody } from "@/lib/agent-body";
import {
  BLANK_ANSWERS,
  CODE_HOST_CONNECTORS,
  STARTING_POINTS,
  answersTyped,
  describeAgent,
  exampleFor,
  finishAgentDraft,
  grantedCapabilities,
  startingPoint,
  suggestedSchedule,
  switchStartingPoint,
  type GuidedAnswers,
  type StartingPointId,
} from "@/lib/agent-starting-points";
import { api } from "@/lib/api";
import { copyText } from "@/lib/browser";
import { connectorIssues, formatValidationPath } from "@/lib/connector-validation";
import { request, validationDetails } from "@/lib/http";
import { platformModelIssues, takesPlatformModels } from "@/lib/model-management";
import { providerNeed } from "@/lib/worker-readiness";
import { autonomyName, brandName, cronDescription } from "@/lib/presentation";
import { isOrbitManagedProvider, catalogOf } from "@/lib/provider-meta";
import { queryKeys, unwrap, useConnections, useConnectors, useDefaultHarness, useHarnesses, useProviders } from "@/lib/queries";
import { browserTimeZone } from "@/lib/schedule";
import { useUnsavedChanges } from "@/lib/use-unsaved-changes";
import { cn } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";
import { agentDefinitionSchema, type AgentDefinition } from "@orbit/contracts";

type Resource = "agent" | "skill" | "team";

type ComposeResponse = {
  draft: Record<string, unknown>;
  rendered: Record<string, unknown>;
  warnings: string[];
  provenance: {
    templateVersion: number;
    model: string | null;
    protocol: string | null;
    fallback: boolean;
    tokens: number;
    latencyMs: number;
  };
};

const RESOURCES: Record<Resource, { title: string; description: string; icon: typeof Bot; editor: string }> = {
  agent: { title: "Agent", description: "A named helper with its own instructions and limits.", icon: Bot, editor: "Agent Studio" },
  skill: { title: "Skill", description: "A reusable procedure agents load when its description matches their task.", icon: BookOpen, editor: "Skill Studio" },
  team: { title: "Agent team", description: "Several agents working on one goal, in turn or side by side.", icon: Workflow, editor: "Team Studio" },
};

const STEPS = [
  { id: "job", title: "The job", description: "What should it do, and what does a good result look like?" },
  { id: "boundaries", title: "Boundaries", description: "What must it avoid, and what should it do when unsure or blocked? All optional." },
  { id: "style", title: "Style", description: "How the result should look. All optional." },
] as const;

type StepId = (typeof STEPS)[number]["id"];

type Json = Record<string, unknown>;
const record = (value: unknown): Json => (value && typeof value === "object" ? (value as Json) : {});

/** The models a provider offers, its own default first. */
function modelsOf(provider: { config?: unknown }): string[] {
  const catalog = catalogOf(provider.config);
  const configured = String(((provider.config ?? {}) as Record<string, unknown>).model ?? "");
  return configured ? [configured, ...catalog.filter((item) => item !== configured)] : catalog;
}

/** The draft with this model, or with the harness's own when there is none. */
function withRunModel(draft: Record<string, unknown>, model: Record<string, unknown> | null): Record<string, unknown> {
  const spec = record(draft.spec);
  return { ...draft, spec: { ...spec, model: model ?? { management: "harness" } } };
}

/**
 * Guided setup: a few plain questions, then a draft to review. For an agent the review
 * creates it right there; "Adjust in Agent Studio" opens the full form with the draft.
 * Skills and agent teams still continue in their own Studio.
 */
export function GuidedComposer({
  resources = ["agent", "skill", "team"],
  initialResource = "agent",
  onApply,
  onCreated,
  compact = false,
}: {
  resources?: Resource[];
  initialResource?: Resource;
  /** Override navigation when the draft is taken to its Studio; receives the draft and the resource type. */
  onApply?: (resource: Resource, rendered: Record<string, unknown>) => void;
  /**
   * Called with the new agent's id after "Create agent". Without it the agent's page opens.
   * A caller that passes `onApply` alone keeps the hand-over to Agent Studio, because it
   * could not learn about an agent created here.
   */
  onCreated?: (agentId: string) => void;
  compact?: boolean;
}) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const providers = useProviders();
  const connections = useConnections();
  // "Add a connection" opens a new tab, and lists do not reload on focus here by default.
  const reloadConnections = connections.refetch;
  useEffect(() => {
    const reload = () => void reloadConnections();
    window.addEventListener("focus", reload);
    return () => window.removeEventListener("focus", reload);
  }, [reloadConnections]);
  const connectors = useConnectors();
  const [resource, setResource] = useState<Resource>(resources.includes(initialResource) ? initialResource : resources[0]);
  const [step, setStep] = useState<StepId>("job");
  const [pointId, setPointId] = useState<StartingPointId | null>(null);
  const [answers, setAnswers] = useState<GuidedAnswers>(BLANK_ANSWERS);
  const [connectionId, setConnectionId] = useState("");
  const [providerId, setProviderId] = useState("");
  const [model, setModel] = useState("");
  const [tools, setTools] = useState("");
  const [roles, setRoles] = useState("");
  const [result, setResult] = useState<ComposeResponse | null>(null);
  const [edited, setEdited] = useState<Record<string, unknown> | null>(null);
  const [editingText, setEditingText] = useState(false);
  const [createIssues, setCreateIssues] = useState<string[]>([]);

  const point = resource === "agent" ? startingPoint(pointId) : null;
  const answer = (field: keyof GuidedAnswers) => (event: { target: { value: string } }) =>
    setAnswers((current) => ({ ...current, [field]: event.target.value }));
  const example = (field: keyof GuidedAnswers) => `For example: ${exampleFor(point, field)}`;

  const apiProviders = useMemo(
    () =>
      (providers.data ?? []).filter(
        (provider) => provider.enabled && isOrbitManagedProvider(provider.kind),
      ),
    [providers.data],
  );
  // What the agent itself runs on, which is not the model that words the draft. A harness
  // that signs in with its own account takes no ORBIT model, so there is nothing to choose.
  const { defaultHarness } = useDefaultHarness();
  const harnesses = useHarnesses();
  const runModels = apiProviders.flatMap((provider) =>
    modelsOf(provider).map((name) => ({ id: `${provider.name}\n${name}`, provider: provider.name, model: name })),
  );
  const canChooseRunModel = runModels.length > 0 && takesPlatformModels(defaultHarness, harnesses.data);
  /** The one provider that is set up, with its own default model, when the default harness can use it. */
  function suggestedRunModel(): Record<string, unknown> | null {
    const need = providerNeed(defaultHarness, harnesses.data);
    if (apiProviders.length !== 1 || (need !== "optional" && need !== "required")) return null;
    const [first] = modelsOf(apiProviders[0]);
    return first ? { management: "platform", provider: apiProviders[0].name, model: first } : null;
  }
  const selectedProvider = apiProviders.find((provider) => provider.id === providerId);
  const modelOptions = useMemo(() => {
    return selectedProvider ? modelsOf(selectedProvider) : [];
  }, [selectedProvider]);

  const connectorName = (slug: string) => connectors.data?.find((item) => item.slug === slug)?.name ?? slug;
  // The connections a starting point can use: a code host, or anything an agent can read from.
  const connectionOptions = useMemo(() => {
    if (!point?.connection) return [];
    const from = point.connection.from;
    return (connections.data ?? []).filter((connection) => {
      if (from === "code_host") return CODE_HOST_CONNECTORS.includes(connection.connectorSlug);
      const manifest = connectors.data?.find((item) => item.slug === connection.connectorSlug);
      return Boolean(manifest) && manifest?.agentTools !== false && manifest?.slug !== "mock";
    });
  }, [point, connections.data, connectors.data]);

  // "Every morning" in the description may be a schedule: offer it. The person turns it on,
  // because the words can also be about the work itself.
  const [keepSchedule, setKeepSchedule] = useState(false);
  const offeredSchedule = useMemo(
    () => (resource === "agent" && !point?.schedule ? suggestedSchedule(answers.purpose) : null),
    [resource, point, answers.purpose],
  );

  function chooseProvider(nextId: string) {
    setProviderId(nextId);
    const provider = apiProviders.find((item) => item.id === nextId);
    setModel(provider ? (modelsOf(provider)[0] ?? "") : "");
  }

  function chooseStartingPoint(next: StartingPointId | null) {
    setAnswers((current) => switchStartingPoint(current, startingPoint(pointId), startingPoint(next)));
    setPointId(next);
    setConnectionId("");
  }

  function reset() {
    setResult(null);
    setEdited(null);
    setEditingText(false);
    setCreateIssues([]);
  }

  /** The connection chosen for the starting point, as a binding the agent definition takes. */
  function chosenBinding() {
    if (!point?.connection) return null;
    const connection = connectionOptions.find((item) => item.id === connectionId);
    if (!connection) return null;
    const manifest = connectors.data?.find((item) => item.slug === connection.connectorSlug);
    const capabilities = (manifest?.capabilities ?? []) as Array<{ id: string; effect: string }>;
    return {
      connector: connection.connectorSlug,
      connectionId: connection.id,
      capabilities: grantedCapabilities(point.connection.grants, capabilities, connection.scopes),
    };
  }

  const compose = useMutation({
    mutationFn: () =>
      request<ComposeResponse>("/api/v1/composer/draft", {
        method: "POST",
        body: JSON.stringify({
          resource,
          providerId: providerId || undefined,
          model: providerId && model ? model : undefined,
          useModel: Boolean(providerId && model),
          answers: {
            purpose: answers.purpose.trim(),
            audience: answers.audience.trim(),
            inputs: answers.inputs.trim(),
            outputs: answers.outputs.trim(),
            constraints: answers.constraints.trim(),
            forbiddenActions: answers.forbidden.trim(),
            failureBehavior: answers.failure.trim(),
            escalation: answers.escalation.trim(),
            outputFormat: answers.format.trim(),
            examples: answers.examples.trim(),
            requiredTools: tools.split(",").map((v) => v.trim()).filter(Boolean),
            roles: roles.split(",").map((v) => v.trim()).filter(Boolean),
          },
        }),
      }),
    onSuccess: (data) => {
      setResult(data);
      // The API names every draft after the audience, or "Operations agent". An agent is
      // named after what was described, and takes its starting point's settings.
      setEdited(
        resource === "agent"
          ? withRunModel(
              finishAgentDraft(data.rendered, {
                answers,
                point,
                timezone: browserTimeZone(),
                binding: chosenBinding(),
                schedule: keepSchedule ? offeredSchedule : null,
              }),
              suggestedRunModel(),
            )
          : data.rendered,
      );
      setEditingText(false);
      setCreateIssues([]);
      setStep("job");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  // One Create: the reviewed draft is saved from here. A caller that only knows how to
  // hand a draft to Agent Studio (`onApply` without `onCreated`) keeps that hand-over.
  const createsHere = resource === "agent" && (!onApply || Boolean(onCreated));

  const create = useMutation({
    mutationFn: async () => {
      const parsed = agentDefinitionSchema.safeParse(edited);
      const shape = parsed.success
        ? []
        : parsed.error.issues.map((issue) => `${formatValidationPath(issue.path)}: ${issue.message}`);
      const spec = record(record(edited).spec);
      const rules = [
        ...connectorIssues((spec.connectors ?? []) as Parameters<typeof connectorIssues>[0]),
        ...platformModelIssues(record(spec.model)),
      ].map((issue) => issue.message);
      if (!parsed.success || rules.length) throw new DraftProblems([...shape, ...rules]);
      return unwrap(
        await api.POST("/api/v1/agents", {
          body: toAgentDefinitionBody(parsed.data as unknown as AgentDefinition),
        }),
      );
    },
    onSuccess: (created) => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.agents() });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      toast.success("Agent created");
      if (onCreated) onCreated(created.id);
      else router.push(`/agents/${created.id}?created=1`);
    },
    onError: (error) => {
      const problems =
        error instanceof DraftProblems
          ? error.problems
          : validationDetails(error).map((issue) => issue.message);
      setCreateIssues(problems.length ? problems : [errorMessage(error)]);
    },
  });

  // Answers are only kept on this screen. Leaving before anything is created asks first,
  // as a form does; an answer a starting point filled in is not something the person typed.
  const typed = answersTyped(answers, startingPoint(pointId)) || Boolean(tools.trim() || roles.trim());
  useUnsavedChanges(typed, { enabled: !create.isSuccess });

  function apply() {
    if (!edited) return;
    window.sessionStorage.setItem(`orbit:composer:${resource}`, JSON.stringify(edited));
    if (onApply) {
      onApply(resource, edited);
      return;
    }
    if (resource === "agent") router.push("/agents/new?composer=1");
    else if (resource === "skill") router.push("/skills/new?composer=1");
    else router.push("/agent-teams/new?composer=1");
  }

  function editableText(value: Record<string, unknown>): string {
    if (resource === "agent") return String(record(record(value.spec).instructions).system ?? "");
    if (resource === "skill") return String(value.content ?? "");
    return String(value.instructions ?? "");
  }

  function updateEditableText(text: string) {
    setEdited((current) => {
      if (!current) return current;
      const next = structuredClone(current);
      if (resource === "agent") {
        const spec = (next.spec ?? {}) as Record<string, unknown>;
        const instructions = (spec.instructions ?? {}) as Record<string, unknown>;
        instructions.system = text;
        spec.instructions = instructions;
        next.spec = spec;
      } else if (resource === "skill") next.content = text;
      else next.instructions = text;
      return next;
    });
  }

  /** Name and description sit under `metadata` on an agent and at the top of a skill or team. */
  function updateTitleField(field: "name" | "description", text: string) {
    setEdited((current) => {
      if (!current) return current;
      const next = structuredClone(current);
      if (resource === "agent") next.metadata = { ...record(next.metadata), [field]: text };
      else next[field] = text;
      return next;
    });
  }

  const titleField = resource === "agent" ? (edited?.metadata as Record<string, unknown> | undefined) : edited;
  const draftName = String(titleField?.name ?? "");
  const draftDescription = String(titleField?.description ?? "");
  const stepIndex = STEPS.findIndex((item) => item.id === step);
  const activeStep = STEPS[stepIndex];
  const ready = answers.purpose.trim().length > 0;
  const purposeLabel =
    resource === "agent" ? "What is this agent for?" : resource === "skill" ? "What is this skill for?" : "What is this team's goal?";
  // Why Next or Draft is off, said next to the buttons.
  const missing = !ready
    ? `Answer "${purposeLabel}" in step 1 to continue.`
    : providerId && !model
      ? "Choose a model in step 3, or set Model provider to Without AI."
      : null;
  const canDraft = ready && !(Boolean(providerId) && !model);
  const noun = RESOURCES[resource].title.toLowerCase();
  const editor = RESOURCES[resource].editor;
  const draftLabel = providerId ? "Draft with AI" : "Draft without AI";

  // What the drafted agent can do, in sentences, for the review.
  const draftSpec = record(edited?.spec);
  const draftSchedule = ((draftSpec.triggers ?? []) as Array<{ type: string; cron?: string; timezone?: string }>).find(
    (trigger) => trigger.type === "schedule",
  );
  const draftBound = ((draftSpec.connectors ?? []) as unknown[]).length > 0;
  const draftAbilities =
    resource === "agent" && edited
      ? describeAgent(draftSpec as Parameters<typeof describeAgent>[0], {
          connectorName,
          scheduleText: draftSchedule ? cronDescription(draftSchedule.cron, draftSchedule.timezone) : undefined,
        })
      : [];
  const draftModel = record(draftSpec.model);
  const runModel = draftModel.management === "platform" ? `${draftModel.provider}\n${draftModel.model}` : "";
  const draftLevel = Number(record(draftSpec.autonomy).level ?? 2);

  return (
    <div className={cn("space-y-5", compact && "space-y-4")}>
      {resources.length > 1 ? (
        <div role="radiogroup" aria-label="What are you creating?" className={cn("choice-grid", resources.length > 2 && "choice-grid-3")}>
          {resources.map((key) => {
            const item = RESOURCES[key];
            const Icon = item.icon;
            return (
              <ChoiceCard
                key={key}
                // A draft that is being made is finished with these choices when it arrives.
                disabled={compose.isPending}
                selected={resource === key}
                onSelect={() => {
                  setResource(key);
                  reset();
                }}
                title={item.title}
                description={item.description}
                icon={<Icon />}
              />
            );
          })}
        </div>
      ) : null}

      {!result ? (
        <>
          {resource === "agent" ? (
            <div className="space-y-2">
              <div>
                <h3 className="text-sm font-semibold" id="gc-start">Start from</h3>
                <p className="mt-0.5 text-[13px] text-muted-foreground">
                  A starting point fills in the answers below. Change anything you like.
                </p>
              </div>
              <div role="radiogroup" aria-labelledby="gc-start" className="choice-grid">
                {STARTING_POINTS.map((item) => (
                  <ChoiceCard
                    key={item.id}
                    disabled={compose.isPending}
                    selected={pointId === item.id}
                    onSelect={() => chooseStartingPoint(item.id)}
                    title={item.title}
                    description={item.description}
                  />
                ))}
                <ChoiceCard
                  disabled={compose.isPending}
                  selected={pointId === null}
                  onSelect={() => chooseStartingPoint(null)}
                  title="Something else"
                  description="Start with empty answers and describe the job yourself."
                />
              </div>
            </div>
          ) : null}

          <div className="overflow-hidden rounded-xl border bg-card">
            {/* Steps of one form, not tabs: buttons that move between them, the current one marked. */}
            <nav className="flex flex-wrap gap-2 border-b bg-muted/30 p-2" aria-label="Guided setup steps">
              {STEPS.map((item, index) => (
                <button
                  key={item.id}
                  type="button"
                  aria-current={step === item.id ? "step" : undefined}
                  onClick={() => setStep(item.id)}
                  className={cn(
                    "flex min-h-9 flex-1 items-center gap-2 rounded-lg px-3 py-2 text-left text-[13px] transition-colors sm:flex-none",
                    step === item.id ? "bg-background font-medium text-foreground ring-1 ring-border" : "text-muted-foreground hover:bg-background/60",
                  )}
                >
                  <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-full border text-xs tabular">{index + 1}</span>
                  <span className="truncate">{item.title}</span>
                </button>
              ))}
            </nav>
            <div className="space-y-4 p-4 sm:p-5">
              <div>
                <h3 className="text-sm font-semibold">{activeStep.title}</h3>
                <p className="mt-0.5 text-[13px] text-muted-foreground">{activeStep.description}</p>
              </div>

              {step === "job" ? (
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field
                    label={purposeLabel}
                    htmlFor="gc-purpose"
                    hint={`Describe the outcome in one or two sentences. The draft is named after it. ${example("purpose")}`}
                  >
                    <Textarea id="gc-purpose" className="min-h-[88px]" value={answers.purpose} onChange={answer("purpose")} />
                  </Field>
                  <Field label="Who is it for?" htmlFor="gc-audience" optional hint={example("audience")}>
                    <Textarea id="gc-audience" className="min-h-[88px]" value={answers.audience} onChange={answer("audience")} />
                  </Field>
                  <Field label="What information does it receive?" htmlFor="gc-inputs" optional hint={example("inputs")}>
                    <Textarea id="gc-inputs" className="min-h-[76px]" value={answers.inputs} onChange={answer("inputs")} />
                  </Field>
                  <Field label="What should a good result look like?" htmlFor="gc-outputs" optional hint={example("outputs")}>
                    <Textarea id="gc-outputs" className="min-h-[76px]" value={answers.outputs} onChange={answer("outputs")} />
                  </Field>
                  {offeredSchedule ? (
                    <label className="flex items-start gap-3 rounded-lg border bg-muted/20 p-3 sm:col-span-2">
                      <Checkbox
                        className="mt-0.5"
                        checked={keepSchedule}
                        onChange={(event) => setKeepSchedule(event.target.checked)}
                      />
                      <span className="min-w-0 text-[13px]">
                        <span className="block text-sm font-medium">
                          Run it on a schedule: {cronDescription(offeredSchedule.cron, browserTimeZone())}
                        </span>
                        <span className="block text-muted-foreground">
                          Because you wrote “{offeredSchedule.words}”. It starts only once the agent is active, and you can change the time later.
                        </span>
                      </span>
                    </label>
                  ) : null}
                  {point?.connection ? (
                    <Field
                      label="Connection"
                      htmlFor="gc-connection"
                      optional
                      className="sm:col-span-2"
                      hint={
                        <>
                          {point.connection.why}{" "}
                          {connectionOptions.length === 0 ? (
                            <>
                              There is no fitting connection yet.{" "}
                              {/* A new tab: these answers are not saved yet. */}
                              <a
                                href="/connections/new"
                                target="_blank"
                                rel="noreferrer"
                                className="font-medium text-foreground underline underline-offset-2"
                              >
                                Add a connection
                              </a>{" "}
                              in a new tab and choose it here, or give the agent one later in Agent Studio.
                            </>
                          ) : point.connection.grants === "code"
                              ? `Through it the agent may read, comment, commit, push a branch and open the pull request. Each of those changes waits for a person to approve it${
                                  connectionOptions.find((item) => item.id === connectionId)?.scopes.includes("repo.deliver")
                                    ? "; the commit, the push and the request can wait as one review"
                                    : ""
                                }. It may not merge.`
                              : "The agent may only read through it."}
                        </>
                      }
                    >
                      <Select
                        id="gc-connection"
                        value={connectionId}
                        disabled={connectionOptions.length === 0}
                        onChange={(event) => setConnectionId(event.target.value)}
                      >
                        <option value="">{connectionOptions.length ? "Decide later" : "No connection yet"}</option>
                        {connectionOptions.map((connection) => (
                          <option key={connection.id} value={connection.id}>
                            {connection.name} ({connectorName(connection.connectorSlug)})
                          </option>
                        ))}
                      </Select>
                    </Field>
                  ) : null}
                </div>
              ) : null}

              {step === "boundaries" ? (
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field label="Rules it must always follow" htmlFor="gc-constraints" optional hint={`One rule per line. ${example("constraints")}`}>
                    <Textarea id="gc-constraints" className="min-h-[96px]" value={answers.constraints} onChange={answer("constraints")} />
                  </Field>
                  <Field label="Things it must never do" htmlFor="gc-forbidden" optional hint={`It is told to refuse these. ${example("forbidden")}`}>
                    <Textarea id="gc-forbidden" className="min-h-[96px]" value={answers.forbidden} onChange={answer("forbidden")} />
                  </Field>
                  <Field label="When unsure or when something fails" htmlFor="gc-failure" optional hint={example("failure")}>
                    <Textarea id="gc-failure" className="min-h-[76px]" value={answers.failure} onChange={answer("failure")} />
                  </Field>
                  <Field label="When to involve a person" htmlFor="gc-escalation" optional hint={example("escalation")}>
                    <Textarea id="gc-escalation" className="min-h-[76px]" value={answers.escalation} onChange={answer("escalation")} />
                  </Field>
                </div>
              ) : null}

              {step === "style" ? (
                <div className="space-y-4">
                  <div className="grid gap-4 sm:grid-cols-2">
                    <Field label="Output format" htmlFor="gc-format" optional hint={example("format")}>
                      <Textarea id="gc-format" className="min-h-[68px]" value={answers.format} onChange={answer("format")} />
                    </Field>
                    <Field label="Examples or tone" htmlFor="gc-examples" optional hint={example("examples")}>
                      <Textarea id="gc-examples" className="min-h-[68px]" value={answers.examples} onChange={answer("examples")} />
                    </Field>
                    {resource === "team" ? (
                      <Field label="Roles in the team" htmlFor="gc-roles" optional hint="Role names with commas between them. For example: Planner, Builder, Reviewer">
                        <Input id="gc-roles" value={roles} onChange={(e) => setRoles(e.target.value)} />
                      </Field>
                    ) : null}
                  </div>
                  <div className="rounded-lg border bg-muted/20 p-3 sm:p-4">
                    <div className="flex items-start gap-2">
                      <Sparkles className="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" />
                      <div className="min-w-0">
                        <p className="text-sm font-medium">Wording</p>
                        <p className="mt-0.5 text-[13px] text-muted-foreground">
                          {apiProviders.length === 0
                            ? "No model provider is set up, so the draft is made without AI. That is all it needs: ORBIT builds it from your answers."
                            : "The draft is made without AI unless you choose a model provider here. AI only polishes the wording. It can never add tools, connections or permissions."}
                        </p>
                      </div>
                    </div>
                    {apiProviders.length > 0 ? (
                      <div className="mt-3 grid gap-4 sm:grid-cols-2">
                        <Field label="Model provider" htmlFor="gc-provider" optional>
                          <Select id="gc-provider" value={providerId} onChange={(e) => chooseProvider(e.target.value)}>
                            <option value="">Without AI</option>
                            {apiProviders.map((provider) => (
                              <option key={provider.id} value={provider.id}>{provider.name}</option>
                            ))}
                          </Select>
                        </Field>
                        {providerId ? (
                          <Field
                            label="Model"
                            htmlFor="gc-model"
                            hint={modelOptions.length ? "From the provider's model list." : "This provider has no model list. Fetch its models under Model providers first."}
                          >
                            <Select
                              id="gc-model"
                              value={model}
                              disabled={!modelOptions.length}
                              onChange={(e) => setModel(e.target.value)}
                            >
                              <option value="">{modelOptions.length ? "Choose a model" : "No models listed"}</option>
                              {modelOptions.map((item) => (
                                <option key={item} value={item}>{item}</option>
                              ))}
                            </Select>
                          </Field>
                        ) : null}
                      </div>
                    ) : null}
                  </div>
                  {resource !== "team" ? (
                    <Disclosure
                      title="Advanced"
                      summary={tools.trim() ? `Command-line tools: ${tools.trim()}` : "Command-line tools: none"}
                      defaultOpen={Boolean(tools.trim())}
                    >
                      <Callout tone="warning" title="A tool limits which workers can take the run">
                        Only a worker that has every tool named here takes the run. Leave this empty unless the{" "}
                        {noun} runs the tool itself.
                      </Callout>
                      <Field
                        label="Command-line tools"
                        htmlFor="gc-tools"
                        optional
                        hint="Tool names with commas between them. A name workers do not report is left out with a warning. For example: git, jq"
                      >
                        <Input id="gc-tools" value={tools} onChange={(e) => setTools(e.target.value)} />
                      </Field>
                    </Disclosure>
                  ) : null}
                </div>
              ) : null}

              <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-4">
                <Button type="button" variant="ghost" disabled={stepIndex === 0} onClick={() => setStep(STEPS[stepIndex - 1].id)}>
                  Back
                </Button>
                <div className="flex flex-wrap justify-end gap-2">
                  {step !== "style" ? (
                    <>
                      <Button type="button" variant="outline" loading={compose.isPending} disabled={!canDraft} onClick={() => compose.mutate()}>
                        {draftLabel}
                      </Button>
                      <Button type="button" onClick={() => setStep(STEPS[stepIndex + 1].id)} disabled={step === "job" && !ready}>
                        Next
                      </Button>
                    </>
                  ) : (
                    <Button type="button" loading={compose.isPending} disabled={!canDraft} onClick={() => compose.mutate()}>
                      {providerId ? <Sparkles /> : null} {draftLabel}
                    </Button>
                  )}
                </div>
              </div>
              {missing ? <p className="text-right text-[13px] text-muted-foreground">{missing}</p> : null}
              <p className="text-[13px] text-muted-foreground">
                Guided setup works without a model provider. Nothing is saved until you choose Create on the next
                screen.
              </p>
            </div>
          </div>
        </>
      ) : (
        <div className="space-y-4">
          <div>
            <h3 className="text-sm font-semibold">Review your {noun}</h3>
            <p className="mt-0.5 text-[13px] text-muted-foreground">
              {createsHere
                ? `Nothing is saved yet. Create it as it is, or adjust it in ${editor} first. It starts as a draft you can test.`
                : `Nothing is saved yet. Continue opens ${editor} with this draft, where you choose Create.`}
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <Badge variant={result.provenance.fallback ? "secondary" : "info"}>
              {result.provenance.fallback ? "Made without AI" : "Wording by AI"}
            </Badge>
            <span>
              {result.provenance.model
                ? result.provenance.fallback
                  ? `${result.provenance.model} was not available, so ORBIT built the draft from your answers.`
                  : `${result.provenance.model}, ${result.provenance.tokens} tokens.`
                : "Built from your answers. No model provider was called."}
            </span>
          </div>

          {result.warnings.length ? (
            <Callout tone="warning" title="Check before you continue">
              <ul className="list-disc space-y-0.5 pl-4">
                {result.warnings.map((warning, index) => <li key={index}>{warning}</li>)}
              </ul>
            </Callout>
          ) : null}

          <div className="grid gap-4 sm:grid-cols-2">
            <Field label="Name" htmlFor="gc-review-name" hint={resource === "agent" ? "Taken from your description. Change it if you like." : undefined}>
              <Input id="gc-review-name" value={draftName} onChange={(e) => updateTitleField("name", e.target.value)} />
            </Field>
            <Field label="Description" htmlFor="gc-review-description" optional>
              <Input id="gc-review-description" value={draftDescription} onChange={(e) => updateTitleField("description", e.target.value)} />
            </Field>
          </div>

          {resource === "agent" ? (
            <div className="rounded-lg border bg-muted/20 p-3 sm:p-4">
              <p className="text-sm font-medium">What it can do</p>
              <ul className="mt-1.5 list-disc space-y-1 pl-5 text-[13px] text-muted-foreground">
                {draftAbilities.map((line) => <li key={line}>{line}</li>)}
                {point?.connection && !draftBound ? (
                  <li>
                    {point.connection.from === "code_host"
                      ? "No connection was chosen. Give it a GitHub or GitLab connection in Agent Studio, under Connectors and skills, before it can do this job."
                      : "No connection was chosen. Give it one in Agent Studio, under Connectors and skills, when it should read from a service."}
                  </li>
                ) : null}
                {canChooseRunModel ? null : (
                  <li>
                    {defaultHarness && !takesPlatformModels(defaultHarness, harnesses.data)
                      ? `${brandName(defaultHarness)} uses its own account and model.`
                      : "It uses the default model of its harness."}
                  </li>
                )}
              </ul>
              {canChooseRunModel ? (
                <Field
                  label="Model"
                  htmlFor="gc-run-model"
                  className="mt-3"
                  hint={runModel ? undefined : "The harness decides, with its own account on the worker."}
                >
                  <Select
                    id="gc-run-model"
                    value={runModel}
                    onChange={(event) => {
                      const chosen = runModels.find((item) => item.id === event.target.value);
                      setEdited((current) =>
                        current
                          ? withRunModel(current, chosen ? { management: "platform", provider: chosen.provider, model: chosen.model } : null)
                          : current,
                      );
                    }}
                  >
                    <option value="">The harness&apos;s own model</option>
                    {apiProviders.map((provider) => (
                      <optgroup key={provider.id} label={provider.name}>
                        {runModels
                          .filter((item) => item.provider === provider.name)
                          .map((item) => (
                            <option key={item.id} value={item.id}>{item.model}</option>
                          ))}
                      </optgroup>
                    ))}
                  </Select>
                </Field>
              ) : null}
              <p className="mt-2 text-xs text-muted-foreground">
                Autonomy level {draftLevel}, {autonomyName(draftLevel)}. Your answers and the instructions never add
                tools, connections or permissions.
              </p>
            </div>
          ) : null}

          <div className="space-y-1.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <p className="text-sm font-medium" id="gc-review-text-label">
                {resource === "agent" ? "Instructions" : resource === "skill" ? "Skill content" : "Team goal"}
              </p>
              <Button type="button" variant="outline" size="sm" onClick={() => setEditingText((current) => !current)}>
                {editingText ? "Show formatted" : "Edit text"}
              </Button>
            </div>
            {editingText ? (
              <Textarea
                id="gc-review-text"
                aria-labelledby="gc-review-text-label"
                className="min-h-[260px] font-mono text-[13px] leading-relaxed"
                value={editableText(edited ?? result.rendered)}
                onChange={(e) => updateEditableText(e.target.value)}
              />
            ) : (
              <div className="max-h-80 overflow-auto rounded-md border bg-card p-3">
                <Markdown>{editableText(edited ?? result.rendered)}</Markdown>
              </div>
            )}
          </div>

          <Disclosure title="Advanced" summary="The exact draft as JSON">
            <pre className="max-h-72 overflow-auto rounded-md border bg-muted/40 p-3 text-xs">{JSON.stringify(edited, null, 2)}</pre>
            <Button type="button" variant="outline" size="sm" onClick={async () => { if (await copyText(JSON.stringify(edited, null, 2))) toast.success("Copied JSON"); }}>
              Copy JSON
            </Button>
          </Disclosure>

          {createIssues.length ? (
            <Callout tone="danger" title="This draft cannot be created yet">
              <ul className="list-disc space-y-0.5 pl-4">
                {createIssues.map((issue, index) => <li key={index}>{issue}</li>)}
              </ul>
              <p className="mt-1">Fix it here, or choose Adjust in {editor}.</p>
            </Callout>
          ) : null}

          {createsHere && !draftName.trim() ? (
            <p className="text-right text-[13px] text-muted-foreground">Enter a name to create the agent.</p>
          ) : null}
          <div className="flex flex-wrap justify-end gap-2 border-t pt-4">
            <Button type="button" variant="ghost" onClick={reset} disabled={create.isPending}>
              Change answers
            </Button>
            {createsHere ? (
              <>
                <Button type="button" variant="outline" onClick={apply} disabled={create.isPending}>
                  Adjust in {editor}
                </Button>
                <Button type="button" loading={create.isPending} disabled={!draftName.trim()} onClick={() => { setCreateIssues([]); create.mutate(); }}>
                  Create agent
                </Button>
              </>
            ) : (
              <Button type="button" onClick={apply}>
                Continue in {editor}
              </Button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

/** What the form itself found wrong with a draft, before the API is asked. */
class DraftProblems extends Error {
  problems: string[];
  constructor(problems: string[]) {
    super("The draft is not complete");
    this.problems = problems;
  }
}
