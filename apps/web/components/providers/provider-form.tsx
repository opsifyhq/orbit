"use client";

import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import Link from "next/link";
import { Boxes, Cpu, ListPlus, Server, Zap } from "lucide-react";
import { toast } from "sonner";

import {
  ResourceAccessFields,
  type ResourceAccessHandle,
  type ResourceSubmit,
} from "@/components/resource-access-fields";
import { useAccessControlAvailable } from "@/components/access-control-available";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { CheckboxField } from "@/components/ui/checkbox";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import {
  SectionCard,
  SectionPills,
  SectionRail,
  sectionNeighbours,
  type NavSection,
} from "@/components/ui/section-nav";
import { Select } from "@/components/ui/select";
import { Status } from "@/components/ui/status";
import { Textarea } from "@/components/ui/textarea";
import {
  ANTHROPIC_BASE_URL,
  COMPAT_FLAGS,
  EMPTY_DRAFT,
  HARNESS_LABEL,
  HARNESS_PROVIDER_DEFAULT,
  KIND_LABEL,
  PROVIDER_PRESETS,
  catalogDiff,
  draftFrom,
  draftIssues,
  explainTestError,
  fieldOfPath,
  parseModels,
  sectionOfPath,
  latencyLabel,
  plural,
  type DraftField,
  type ProviderDraft,
  type ProviderKind,
} from "@/lib/provider-meta";
import { testDraft, useTestProvider, type TestOutcome } from "@/lib/providers";
import { useHarnesses } from "@/lib/queries";
import type { ProviderView } from "@/lib/types";
import { useUnsavedChanges } from "@/lib/use-unsaved-changes";

type SectionId = "type" | "connection" | "models" | "limits" | "sharing";

const SECTION_TITLES: Record<SectionId, string> = {
  type: "Type",
  connection: "Connection",
  models: "Models",
  limits: "Limits",
  sharing: "Team & access",
};
const isSectionId = (value: string): value is SectionId => value in SECTION_TITLES;

const KIND_CHOICES: Array<{ kind: ProviderKind; icon: ReactNode; description: string }> = [
  { kind: "openai_compatible", icon: <Server />, description: "vLLM, LiteLLM, a gateway, or any /v1 API." },
  { kind: "anthropic", icon: <Cpu />, description: "The native Claude Messages API." },
  { kind: "harness_managed", icon: <Boxes />, description: "The harness signs in itself, for example OpenCode Go." },
];

interface FormIssue {
  section: SectionId;
  field?: DraftField;
  message: string;
}

/**
 * Provider Studio: the same one-section-at-a-time form as Agent and Connection Studio.
 * Pick the type, say how to reach it, then choose its models. The credential is
 * write-only: it is sent when entered and never shown.
 */
export function ProviderForm({
  provider,
  submitLabel,
  submitting,
  onSubmit,
  cancelHref,
  serverIssues = [],
}: {
  provider?: ProviderView;
  submitLabel: string;
  submitting?: boolean;
  onSubmit: ResourceSubmit<ProviderDraft>;
  cancelHref: string;
  serverIssues?: Array<{ path: string; message: string }>;
}) {
  const editing = Boolean(provider);
  const [draft, setDraft] = useState<ProviderDraft>(() => (provider ? draftFrom(provider) : EMPTY_DRAFT));
  const [modelsText, setModelsText] = useState(() => draft.models.join("\n"));
  const [accessDirty, setAccessDirty] = useState(false);
  const dirty = useUnsavedChanges({ draft, modelsText, accessDirty });
  const set = <K extends keyof ProviderDraft>(key: K, value: ProviderDraft[K]) =>
    setDraft((current) => ({ ...current, [key]: value }));
  const accessRef = useRef<ResourceAccessHandle>(null);
  const testSaved = useTestProvider();
  const [testing, setTesting] = useState(false);
  // A result says something about the values it was asked with, and about no others.
  const testValues = JSON.stringify([draft.kind, draft.baseUrl.trim(), draft.credential]);
  const [tested, setTested] = useState<{ values: string; outcome: TestOutcome } | null>(null);
  const lastTest = tested?.values === testValues ? tested.outcome : null;

  // Team and private access are licensed. Without the licence the section would hold one
  // sentence, so it is not a step; the sentence sits under Connection instead.
  const { available: accessControl, loading: licenseLoading } = useAccessControlAvailable();

  const harnesses = useHarnesses();
  const harnessStatus = (kind: string) => harnesses.data?.find((harness) => harness.kind === kind)?.implementationStatus;

  const models = parseModels(modelsText);
  const isEndpoint = draft.kind !== "harness_managed";
  const storedBaseUrl = provider ? String((provider.config as Record<string, unknown> | undefined)?.baseUrl ?? "") : "";
  const baseUrlChanged = editing && draft.baseUrl.trim().replace(/\/$/, "") !== storedBaseUrl.replace(/\/$/, "");
  const order: SectionId[] = [
    "type",
    "connection",
    "models",
    ...(isEndpoint ? (["limits"] as const) : []),
    ...(accessControl ? (["sharing"] as const) : []),
  ];

  // ------------------------------------------------------------------ validation
  const issues: FormIssue[] = draftIssues({ ...draft, models });
  if (isEndpoint && editing && provider?.hasCredential && baseUrlChanged && !draft.credential) {
    issues.push({
      section: "connection",
      field: "credential",
      message: "Enter the credential again: a stored key is never sent to a new base URL.",
    });
  }
  for (const issue of serverIssues) {
    issues.push({ section: sectionOfPath(issue.path), field: fieldOfPath(issue.path), message: issue.message });
  }
  const [showIssues, setShowIssues] = useState(false);
  const issueCount = (id: SectionId) => (showIssues ? issues.filter((issue) => issue.section === id).length : 0);
  /** The first problem of a field, shown next to it once a save was tried. */
  const errorOf = (field: DraftField) => (showIssues ? issues.find((issue) => issue.field === field)?.message : undefined);

  // ------------------------------------------------------------------ sections
  const [active, setActive] = useState<SectionId>(editing ? "connection" : "type");
  const [focusRequest, setFocusRequest] = useState(0);
  useEffect(() => {
    const sync = () => {
      const fromHash = window.location.hash.replace(/^#/, "");
      if (isSectionId(fromHash)) setActive(fromHash);
    };
    sync();
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
  }, []);
  useEffect(() => {
    if (!focusRequest) return;
    const node = document.getElementById(`section-${active}`);
    node?.scrollIntoView({ block: "start" });
    // A selector list matches in document order, so the invalid field is asked for first.
    const target =
      node?.querySelector<HTMLElement>("[aria-invalid=true]") ??
      node?.querySelector<HTMLElement>(
        "[role=radio][aria-checked=true], input:not([type=hidden]):not(:disabled), textarea, select",
      );
    target?.focus({ preventScroll: true });
  }, [focusRequest, active]);
  function go(id: SectionId) {
    setActive(id);
    setFocusRequest((count) => count + 1);
    window.history.replaceState(null, "", `#${id}`);
  }
  // A section that does not exist for this provider (Limits for a harness-managed one,
  // Team & access without the licence) cannot stay open.
  const orderKey = order.join(",");
  useEffect(() => {
    if (!orderKey.split(",").includes(active)) setActive("connection");
  }, [orderKey, active]);
  useEffect(() => {
    if (!serverIssues.length) return;
    setShowIssues(true);
    go(sectionOfPath(serverIssues[0].path));
  }, [serverIssues]);

  function chooseKind(kind: ProviderKind) {
    if (editing || kind === draft.kind) return;
    setDraft((current) => ({
      ...current,
      kind,
      // Nothing of the previous type carries over: not its address, not a name a preset
      // filled in, not its model.
      baseUrl: kind === "anthropic" ? ANTHROPIC_BASE_URL : "",
      name: PROVIDER_PRESETS.some((preset) => preset.label === current.name) ? "" : current.name,
      model: "",
    }));
  }

  function chooseHarness(kind: string) {
    setDraft((current) => ({
      ...current,
      harnessKind: kind,
      // Follow the harness while the name is still the suggestion for the previous one.
      harnessProvider:
        current.harnessProvider.trim() === (HARNESS_PROVIDER_DEFAULT[current.harnessKind] ?? "")
          ? (HARNESS_PROVIDER_DEFAULT[kind] ?? "")
          : current.harnessProvider,
    }));
  }

  function choosePreset(id: string) {
    const preset = PROVIDER_PRESETS.find((item) => item.id === id);
    if (!preset) return;
    setDraft((current) => ({
      ...current,
      baseUrl: preset.baseUrl,
      name:
        !current.name.trim() || PROVIDER_PRESETS.some((item) => item.label === current.name)
          ? preset.id === "custom"
            ? ""
            : preset.label
          : current.name,
    }));
  }

  /**
   * Ask the endpoint for its models. This only reports: nothing in the form changes until
   * "Use these models" is chosen, and nothing is stored until the form is saved.
   */
  async function runTest() {
    setTesting(true);
    try {
      // A saved provider with its stored credential and URL is tested as saved; anything
      // changed is tested as typed.
      const outcome =
        provider && !draft.credential && !baseUrlChanged ? await testSaved(provider.id) : await testDraft({ ...draft, models });
      // The result is written next to the button (a live region); a toast would say it twice.
      setTested({ values: testValues, outcome });
    } finally {
      setTesting(false);
    }
  }

  function applyFetchedModels() {
    if (!lastTest?.ok || !lastTest.models.length) return;
    const diff = catalogDiff(models, lastTest.models, draft.model);
    setModelsText(lastTest.models.join("\n"));
    if (!diff.keepsDefault || !draft.model) set("model", diff.nextDefault || lastTest.models[0]);
    toast.success(`Model list filled with ${plural(lastTest.models.length, "model", "models")}. Save to keep it.`);
  }

  const canSave = !editing || dirty;

  async function submit(event?: FormEvent) {
    event?.preventDefault();
    if (submitting || !canSave) return;
    const local = issues.filter((issue) => !serverIssues.some((server) => server.message === issue.message));
    if (local.length) {
      // The messages are next to their fields; opening the section and focusing the first
      // one is the feedback. A toast would cover Save on a phone.
      setShowIssues(true);
      go(local[0].section);
      return;
    }
    // Read now: leaving during the save empties the ref, and the choice would be lost without a word.
    const accessHandle = accessRef.current;
    const commitAccess = async (id?: string) => (await accessHandle?.save(id)) ?? true;
    await onSubmit({ ...draft, models }, commitAccess);
  }

  // ------------------------------------------------------------------ summaries
  const preset =
    draft.kind === "openai_compatible"
      ? PROVIDER_PRESETS.find((item) => item.baseUrl && item.baseUrl === draft.baseUrl.trim())
      : undefined;
  const summary: Record<SectionId, { value: string; missing?: boolean }> = {
    type: { value: preset ? `${KIND_LABEL[draft.kind]} · ${preset.label}` : KIND_LABEL[draft.kind] },
    connection: {
      value: draft.name.trim()
        ? `${draft.name.trim()} · ${draft.credential ? "new credential" : provider?.hasCredential ? "credential stored" : "no credential"}`
        : "Name not set",
      missing: !draft.name.trim() || (draft.kind === "openai_compatible" && !draft.baseUrl.trim()),
    },
    models: {
      value: `${draft.model || (isEndpoint ? "No default" : "Harness default")} · ${plural(models.length, "model", "models")}`,
      missing: isEndpoint && !draft.model.trim(),
    },
    limits: {
      value:
        [draft.contextWindow && `${Number(draft.contextWindow).toLocaleString()} context`, draft.tools && "tools"]
          .filter(Boolean)
          .join(" · ") || "Endpoint defaults",
    },
    sharing: { value: editing ? "Who can see and use it" : "Saved with the provider" },
  };
  const navSections: NavSection<SectionId>[] = order.map((id) => ({
    id,
    title: SECTION_TITLES[id],
    value: summary[id].value,
    missing: summary[id].missing,
    problems: issueCount(id),
  }));

  /** Problems the server reported that belong to no field on screen. */
  const sectionIssues = (id: SectionId) => {
    const loose = showIssues ? issues.filter((issue) => issue.section === id && !issue.field) : [];
    return loose.length ? (
      <Callout tone="danger" title="Fix before saving">
        <ul className="list-disc space-y-0.5 pl-4">
          {loose.map((issue) => (
            <li key={issue.message}>{issue.message}</li>
          ))}
        </ul>
      </Callout>
    ) : null;
  };

  const section = (id: SectionId, description: string, children: ReactNode, keepMounted = false) => (
    <SectionCard
      id={id}
      active={active}
      title={SECTION_TITLES[id]}
      description={description}
      onGo={go}
      keepMounted={keepMounted}
      {...sectionNeighbours(order, SECTION_TITLES, id)}
    >
      {sectionIssues(id)}
      {children}
    </SectionCard>
  );

  const credentialHint = editing
    ? provider?.hasCredential
      ? baseUrlChanged
        ? "The base URL changed, so enter the credential again."
        : "A credential is stored. Leave this empty to keep it, or enter a new one to replace it."
      : isEndpoint
        ? "No credential is stored. Enter one to add it."
        : "No credential is stored. The harness normally signs in itself."
    : isEndpoint
      ? "An API key, sent as a bearer token. Stored encrypted; you will not see it again. Local endpoints may need none."
      : "Leave empty when the harness signs in itself, as it normally does. A key entered here is stored encrypted and never shown again.";

  /**
   * The result of a test and, when it listed models, the explicit step that takes them
   * over. Shown under both buttons that run a test: only one section is on screen.
   */
  const testResult = lastTest ? (
    lastTest.ok ? (
      <div className="space-y-2" role="status">
        <Status meta={{ label: `Reachable in ${latencyLabel(lastTest.latencyMs)}`, tone: "success", shape: "solid" }} />
        {lastTest.models.length ? (
          (() => {
            const diff = catalogDiff(models, lastTest.models, draft.model);
            return diff.unchanged ? (
              <p className="text-[13px] text-muted-foreground">
                The endpoint lists the same {plural(lastTest.models.length, "model", "models")} as this form.
              </p>
            ) : (
              <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
                <p className="text-[13px] text-muted-foreground">
                  The endpoint lists {plural(lastTest.models.length, "model", "models")}
                  {models.length ? `: ${diff.added} new, ${diff.removed} no longer there.` : "."}
                  {diff.keepsDefault || !draft.model
                    ? ""
                    : ` The default ${draft.model} is not among them, so it would change to ${diff.nextDefault}.`}
                </p>
                <Button type="button" size="sm" variant="outline" onClick={applyFetchedModels}>
                  <ListPlus /> Use these models
                </Button>
              </div>
            );
          })()
        ) : (
          <p className="text-[13px] text-muted-foreground">The endpoint listed no models.</p>
        )}
      </div>
    ) : (
      <div className="space-y-1" role="status">
        <Status meta={{ label: "Test failed", tone: "danger", shape: "cross" }} />
        <p className="break-words text-[13px] text-destructive">{explainTestError(lastTest.error).message}</p>
        {explainTestError(lastTest.error).check ? (
          <p className="text-[13px] text-muted-foreground">{explainTestError(lastTest.error).check}</p>
        ) : null}
      </div>
    )
  ) : null;

  const testHint = !draft.baseUrl.trim()
    ? "Enter a base URL to test."
    : "Asks the endpoint for its models. Nothing in this form changes and nothing is saved.";

  const nextInOrder = order[order.indexOf(active) + 1];
  const phoneNext = !editing && issues.length && !showIssues && nextInOrder ? nextInOrder : null;

  const saveNote =
    showIssues && issues.length
      ? `${issues.length} ${issues.length === 1 ? "problem needs" : "problems need"} fixing.`
      : !canSave
        ? "No changes to save."
        : null;

  return (
    <form onSubmit={(event) => void submit(event)} noValidate className="pb-28 lg:pb-0">
      <SectionPills label="Provider sections" sections={navSections} active={active} onGo={go} className="sticky top-14 z-20 mb-4 border-b bg-background/95 py-2 backdrop-blur" />

      <div className="grid gap-6 lg:grid-cols-[15rem_minmax(0,1fr)] lg:items-start">
        {/* The sections come first in the document, so Tab reaches the fields before Save;
            the grid puts the rail back on the left. */}
        <div className="min-w-0 max-w-3xl space-y-5 lg:col-start-2 lg:row-start-1">
          {section(
            "type",
            editing ? "How agents reach this provider. It cannot change after creation." : "How agents will reach models.",
            <div role="radiogroup" aria-label="Provider type" className="choice-grid choice-grid-3">
              {KIND_CHOICES.map((choice) => (
                <ChoiceCard
                  key={choice.kind}
                  roving
                  selected={draft.kind === choice.kind}
                  disabled={editing && draft.kind !== choice.kind}
                  onSelect={() => chooseKind(choice.kind)}
                  icon={choice.icon}
                  title={KIND_LABEL[choice.kind]}
                  description={choice.description}
                />
              ))}
            </div>,
          )}

          {section(
            "connection",
            isEndpoint ? "Where the endpoint is and how ORBIT signs in." : "Which harness owns this provider and its sign-in.",
            <>
              {/* A preset is a shortcut for a new provider. On an edit it would overwrite
                  the saved address in one click. */}
              {draft.kind === "openai_compatible" && !editing ? (
                <Field
                  label="Fill in from"
                  htmlFor="provider-preset"
                  optional
                  hint={preset ? preset.hint : "A known service fills the base URL and suggests a name. You can change both."}
                >
                  <Select id="provider-preset" value={preset?.id ?? "custom"} onChange={(event) => choosePreset(event.target.value)}>
                    {PROVIDER_PRESETS.map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.label}
                      </option>
                    ))}
                  </Select>
                </Field>
              ) : null}
              <Field
                label="Name"
                htmlFor="provider-name"
                hint="Agents and agent teams pick a provider by this name."
                error={errorOf("name")}
              >
                <Input
                  id="provider-name"
                  value={draft.name}
                  placeholder={draft.kind === "harness_managed" ? "e.g. OpenCode Go" : "e.g. Company gateway"}
                  autoComplete="off"
                  onChange={(event) => set("name", event.target.value)}
                />
              </Field>
              {isEndpoint ? (
                <Field
                  label="Base URL"
                  htmlFor="provider-base-url"
                  error={errorOf("baseUrl")}
                  hint={
                    draft.kind === "anthropic"
                      ? "The Messages API root. Change it only for a proxy."
                      : "The root of the API, usually ending in /v1. Any compatible gateway works."
                  }
                >
                  <Input
                    id="provider-base-url"
                    className="font-mono"
                    spellCheck={false}
                    autoComplete="off"
                    inputMode="url"
                    value={draft.baseUrl}
                    placeholder={draft.kind === "anthropic" ? ANTHROPIC_BASE_URL : "e.g. https://gateway.example.com/v1"}
                    onChange={(event) => set("baseUrl", event.target.value)}
                  />
                </Field>
              ) : (
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field
                    label="Harness"
                    htmlFor="provider-harness"
                    error={errorOf("harnessKind")}
                    hint="Only available harnesses can be chosen."
                  >
                    <Select id="provider-harness" value={draft.harnessKind} onChange={(event) => chooseHarness(event.target.value)}>
                      {Object.entries(HARNESS_LABEL).map(([value, label]) => {
                        const status = harnessStatus(value);
                        // Only a harness that runs can be chosen. One this provider already
                        // stores stays selectable, so an edit does not silently change it.
                        const unavailable = Boolean(status) && status !== "available";
                        return (
                          <option key={value} value={value} disabled={unavailable && value !== draft.harnessKind}>
                            {unavailable ? `${label} (${status})` : label}
                          </option>
                        );
                      })}
                    </Select>
                  </Field>
                  <Field
                    label="Provider name in the harness"
                    htmlFor="provider-harness-name"
                    hint="The name the harness's own configuration gives this provider."
                    error={errorOf("harnessProvider")}
                  >
                    <Input
                      id="provider-harness-name"
                      className="font-mono"
                      autoComplete="off"
                      value={draft.harnessProvider}
                      placeholder="e.g. opencode-go"
                      onChange={(event) => set("harnessProvider", event.target.value)}
                    />
                  </Field>
                </div>
              )}
              <Field label="Credential" htmlFor="provider-credential" optional hint={credentialHint} error={errorOf("credential")}>
                <Input
                  id="provider-credential"
                  type="password"
                  autoComplete="new-password"
                  value={draft.credential}
                  placeholder={editing && provider?.hasCredential && !baseUrlChanged ? "••••••••  (stored)" : undefined}
                  onChange={(event) => set("credential", event.target.value)}
                />
              </Field>
              {isEndpoint ? (
                <div className="space-y-3 rounded-lg border bg-subtle p-3">
                  <div className="flex flex-wrap items-center gap-3">
                    <Button type="button" variant="outline" onClick={() => void runTest()} loading={testing} disabled={!draft.baseUrl.trim()}>
                      <Zap /> Test connection
                    </Button>
                  </div>
                  {/* The result takes the hint's place in a slot of fixed minimum height, so
                      running a test does not push Enabled and the buttons below it down. */}
                  <div className="min-h-[5.5rem]">
                    {testResult ?? <p className="text-[13px] text-muted-foreground">{testHint}</p>}
                  </div>
                </div>
              ) : null}
              <CheckboxField
                title="Enabled"
                description="Turn off to keep the provider without letting agents use it. Their runs fail until you turn it on or pick another."
                checked={draft.enabled}
                onChange={(event) => set("enabled", event.target.checked)}
                className="has-[:checked]:border-border has-[:checked]:bg-card"
              />
              {!licenseLoading && !accessControl ? <ResourceAccessFields resource="providers" resourceId={provider?.id} /> : null}
            </>,
          )}

          {section(
            "models",
            isEndpoint
              ? "The models agents can pick, and the one they get when they pick none."
              : "Models agents can pick. Leave the list empty to allow any model the harness defines.",
            <>
              <Field
                label="Model list"
                htmlFor="provider-models"
                optional
                hint={
                  isEndpoint
                    ? "One model ID per line, or separated by commas. Import model list fetches them from the endpoint."
                    : "One model ID per line, or separated by commas."
                }
              >
                <Textarea
                  id="provider-models"
                  className="min-h-28 font-mono text-base md:text-xs"
                  spellCheck={false}
                  value={modelsText}
                  placeholder={isEndpoint ? "e.g. qwen3-coder" : "e.g. deepseek-v4-pro"}
                  onChange={(event) => setModelsText(event.target.value)}
                />
              </Field>
              {isEndpoint ? (
                <div className="space-y-3">
                  <div className="flex flex-wrap items-center gap-3">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => void runTest()}
                      loading={testing}
                      disabled={!draft.baseUrl.trim()}
                    >
                      <ListPlus /> Import model list
                    </Button>
                    {!draft.baseUrl.trim() ? (
                      <p className="text-[13px] text-muted-foreground">Enter a base URL under Connection first.</p>
                    ) : null}
                  </div>
                  <div className="min-h-[5.5rem]">{testResult}</div>
                </div>
              ) : null}
              <Field
                label="Default model"
                htmlFor="provider-model"
                optional={!isEndpoint}
                error={errorOf("model")}
                hint={isEndpoint ? "Used when an agent does not pick a model." : "Leave empty for the harness default."}
              >
                {models.length ? (
                  <Select id="provider-model" value={draft.model} onChange={(event) => set("model", event.target.value)}>
                    <option value="">{isEndpoint ? "Choose a model" : "Harness default"}</option>
                    {draft.model && !models.includes(draft.model) ? <option value={draft.model}>{draft.model} (not in the list)</option> : null}
                    {models.map((candidate) => (
                      <option key={candidate} value={candidate}>
                        {candidate}
                      </option>
                    ))}
                  </Select>
                ) : (
                  <Input
                    id="provider-model"
                    className="font-mono"
                    autoComplete="off"
                    value={draft.model}
                    placeholder={isEndpoint ? "e.g. qwen3-coder" : "Harness default"}
                    onChange={(event) => set("model", event.target.value)}
                  />
                )}
              </Field>
            </>,
          )}

          {isEndpoint
            ? section(
                "limits",
                "Optional. What the endpoint accepts, so harnesses can size requests.",
                <>
                  <div className="grid gap-4 sm:grid-cols-2">
                    <Field label="Context window" htmlFor="provider-context" optional hint="In tokens." error={errorOf("contextWindow")}>
                      <Input
                        id="provider-context"
                        type="number"
                        inputMode="numeric"
                        min={1}
                        value={draft.contextWindow}
                        onChange={(event) => set("contextWindow", event.target.value)}
                      />
                    </Field>
                    <Field label="Max output per response" htmlFor="provider-max-output" optional hint="Provider setting in tokens. Total run usage can be higher." error={errorOf("maxOutputTokens")}>
                      <Input
                        id="provider-max-output"
                        type="number"
                        inputMode="numeric"
                        min={1}
                        value={draft.maxOutputTokens}
                        onChange={(event) => set("maxOutputTokens", event.target.value)}
                      />
                    </Field>
                  </div>
                  {draft.kind === "openai_compatible" ? (
                    <fieldset className="space-y-2">
                      <legend className="text-[13px] font-medium">The endpoint supports</legend>
                      <div className="grid gap-2 sm:grid-cols-2">
                        {COMPAT_FLAGS.map((flag) => (
                          <CheckboxField
                            key={flag.key}
                            title={flag.title}
                            description={flag.description}
                            checked={draft[flag.key]}
                            onChange={(event) => set(flag.key, event.target.checked)}
                            className="has-[:checked]:border-border has-[:checked]:bg-card"
                          />
                        ))}
                      </div>
                    </fieldset>
                  ) : null}
                </>,
              )
            : null}

          {/* Kept mounted while hidden so its pending edits are still saved with the provider. */}
          {accessControl
            ? section(
                "sharing",
                "Who can see this provider and use it for agents.",
                <ResourceAccessFields
                  ref={accessRef}
                  resource="providers"
                  resourceId={provider?.id}
                  onDirtyChange={setAccessDirty}
                />,
                true,
              )
            : null}
        </div>

        <aside className="hidden lg:sticky lg:top-6 lg:col-start-1 lg:row-start-1 lg:block">
          <SectionRail label="Provider sections" sections={navSections} active={active} onGo={go} wrapValues />
          <div className="mt-4 space-y-2 border-t pt-4">
            {saveNote ? (
              <p className={showIssues && issues.length ? "text-[13px] text-destructive" : "text-[13px] text-muted-foreground"} role="status">
                {saveNote}
              </p>
            ) : null}
            <Button type="submit" loading={submitting} disabled={!canSave} size="lg" className="w-full">
              {submitLabel}
            </Button>
            <Button asChild variant="ghost" className="w-full">
              <Link href={cancelHref}>Cancel</Link>
            </Button>
            <p className="text-[13px] text-muted-foreground">Credentials are encrypted at rest and never shown again.</p>
          </div>
        </aside>
      </div>

      {/* Phones and tablets: Save stays within thumb reach, with what blocks it above it. */}
      <div className="fixed inset-x-0 bottom-14 z-30 border-t bg-background/95 p-3 backdrop-blur lg:hidden">
        {saveNote ? (
          <p
            className={showIssues && issues.length ? "mb-2 text-[13px] text-destructive" : "mb-2 text-[13px] text-muted-foreground"}
            role="status"
          >
            {saveNote}
          </p>
        ) : null}
        <div className="flex items-center justify-between gap-3">
          <Button asChild variant="ghost">
            <Link href={cancelHref}>Cancel</Link>
          </Button>
          {phoneNext ? (
            // A new provider that still misses something: the way forward is the next
            // section, not a save that can only answer with errors.
            <Button type="button" size="lg" onClick={() => go(phoneNext)}>
              Next: {SECTION_TITLES[phoneNext]}
            </Button>
          ) : (
            <Button type="submit" loading={submitting} disabled={!canSave} size="lg">
              {submitLabel}
            </Button>
          )}
        </div>
      </div>
    </form>
  );
}
