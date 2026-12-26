"use client";

import { refusedCapabilities } from "@/lib/connection-usage-meta";
import { useUnsavedChanges } from "@/lib/use-unsaved-changes";
import { createContext, useContext, useMemo, useRef, useState, type ReactNode, useEffect } from "react";
import Link from "next/link";
import { Check, Maximize2, Plus, Trash2 } from "lucide-react";

import { useCan } from "@/components/role-gate";
import { whoCan } from "@/lib/role-can";
import { Badge } from "@/components/ui/badge";
import { Disclosure } from "@/components/ui/disclosure";
import {
  OrganizationVisibilityNote,
  useAccessControlAvailable,
  withoutAccessStep,
} from "@/components/access-control-available";
import {
  accessForSubmit,
  ResourceAccessFields,
  type ResourceAccessHandle,
  type ResourceSubmit,
} from "@/components/resource-access-fields";
import { SkillPicker } from "@/components/skill-picker";
import { RequiredToolsPicker } from "@/components/required-tools-picker";
import { joinTools } from "@/lib/worker-tools";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import {
  SectionCard,
  SectionPills,
  SectionRail,
  sectionNeighbours,
  type NavSection,
} from "@/components/ui/section-nav";
import { Checkbox } from "@/components/ui/checkbox";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import {
  useConnections,
  useConnectors,
  useDefaultHarness,
  useHarnesses,
  useProviders,
  useSkills,
  useMeta,
} from "@/lib/queries";
import { platformModelIssues, takesPlatformModels } from "@/lib/model-management";
import { defaultModelManagement, modelManagementSummary } from "@/lib/agent-model-default";
import { providerNeed } from "@/lib/worker-readiness";
import { HARNESS_NAMES } from "@/lib/harness-names";
import type { AgentDefinition } from "@orbit/contracts";
import {
  AUTONOMY_LEVELS,
  agentDefinitionSchema,
  hasUnsupportedNetwork,
  emptyAgentDefinition,
  MAX_AGENT_CONSTRAINTS,
  MAX_AGENT_TRIGGERS,
} from "@orbit/contracts";
import {
  cn,
  plural,
  settleTimeoutMinutes,
  timeoutMinutes,
  timeoutSecondsFromMinutes,
  titleCase,
} from "@/lib/utils";
import { isOrbitManagedProvider } from "@/lib/provider-meta";
import { connectorIssues, deliverHint, formatValidationPath } from "@/lib/connector-validation";
import { brandName, cronDescription, effectLabel, UNSEEN_CONNECTION } from "@/lib/presentation";
import { browserTimeZone } from "@/lib/schedule";
import { ScheduleEditor } from "@/components/schedule-editor";
import { APPROVAL_MODE_CHOICES } from "@/components/agents/approval-mode";

type Trigger = AgentDefinition["spec"]["triggers"][number];
type SectionId =
  | "identity"
  | "instructions"
  | "model"
  | "connectors"
  | "triggers"
  | "autonomy"
  | "access-control";

const SECTION_TITLES: Record<SectionId, string> = {
  identity: "Identity",
  instructions: "Instructions",
  model: "Model",
  connectors: "Connectors and skills",
  triggers: "Triggers",
  autonomy: "Autonomy and limits",
  "access-control": "Access control",
};

const SECTION_ORDER: SectionId[] = [
  "identity",
  "instructions",
  "model",
  "connectors",
  "triggers",
  "autonomy",
  "access-control",
];

/** Hashes from before the sections were named after their titles still open them. */
const SECTION_ALIASES: Record<string, SectionId> = { access: "connectors", sharing: "access-control" };

function sectionFromHash(value: string): SectionId | null {
  if ((SECTION_ORDER as string[]).includes(value)) return value as SectionId;
  return SECTION_ALIASES[value] ?? null;
}

/** The section on screen, and how to move between sections. */
const SectionContext = createContext<{
  active: SectionId;
  go: (id: SectionId) => void;
  /** The sections this form has: Access control is left out when nothing can be chosen in it. */
  order: SectionId[];
  /** Access control is not a step: the last section says who can see the agent (phones). */
  accessNote: boolean;
}>({ active: "identity", go: () => {}, order: SECTION_ORDER, accessNote: false });

/** Which section of the form a schema path belongs to. */
function sectionForPath(path: string): SectionId {
  if (path.startsWith("metadata")) return "identity";
  if (path.startsWith("spec.instructions") || path.startsWith("spec.runDefaults")) return "instructions";
  if (path.startsWith("spec.model") || path.startsWith("spec.harness")) return "model";
  if (path.startsWith("spec.connectors") || path.startsWith("spec.skills") || path.startsWith("spec.requiredTools"))
    return "connectors";
  if (path.startsWith("spec.triggers")) return "triggers";
  return "autonomy";
}

/** "spec.resources.timeoutSeconds" and "spec.connectors[0].connectionId" become field words. */
function fieldWords(path: string): string {
  const last = path
    .split(".")
    .map((part) => part.replace(/\[\d+\]/g, ""))
    .filter((part) => part && !/^\d+$/.test(part))
    .pop() ?? "";
  return last
    .replace(/([a-z])([A-Z])/g, "$1 $2")
    .toLowerCase()
    .trim();
}

/** One readable sentence per issue, without repeating a field the message already names. */
function issueText(path: string, rawMessage: string): string {
  // Schema messages are written for developers; say the same thing plainly.
  const atLeast = rawMessage.match(/too small.*?>=?\s*(-?\d+)/i);
  const atMost = rawMessage.match(/too big.*?<=?\s*(-?\d+)/i);
  const message = atLeast
    ? `must be at least ${atLeast[1]}`
    : atMost
      ? `must be at most ${atMost[1]}`
      : /invalid input: expected (number|string)/i.test(rawMessage)
        ? "is missing or not a valid value"
        : rawMessage;
  const field = fieldWords(path);
  const sentence = message.charAt(0).toUpperCase() + message.slice(1);
  const mentioned = field
    .split(" ")
    .filter((word) => word.length > 2)
    .some((word) => message.toLowerCase().includes(word));
  if (!field || mentioned) return sentence;
  return `${field.charAt(0).toUpperCase()}${field.slice(1)}: ${message}`;
}

/**
 * Shared contract shape plus the connector rule (#260). Paths use the API envelope's
 * bracket form so a field error and its inline message are the same field.
 */
function fieldIssues(definition: AgentDefinition): Array<{ path: string; message: string }> {
  const parsed = agentDefinitionSchema.safeParse(definition);
  const shapeIssues = parsed.success
    ? []
    : parsed.error.issues.map((issue) => ({
        path: formatValidationPath(issue.path),
        message: issue.message,
      }));
  return [
    ...shapeIssues,
    ...connectorIssues(definition.spec.connectors),
    ...platformModelIssues(definition.spec.model),
  ];
}

/**
 * Run timeout in minutes. Like "Run at most" in the workflow editor, the box can be emptied
 * and retyped: while it has focus it shows what was typed and saves each time the API
 * accepts; on blur an empty box means the default and a number out of range is clamped.
 */
function TimeoutField({
  seconds,
  error,
  onChange,
}: {
  seconds: number;
  error?: string;
  onChange: (seconds: number) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const typedError =
    draft !== null && draft.trim() && timeoutSecondsFromMinutes(draft) === null
      ? "Enter minutes from 0.02 (one second) to 1440 (24 hours)."
      : undefined;
  return (
    <Field
      label="Timeout (minutes)"
      htmlFor="agent-timeout"
      hint="Minutes before a run is stopped. Defaults to 5."
      error={typedError ?? error}
    >
      <Input
        id="agent-timeout"
        type="number"
        min={0.02}
        max={1440}
        step="any"
        value={draft ?? String(timeoutMinutes(seconds))}
        onChange={(event) => {
          const text = event.target.value;
          setDraft(text);
          const next = timeoutSecondsFromMinutes(text);
          if (next !== null && next !== seconds) onChange(next);
        }}
        onBlur={() => {
          if (draft === null) return;
          const next = settleTimeoutMinutes(draft, seconds);
          if (next !== seconds) onChange(next);
          setDraft(null);
        }}
      />
    </Field>
  );
}

function FormSection({
  id,
  title,
  description,
  keepMounted,
  children,
}: {
  id: SectionId;
  title: string;
  description: string;
  /** Hide instead of unmounting, for a section whose own state Save still reads. */
  keepMounted?: boolean;
  children: ReactNode;
}) {
  const { active, go, order, accessNote } = useContext(SectionContext);
  return (
    <SectionCard
      id={id}
      active={active}
      title={title}
      description={description}
      onGo={go}
      keepMounted={keepMounted}
      {...sectionNeighbours(order, SECTION_TITLES, id)}
    >
      {children}
      {accessNote && order[order.length - 1] === id ? <OrganizationVisibilityNote className="lg:hidden" /> : null}
    </SectionCard>
  );
}

export function AgentForm({
  initial,
  submitLabel,
  submitting,
  onSubmit,
  cancelHref = "/agents",
  resourceId,
  serverIssues,
  onPropose,
  proposalOnly = false,
}: {
  initial?: AgentDefinition;
  submitLabel: string;
  submitting?: boolean;
  onSubmit: ResourceSubmit<AgentDefinition>;
  cancelHref?: string;
  /** The saved agent, so its access can be set; omitted while creating. */
  resourceId?: string;
  /** Field errors the API returned for the last save; shown like the form's own. */
  serverIssues?: Array<{ path: string; message: string }>;
  /** Offers "Propose for review" next to Save: the change waits for a reviewer instead. */
  onPropose?: ResourceSubmit<AgentDefinition>;
  /** For someone who may only propose: without the parts a proposal cannot change (name, description, access). */
  proposalOnly?: boolean;
}) {
  const providers = useProviders();
  const connectors = useConnectors();
  const connections = useConnections();
  const skills = useSkills();
  const canAddProvider = useCan("providers:write");

  const [definition, setDefinition] = useState<AgentDefinition>(() =>
    initial ? structuredClone(initial) : emptyAgentDefinition(),
  );
  // A definition takes a while to write: do not let a stray click on the sidebar lose it.
  const [accessDirty, setAccessDirty] = useState(false);
  useUnsavedChanges({ definition, accessDirty });
  const [issues, setIssues] = useState<Array<{ path: string; message: string }>>([]);
  const [limitsOpen, setLimitsOpen] = useState(initial?.spec.resources.maxOutputTokens != null || hasUnsupportedNetwork(initial?.spec.resources.network));
  const [instructionsExpanded, setInstructionsExpanded] = useState(false);
  const meta = useMeta();
  const webhooksEnabled = Boolean((meta.data?.features as { webhookTriggers?: boolean } | undefined)?.webhookTriggers);
  const issuesRef = useRef<HTMLDivElement>(null);
  const [failedSubmits, setFailedSubmits] = useState(0);
  // After a failed submit, move to the summary and focus it: the submit button may be
  // far below, and focus is what tells a screen reader something needs attention.
  // An effect (not an animation frame) so it runs once the summary has rendered.
  useEffect(() => {
    if (!failedSubmits) return;
    issuesRef.current?.scrollIntoView({ block: "center" });
    issuesRef.current?.focus({ preventScroll: true });
  }, [failedSubmits]);

  const platformProviders = useMemo(
    () => providers.data?.filter((p) => isOrbitManagedProvider(p.kind)) ?? [],
    [providers.data],
  );
  const harnessProviders = useMemo(
    () => providers.data?.filter((p) => p.kind === "harness_managed") ?? [],
    [providers.data],
  );
  const selectedProviderRecord = useMemo(() => {
    const selected = definition.spec.model.provider;
    if (!selected) return undefined;
    return (providers.data ?? []).find((provider) => {
      const config = (provider.config ?? {}) as Record<string, unknown>;
      const harnessName = String(config.provider ?? provider.name);
      return provider.name === selected || harnessName === selected;
    });
  }, [providers.data, definition.spec.model.provider]);
  const runDefaults = (
    definition.spec as unknown as { runDefaults?: { task?: string } }
  ).runDefaults;
  const modelOptions = useMemo(() => {
    const settings = (selectedProviderRecord?.config as Record<string, unknown> | undefined)
      ?.settings as Record<string, unknown> | undefined;
    return Array.isArray(settings?.models)
      ? (settings.models as unknown[]).filter((value): value is string => typeof value === "string")
      : [];
  }, [selectedProviderRecord]);

  const harness = definition.spec.harness;
  // Runs use the agent's legacy harness, else the installation default unless a run picks
  // another. A harness that cannot take an ORBIT provider (its descriptor says so) gets its
  // runs refused while ORBIT manages the model.
  const harnesses = useHarnesses();
  const { defaultHarness } = useDefaultHarness();
  const runHarness = harness?.type ?? defaultHarness;
  const platformRefused = !takesPlatformModels(runHarness, harnesses.data);
  // Only the agent's own stored harness rules the option out: the installation default can
  // still be replaced by another harness when a run starts.
  const platformUnavailable = platformRefused && Boolean(harness);
  // Who manages the model. A saved agent, and a draft that already names a provider, keep
  // what they have. A new agent follows the harness its runs would use until the person
  // chooses a provider or changes it under Advanced. The default is applied when the form
  // is read (not written into the form's state), so an untouched form is not "unsaved".
  const [managementTouched, setManagementTouched] = useState(
    Boolean(resourceId) || Boolean(initial?.spec.model.provider) || initial?.spec.model.management === "platform",
  );
  const management: AgentDefinition["spec"]["model"]["management"] = managementTouched
    ? definition.spec.model.management
    : defaultModelManagement(providerNeed(runHarness, harnesses.data), platformProviders.length);
  const [modelAdvancedOpen, setModelAdvancedOpen] = useState(Boolean(initial?.spec.harness));
  // Command-line tools narrow which workers take a run, so they sit under Advanced.
  const [toolsOpen, setToolsOpen] = useState((initial?.spec.requiredTools.length ?? 0) > 0);

  function updateSpec(patch: Partial<AgentDefinition["spec"]>) {
    setDefinition((current) => ({
      ...current,
      spec: { ...current.spec, ...patch },
    }));
  }

  function defaultCapabilities(slug: string) {
    const manifest = connectors.data?.find((c) => c.slug === slug);
    return (manifest?.capabilities as Array<{ id: string; effect: string }> | undefined)
      ?.filter((capability) => capability.effect === "read")
      .map((capability) => capability.id) ?? [];
  }

  function toggleConnector(slug: string) {
    const existing = definition.spec.connectors.some((c) => c.connector === slug);
    if (existing) {
      updateSpec({
        connectors: definition.spec.connectors.filter((c) => c.connector !== slug),
      });
      return;
    }
    updateSpec({
      connectors: [
        ...definition.spec.connectors,
        { connector: slug, capabilities: defaultCapabilities(slug) },
      ],
    });
  }

  function addConnectorBinding(slug: string) {
    updateSpec({
      connectors: [
        ...definition.spec.connectors,
        { connector: slug, capabilities: defaultCapabilities(slug) },
      ],
    });
  }

  function updateConnectorBinding(index: number, patch: Record<string, unknown>) {
    updateSpec({
      connectors: definition.spec.connectors.map((binding, i) =>
        i === index ? { ...binding, ...patch } : binding,
      ),
    });
  }

  function removeConnectorBinding(index: number) {
    updateSpec({
      connectors: definition.spec.connectors.filter((_, i) => i !== index),
    });
  }

  function toggleCapability(index: number, capabilityId: string) {
    updateSpec({
      connectors: definition.spec.connectors.map((binding, i) => {
        if (i !== index) return binding;
        const has = binding.capabilities.includes(capabilityId);
        return {
          ...binding,
          capabilities: has
            ? binding.capabilities.filter((id) => id !== capabilityId)
            : [...binding.capabilities, capabilityId],
        };
      }),
    });
  }

  // Event triggers cannot start work yet, so they are not offered; a stored one stays
  // editable and removable.
  function addTrigger(type: "schedule" | "webhook") {
    const trigger: Trigger =
      type === "schedule"
        ? { type: "schedule", cron: "0 9 * * 1-5", timezone: browserTimeZone() }
        : { type: "webhook" };
    updateSpec({ triggers: [...definition.spec.triggers, trigger] });
  }

  function updateTrigger(index: number, next: Trigger) {
    updateSpec({
      triggers: definition.spec.triggers.map((trigger, i) => (i === index ? next : trigger)),
    });
  }

  function removeTrigger(index: number) {
    updateSpec({
      triggers: definition.spec.triggers.filter((_, i) => i !== index),
    });
  }

  function revealIssues(next: Array<{ path: string; message: string }>) {
    setIssues(next);
    if (
      next.some(
        (issue) =>
          issue.path.startsWith("spec.resources") ||
          issue.path.startsWith("spec.autonomy.maxExecutionsPerHour"),
      )
    ) {
      setLimitsOpen(true);
    }
    if (next.some((issue) => issue.path.startsWith("spec.requiredTools"))) setToolsOpen(true);
    if (
      next.some(
        (issue) =>
          issue.path.startsWith("spec.harness") ||
          (issue.path === "spec.model.provider" && (providers.data ?? []).length === 0),
      )
    ) {
      setModelAdvancedOpen(true);
    }
    const first = SECTION_ORDER.find((id) => next.some((issue) => sectionForPath(issue.path) === id));
    if (first) {
      setActive(first);
      window.history.replaceState(null, "", `#${first}`);
    }
    setFailedSubmits((count) => count + 1);
  }

  // What the server refused is placed exactly like what the form itself caught.
  useEffect(() => {
    if (serverIssues?.length) revealIssues(serverIssues);
    // Deliberately keyed on the server answer alone: only a new one re-opens the summary.
  }, [serverIssues]);

  // One section is on screen at a time. The URL hash remembers which, so a reload or a
  // shared link opens the same section.
  const [active, setActive] = useState<SectionId>("identity");
  const [focusRequest, setFocusRequest] = useState(0);
  // Team and private access are licensed. Without the license the section would hold one
  // sentence, so it is not a step; one line by the save button says who can see the agent.
  const access = useAccessControlAvailable();
  const accessNote = !proposalOnly && !access.loading && !access.available;
  const order = withoutAccessStep(SECTION_ORDER, "access-control", access.available && !proposalOnly).filter(
    (id) => !(proposalOnly && id === "identity"),
  );
  const first = order[0];
  const absent = (accessNote || proposalOnly) && !order.includes(active);
  useEffect(() => {
    if (absent) setActive(first);
  }, [absent, first]);
  useEffect(() => {
    const sync = () => {
      const fromHash = sectionFromHash(window.location.hash.replace(/^#/, ""));
      if (fromHash) setActive(fromHash);
    };
    sync();
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
  }, []);
  useEffect(() => {
    if (!focusRequest) return;
    const node = document.getElementById(`section-${active}`);
    node?.scrollIntoView({ block: "start" });
    node
      ?.querySelector<HTMLElement>("input:not([type=hidden]):not(:disabled), textarea, select")
      ?.focus({ preventScroll: true });
  }, [focusRequest, active]);

  function goToSection(id: SectionId) {
    setActive(id);
    setFocusRequest((count) => count + 1);
    window.history.replaceState(null, "", `#${id}`);
  }

  function buildCandidate() {
    // The harness is optional: without one, each run picks it when it starts. When the
    // agent has one it is kept as is, config included.
    const candidate = {
      ...definition,
      metadata: {
        ...definition.metadata,
        name: definition.metadata.name.trim(),
      },
      spec: { ...definition.spec, model: { ...definition.spec.model, management } },
    } as AgentDefinition;
    return candidate;
  }

  const accessRef = useRef<ResourceAccessHandle>(null);

  // Once a submit has failed, keep the error list honest while the person fixes things.
  useEffect(() => {
    if (!failedSubmits || issues.length === 0) return;
    const next = fieldIssues(buildCandidate());
    if (JSON.stringify(next) !== JSON.stringify(issues)) setIssues(next);
  }, [definition]);

  async function handleSubmit(submit: ResourceSubmit<AgentDefinition> = onSubmit) {
    const candidate = buildCandidate();
    const nextIssues = fieldIssues(candidate);
    if (nextIssues.length > 0) {
      revealIssues(nextIssues);
      return;
    }
    setIssues([]);
    const access = accessForSubmit(accessRef.current);
    if (!access) return;
    await submit(agentDefinitionSchema.parse(candidate) as unknown as AgentDefinition, ...access);
  }

  const spec = definition.spec;

  // Connector errors show as soon as a row is enabled; other fields still report on submit.
  const connectorProblems = useMemo(() => connectorIssues(spec.connectors), [spec.connectors]);
  const visibleIssues = useMemo(() => {
    const all = [...issues];
    for (const problem of connectorProblems) {
      if (!all.some((issue) => issue.path === problem.path)) all.push(problem);
    }
    return all;
  }, [issues, connectorProblems]);
  const issueFor = (path: string) => visibleIssues.find((issue) => issue.path === path)?.message;
  const triggersFull = definition.spec.triggers.length >= MAX_AGENT_TRIGGERS;
  const autonomy = AUTONOMY_LEVELS.find((level) => level.level === spec.autonomy.level);
  const modelSummary =
    [spec.model.provider, spec.model.model].filter(Boolean).join(" / ") || "Harness default";
  const triggerSummary = (() => {
    if (spec.triggers.length === 0) return "Manual only";
    if (spec.triggers.length === 1) {
      const only = spec.triggers[0];
      return only.type === "schedule" ? cronDescription(only.cron, only.timezone) : titleCase(only.type);
    }
    return `${spec.triggers.length} triggers`;
  })();
  // Tools the chosen skills require that the agent does not list itself.
  const skillTools = [
    ...new Set(
      (skills.data ?? [])
        .filter((skill) => spec.skills.includes(skill.slug))
        .flatMap((skill) => skill.requiredTools ?? []),
    ),
  ].filter((tool) => !spec.requiredTools.includes(tool));
  const toolsSummary =
    spec.connectors.length || spec.skills.length || spec.requiredTools.length
      ? [
          spec.connectors.length ? plural(spec.connectors.length, "connector") : null,
          spec.skills.length ? plural(spec.skills.length, "skill") : null,
          spec.requiredTools.length ? plural(spec.requiredTools.length, "tool") : null,
        ]
          .filter(Boolean)
          .join(" · ")
      : "None";
  // What each section currently holds: the nav doubles as the summary.
  const sectionSummary: Record<SectionId, { value: string; missing?: boolean }> = {
    identity: {
      value: definition.metadata.name.trim() || "Name not set",
      missing: !definition.metadata.name.trim(),
    },
    instructions: {
      value: spec.instructions.system.trim() ? "Written" : "Not written yet",
      missing: !spec.instructions.system.trim(),
    },
    model: {
      value: [
        harness ? brandName(harness.type) : null,
        spec.model.model ? spec.model.model : harness ? "default model" : modelSummary,
      ]
        .filter(Boolean)
        .join(" · "),
    },
    connectors: { value: toolsSummary },
    triggers: { value: triggerSummary },
    autonomy: {
      value: autonomy ? `Level ${autonomy.level}, ${autonomy.name.toLowerCase()}` : "Not set",
      missing: !autonomy,
    },
    "access-control": { value: resourceId ? "Who can see and use it" : "Saved with the agent" },
  };
  const issueCount = (id: SectionId) =>
    visibleIssues.filter((issue) => sectionForPath(issue.path) === id).length;
  const saveBlocked = connectorProblems.length > 0;
  const saveBlockedHint = "Choose a connection for every enabled connector before saving.";

  const submitButton = (className?: string) => (
    <Button
      onClick={() => void handleSubmit()}
      loading={submitting}
      disabled={saveBlocked}
      title={saveBlocked ? saveBlockedHint : undefined}
      size="lg"
      className={className}
    >
      {submitLabel}
    </Button>
  );
  const proposeButton = (className?: string) =>
    onPropose ? (
      <Button
        type="button"
        variant="outline"
        onClick={() => void handleSubmit(onPropose)}
        disabled={submitting || saveBlocked}
        className={className}
      >
        <span>Propose<span className="hidden sm:inline"> for review</span></span>
      </Button>
    ) : null;

  const navSections: NavSection<SectionId>[] = order.map((id) => ({
    id,
    title: SECTION_TITLES[id],
    value: sectionSummary[id].value,
    missing: sectionSummary[id].missing,
    problems: issueCount(id),
  }));
  const sectionNav = (
    <SectionRail label="Agent sections" sections={navSections} active={active} onGo={goToSection} />
  );

  return (
    <SectionContext.Provider value={{ active, go: goToSection, order, accessNote }}>
    <div className="pb-24 lg:pb-0">
      {/* Phone and tablet: the sections as a scrollable row of steps. */}
      <SectionPills
        label="Agent sections"
        sections={navSections}
        active={active}
        onGo={goToSection}
        className="mb-4"
      />

      <div className="grid gap-6 lg:grid-cols-[15rem_minmax(0,1fr)] lg:items-start">
        {/* Desktop: section nav with the live summary, and the save button in view. */}
        <aside className="hidden lg:sticky lg:top-6 lg:block">
          {sectionNav}
          <div className="mt-4 space-y-2 border-t pt-4">
            {issues.length > 0 ? (
              <p className="text-[13px] text-destructive" role="status">
                {issues.length} {issues.length === 1 ? "issue needs" : "issues need"} fixing.
              </p>
            ) : null}
            {saveBlocked ? <p className="text-[13px] text-destructive">{saveBlockedHint}</p> : null}
            {submitButton("w-full")}
            {proposeButton("w-full")}
            <Button asChild variant="ghost" className="w-full">
              <Link href={cancelHref}>Cancel</Link>
            </Button>
            {accessNote ? <OrganizationVisibilityNote /> : null}
          </div>
        </aside>

        <div className="min-w-0 max-w-3xl space-y-5">
          {issues.length > 0 ? (
            <div ref={issuesRef} tabIndex={-1} className="rounded-lg scroll-mt-20 focus-visible:outline-offset-4">
              <Callout tone="danger" title="Fix these before saving">
                <ul className="mt-1 space-y-1">
                  {issues.map((issue) => {
                    const section = sectionForPath(issue.path);
                    return (
                      <li key={`${issue.path}-${issue.message}`}>
                        <button
                          type="button"
                          onClick={() => goToSection(section)}
                          className="text-left underline decoration-destructive/40 underline-offset-2 hover:decoration-destructive"
                        >
                          <span className="font-medium text-foreground">{SECTION_TITLES[section]}:</span>{" "}
                          {issueText(issue.path, issue.message)}
                        </button>
                      </li>
                    );
                  })}
                </ul>
              </Callout>
            </div>
          ) : null}

          {proposalOnly ? null : (
            <FormSection
              id="identity"
              title="Identity"
              description="How people will find and recognize this agent."
            >
              <Field
                label="Name"
                htmlFor="agent-name"
                error={issueFor("metadata.name")}
                hint="Shown in lists, executions and approvals. For example: Release notes helper"
              >
                <Input
                  id="agent-name"
                  aria-invalid={issueFor("metadata.name") ? true : undefined}
                  value={definition.metadata.name}
                  onChange={(event) =>
                    setDefinition((current) => ({
                      ...current,
                      metadata: { ...current.metadata, name: event.target.value },
                    }))
                  }
                />
              </Field>
              <Field
                label="Description"
                htmlFor="agent-description"
                optional
                hint="A sentence on what this agent is for. For example: Writes the release notes from the merged changes."
              >
                <Textarea
                  id="agent-description"
                  value={definition.metadata.description}
                  onChange={(event) =>
                    setDefinition((current) => ({
                      ...current,
                      metadata: { ...current.metadata, description: event.target.value },
                    }))
                  }
                />
              </Field>
            </FormSection>
          )}

          <FormSection
            id="instructions"
            title="Instructions"
            description="What the agent should do, and the rules it must keep."
          >
            <Field
              label="Instructions"
              htmlFor="agent-system"
              error={issueFor("spec.instructions.system")}
              hint="Given to the model on every run, whatever the task. Describe the role, the goal and what a good result looks like. For example: You write release notes. Group changes by area and keep each line short."
            >
              <div className="mb-1 flex justify-end">
                <Button type="button" variant="outline" size="sm" onClick={() => setInstructionsExpanded(true)}>
                  <Maximize2 /> Expand editor
                </Button>
              </div>
              <Textarea
                id="agent-system"
                aria-invalid={issueFor("spec.instructions.system") ? true : undefined}
                className="min-h-[160px]"
                value={spec.instructions.system}
                onChange={(event) =>
                  updateSpec({
                    instructions: { ...spec.instructions, system: event.target.value },
                  })
                }
              />
              <Dialog open={instructionsExpanded} onOpenChange={setInstructionsExpanded}>
                <DialogContent className="flex h-[88vh] max-w-5xl flex-col">
                  <DialogHeader>
                    <DialogTitle>Instructions</DialogTitle>
                  </DialogHeader>
                  <Textarea
                    aria-label="Instructions, expanded editor"
                    className="min-h-0 flex-1 resize-none font-mono text-[13px] leading-relaxed"
                    value={spec.instructions.system}
                    onChange={(event) =>
                      updateSpec({
                        instructions: { ...spec.instructions, system: event.target.value },
                      })
                    }
                  />
                  <div className="flex justify-end">
                    <Button type="button" onClick={() => setInstructionsExpanded(false)}>
                      Done
                    </Button>
                  </div>
                </DialogContent>
              </Dialog>
            </Field>
            <Field
              label="Default task"
              htmlFor="agent-default-task"
              optional
              hint="Pre-fills the task when someone runs this agent by hand. It never replaces the instructions and can be changed for each run. For example: Summarize anything that needs attention today."
              error={issueFor("spec.runDefaults.task")}
            >
              <Textarea
                id="agent-default-task"
                value={runDefaults?.task ?? ""}
                onChange={(event) =>
                  updateSpec({
                    runDefaults: { task: event.target.value || undefined },
                  } as unknown as Partial<AgentDefinition["spec"]>)
                }
              />
            </Field>
            <Field
              label="Constraints"
              optional
              hint={`Short rules the agent must always follow, one per field. At most ${MAX_AGENT_CONSTRAINTS}. For example: Never post to public channels`}
              error={issueFor("spec.instructions.constraints")}
            >
              <div className="space-y-2">
                {spec.instructions.constraints.map((constraint, index) => (
                  <div key={index} className="flex gap-2">
                    <Input
                      aria-label={`Constraint ${index + 1}`}
                      value={constraint}
                      onChange={(event) =>
                        updateSpec({
                          instructions: {
                            ...spec.instructions,
                            constraints: spec.instructions.constraints.map((value, i) =>
                              i === index ? event.target.value : value,
                            ),
                          },
                        })
                      }
                    />
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      aria-label={`Remove constraint ${index + 1}`}
                      onClick={() =>
                        updateSpec({
                          instructions: {
                            ...spec.instructions,
                            constraints: spec.instructions.constraints.filter((_, i) => i !== index),
                          },
                        })
                      }
                    >
                      <Trash2 />
                    </Button>
                  </div>
                ))}
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={spec.instructions.constraints.length >= MAX_AGENT_CONSTRAINTS}
                  onClick={() =>
                    updateSpec({
                      instructions: {
                        ...spec.instructions,
                        constraints: [...spec.instructions.constraints, ""],
                      },
                    })
                  }
                >
                  <Plus /> Add constraint
                </Button>
              </div>
            </Field>
          </FormSection>

          <FormSection
            id="model"
            title="Model"
            description="Which model the agent thinks with."
          >
            <div className="grid gap-4 sm:grid-cols-2">
              {(providers.data ?? []).length > 0 ? (
              <Field
                label="Model provider"
                htmlFor="agent-provider"
                optional={management !== "platform"}
                error={issueFor("spec.model.provider")}
                hint="Where the model comes from. Leave it at the first choice to use the model the harness is set up with."
              >
                  <Select
                    id="agent-provider"
                    aria-invalid={issueFor("spec.model.provider") ? true : undefined}
                    value={spec.model.provider ?? ""}
                    onChange={(event) => {
                      // The provider decides who manages the model; nobody has to know the word.
                      setManagementTouched(true);
                      const selected = (providers.data ?? []).find((p) => {
                        const config = (p.config ?? {}) as Record<string, unknown>;
                        const name = String(config.provider ?? p.name);
                        return name === event.target.value || p.name === event.target.value;
                      });
                      const settings = (selected?.config as Record<string, unknown> | undefined)
                        ?.settings as Record<string, unknown> | undefined;
                      const catalog = Array.isArray(settings?.models)
                        ? (settings.models as unknown[]).filter(
                            (value): value is string => typeof value === "string",
                          )
                        : [];
                      const defaultModel =
                        String((selected?.config as Record<string, unknown> | undefined)?.model ?? "") ||
                        catalog[0] ||
                        "";
                      updateSpec({
                        model: {
                          ...spec.model,
                          provider: event.target.value || undefined,
                          model: defaultModel || undefined,
                          management: selected
                            ? isOrbitManagedProvider(selected.kind)
                              ? "platform"
                              : "harness"
                            : management,
                        },
                      });
                    }}
                  >
                    <option value="">{management === "platform" ? "Choose a model provider" : "The harness default"}</option>
                    {spec.model.provider &&
                    !(providers.data ?? []).some((p) => {
                      const config = (p.config ?? {}) as Record<string, unknown>;
                      return (
                        p.name === spec.model.provider ||
                        String(config.provider ?? p.name) === spec.model.provider
                      );
                    }) ? (
                      // Renamed or deleted since it was saved: show what is stored instead
                      // of displaying "Select a provider" over a value that still saves.
                      <option value={spec.model.provider}>{spec.model.provider} (no longer configured)</option>
                    ) : null}
                    <optgroup label="Signed in through the harness">
                      {harnessProviders.map((provider) => {
                        const config = (provider.config ?? {}) as Record<string, unknown>;
                        const name = String(config.provider ?? provider.name);
                        return (
                          <option key={provider.id} value={name}>
                            {provider.name === name ? name : `${provider.name} (${name})`}
                          </option>
                        );
                      })}
                    </optgroup>
                    <optgroup label="ORBIT providers (API key stored in ORBIT)" disabled={platformUnavailable}>
                      {platformProviders.map((provider) => (
                        <option key={provider.id} value={provider.name}>
                          {provider.name}
                        </option>
                      ))}
                    </optgroup>
                  </Select>
              </Field>
              ) : null}
              {/* An ORBIT provider has no default to fall back on: the API requires a model. */}
              <Field
                label="Model"
                htmlFor="agent-model"
                optional={management !== "platform"}
                error={issueFor("spec.model.model")}
                hint={
                  management === "platform"
                    ? "The model's name at the provider, written as the provider writes it."
                    : "Leave empty to use the default model. Otherwise the model's name, written as the provider writes it."
                }
              >
                {modelOptions.length ? (
                  <Select
                    id="agent-model"
                    value={spec.model.model ?? ""}
                    onChange={(event) =>
                      updateSpec({
                        model: { ...spec.model, model: event.target.value || undefined },
                      })
                    }
                  >
                    {management === "platform" ? (
                      <option value="" disabled>
                        Choose a model
                      </option>
                    ) : (
                      <option value="">The provider&apos;s default</option>
                    )}
                    {spec.model.model && !modelOptions.includes(spec.model.model) ? (
                      <option value={spec.model.model}>{spec.model.model} (custom)</option>
                    ) : null}
                    {modelOptions.map((candidate) => (
                      <option key={candidate} value={candidate}>
                        {candidate}
                      </option>
                    ))}
                  </Select>
                ) : (
                  <Input
                    id="agent-model"
                    value={spec.model.model ?? ""}
                    onChange={(event) =>
                      updateSpec({
                        model: { ...spec.model, model: event.target.value || undefined },
                      })
                    }
                  />
                )}
              </Field>
            </div>


            {(providers.data ?? []).length === 0 && !providers.isLoading ? (
              <Callout tone="info" title="No model provider is set up">
                The agent then uses the model its harness is set up with, which is enough for a first run.{" "}
                {canAddProvider.allowed ? (
                  <>
                    <Link href="/models" className="font-medium text-primary underline-offset-4 hover:underline">
                      Add a model provider
                    </Link>{" "}
                    to choose from a list.
                  </>
                ) : (
                  `Ask ${whoCan("providers:write")} to add a model provider if you want to choose from a list.`
                )}
              </Callout>
            ) : null}
            {management === "platform" && platformRefused ? (
              <Callout tone="warning" title={`${brandName(runHarness)} cannot use an ORBIT provider`}>
                {harness
                  ? "It signs in with its own account, so runs on this agent's stored harness are refused. Under Advanced, let the harness manage the model, or clear the legacy harness and run the agent on another one."
                  : "It signs in with its own account, so runs on the default harness are refused. Under Advanced, let the harness manage the model, or pick another harness when you start a run."}
              </Callout>
            ) : null}
            {management === "platform" && platformProviders.length === 0 && (providers.data ?? []).length > 0 ? (
              <Callout tone="warning" title="No ORBIT provider yet">
                An ORBIT provider is a model provider whose API key ORBIT holds. Add one under Model providers, or let
                the harness manage the model under Advanced.
              </Callout>
            ) : null}

            <Disclosure
              title="Advanced"
              summary={`${modelManagementSummary(management)}${harness ? `, legacy harness ${brandName(harness.type)}` : ""}`}
              open={modelAdvancedOpen}
              onOpenChange={setModelAdvancedOpen}
            >
              <Field
                label="Who manages the model"
                htmlFor="agent-management"
                hint={
                  management === "harness"
                    ? platformUnavailable
                      ? `The harness signs in by itself and holds the credentials. ${brandName(runHarness)} signs in with its own account, so it cannot use an ORBIT provider.`
                      : "The harness signs in by itself and holds the credentials. A harness is the program a worker uses to drive the model."
                    : "ORBIT holds the provider's API key and hands it to the worker for each run."
                }
              >
                <Select
                  id="agent-management"
                  value={management}
                  onChange={(event) => {
                    setManagementTouched(true);
                    updateSpec({
                      model: {
                        ...spec.model,
                        management: event.target.value as AgentDefinition["spec"]["model"]["management"],
                      },
                    });
                  }}
                >
                  <option value="harness">The harness</option>
                  {/* Stays selectable away from: an agent saved with it can switch to the harness. */}
                  <option value="platform" disabled={platformUnavailable}>
                    {platformUnavailable ? `ORBIT, with an ORBIT provider (not on ${brandName(runHarness)})` : "ORBIT, with an ORBIT provider"}
                  </option>
                </Select>
              </Field>

              {(providers.data ?? []).length === 0 ? (
                <Field
                  label="Provider name"
                  htmlFor="agent-provider"
                  optional={management !== "platform"}
                  error={issueFor("spec.model.provider")}
                  hint="Only when the harness knows more than one provider. Written as the harness writes it. For example: opencode-go"
                >
                  <Input
                    id="agent-provider"
                    value={spec.model.provider ?? ""}
                    onChange={(event) =>
                      updateSpec({
                        model: { ...spec.model, provider: event.target.value || undefined },
                      })
                    }
                  />
                </Field>
              ) : null}
              <div className="space-y-4">
              {/* New versions do not store a harness: each run picks one, or uses the
                  installation default. An older version's stored harness is shown so it
                  can be cleared, and kept as is until it is. */}
              {harness ? (
                <div className="space-y-1.5">
                  <p className="text-sm font-medium">Legacy default harness</p>
                  <div className="flex flex-wrap items-center gap-2">
                    <Badge variant="secondary">{brandName(harness.type)}</Badge>
                    <Button type="button" variant="outline" size="sm" onClick={() => updateSpec({ harness: undefined })}>
                      Clear
                    </Button>
                  </div>
                  <p className="text-[13px] text-muted-foreground">
                    Stored by an older version. Runs use it unless a run picks another harness. Clear it to choose
                    per run, with the installation default from Settings as the fallback.
                  </p>
                </div>
              ) : (
                <div className="space-y-1">
                  <p className="text-sm font-medium">Harness</p>
                  <p className="text-[13px] text-muted-foreground">
                    Chosen when a run starts. Without a choice, the run uses the installation default from Settings.
                  </p>
                </div>
              )}
              {harness ? (
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field
                    label="Worker placement"
                    htmlFor="agent-placement"
                    hint="Only workers of this kind claim the run."
                  >
                    <Select
                      id="agent-placement"
                      value={harness.placement}
                      onChange={(event) =>
                        updateSpec({
                          harness: {
                            ...harness,
                            placement: event.target
                              .value as NonNullable<AgentDefinition["spec"]["harness"]>["placement"],
                          },
                        })
                      }
                    >
                      <option value="auto">Any matching worker</option>
                      <option value="local">Local host worker</option>
                      <option value="docker">Docker worker</option>
                      <option value="kubernetes">Kubernetes worker</option>
                    </Select>
                  </Field>
                  <Field
                    label="Execution mode"
                    htmlFor="agent-exec-mode"
                    hint="Long running keeps the harness alive between runs and needs a harness that supports instances."
                  >
                    <Select
                      id="agent-exec-mode"
                      value={harness.executionMode}
                      onChange={(event) =>
                        updateSpec({
                          harness: {
                            ...harness,
                            executionMode: event.target
                              .value as NonNullable<AgentDefinition["spec"]["harness"]>["executionMode"],
                          },
                        })
                      }
                    >
                      <option value="on_demand">On demand, one harness per run</option>
                      <option value="long_running">Long running, always on</option>
                    </Select>
                  </Field>
                </div>
              ) : null}
            </div>
            </Disclosure>
          </FormSection>

          <FormSection
            id="connectors"
            title="Connectors and skills"
            description="What the agent can reach. ORBIT enforces this list, together with the autonomy level and approvals; without one, only read capabilities are granted."
          >
            <div className="space-y-3">
              <h3 className="text-sm font-medium">Connectors</h3>
              {(connectors.data ?? []).length === 0 ? (
                <p className="text-[13px] text-muted-foreground">No connectors are available yet.</p>
              ) : null}
              <ul className="divide-y overflow-hidden rounded-lg border bg-card">
              {/* Offered: services an agent can call. One it cannot call yet, or the test
                  double, shows only when this agent already has it or a connection exists. */}
              {(connectors.data ?? [])
                .filter(
                  (connector) =>
                    (connector.agentTools !== false && connector.slug !== "mock") ||
                    spec.connectors.some((c) => c.connector === connector.slug) ||
                    (connections.data ?? []).some((connection) => connection.connectorSlug === connector.slug),
                )
                .map((connector) => {
                const bindingIndexes = spec.connectors
                  .map((binding, index) => (binding.connector === connector.slug ? index : -1))
                  .filter((index) => index >= 0);
                const capabilities = (connector.capabilities ?? []) as Array<{
                  id: string;
                  name: string;
                  effect: string;
                }>;
                const matching = (connections.data ?? []).filter(
                  (connection) => connection.connectorSlug === connector.slug,
                );
                return (
                  <li key={connector.slug} className={cn(bindingIndexes.length && "bg-accent/30")}>
                    <label className="flex cursor-pointer items-start gap-3 px-3 py-2.5 transition-colors hover:bg-muted/50">
                      <Checkbox
                        className="mt-0.5"
                        checked={bindingIndexes.length > 0}
                        onChange={() => toggleConnector(connector.slug)}
                      />
                      <span className="min-w-0 flex-1">
                        <span className="flex flex-wrap items-baseline gap-x-2">
                          <span className="text-sm font-medium">{connector.name}</span>
                          {connector.agentTools === false ? (
                            <Badge variant="outline">No agent tools yet</Badge>
                          ) : connector.slug === "mock" ? (
                            <Badge variant="outline">For testing</Badge>
                          ) : null}
                          {bindingIndexes.length > 1 ? (
                            <span className="text-xs text-muted-foreground">
                              {bindingIndexes.length} connections
                            </span>
                          ) : bindingIndexes.length === 1 ? (
                            <span className="text-xs text-muted-foreground">
                              {spec.connectors[bindingIndexes[0]].capabilities.length} of {capabilities.length} capabilities
                            </span>
                          ) : null}
                        </span>
                        <span className="mt-0.5 line-clamp-1 text-[13px] text-muted-foreground" title={connector.description}>
                          {connector.description}
                        </span>
                      </span>
                    </label>
                    {bindingIndexes.length > 0 ? (
                      <div className="space-y-4 border-t border-dashed px-3 pb-3 pt-3 sm:pl-10">
                        {connector.agentTools === false ? (
                          <p className="text-[13px] text-muted-foreground">
                            Agents cannot call this service yet. A variable set can still pass its credential
                            to a run.
                          </p>
                        ) : null}
                        {bindingIndexes.map((bindingIndex, position) => {
                          const binding = spec.connectors[bindingIndex];
                          const connectionError = issueFor(`spec.connectors[${bindingIndex}].connectionId`);
                          const aliasError = issueFor(`spec.connectors[${bindingIndex}].alias`);
                          const intended = (connections.data ?? []).find(
                            (item) => item.id === binding.connectionId,
                          );
                          // Without its own option the select shows "No connection" while the id is still sent.
                          const unseen = Boolean(binding.connectionId) && connections.isSuccess && !intended;
                          const beyond = refusedCapabilities(binding.capabilities ?? [], intended?.scopes ?? []);
                          return (
                            <div
                              key={bindingIndex}
                              className="space-y-4 rounded-lg border bg-card/60 p-3"
                            >
                              <div className="flex items-center justify-between gap-2">
                                <p className="text-sm font-medium">
                                  {bindingIndexes.length > 1
                                    ? `Connection ${position + 1}`
                                    : "Connection"}
                                </p>
                                {bindingIndexes.length > 1 ? (
                                  <Button
                                    type="button"
                                    size="sm"
                                    variant="ghost"
                                    onClick={() => removeConnectorBinding(bindingIndex)}
                                  >
                                    Remove
                                  </Button>
                                ) : null}
                              </div>
                              <Field
                                label="Connection"
                                htmlFor={`conn-${connector.slug}-${bindingIndex}`}
                                error={connectionError}
                                hint="The saved credentials this agent uses for its tool calls."
                              >
                                <Select
                                  id={`conn-${connector.slug}-${bindingIndex}`}
                                  aria-invalid={connectionError ? true : undefined}
                                  value={binding.connectionId ?? ""}
                                  onChange={(event) =>
                                    updateConnectorBinding(bindingIndex, {
                                      connectionId: event.target.value || null,
                                    })
                                  }
                                >
                                  <option value="">No connection</option>
                                  {unseen ? (
                                    <option value={binding.connectionId!}>{UNSEEN_CONNECTION}</option>
                                  ) : null}
                                  {matching.map((connection) => (
                                    <option key={connection.id} value={connection.id}>
                                      {connection.name} ({connection.status})
                                    </option>
                                  ))}
                                </Select>
                                {matching.length === 0 && !unseen ? (
                                  <p className="mt-1.5 text-[13px] text-warning">
                                    No {connector.name} connection yet. Add one under Connections.
                                  </p>
                                ) : null}
                              </Field>
                              <Field
                                label="Tool alias"
                                htmlFor={`alias-${connector.slug}-${bindingIndex}`}
                                error={aliasError}
                                hint="Short name for tool calls (for example prod gives kubernetes_prod_pods_list). Required when this connector is bound more than once, including by several agents in a native team."
                              >
                                <Input
                                  id={`alias-${connector.slug}-${bindingIndex}`}
                                  aria-invalid={aliasError ? true : undefined}
                                  value={binding.alias ?? ""}
                                  maxLength={24}
                                  placeholder="prod"
                                  onChange={(event) =>
                                    updateConnectorBinding(bindingIndex, {
                                      alias: event.target.value.trim() || null,
                                    })
                                  }
                                />
                              </Field>
                              <div className="space-y-1.5">
                                <p className="text-sm font-medium" id={`caps-${connector.slug}-${bindingIndex}`}>
                                  Allowed capabilities
                                </p>
                                <div
                                  role="group"
                                  aria-labelledby={`caps-${connector.slug}-${bindingIndex}`}
                                  className="space-y-2.5"
                                >
                                  {(["read", "write", "external_side_effect", "none"] as const).map((effect) => {
                                    const group = capabilities.filter((capability) =>
                                      effect === "none"
                                        ? !["read", "write", "external_side_effect"].includes(capability.effect)
                                        : capability.effect === effect,
                                    );
                                    if (group.length === 0) return null;
                                    return (
                                      <div key={effect} className="space-y-1.5">
                                        <p
                                          className={cn(
                                            "text-xs font-medium",
                                            effect === "read" || effect === "none"
                                              ? "text-muted-foreground"
                                              : "text-warning",
                                          )}
                                        >
                                          {effectLabel(effect)}
                                        </p>
                                        <div className="flex flex-wrap gap-1.5">
                                          {group.map((capability) => {
                                            const selected = binding.capabilities.includes(capability.id);
                                            return (
                                              <button
                                                type="button"
                                                key={capability.id}
                                                aria-pressed={selected}
                                                onClick={() => toggleCapability(bindingIndex, capability.id)}
                                                className={cn(
                                                  "inline-flex min-h-8 items-center gap-1.5 rounded-md border px-2.5 py-1 text-[13px] transition-colors",
                                                  selected
                                                    ? "border-primary/50 bg-accent text-accent-foreground"
                                                    : "bg-card text-muted-foreground hover:border-border-strong hover:text-foreground",
                                                )}
                                              >
                                                {selected ? <Check className="h-3.5 w-3.5" /> : null}
                                                {capability.name}
                                                {beyond.includes(capability.id) ? (
                                                  <span className="text-xs text-warning">
                                                    <span aria-hidden>•</span>
                                                    <span className="sr-only">(the connection does not allow it)</span>
                                                  </span>
                                                ) : null}
                                              </button>
                                            );
                                          })}
                                        </div>
                                      </div>
                                    );
                                  })}
                                  {(() => {
                                    const delivery = deliverHint(capabilities, binding.capabilities);
                                    return delivery ? (
                                      <p className={cn("text-[13px]", delivery.missing ? "text-warning" : "text-muted-foreground")}>
                                        {delivery.text}
                                      </p>
                                    ) : null;
                                  })()}
                                </div>
                                {beyond.length && intended ? (
                                  <p className="text-[13px] text-warning">
                                    {beyond.length === 1 ? "1 capability is" : `${beyond.length} capabilities are`} marked: {intended.name} does
                                    not allow {beyond.length === 1 ? "it" : "them"}, so this agent cannot use{" "}
                                    {beyond.length === 1 ? "it" : "them"}. Change the limit on the connection first.
                                  </p>
                                ) : null}
                              </div>
                            </div>
                          );
                        })}
                        {connector.agentTools !== false ? (
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            onClick={() => addConnectorBinding(connector.slug)}
                          >
                            Add another connection
                          </Button>
                        ) : null}
                      </div>
                    ) : null}
                  </li>
                );
              })}
              </ul>
            </div>

            <div className="space-y-3">
              <div>
                <h3 className="text-sm font-medium">Skills</h3>
                <p className="text-[13px] text-muted-foreground">
                  Copied into the workspace before each run, so the harness can use them.
                </p>
              </div>
              <SkillPicker
                skills={skills.data ?? []}
                value={spec.skills}
                onChange={(next) => updateSpec({ skills: next })}
                empty={
                  <>
                    No skills yet.{" "}
                    <Link href="/skills" className="text-primary hover:underline">
                      Create one under Skills
                    </Link>
                    .
                  </>
                }
              />
            </div>

            <Disclosure
              title="Advanced"
              summary={
                spec.requiredTools.length
                  ? `Command-line tools: ${joinTools(spec.requiredTools)}`
                  : "Command-line tools: none"
              }
              open={toolsOpen}
              onOpenChange={setToolsOpen}
            >
              <div>
                <h3 className="text-sm font-medium">Command-line tools</h3>
                <p className="text-[13px] text-muted-foreground">
                  Programs the agent runs itself on the worker. Most agents need none.
                </p>
              </div>
              <Callout tone="warning" title="Ticking a tool limits which workers can take the run">
                Only a worker that has every ticked tool, plus those its skills need, takes this agent&apos;s runs.
                Without such a worker a run waits in the queue.
              </Callout>
              <RequiredToolsPicker
                idPrefix="agent-tool"
                value={spec.requiredTools}
                onChange={(next) => updateSpec({ requiredTools: next })}
              />
              {skillTools.length ? (
                <p className="text-[13px] text-muted-foreground">
                  Its skills already need {joinTools(skillTools)}.
                </p>
              ) : null}
            </Disclosure>
          </FormSection>

          <FormSection
            id="triggers"
            title="Triggers"
            description="When the agent runs by itself. You can always run it by hand."
          >
            {spec.triggers.length === 0 ? (
              <p className="text-[13px] text-muted-foreground">
                No triggers. The agent only runs when someone starts it.
              </p>
            ) : null}
            {spec.triggers.some((trigger) => trigger.type === "schedule") ? (
              <ScheduleHarnessNote legacyHarness={spec.harness?.type ?? null} />
            ) : null}
            {spec.triggers.map((trigger, index) => (
              <div key={`${trigger.type}-${index}`} className="space-y-3 rounded-lg border p-3">
                <div className="flex items-center justify-between gap-2">
                  <Badge variant="secondary">{titleCase(trigger.type)}</Badge>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Remove ${trigger.type} trigger`}
                    onClick={() => removeTrigger(index)}
                  >
                    <Trash2 />
                  </Button>
                </div>
                {trigger.type === "schedule" ? (
                  <ScheduleEditor
                    id={`trigger-${index}`}
                    value={{ cron: trigger.cron, timezone: trigger.timezone }}
                    onChange={(next) =>
                      updateTrigger(index, { ...trigger, cron: next.cron, timezone: next.timezone || undefined })
                    }
                  />
                ) : null}
                {trigger.type === "schedule" ? (
                  <Field
                    label="Task"
                    optional
                    htmlFor={`trigger-task-${index}`}
                    hint="What the agent is asked to do each time this schedule fires. Leave empty to ask it to do its usual job. For example: Summarize the issues opened since yesterday."
                  >
                    <Textarea
                      id={`trigger-task-${index}`}
                      className="min-h-[72px]"
                      value={trigger.task ?? ""}
                      onChange={(event) =>
                        updateTrigger(index, { ...trigger, task: event.target.value || undefined })
                      }
                    />
                  </Field>
                ) : null}
                {trigger.type === "event" ? (
                  <Field
                    label="Event subject"
                    htmlFor={`trigger-${index}`}
                    hint="Events cannot start work yet, so this trigger does not fire. New event triggers cannot be added; remove this one or keep it for later."
                    error={issueFor(`spec.triggers[${index}].subject`)}
                  >
                    <Input
                      id={`trigger-${index}`}
                      className="font-mono"
                      value={trigger.subject}
                      onChange={(event) =>
                        updateTrigger(index, { type: "event", subject: event.target.value })
                      }
                    />
                  </Field>
                ) : null}
                {trigger.type === "webhook" ? (
                  <p className="text-[13px] text-muted-foreground">
                    Inbound webhook URLs and signature checks are not available yet, so this trigger does not fire.
                  </p>
                ) : null}
              </div>
            ))}
            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={triggersFull}
                onClick={() => addTrigger("schedule")}
              >
                <Plus /> Schedule
              </Button>
              {/* Not offered where it cannot work; the handbook says how to enable it. */}
              {webhooksEnabled ? (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={triggersFull}
                  onClick={() => addTrigger("webhook")}
                >
                  <Plus /> Webhook
                </Button>
              ) : null}
            </div>
            {triggersFull || issueFor("spec.triggers") ? (
              <p className={cn("text-[13px]", issueFor("spec.triggers") ? "text-destructive" : "text-muted-foreground")}>
                An agent can have at most {MAX_AGENT_TRIGGERS} triggers.
              </p>
            ) : null}
          </FormSection>

          <FormSection
            id="autonomy"
            title="Autonomy and limits"
            description="How much the agent may do without a person, enforced by ORBIT rather than by the prompt."
          >
            <div className="space-y-2">
              <p className="text-sm font-medium" id="autonomy-label">
                Autonomy level
              </p>
              <div role="radiogroup" aria-labelledby="autonomy-label" className="choice-grid">
                {AUTONOMY_LEVELS.map((level) => (
                  <ChoiceCard
                    key={level.level}
                    selected={spec.autonomy.level === level.level}
                    onSelect={() =>
                      updateSpec({ autonomy: { ...spec.autonomy, level: level.level } })
                    }
                    title={level.name}
                    description={level.description}
                    trailing={<Badge variant="outline">Level {level.level}</Badge>}
                  />
                ))}
              </div>
            </div>
            <Field
              label="Approval mode"
              htmlFor="agent-approval"
              hint="The action waits on the Approvals page until someone decides. Levels 1 and 2 refuse changes outright; level 3 asks for approval."
            >
              <Select
                id="agent-approval"
                value={spec.autonomy.approvalMode === "writes" ? "always" : spec.autonomy.approvalMode}
                onChange={(event) =>
                  updateSpec({
                    autonomy: {
                      ...spec.autonomy,
                      approvalMode: event.target.value as AgentDefinition["spec"]["autonomy"]["approvalMode"],
                    },
                  })
                }
              >
                {APPROVAL_MODE_CHOICES.map((choice) => (
                  <option key={choice.value} value={choice.value}>
                    {choice.label}
                  </option>
                ))}
              </Select>
            </Field>

            <Disclosure
              title="Run limits"
              summary="Timeout, concurrency and rate"
              open={limitsOpen}
              onOpenChange={setLimitsOpen}
            >
              <p className="text-[13px] text-muted-foreground">
                Limits apply to each run. Worker CPU and memory are set on the worker setup under
                Workers.
              </p>
              {hasUnsupportedNetwork(spec.resources.network) ? (
                <Callout tone="warning" title="Unsupported network restrictions"
                  action={<Button type="button" size="sm" variant="outline"
                    onClick={() => updateSpec({ resources: { ...spec.resources, network: undefined } })}>
                    Remove restriction
                  </Button>}>
                  The worker cannot enforce this agent’s egress policy. Configure and verify
                  network isolation on the infrastructure before removing this setting.
                  <p className="break-all">Mode {spec.resources.network?.mode ?? "default"} · Hosts {spec.resources.network?.allowedHosts.join(", ") || "none"}</p>
                </Callout>
              ) : null}
              {spec.resources.maxOutputTokens != null ? (
                <Callout
                  tone="warning"
                  title="Unsupported output token cap"
                  action={
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => updateSpec({ resources: { ...spec.resources, maxOutputTokens: undefined } })}
                    >
                      Remove cap
                    </Button>
                  }
                >
                  No harness enforces the saved cap of {spec.resources.maxOutputTokens} tokens across a run.
                  Remove it and save to allow runs without a token budget.
                </Callout>
              ) : null}
              <div className="grid gap-4 sm:grid-cols-2">
                <TimeoutField
                  seconds={spec.resources.timeoutSeconds}
                  error={issueFor("spec.resources.timeoutSeconds")}
                  onChange={(timeoutSeconds) =>
                    updateSpec({ resources: { ...spec.resources, timeoutSeconds } })
                  }
                />
                <Field
                  label="Concurrent runs"
                  htmlFor="agent-concurrency"
                  hint="How many runs of this agent may overlap."
                >
                  <Input
                    id="agent-concurrency"
                    type="number"
                    min={1}
                    max={20}
                    value={spec.resources.maxConcurrentExecutions}
                    onChange={(event) =>
                      updateSpec({
                        resources: {
                          ...spec.resources,
                          maxConcurrentExecutions: Number(event.target.value),
                        },
                      })
                    }
                  />
                </Field>
                <Field
                  label="Runs per hour"
                  htmlFor="agent-rate"
                  optional
                  hint="Leave empty for no limit."
                >
                  <Input
                    id="agent-rate"
                    type="number"
                    min={1}
                    max={10000}
                    value={spec.autonomy.maxExecutionsPerHour ?? ""}
                    onChange={(event) =>
                      updateSpec({
                        autonomy: {
                          ...spec.autonomy,
                          maxExecutionsPerHour: event.target.value ? Number(event.target.value) : undefined,
                        },
                      })
                    }
                  />
                </Field>
              </div>
            </Disclosure>

            <Disclosure
              title="Memory"
              summary={
                spec.memory.enabled
                  ? `${spec.memory.strategy === "summary" ? "Run summaries" : "Recent episodes"} · up to ${spec.memory.maxEntries ?? 8} entries`
                  : "Off"
              }
              defaultOpen={spec.memory.enabled}
            >
              <p className="text-[13px] text-muted-foreground">
                Durable memory is retrieved into future runs by relevance to the task. Curated
                preferences, facts and state are managed on the agent&apos;s Memory tab.
              </p>
              <label className="flex items-start gap-2.5">
                <Checkbox
                  className="mt-0.5"
                  checked={spec.memory.enabled}
                  onChange={(event) => {
                    const enabled = event.currentTarget.checked;
                    updateSpec({
                      memory: {
                        ...spec.memory,
                        enabled,
                        strategy: enabled
                          ? spec.memory.strategy === "none"
                            ? "short_term"
                            : spec.memory.strategy
                          : "none",
                      },
                    });
                  }}
                />
                <span>
                  <span className="block text-sm font-medium">Enable memory</span>
                  <span className="block text-[13px] text-muted-foreground">
                    Retrieve relevant memory before a run and store a compact summary after a
                    successful run.
                  </span>
                </span>
              </label>
              <div className="grid gap-4 sm:grid-cols-2">
                <Field label="Run memory strategy" htmlFor="agent-memory-strategy">
                  <Select
                    id="agent-memory-strategy"
                    value={spec.memory.strategy === "none" ? "short_term" : spec.memory.strategy}
                    disabled={!spec.memory.enabled}
                    onChange={(event) =>
                      updateSpec({
                        memory: {
                          ...spec.memory,
                          strategy: event.target.value as "short_term" | "summary",
                        },
                      })
                    }
                  >
                    <option value="short_term">Recent episodes (short term)</option>
                    <option value="summary">Run summaries</option>
                  </Select>
                </Field>
                <Field
                  label="Retention (days)"
                  htmlFor="agent-memory-retention"
                  optional
                  hint="Leave empty for no automatic expiry."
                >
                  <Input
                    id="agent-memory-retention"
                    type="number"
                    min={1}
                    max={3650}
                    value={spec.memory.retentionDays ?? ""}
                    onChange={(event) =>
                      updateSpec({
                        memory: {
                          ...spec.memory,
                          retentionDays: event.target.value ? Number(event.target.value) : undefined,
                        },
                      })
                    }
                  />
                </Field>
                <Field
                  label="Max entries per run"
                  htmlFor="agent-memory-max-entries"
                  hint="Default 8, at most 50."
                >
                  <Input
                    id="agent-memory-max-entries"
                    type="number"
                    min={1}
                    max={50}
                    value={spec.memory.maxEntries ?? ""}
                    onChange={(event) =>
                      updateSpec({
                        memory: {
                          ...spec.memory,
                          maxEntries: event.target.value ? Number(event.target.value) : undefined,
                        },
                      })
                    }
                  />
                </Field>
                <Field
                  label="Max context bytes"
                  htmlFor="agent-memory-max-bytes"
                  hint="Default 16,000 bytes; 512 to 65,536."
                >
                  <Input
                    id="agent-memory-max-bytes"
                    type="number"
                    min={512}
                    max={65536}
                    value={spec.memory.maxContextBytes ?? ""}
                    onChange={(event) =>
                      updateSpec({
                        memory: {
                          ...spec.memory,
                          maxContextBytes: event.target.value ? Number(event.target.value) : undefined,
                        },
                      })
                    }
                  />
                </Field>
              </div>
            </Disclosure>
          </FormSection>

          {/* Kept mounted while hidden: Save reads the pending access edits from it. */}
          {access.available && !proposalOnly ? (
            <FormSection
              id="access-control"
              keepMounted
              title="Access control (RBAC)"
              description="Who can see and use this agent. Saved together with the agent."
            >
              <ResourceAccessFields
                ref={accessRef}
                resource="agents"
                resourceId={resourceId}
                onDirtyChange={setAccessDirty}
              />
            </FormSection>
          ) : null}
        </div>
      </div>

      {/* Phone and tablet: submit bar pinned above the 56px tab bar. */}
      <div className="fixed inset-x-0 bottom-14 z-30 border-t bg-background/95 p-3 backdrop-blur lg:hidden">
        {saveBlocked ? (
          <p className="mb-2 text-center text-[13px] text-destructive">{saveBlockedHint}</p>
        ) : null}
        <div className="flex items-center justify-between gap-3">
          <Button asChild variant="ghost">
            <Link href={cancelHref}>Cancel</Link>
          </Button>
          <div className="flex items-center gap-2">
            {proposeButton()}
            {submitButton()}
          </div>
        </div>
      </div>
    </div>
    </SectionContext.Provider>
  );
}

/**
 * Schedules saved here carry no harness of their own: they run on the agent's legacy
 * harness or the installation default. Without either a scheduled run is skipped, so say
 * so where the schedule is made.
 */
function ScheduleHarnessNote({ legacyHarness }: { legacyHarness: string | null }) {
  const { defaultHarness, known } = useDefaultHarness();
  // Only a role that can change settings can set the default: others read who to ask.
  const canChangeSettings = useCan("settings:write");
  if (!known) return null;
  const harness = legacyHarness ?? defaultHarness;
  if (harness)
    return (
      <p className="text-[13px] text-muted-foreground">
        Schedules run on {HARNESS_NAMES[harness] ?? harness}
        {legacyHarness ? " (this agent's legacy default)" : ", the installation default harness"}.
      </p>
    );
  return (
    <Callout tone="warning" title="These schedules will not run yet">
      No installation default harness is set, so a schedule saved here has no harness to run on.{" "}
      {canChangeSettings.allowed || canChangeSettings.loading ? "Set one in Settings." : "Ask an Owner to set one in Settings."}
    </Callout>
  );
}
