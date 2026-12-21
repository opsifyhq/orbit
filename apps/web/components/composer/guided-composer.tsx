"use client";

import { useMemo, useState } from "react";
import { useRouter } from "next/navigation";
import { useMutation } from "@tanstack/react-query";
import { BookOpen, Bot, Sparkles, Workflow } from "lucide-react";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Disclosure } from "@/components/ui/disclosure";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { copyText } from "@/lib/browser";
import { request } from "@/lib/http";
import { isOrbitManagedProvider, catalogOf } from "@/lib/provider-meta";
import { useProviders } from "@/lib/queries";
import { cn } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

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
  agent: { title: "Agent", description: "A reusable worker with its own instructions, tools and limits.", icon: Bot, editor: "Agent Studio" },
  skill: { title: "Skill", description: "A reusable procedure agents load when its description matches their task.", icon: BookOpen, editor: "Skill Studio" },
  team: { title: "Agent team", description: "Agents working together in a pipeline, native team or workflow.", icon: Workflow, editor: "Team Studio" },
};

const STEPS = [
  { id: "job", title: "The job", description: "What should it do, and what does a good result look like?" },
  { id: "boundaries", title: "Boundaries", description: "What must it avoid, and what should it do when unsure or blocked?" },
  { id: "style", title: "Style and model", description: "Output format, examples and an optional AI provider to refine the wording." },
] as const;

type StepId = (typeof STEPS)[number]["id"];

export function GuidedComposer({
  resources = ["agent", "skill", "team"],
  initialResource = "agent",
  onApply,
  compact = false,
}: {
  resources?: Resource[];
  initialResource?: Resource;
  /** Override navigation after Apply; receives the rendered resource and the resource type. */
  onApply?: (resource: Resource, rendered: Record<string, unknown>) => void;
  compact?: boolean;
}) {
  const router = useRouter();
  const providers = useProviders();
  const [resource, setResource] = useState<Resource>(resources.includes(initialResource) ? initialResource : resources[0]);
  const [step, setStep] = useState<StepId>("job");
  const [providerId, setProviderId] = useState("");
  const [model, setModel] = useState("");
  const [purpose, setPurpose] = useState("");
  const [audience, setAudience] = useState("");
  const [inputs, setInputs] = useState("");
  const [outputs, setOutputs] = useState("");
  const [constraints, setConstraints] = useState("");
  const [forbidden, setForbidden] = useState("");
  const [failure, setFailure] = useState("");
  const [escalation, setEscalation] = useState("");
  const [format, setFormat] = useState("");
  const [examples, setExamples] = useState("");
  const [tools, setTools] = useState("");
  const [roles, setRoles] = useState("");
  const [result, setResult] = useState<ComposeResponse | null>(null);
  const [edited, setEdited] = useState<Record<string, unknown> | null>(null);

  const apiProviders = useMemo(
    () =>
      (providers.data ?? []).filter(
        (provider) => provider.enabled && isOrbitManagedProvider(provider.kind),
      ),
    [providers.data],
  );
  const selectedProvider = apiProviders.find((provider) => provider.id === providerId);
  const modelOptions = useMemo(() => {
    if (!selectedProvider) return [];
    const catalog = catalogOf((selectedProvider as { config?: unknown }).config);
    const configured = String((((selectedProvider as { config?: unknown }).config ?? {}) as Record<string, unknown>).model ?? "");
    return configured && !catalog.includes(configured) ? [configured, ...catalog] : catalog;
  }, [selectedProvider]);

  function chooseProvider(nextId: string) {
    setProviderId(nextId);
    const provider = apiProviders.find((item) => item.id === nextId);
    if (!provider) {
      setModel("");
      return;
    }
    const models = catalogOf((provider as { config?: unknown }).config);
    const configured = String((((provider as { config?: unknown }).config ?? {}) as Record<string, unknown>).model ?? "");
    setModel(models.includes(configured) ? configured : models[0] ?? "");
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
            purpose: purpose.trim(),
            audience: audience.trim(),
            inputs: inputs.trim(),
            outputs: outputs.trim(),
            constraints: constraints.trim(),
            forbiddenActions: forbidden.trim(),
            failureBehavior: failure.trim(),
            escalation: escalation.trim(),
            outputFormat: format.trim(),
            examples: examples.trim(),
            requiredTools: tools.split(",").map((v) => v.trim()).filter(Boolean),
            roles: roles.split(",").map((v) => v.trim()).filter(Boolean),
          },
        }),
      }),
    onSuccess: (data) => {
      setResult(data);
      setEdited(data.rendered);
      setStep("job");
      toast.success("Draft ready to review");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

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
    if (resource === "agent") {
      const spec = value.spec as Record<string, unknown> | undefined;
      const instructions = spec?.instructions as Record<string, unknown> | undefined;
      return String(instructions?.system ?? "");
    }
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

  const titleField = resource === "agent" ? edited?.metadata as Record<string, unknown> | undefined : edited;
  const draftName = String(titleField?.name ?? "");
  const draftDescription = String(titleField?.description ?? "");
  const stepIndex = STEPS.findIndex((item) => item.id === step);
  const activeStep = STEPS[stepIndex];
  const ready = purpose.trim().length > 0;

  return (
    <div className={cn("space-y-5", compact && "space-y-4")}>
      {resources.length > 1 ? (
        <div role="radiogroup" aria-label="What are you creating?" className="choice-grid choice-grid-3">
          {resources.map((key) => {
            const item = RESOURCES[key];
            const Icon = item.icon;
            return (
              <ChoiceCard
                key={key}
                selected={resource === key}
                onSelect={() => {
                  setResource(key);
                  setResult(null);
                  setEdited(null);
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
                <Field label={resource === "agent" ? "What is this agent for?" : resource === "skill" ? "What is this skill for?" : "What is this team's goal?"} htmlFor="gc-purpose" hint="Describe the outcome in one or two sentences. Required.">
                  <Textarea id="gc-purpose" className="min-h-[88px]" value={purpose} onChange={(e) => setPurpose(e.target.value)} placeholder={resource === "team" ? "Review incoming changes and deliver a tested pull request." : "Watch Kubernetes for unhealthy pods and report actionable problems."} />
                </Field>
                <Field label="Who is it helping / role" htmlFor="gc-audience" optional hint="For example an on-call operator, reviewer or deployment workflow.">
                  <Textarea id="gc-audience" className="min-h-[88px]" value={audience} onChange={(e) => setAudience(e.target.value)} placeholder="On-call platform engineer" />
                </Field>
                <Field label="What information does it receive?" htmlFor="gc-inputs" optional>
                  <Textarea id="gc-inputs" className="min-h-[76px]" value={inputs} onChange={(e) => setInputs(e.target.value)} placeholder="The task, cluster status, pod events and namespace." />
                </Field>
                <Field label="What should a good result look like?" htmlFor="gc-outputs" optional>
                  <Textarea id="gc-outputs" className="min-h-[76px]" value={outputs} onChange={(e) => setOutputs(e.target.value)} placeholder="A concise list of failed pods with the likely cause and next action." />
                </Field>
              </div>
            ) : null}

            {step === "boundaries" ? (
              <div className="grid gap-4 sm:grid-cols-2">
                <Field label="Rules it must always follow" htmlFor="gc-constraints" optional hint="One rule per line, or separate with commas.">
                  <Textarea id="gc-constraints" className="min-h-[96px]" value={constraints} onChange={(e) => setConstraints(e.target.value)} placeholder="Report only; never modify the cluster.&#10;Do not notify twice about the same unresolved alert." />
                </Field>
                <Field label="Things it must never do" htmlFor="gc-forbidden" optional hint="These become explicit refusal rules.">
                  <Textarea id="gc-forbidden" className="min-h-[96px]" value={forbidden} onChange={(e) => setForbidden(e.target.value)} placeholder="Never delete workloads, expose credentials or grant permissions." />
                </Field>
                <Field label="When unsure or when something fails" htmlFor="gc-failure" optional>
                  <Textarea id="gc-failure" className="min-h-[76px]" value={failure} onChange={(e) => setFailure(e.target.value)} placeholder="Stop, explain what failed and report the missing information instead of guessing." />
                </Field>
                <Field label="When to involve a person" htmlFor="gc-escalation" optional>
                  <Textarea id="gc-escalation" className="min-h-[76px]" value={escalation} onChange={(e) => setEscalation(e.target.value)} placeholder="Escalate destructive or high-impact actions for approval." />
                </Field>
              </div>
            ) : null}

            {step === "style" ? (
              <div className="space-y-4">
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field label="Output format" htmlFor="gc-format" optional>
                    <Textarea id="gc-format" className="min-h-[68px]" value={format} onChange={(e) => setFormat(e.target.value)} placeholder="Short Markdown with a heading per finding." />
                  </Field>
                  <Field label="Examples or tone" htmlFor="gc-examples" optional>
                    <Textarea id="gc-examples" className="min-h-[68px]" value={examples} onChange={(e) => setExamples(e.target.value)} placeholder="Keep it concise and factual." />
                  </Field>
                  <Field label="Required command-line tools" htmlFor="gc-tools" optional hint="Comma-separated tool names. Unknown tools are removed with a warning.">
                    <Input id="gc-tools" value={tools} onChange={(e) => setTools(e.target.value)} placeholder="kubectl, helm" />
                  </Field>
                  {resource === "team" ? (
                    <Field label="Roles in the team" htmlFor="gc-roles" optional hint="Comma-separated role names.">
                      <Input id="gc-roles" value={roles} onChange={(e) => setRoles(e.target.value)} placeholder="Planner, Builder, Reviewer" />
                    </Field>
                  ) : null}
                </div>
                <div className="rounded-lg border bg-muted/20 p-3 sm:p-4">
                  <div className="flex items-start gap-2">
                    <Sparkles className="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" />
                    <div>
                      <p className="text-sm font-medium">Refine the wording with AI (optional)</p>
                      <p className="mt-0.5 text-[13px] text-muted-foreground">
                        Without AI, ORBIT fills its standard prompt template directly from your answers — no provider is called and no credentials are needed. AI only helps phrase the draft; it can never add tools, connections or permissions.
                      </p>
                    </div>
                  </div>
                  <div className="mt-3 grid gap-4 sm:grid-cols-2">
                    <Field label="AI provider" htmlFor="gc-provider" optional>
                      <Select id="gc-provider" value={providerId} onChange={(e) => chooseProvider(e.target.value)}>
                        <option value="">No AI — use the standard template</option>
                        {apiProviders.map((provider) => (
                          <option key={provider.id} value={provider.id}>{provider.name}</option>
                        ))}
                      </Select>
                    </Field>
                    <Field
                      label="Model"
                      htmlFor="gc-model"
                      optional
                      hint={providerId && !modelOptions.length ? "This provider has no model list. Fetch its models on the Models page first." : "Models come from the provider's catalog."}
                    >
                      <Select
                        id="gc-model"
                        value={model}
                        disabled={!providerId || !modelOptions.length}
                        onChange={(e) => setModel(e.target.value)}
                      >
                        <option value="">{providerId ? (modelOptions.length ? "Choose a model" : "No models in catalog") : "Choose a provider first"}</option>
                        {modelOptions.map((item) => (
                          <option key={item} value={item}>{item}</option>
                        ))}
                      </Select>
                    </Field>
                  </div>
                </div>
              </div>
            ) : null}

            <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-4">
              <Button type="button" variant="ghost" disabled={stepIndex === 0} onClick={() => setStep(STEPS[stepIndex - 1].id)}>
                Back
              </Button>
              <div className="flex flex-wrap gap-2">
                {step !== "style" ? (
                  <Button type="button" onClick={() => setStep(STEPS[stepIndex + 1].id)} disabled={step === "job" && !ready}>
                    Continue
                  </Button>
                ) : (
                  <Button
                    type="button"
                    loading={compose.isPending}
                    disabled={!ready || (Boolean(providerId) && !model)}
                    onClick={() => compose.mutate()}
                  >
                    <Sparkles /> Generate draft
                  </Button>
                )}
              </div>
            </div>
          </div>
        </div>
      ) : (
        <div className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-sm font-semibold">Review your {RESOURCES[resource].title.toLowerCase()} draft</h3>
              <p className="mt-0.5 text-[13px] text-muted-foreground">
                Edit the text below if needed. Continue opens {RESOURCES[resource].editor}; nothing is saved until you press Create there.
              </p>
            </div>
            <div className="flex flex-wrap gap-2">
              <Button type="button" variant="outline" size="sm" onClick={() => { setResult(null); setEdited(null); }}>
                Edit answers
              </Button>
              <Button type="button" variant="outline" size="sm" onClick={async () => { if (await copyText(JSON.stringify(edited, null, 2))) toast.success("Copied JSON"); }}>
                Copy JSON
              </Button>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <Badge variant={result.provenance.fallback ? "secondary" : "info"}>
              {result.provenance.fallback ? "Standard template" : "AI-assisted wording"}
            </Badge>
            <span>
              {result.provenance.model
                ? `${result.provenance.model}${result.provenance.fallback ? " (unavailable; template used)" : ` · ${result.provenance.tokens} tokens · ${result.provenance.latencyMs} ms`}`
                : "No AI provider called"}
              {" · "}answers never grant tools, connections or permissions
            </span>
          </div>

          {result.warnings.length ? (
            <Callout tone="warning" title="Review before continuing">
              <ul className="list-disc space-y-0.5 pl-4">
                {result.warnings.map((warning, index) => <li key={index}>{warning}</li>)}
              </ul>
            </Callout>
          ) : null}

          <div className="grid gap-4 sm:grid-cols-2">
            <Field label="Name" htmlFor="gc-review-name">
              <Input id="gc-review-name" value={draftName} readOnly />
            </Field>
            <Field label="Description" htmlFor="gc-review-description">
              <Input id="gc-review-description" value={draftDescription} readOnly />
            </Field>
          </div>
          <Field
            label={resource === "agent" ? "System instructions" : resource === "skill" ? "Skill content" : "Team instructions"}
            htmlFor="gc-review-text"
            hint="Editable. Platform permissions, autonomy, tools and access are not changed by this text."
          >
            <Textarea
              id="gc-review-text"
              className="min-h-[260px] font-mono text-[13px] leading-relaxed"
              value={editableText(edited ?? result.rendered)}
              onChange={(e) => updateEditableText(e.target.value)}
            />
          </Field>

          <Disclosure title="Advanced rendered JSON" summary="Inspect the exact draft that will open in Studio">
            <pre className="max-h-72 overflow-auto rounded-md border bg-muted/40 p-3 text-xs">{JSON.stringify(edited, null, 2)}</pre>
          </Disclosure>

          <div className="flex flex-wrap justify-end gap-2 border-t pt-4">
            <Button type="button" variant="outline" onClick={() => { setResult(null); setEdited(null); }}>
              Generate again
            </Button>
            <Button type="button" onClick={apply}>
              Continue in {RESOURCES[resource].editor}
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}
