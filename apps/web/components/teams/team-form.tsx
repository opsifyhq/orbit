"use client";

import { useUnsavedChanges } from "@/lib/use-unsaved-changes";
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import Link from "next/link";
import { ArrowDown, ArrowUp, Plus, Trash2, X } from "lucide-react";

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
import { DocLink } from "@/components/access/policy/doc-link";
import { APPROVAL_MODE_CHOICES } from "@/components/agents/approval-mode";
import { ScheduleEditor } from "@/components/schedule-editor";
import { SkillPicker } from "@/components/skill-picker";
import {
  SectionCard,
  SectionPills,
  SectionRail,
  sectionNeighbours,
  type NavSection,
} from "@/components/ui/section-nav";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { LoadedChoices, LoadError } from "@/components/ui/load-error";
import { Checkbox, CheckboxField } from "@/components/ui/checkbox";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Disclosure } from "@/components/ui/disclosure";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { AUTONOMY_LEVELS } from "@orbit/contracts";
import { brandName, UNSEEN_CONNECTION } from "@/lib/presentation";
import { browserTimeZone } from "@/lib/schedule";
import {
  useAllAgents,
  useConnections,
  useEnvMappings,
  useHarnesses,
  useSkills,
  useWorkerProfiles,
} from "@/lib/queries";
import type { TeamAutonomy, TeamInput, TeamModel, TeamStepInput, TeamTrigger } from "@/lib/teams";
import { autonomyDraft, teamAutonomyInput, type TeamApprovalChoice } from "@/lib/team-autonomy";
import {
  TEAM_LIMITS,
  parseLabels,
  RESULT_CHECK_TESTS,
  resultCheckOf,
  resultCheckPolicy,
  resultCheckProblem,
  type ResultCheck,
  parseTeamNumbers,
  sourceNumbersFrom,
  teamSectionOfPath,
  type SourceNumbers,
} from "@/lib/team-draft";
import type { AgentTeam, TeamRepository, WorkSource } from "@/lib/types";
import { partialAgents } from "@/lib/agent-list";
import { cn, plural } from "@/lib/utils";

import {
  agentLabel,
  cleanWorkflow,
  workflowFromSteps,
  workflowIssues,
  type AgentListState,
  type Workflow,
} from "@/lib/workflow";

import { TEAM_MODE_WORDS, teamWorksOnCode } from "@/lib/team-code-work";

import { StepNumber, modelLabel, type TeamMode } from "./team-parts";
import { WorkflowEditor } from "./workflow/workflow-editor";

type SectionId =
  | "goal"
  | "agents"
  | "repository"
  | "triggers"
  | "skills"
  | "connections"
  | "worker"
  | "access-control";

const SECTION_TITLES: Record<SectionId, string> = {
  goal: "Goal",
  agents: "Agents",
  repository: "Repository and work",
  triggers: "Triggers",
  skills: "Skills",
  connections: "Connections and variables",
  worker: "Worker and limits",
  "access-control": "Access control",
};

const SECTION_ORDER: SectionId[] = [
  "goal",
  "agents",
  "repository",
  "triggers",
  "skills",
  "connections",
  "worker",
  "access-control",
];

/** Hashes from before the sections were named after their titles still open them. */
const SECTION_ALIASES: Record<string, SectionId> = {
  workspace: "repository",
  access: "connections",
  runtime: "worker",
  sharing: "access-control",
};

const sectionFromHash = (value: string): SectionId | null =>
  (SECTION_ORDER as string[]).includes(value) ? (value as SectionId) : (SECTION_ALIASES[value] ?? null);

const GOAL_EXAMPLE =
  "Read this week's support requests, group them by cause and write a summary the team can act on.";

/** Everything the form edits. Fields without a control (none, today) still round-trip. */
interface Draft {
  name: string;
  description: string;
  instructions: string;
  mode: TeamMode;
  steps: TeamStepInput[];
  /** The graph for mode "workflow". Kept while another mode is chosen, so switching back loses nothing. */
  workflow: Workflow | null;
  model: TeamModel | null;
  harness: string;
  repository: string;
  branch: string;
  repositories: TeamRepository[];
  workSource: WorkSource | null;
  triggers: TeamTrigger[];
  skills: string[];
  connectionIds: string[];
  nativeSubagentConnections: boolean;
  envMappingIds: string[];
  workerProfileId: string;
  autoLaunch: boolean;
  timeout: string;
  /** The work source's numbers as typed; converted and checked on save. */
  sourceNumbers: SourceNumbers;
  autonomyMode: "follow_primary" | "fixed";
  autonomyLevel: string;
  autonomyApproval: TeamApprovalChoice;
}

function draftFrom(team?: AgentTeam): Draft {
  const definition = team?.definition;
  return {
    name: team?.name ?? "",
    description: team?.description ?? "",
    instructions: definition?.instructions ?? "",
    // Pipeline works with any harness; native subagents need an OpenCode primary agent.
    mode: definition?.mode ?? "pipeline",
    steps: definition?.steps?.length
      ? definition.steps.map((step) => ({ agentId: step.agentId, model: step.model ?? null }))
      : [{ agentId: "" }, { agentId: "" }],
    workflow: definition?.workflow ?? null,
    model: definition?.model ?? null,
    harness: definition?.harness ?? "",
    repository: definition?.repository ?? "",
    branch: definition?.branch ?? "",
    repositories: definition?.repositories ?? [],
    workSource: definition?.workSource ?? null,
    triggers: (definition?.triggers ?? []).filter(
      (trigger): trigger is TeamTrigger => trigger.type === "schedule",
    ),
    skills: definition?.skills ?? [],
    connectionIds: definition?.connectionIds ?? [],
    nativeSubagentConnections: definition?.nativeSubagentConnections ?? false,
    envMappingIds: definition?.envMappingIds ?? [],
    workerProfileId: definition?.workerProfileId ?? "",
    autoLaunch: definition?.autoLaunch ?? false,
    timeout: definition?.timeoutSeconds ? String(definition.timeoutSeconds) : "",
    sourceNumbers: sourceNumbersFrom(definition?.workSource),
    autonomyMode: autonomyDraft(definition?.autonomy).mode,
    autonomyLevel: autonomyDraft(definition?.autonomy).level,
    autonomyApproval: autonomyDraft(definition?.autonomy).approval,
  };
}

/** A model override with nothing in it is no override. */
function cleanModel(model: TeamModel | null | undefined): TeamModel | null {
  if (!model) return null;
  const provider = model.provider?.trim() || null;
  const name = model.model?.trim() || null;
  if (!provider && !name) return null;
  return { ...model, provider, model: name };
}

function draftNumbers(draft: Draft) {
  return parseTeamNumbers(draft.timeout, draft.sourceNumbers, Boolean(draft.workSource?.enabled));
}

function toInput(draft: Draft): TeamInput {
  const workflow = draft.workflow ? cleanWorkflow(draft.workflow) : null;
  const { timeoutSeconds, ...sourceNumbers } = draftNumbers(draft).values;
  return {
    // A workflow names its agents on its steps; the API derives the agent list from it.
    workflow: draft.mode === "workflow" ? workflow : workflow && !workflowIssues(workflow).length ? workflow : null,
    name: draft.name.trim(),
    description: draft.description,
    mode: draft.mode,
    instructions: draft.instructions,
    repository: draft.repository.trim() || null,
    branch: draft.branch.trim() || null,
    workSource: draft.workSource ? { ...draft.workSource, ...sourceNumbers } : null,
    triggers: draft.triggers,
    repositories: draft.repositories,
    workerProfileId: draft.workerProfileId || null,
    autoLaunch: draft.autoLaunch,
    skills: draft.skills,
    model: cleanModel(draft.model),
    harness: draft.harness || null,
    connectionIds: draft.connectionIds,
    nativeSubagentConnections: draft.mode === "native" ? draft.nativeSubagentConnections : false,
    envMappingIds: draft.envMappingIds,
    timeoutSeconds,
    autonomy: teamAutonomyInput(draft.autonomyMode, draft.autonomyLevel, draft.autonomyApproval) satisfies TeamAutonomy | null,
    steps:
      draft.mode === "workflow"
        ? []
        : draft.steps.map((step) => ({ agentId: step.agentId, model: cleanModel(step.model) })),
  };
}

interface Issue {
  section: SectionId;
  message: string;
}

/**
 * The sections this form has. Access control is left out when the license leaves nothing
 * to choose in it; the last section then says who can see the item (phones).
 */
const SectionOrderContext = createContext<{ order: SectionId[]; accessNote: boolean }>({
  order: SECTION_ORDER,
  accessNote: false,
});

function FormSection({
  id,
  active,
  go,
  description,
  keepMounted,
  children,
}: {
  id: SectionId;
  active: SectionId;
  go: (id: SectionId) => void;
  description: string;
  /** Hide instead of unmounting, for a section whose own state Save still reads. */
  keepMounted?: boolean;
  children: ReactNode;
}) {
  const { order, accessNote } = useContext(SectionOrderContext);
  return (
    <SectionCard
      id={id}
      active={active}
      title={SECTION_TITLES[id]}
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

/** Pick ids from a list with checkboxes; scrolls past a handful of options. */
function CheckList({
  options,
  value,
  onChange,
  empty,
}: {
  options: Array<{ id: string; title: string; description?: string }>;
  value: string[];
  onChange: (next: string[]) => void;
  empty: ReactNode;
}) {
  if (!options.length) return <p className="text-[13px] text-muted-foreground">{empty}</p>;
  return (
    <div className="grid max-h-60 gap-2 overflow-y-auto sm:grid-cols-2">
      {options.map((option) => (
        <CheckboxField
          key={option.id}
          title={option.title}
          description={option.description}
          checked={value.includes(option.id)}
          onChange={(event) =>
            onChange(event.target.checked ? [...value, option.id] : value.filter((id) => id !== option.id))
          }
        />
      ))}
    </div>
  );
}

/**
 * Team Studio: the same calm, one-section-at-a-time form as Agent Studio. The section
 * nav doubles as a summary of the team, problems are shown per section, and Save stays
 * in view. Every field of the team definition round-trips, including model overrides.
 */
export function TeamForm({
  team,
  initial,
  submitLabel,
  submitting,
  onSubmit,
  cancelHref,
  serverIssues = [],
}: {
  team?: AgentTeam;
  /** Prefill from the guided composer; still reviewed and saved normally. */
  initial?: { name?: string; description?: string; instructions?: string; mode?: "pipeline" | "native" | "workflow"; agentIds?: string[] };
  submitLabel: string;
  submitting?: boolean;
  onSubmit: ResourceSubmit<TeamInput>;
  cancelHref: string;
  /** What the API refused on the last save, placed in the section that shows it. */
  serverIssues?: Array<{ path: string; message: string }>;
}) {
  const agents = useAllAgents();
  const skills = useSkills();
  const connections = useConnections();
  const envMappings = useEnvMappings();
  const workerProfiles = useWorkerProfiles();
  const harnesses = useHarnesses();

  const [draft, setDraft] = useState<Draft>(() => {
    const base = draftFrom(team);
    if (!team && initial) {
      return {
        ...base,
        name: initial.name ?? base.name,
        description: initial.description ?? base.description,
        instructions: initial.instructions ?? base.instructions,
        mode: initial.mode ?? base.mode,
        steps: initial.agentIds?.length ? initial.agentIds.map((agentId) => ({ agentId })) : base.steps,
      };
    }
    return base;
  });
  const [accessDirty, setAccessDirty] = useState(false);
  useUnsavedChanges({ draft, accessDirty });
  const accessRef = useRef<ResourceAccessHandle>(null);
  // "Repository and work" is asked only of a team that works on code. Nothing is stored
  // for the answer: a team with a repository, branch or work source saved is one.
  const [codeWork, setCodeWork] = useState(() => teamWorksOnCode(draft));
  const hasCodeSettings = teamWorksOnCode(draft);
  const set = <K extends keyof Draft>(key: K, value: Draft[K]) => setDraft((current) => ({ ...current, [key]: value }));
  const patchWorkSource = (patch: Partial<WorkSource>) =>
    setDraft((current) => ({ ...current, workSource: current.workSource ? { ...current.workSource, ...patch } : null }));
  const setStep = (index: number, patch: Partial<TeamStepInput>) =>
    setDraft((current) => ({
      ...current,
      steps: current.steps.map((step, i) => (i === index ? { ...step, ...patch } : step)),
    }));
  const moveStep = (index: number, by: -1 | 1) =>
    setDraft((current) => {
      const steps = [...current.steps];
      const target = index + by;
      if (target < 0 || target >= steps.length) return current;
      [steps[index], steps[target]] = [steps[target], steps[index]];
      return { ...current, steps };
    });

  const agentOptions = (agents.data?.items ?? []).filter((agent) => agent.status !== "archived");
  // The editor gets archived agents too, so a step that still names one says "Archived agent".
  const workflowAgents = (agents.data?.items ?? []).map((agent) => ({ ...agent, archived: agent.status === "archived" }));
  const partial = partialAgents(agents.data);
  const agentsState: AgentListState = agents.isError
    ? "error"
    : agents.isPending
      ? "loading"
      : partial
        ? "partial"
        : "ready";
  const agentById = new Map((agents.data?.items ?? []).map((agent) => [agent.id, agent]));
  const primary = agentById.get(draft.steps[0]?.agentId ?? "");
  const isWorkflow = draft.mode === "workflow";
  const workflow = draft.workflow ?? { nodes: [], edges: [] };
  const workflowProblems = isWorkflow ? workflowIssues(workflow) : [];

  /** Choosing Workflow for the first time turns the agents chosen so far into a line of steps. */
  function chooseMode(mode: TeamMode) {
    setDraft((current) => {
      if (mode !== "workflow" || current.workflow?.nodes.length) return { ...current, mode };
      const chosenSteps = current.steps.filter((step) => step.agentId);
      return {
        ...current,
        mode,
        workflow: workflowFromSteps(
          chosenSteps.map((step) => ({ agentId: step.agentId, name: agentById.get(step.agentId)?.name })),
        ),
      };
    });
  }

  // ------------------------------------------------------------------ validation
  const issues: Issue[] = [];
  if (!draft.name.trim()) issues.push({ section: "goal", message: "Enter a name." });
  if (isWorkflow) {
    // Two steps can have the same problem ("Every step needs a name."): list it once.
    for (const message of new Set(workflowProblems.map((problem) => problem.message)))
      issues.push({ section: "agents", message });
  } else {
    if (!draft.steps.length) issues.push({ section: "agents", message: "Add at least one agent." });
    if (draft.steps.some((step) => !step.agentId))
      issues.push({ section: "agents", message: "Choose an agent for every position." });
    const chosen = draft.steps.map((step) => step.agentId).filter(Boolean);
    if (new Set(chosen).size !== chosen.length)
      issues.push({ section: "agents", message: "Each agent can appear only once." });
  }
  // Agents no longer carry a harness: the team's harness decides, then a primary agent's legacy one.
  const nativeHarness = draft.harness || primary?.harness || "opencode";
  if (draft.mode === "native" && primary && nativeHarness !== "opencode")
    issues.push({ section: "agents", message: "One lead with helpers (native subagents) runs on OpenCode only. Choose OpenCode as the team's harness, or let the agents work one after another." });
  if (draft.workSource?.enabled && !draft.workSource.connectionId)
    issues.push({ section: "repository", message: "Choose the connection the work source polls." });
  const resultProblem = draft.workSource?.enabled ? resultCheckProblem(draft.workSource.completionPolicy) : null;
  if (resultProblem) issues.push({ section: "repository", message: resultProblem });
  if (
    draft.workSource?.enabled &&
    [draft.workSource.claimLabel, draft.workSource.doneLabel, draft.workSource.failedLabel].some(
      (label) => label !== undefined && !label.trim(),
    )
  )
    issues.push({ section: "repository", message: "Enter a name for each of the three labels ORBIT sets." });
  if (draft.workSource?.enabled && draft.workSource.provider === "gitlab" && draft.workSource.boardId != null)
    issues.push({ section: "repository", message: "Remove the board from the work source. Issues are selected with labels." });
  const numberErrors = draftNumbers(draft).errors;
  for (const [field, label] of [
    ["maxItems", "Max items"],
    ["maxAttempts", "Max attempts"],
    ["pollSeconds", "Poll every"],
  ] as const) {
    const error = numberErrors[field];
    if (error) issues.push({ section: "repository", message: `${label}: ${error}` });
  }
  if (numberErrors.timeout) issues.push({ section: "worker", message: `Timeout: ${numberErrors.timeout}` });
  const [showIssues, setShowIssues] = useState(false);
  const [revealProblem, setRevealProblem] = useState(0);
  // What the API refused stays listed until the draft changes or the next save.
  const [refused, setRefused] = useState<Issue[]>([]);
  useEffect(() => {
    if (!serverIssues.length) return;
    const placed = serverIssues.map((issue) => ({ section: teamSectionOfPath(issue.path), message: issue.message }));
    setRefused(placed);
    setShowIssues(true);
    go(placed[0].section);
    // Keyed on the server answer alone: only a new one re-opens a section.
  }, [serverIssues]);
  useEffect(() => setRefused([]), [draft]);
  const shownIssues = [...issues, ...refused];
  const issueCount = (id: SectionId) => (showIssues ? shownIssues.filter((issue) => issue.section === id).length : 0);
  // A box's own error shows after a save attempt, like the section's list.
  const numberError = (field: keyof typeof numberErrors) => (showIssues ? numberErrors[field] : undefined);
  const setSourceNumber = (field: keyof SourceNumbers, value: string) =>
    setDraft((current) => ({ ...current, sourceNumbers: { ...current.sourceNumbers, [field]: value } }));
  // Ready labels keep what is typed (commas, spaces) while the box has focus.
  const [labelsText, setLabelsText] = useState<string | null>(null);

  // ------------------------------------------------------------------ sections
  // One section on screen at a time; the URL hash remembers which.
  const [active, setActive] = useState<SectionId>("goal");
  const [focusRequest, setFocusRequest] = useState(0);
  // Team and private access are licensed. Without the license the section would hold one
  // sentence, so it is not a step; one line by the save button says who can see the team.
  const access = useAccessControlAvailable();
  const accessNote = !access.loading && !access.available;
  const order = withoutAccessStep(SECTION_ORDER, "access-control", access.available).filter(
    (id) => id !== "repository" || codeWork,
  );
  useEffect(() => {
    if (accessNote && active === "access-control") setActive(SECTION_ORDER[0]);
  }, [accessNote, active]);
  useEffect(() => {
    if (!codeWork && active === "repository") setActive(SECTION_ORDER[0]);
  }, [codeWork, active]);
  useEffect(() => {
    const sync = () => {
      const fromHash = sectionFromHash(window.location.hash.replace(/^#/, ""));
      // A link to the section, old or new, shows it whatever the answer was.
      if (fromHash === "repository") setCodeWork(true);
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
    node?.querySelector<HTMLElement>("input:not([type=hidden]):not(:disabled), textarea, select")?.focus({ preventScroll: true });
  }, [focusRequest, active]);
  function go(id: SectionId) {
    // A problem in the section, or anything else that leads there, brings the section back.
    if (id === "repository") setCodeWork(true);
    setActive(id);
    setFocusRequest((count) => count + 1);
    window.history.replaceState(null, "", `#${id}`);
  }

  async function submit() {
    if (issues.length) {
      setShowIssues(true);
      go(issues[0].section);
      if (issues[0].section === "agents") setRevealProblem((count) => count + 1);
      return;
    }
    // Access is stored separately; the parent commits it after the team itself is saved.
    const access = accessForSubmit(accessRef.current);
    if (!access) return;
    await onSubmit(toInput(draft), ...access);
  }

  // ------------------------------------------------------------------ summaries
  const filledSteps = draft.steps.filter((step) => step.agentId);
  const source = draft.workSource;
  const profile = (workerProfiles.data ?? []).find((item) => item.id === draft.workerProfileId);
  const summary: Record<SectionId, { value: string; missing?: boolean }> = {
    goal: { value: draft.name.trim() || "Name not set", missing: !draft.name.trim() },
    agents: isWorkflow
      ? {
          value: workflow.nodes.length ? `Workflow · ${plural(workflow.nodes.length, "step")}` : "No steps yet",
          missing: !workflow.nodes.length,
        }
      : {
          value: filledSteps.length
            ? `${TEAM_MODE_WORDS[draft.mode].title} · ${plural(filledSteps.length, "agent")}`
            : "No agents chosen",
          missing: !filledSteps.length,
        },
    repository: {
      value: source?.enabled
        ? `Picks up ${source.provider === "gitlab" ? "GitLab" : "GitHub"} issues`
        : draft.repositories.length
          ? plural(draft.repositories.length, "repository", "repositories")
          : draft.repository.trim() || "Chosen per run",
    },
    skills: { value: draft.skills.length ? plural(draft.skills.length, "skill") : "None" },
    connections: {
      value:
        draft.connectionIds.length ||
        draft.envMappingIds.length ||
        (draft.mode === "native" && draft.nativeSubagentConnections)
          ? [
              draft.connectionIds.length ? plural(draft.connectionIds.length, "connection") : null,
              draft.envMappingIds.length ? plural(draft.envMappingIds.length, "mapping") : null,
              draft.mode === "native" && draft.nativeSubagentConnections
                ? "helper connectors on"
                : null,
            ]
              .filter(Boolean)
              .join(" · ")
          : "None",
    },
    worker: {
      value: profile
        ? `${profile.name}${draft.autoLaunch ? ", starts automatically" : ""}`
        : draft.timeout
          ? `Timeout ${draft.timeout} s`
          : "Defaults",
    },
    triggers: {
      value: draft.triggers.length
        ? `${plural(draft.triggers.length, "schedule")}`
        : "Manual only",
    },
    "access-control": { value: team ? "Who can see and use it" : "Saved with the team" },
  };

  const navSections: NavSection<SectionId>[] = order.map((id) => ({
    id,
    title: SECTION_TITLES[id],
    value: summary[id].value,
    missing: summary[id].missing,
    problems: issueCount(id),
  }));
  const sectionNav = (
    <SectionRail label="Team sections" sections={navSections} active={active} onGo={go} wrapValues />
  );

  const sectionIssues = (id: SectionId) =>
    showIssues && shownIssues.some((issue) => issue.section === id) ? (
      <Callout tone="danger" title="Fix before saving">
        <ul className="list-disc space-y-0.5 pl-4">
          {shownIssues
            .filter((issue) => issue.section === id)
            .map((issue) => (
              <li key={issue.message}>{issue.message}</li>
            ))}
        </ul>
      </Callout>
    ) : null;

  const harnessOptions = (harnesses.data ?? []).filter(
    (item) => item.enabled && item.implementationStatus === "available",
  );

  return (
    <SectionOrderContext.Provider value={{ order, accessNote }}>
    <div className="pb-24 lg:pb-0">
      {/* Phones and tablets: the sections as a scrollable row of steps. */}
      <SectionPills label="Team sections" sections={navSections} active={active} onGo={go} className="mb-4" />

      <div className="grid gap-6 lg:grid-cols-[15rem_minmax(0,1fr)] lg:items-start">
        <aside className="hidden lg:sticky lg:top-6 lg:block">
          {sectionNav}
          <div className="mt-4 space-y-2 border-t pt-4">
            {showIssues && shownIssues.length ? (
              <p className="text-[13px] text-destructive" role="status">
                {shownIssues.length} {shownIssues.length === 1 ? "issue needs" : "issues need"} fixing.
              </p>
            ) : null}
            <Button onClick={() => void submit()} loading={submitting} size="lg" className="w-full">
              {submitLabel}
            </Button>
            <Button asChild variant="ghost" className="w-full">
              <Link href={cancelHref}>Cancel</Link>
            </Button>
            {accessNote ? <OrganizationVisibilityNote /> : null}
          </div>
        </aside>

        {/* The workflow canvas needs the room a form column does not. */}
        <div className={cn("min-w-0 space-y-5", isWorkflow && active === "agents" ? "max-w-6xl" : "max-w-3xl")}>
          <FormSection id="goal" active={active} go={go} description="What the team is called and what it works toward.">
            {sectionIssues("goal")}
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="Name" htmlFor="team-name" hint="For example: Support summary team">
                <Input
                  id="team-name"
                  value={draft.name}
                  onChange={(event) => set("name", event.target.value)}
                />
              </Field>
              <Field label="Description" htmlFor="team-description" optional hint="A sentence on what this team is for.">
                <Input
                  id="team-description"
                  value={draft.description}
                  onChange={(event) => set("description", event.target.value)}
                />
              </Field>
            </div>
            <Field
              label="Goal"
              htmlFor="team-goal"
              hint={`Given to the first agent as its task, and repeated to every later agent along with the result so far. A run can replace it. For example: ${GOAL_EXAMPLE}`}
            >
              <Textarea
                id="team-goal"
                className="min-h-32"
                value={draft.instructions}
                onChange={(event) => set("instructions", event.target.value)}
              />
            </Field>
            <div className="space-y-2">
              <div>
                <p className="text-sm font-medium" id="team-code-work">
                  Does this team work on code?
                </p>
                <p className="text-[13px] text-muted-foreground">
                  A team that works on code gets a repository to check out, and can pick up issues by itself.
                </p>
              </div>
              <div role="radiogroup" aria-labelledby="team-code-work" className="choice-grid">
                <ChoiceCard
                  roving
                  selected={!codeWork}
                  onSelect={() => setCodeWork(false)}
                  title="No"
                  description="It works with the task and what its connections give it."
                />
                <ChoiceCard
                  roving
                  selected={codeWork}
                  onSelect={() => setCodeWork(true)}
                  title="Yes"
                  description="Adds the section Repository and work."
                />
              </div>
              {!codeWork && hasCodeSettings ? (
                <Callout tone="warning" title="This team still has a repository or work source saved">
                  Choosing No only hides the section. What is saved there stays in use. Choose Yes to see or
                  remove it.
                </Callout>
              ) : null}
            </div>
          </FormSection>

          <FormSection
            id="agents"
            active={active}
            go={go}
            description={
              isWorkflow
                ? "Who is on the team and how they work together. Each step runs one agent; the lines decide what happens next."
                : "Who is on the team and how they work together. The first agent leads; each agent's own instructions define its role."
            }
          >
            {sectionIssues("agents")}
            <div role="radiogroup" aria-label="How the team runs" className="choice-grid choice-grid-3">
              {(["native", "pipeline", "workflow"] as const).map((mode) => (
                <ChoiceCard
                  key={mode}
                  selected={draft.mode === mode}
                  onSelect={() => chooseMode(mode)}
                  title={TEAM_MODE_WORDS[mode].title}
                  description={
                    <>
                      {TEAM_MODE_WORDS[mode].description}
                      <span className="mt-1 block text-xs">Technical name: {TEAM_MODE_WORDS[mode].technical}</span>
                    </>
                  }
                />
              ))}
            </div>
            {agents.isLoadingError ? <LoadError title="Agents could not be loaded" query={agents} /> : null}
            {partial ? <p className="text-[13px] text-muted-foreground">{partial}</p> : null}

            {isWorkflow ? (
              <WorkflowEditor
                value={workflow}
                onChange={(next) => set("workflow", next)}
                agents={workflowAgents}
                agentsState={agentsState}
                issues={workflowProblems}
                revealProblem={revealProblem}
              />
            ) : null}

            <div className="space-y-2" hidden={isWorkflow}>
              <div className="flex items-center justify-between gap-2">
                <p className="text-sm font-medium">{draft.mode === "native" ? "Lead agent first, then its helpers" : "Agents in order"}</p>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() => set("steps", [...draft.steps, { agentId: "" }])}
                >
                  <Plus /> Add agent
                </Button>
              </div>
              <ol className="divide-y rounded-lg border">
                {draft.steps.map((step, index) => {
                  const chosenAgent = agentById.get(step.agentId);
                  const model = modelLabel(step.model);
                  return (
                    <li key={index} className="grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-3 gap-y-1 p-3 sm:grid-cols-[auto_minmax(0,1fr)_auto]">
                      <StepNumber n={index + 1} className="mt-1.5" />
                      <div className="min-w-0 space-y-1.5">
                        <Select
                          aria-label={`Agent ${index + 1}`}
                          value={step.agentId}
                          onChange={(event) => setStep(index, { agentId: event.target.value })}
                        >
                          <option value="">Choose an agent…</option>
                          {agentOptions.map((agent) => (
                            <option key={agent.id} value={agent.id}>
                              {agent.name}
                              {agent.harness ? ` (${brandName(agent.harness)})` : ""}
                            </option>
                          ))}
                          {step.agentId && (!chosenAgent || chosenAgent.status === "archived") ? (
                            <option value={step.agentId}>
                              {agentLabel(step.agentId, workflowAgents, agentsState)}
                            </option>
                          ) : null}
                        </Select>
                        <p className="text-xs text-muted-foreground">
                          {index === 0
                            ? "Primary agent: receives the goal or the run's task"
                            : draft.mode === "native"
                              ? "Subagent the primary agent can call"
                              : `Runs after agent ${index} and receives its output`}
                          {model ? <span className="font-mono"> · model {model}</span> : null}
                        </p>
                      </div>
                      <div className="col-start-2 -ml-2 flex items-center sm:col-start-auto sm:ml-0">
                        <Button
                          type="button"
                          size="icon-sm"
                          variant="ghost"
                          aria-label={`Move agent ${index + 1} up`}
                          disabled={index === 0}
                          onClick={() => moveStep(index, -1)}
                        >
                          <ArrowUp />
                        </Button>
                        <Button
                          type="button"
                          size="icon-sm"
                          variant="ghost"
                          aria-label={`Move agent ${index + 1} down`}
                          disabled={index === draft.steps.length - 1}
                          onClick={() => moveStep(index, 1)}
                        >
                          <ArrowDown />
                        </Button>
                        <Button
                          type="button"
                          size="icon-sm"
                          variant="ghost"
                          aria-label={`Remove agent ${index + 1}`}
                          disabled={draft.steps.length <= 1}
                          onClick={() => set("steps", draft.steps.filter((_, i) => i !== index))}
                        >
                          <X />
                        </Button>
                      </div>
                    </li>
                  );
                })}
              </ol>
            </div>

            <Disclosure
              title="Model overrides"
              summary={
                modelLabel(draft.model) || draft.steps.some((step) => modelLabel(step.model))
                  ? [
                      modelLabel(draft.model) ? `Team: ${modelLabel(draft.model)}` : null,
                      draft.steps.filter((step) => modelLabel(step.model)).length
                        ? `${plural(draft.steps.filter((step) => modelLabel(step.model)).length, "agent")} overridden`
                        : null,
                    ]
                      .filter(Boolean)
                      .join(" · ")
                  : "Each agent uses its own model"
              }
              defaultOpen={Boolean(modelLabel(draft.model) || draft.steps.some((step) => modelLabel(step.model)))}
            >
              <p className="text-[13px] text-muted-foreground">
                Optional. A team model replaces every agent&apos;s model for this team; a{" "}
                {isWorkflow ? "model set on a step" : "per-agent model"} wins over both. Use provider and model names
                as they appear under Model providers.
              </p>
              <div className="grid gap-3 sm:grid-cols-2">
                <Field label="Team provider" htmlFor="team-model-provider" optional>
                  <Input
                    id="team-model-provider"
                    className="font-mono"
                    value={draft.model?.provider ?? ""}
                    onChange={(event) => set("model", { ...draft.model, provider: event.target.value })}
                    placeholder="e.g. openai"
                  />
                </Field>
                <Field label="Team model" htmlFor="team-model-name" optional>
                  <Input
                    id="team-model-name"
                    className="font-mono"
                    value={draft.model?.model ?? ""}
                    onChange={(event) => set("model", { ...draft.model, model: event.target.value })}
                    placeholder="e.g. gpt-5"
                  />
                </Field>
              </div>
              {!isWorkflow && draft.steps.some((step) => step.agentId) ? (
                <ul className="space-y-2">
                  {draft.steps.map((step, index) =>
                    step.agentId ? (
                      <li key={`model-${index}`} className="grid gap-2 sm:grid-cols-[minmax(0,10rem)_minmax(0,1fr)_minmax(0,1fr)] sm:items-center">
                        <span className="truncate text-[13px] font-medium">
                          {index + 1}. {agentById.get(step.agentId)?.name ?? "Agent"}
                        </span>
                        <Input
                          aria-label={`Provider for agent ${index + 1}`}
                          className="font-mono"
                          value={step.model?.provider ?? ""}
                          onChange={(event) => setStep(index, { model: { ...step.model, provider: event.target.value } })}
                          placeholder="e.g. openai"
                        />
                        <Input
                          aria-label={`Model for agent ${index + 1}`}
                          className="font-mono"
                          value={step.model?.model ?? ""}
                          onChange={(event) => setStep(index, { model: { ...step.model, model: event.target.value } })}
                          placeholder="e.g. gpt-5"
                        />
                      </li>
                    ) : null,
                  )}
                </ul>
              ) : null}
            </Disclosure>
          </FormSection>

          <FormSection
            id="repository"
            active={active}
            go={go}
            description="Where the team works and where its work comes from. A run can choose another repository."
          >
            {sectionIssues("repository")}
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="Repository" htmlFor="team-repo" optional hint="The checkout for every run, unless the run names another.">
                <Input
                  id="team-repo"
                  className="font-mono"
                  value={draft.repository}
                  onChange={(event) => set("repository", event.target.value)}
                  placeholder="e.g. owner/repo"
                />
              </Field>
              <Field label="Base branch" htmlFor="team-branch" optional>
                <Input
                  id="team-branch"
                  className="font-mono"
                  value={draft.branch}
                  onChange={(event) => set("branch", event.target.value)}
                  placeholder="e.g. main"
                />
              </Field>
            </div>

            <Disclosure
              title="More than one repository"
              summary={
                draft.repositories.length
                  ? `${draft.repositories.length} ${draft.repositories.length === 1 ? "repository" : "repositories"} in the workspace`
                  : "Uses the repository above"
              }
              defaultOpen={draft.repositories.length > 0}
            >
              <p className="text-[13px] text-muted-foreground">
                Check out several repositories side by side. The primary one is the working directory.
              </p>
              {draft.repositories.map((item, index) => (
                <div
                  key={index}
                  className="grid gap-2 rounded-lg border p-2.5 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto_auto] sm:items-center"
                >
                  <Input
                    aria-label={`Repository ${index + 1}`}
                    className="font-mono"
                    value={item.repository}
                    onChange={(event) =>
                      set(
                        "repositories",
                        draft.repositories.map((entry, i) => (i === index ? { ...entry, repository: event.target.value } : entry)),
                      )
                    }
                    placeholder="e.g. owner/repo"
                  />
                  <Input
                    aria-label={`Workspace path for repository ${index + 1}`}
                    className="font-mono"
                    value={item.path ?? ""}
                    onChange={(event) =>
                      set(
                        "repositories",
                        draft.repositories.map((entry, i) => (i === index ? { ...entry, path: event.target.value } : entry)),
                      )
                    }
                    placeholder="e.g. lib"
                  />
                  <label className="flex min-h-9 items-center gap-2 text-sm">
                    <Checkbox
                      checked={Boolean(item.primary)}
                      onChange={(event) =>
                        set(
                          "repositories",
                          draft.repositories.map((entry, i) => (i === index ? { ...entry, primary: event.target.checked } : entry)),
                        )
                      }
                    />
                    Primary
                  </label>
                  <Button
                    type="button"
                    size="icon-sm"
                    variant="ghost"
                    aria-label={`Remove repository ${index + 1}`}
                    onClick={() => set("repositories", draft.repositories.filter((_, i) => i !== index))}
                  >
                    <X />
                  </Button>
                </div>
              ))}
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() =>
                  set("repositories", [
                    ...draft.repositories,
                    { repository: "", path: "", primary: draft.repositories.length === 0, connectionId: null },
                  ])
                }
              >
                <Plus /> Add repository
              </Button>
            </Disclosure>

            <Disclosure
              title="Work source"
              summary={source?.enabled ? `Picks up ${source.provider === "gitlab" ? "GitLab" : "GitHub"} issues automatically` : "Off"}
              defaultOpen={Boolean(source?.enabled)}
            >
              <CheckboxField
                title="Pick up issues automatically"
                description="Polls the connection, claims matching issues and adds them to the team's queue."
                checked={Boolean(source?.enabled)}
                onChange={(event) =>
                  set("workSource", {
                    ...source,
                    provider: source?.provider ?? "github",
                    enabled: event.target.checked,
                    connectionId: source?.connectionId ?? null,
                    labels: source?.labels ?? ["agent-ready"],
                    claimLabel: source?.claimLabel ?? "agent-in-progress",
                    doneLabel: source?.doneLabel ?? "agent-done",
                    failedLabel: source?.failedLabel ?? "agent-failed",
                    maxItems: source?.maxItems ?? 5,
                    maxAttempts: source?.maxAttempts ?? 1,
                    pollSeconds: source?.pollSeconds ?? 60,
                    autoRun: source?.autoRun ?? false,
                    repository: source?.repository,
                    project: source?.project,
                    groupId: source?.groupId,
                    boardId: source?.boardId,
                  })
                }
              />
              {source?.enabled ? (
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field label="Provider" htmlFor="ws-provider">
                    <Select
                      id="ws-provider"
                      value={source.provider}
                      onChange={(event) => patchWorkSource({ provider: event.target.value as WorkSource["provider"], connectionId: null })}
                    >
                      <option value="github">GitHub</option>
                      <option value="gitlab">GitLab</option>
                    </Select>
                  </Field>
                  <Field label="Connection" htmlFor="ws-connection">
                    <Select
                      id="ws-connection"
                      value={source.connectionId ?? ""}
                      onChange={(event) => patchWorkSource({ connectionId: event.target.value || null })}
                    >
                      <option value="">Choose a connection…</option>
                      {source.connectionId &&
                      connections.isSuccess &&
                      !connections.data.some((connection) => connection.id === source.connectionId) ? (
                        <option value={source.connectionId}>{UNSEEN_CONNECTION}</option>
                      ) : null}
                      {(connections.data ?? [])
                        .filter((connection) => connection.connectorSlug === source.provider)
                        .map((connection) => (
                          <option key={connection.id} value={connection.id}>
                            {connection.name}
                          </option>
                        ))}
                    </Select>
                  </Field>
                  {source.provider === "gitlab" && source.boardId != null ? (
                    <Callout
                      tone="warning"
                      title={`Board ${source.boardId} is not used`}
                      className="sm:col-span-2"
                      action={
                        <Button variant="outline" size="sm" onClick={() => patchWorkSource({ boardId: null })}>
                          Remove board
                        </Button>
                      }
                    >
                      ORBIT cannot narrow the issue list to a board, so this source is not polled. Remove
                      the board and select issues with labels.
                    </Callout>
                  ) : null}
                  {source.provider === "github" ? (
                    <Field label="Repository" htmlFor="ws-repo">
                      <Input
                        id="ws-repo"
                        className="font-mono"
                        value={source.repository ?? ""}
                        onChange={(event) => patchWorkSource({ repository: event.target.value })}
                        placeholder="e.g. owner/repo"
                      />
                    </Field>
                  ) : (
                    <>
                      <Field label="Project" htmlFor="ws-project">
                        <Input
                          id="ws-project"
                          className="font-mono"
                          value={source.project ?? ""}
                          onChange={(event) => patchWorkSource({ project: event.target.value })}
                          placeholder="e.g. group/project"
                        />
                      </Field>
                      <Field label="Group" htmlFor="ws-group" optional hint="Use instead of a project.">
                        <Input
                          id="ws-group"
                          className="font-mono"
                          value={source.groupId ?? ""}
                          onChange={(event) => patchWorkSource({ groupId: event.target.value })}
                          placeholder="e.g. group"
                        />
                      </Field>
                    </>
                  )}
                  <Field
                    label="Ready labels"
                    htmlFor="ws-labels"
                    hint="Comma-separated. An issue needs every label listed here to be picked up."
                    className="sm:col-span-2"
                  >
                    <Input
                      id="ws-labels"
                      value={labelsText ?? (source.labels ?? []).join(", ")}
                      onChange={(event) => {
                        setLabelsText(event.target.value);
                        patchWorkSource({ labels: parseLabels(event.target.value) });
                      }}
                      onBlur={() => setLabelsText(null)}
                      placeholder="e.g. agent-ready"
                    />
                  </Field>
                  <div className="grid gap-4 sm:col-span-2 sm:grid-cols-3">
                    {(
                      [
                        ["claimLabel", "Working label", "agent-in-progress"],
                        ["doneLabel", "Done label", "agent-done"],
                        ["failedLabel", "Failed label", "agent-failed"],
                      ] as const
                    ).map(([field, label, usual]) => (
                      <Field key={field} label={label} htmlFor={`ws-${field}`}>
                        <Input
                          id={`ws-${field}`}
                          value={source[field] ?? ""}
                          placeholder={usual}
                          onChange={(event) => patchWorkSource({ [field]: event.target.value })}
                          onBlur={(event) => patchWorkSource({ [field]: event.target.value.trim() || usual })}
                        />
                      </Field>
                    ))}
                    <p className="text-[13px] text-muted-foreground sm:col-span-3">
                      ORBIT puts these labels on the issue itself, so they must differ from the ready labels.
                    </p>
                  </div>
                  <div className="grid gap-4 sm:col-span-2 sm:grid-cols-3">
                    <Field label="Max items" htmlFor="ws-max-items" error={numberError("maxItems")}>
                      <Input
                        id="ws-max-items"
                        type="number"
                        inputMode="numeric"
                        min={TEAM_LIMITS.maxItems.min}
                        max={TEAM_LIMITS.maxItems.max}
                        value={draft.sourceNumbers.maxItems}
                        onChange={(event) => setSourceNumber("maxItems", event.target.value)}
                      />
                    </Field>
                    <Field label="Max attempts" htmlFor="ws-max-attempts" error={numberError("maxAttempts")}>
                      <Input
                        id="ws-max-attempts"
                        type="number"
                        inputMode="numeric"
                        min={TEAM_LIMITS.maxAttempts.min}
                        max={TEAM_LIMITS.maxAttempts.max}
                        value={draft.sourceNumbers.maxAttempts}
                        onChange={(event) => setSourceNumber("maxAttempts", event.target.value)}
                      />
                    </Field>
                    <Field label="Poll every (seconds)" htmlFor="ws-poll" error={numberError("pollSeconds")}>
                      <Input
                        id="ws-poll"
                        type="number"
                        inputMode="numeric"
                        min={TEAM_LIMITS.pollSeconds.min}
                        value={draft.sourceNumbers.pollSeconds}
                        onChange={(event) => setSourceNumber("pollSeconds", event.target.value)}
                      />
                    </Field>
                  </div>
                  <CheckboxField
                    className="sm:col-span-2"
                    title="Start runs automatically"
                    description="Run pending queue items as soon as they are found."
                    checked={Boolean(source.autoRun)}
                    onChange={(event) => patchWorkSource({ autoRun: event.target.checked })}
                  />
                  <Field
                    className="sm:col-span-2"
                    label="Result check"
                    htmlFor="ws-result-check"
                    hint="What ORBIT reads on the code host when a run ends, before it calls the work done. Without a check, the team page shows Not verified."
                  >
                    <Select
                      id="ws-result-check"
                      value={resultCheckOf(source.completionPolicy)}
                      onChange={(event) =>
                        patchWorkSource({
                          completionPolicy: resultCheckPolicy(event.target.value as ResultCheck, source.completionPolicy),
                        })
                      }
                    >
                      <option value="none">No check</option>
                      <option value="read_only">The run changed nothing (read-only work)</option>
                      <option value="tested">A pull or merge request with passing tests</option>
                    </Select>
                  </Field>
                  {source.completionPolicy?.goal.kind === "tested_pull_request"
                    ? ((goal) => {
                        const patchGoal = (patch: Partial<typeof goal>) =>
                          patchWorkSource({ completionPolicy: { version: "v1", goal: { ...goal, ...patch } } });
                        return (
                          <>
                            <Field label="Target branch" htmlFor="ws-base-branch" hint="The branch the request must target.">
                              <Input
                                id="ws-base-branch"
                                className="font-mono"
                                value={goal.baseBranch}
                                onChange={(event) => patchGoal({ baseBranch: event.target.value })}
                              />
                            </Field>
                            <Field
                              label="Branch prefix"
                              htmlFor="ws-head-prefix"
                              hint="The agent's branch must start with this, for example orbit/."
                            >
                              <Input
                                id="ws-head-prefix"
                                className="font-mono"
                                value={goal.headPrefix}
                                onChange={(event) => patchGoal({ headPrefix: event.target.value })}
                              />
                            </Field>
                            <fieldset className="space-y-2 sm:col-span-2">
                              <legend className="text-sm font-medium">Tests that must pass</legend>
                              <p className="text-[13px] text-muted-foreground">
                                The worker runs them on the committed change, without network access. Its image
                                needs the tool and the project&apos;s test dependencies. These are not the code
                                host&apos;s CI checks.
                              </p>
                              {RESULT_CHECK_TESTS.map((check) => (
                                <CheckboxField
                                  key={check.id}
                                  title={<span className="font-mono text-[13px]">{check.label}</span>}
                                  checked={goal.requiredChecks.includes(check.id)}
                                  onChange={(event) =>
                                    patchGoal({
                                      requiredChecks: event.target.checked
                                        ? [...goal.requiredChecks, check.id]
                                        : goal.requiredChecks.filter((id) => id !== check.id),
                                    })
                                  }
                                />
                              ))}
                            </fieldset>
                          </>
                        );
                      })(source.completionPolicy.goal)
                    : null}
                </div>
              ) : null}
            </Disclosure>
          </FormSection>

          <FormSection
            id="triggers"
            active={active}
            go={go}
            description="When this team runs by itself. Scheduled runs start a normal team run."
          >
            {sectionIssues("triggers")}
            {draft.triggers.length === 0 ? (
              <p className="text-[13px] text-muted-foreground">
                No schedules. The team only runs when someone starts it.
              </p>
            ) : null}
            {draft.triggers.map((trigger, index) => (
              <div key={index} className="space-y-3 rounded-lg border p-3">
                <div className="flex items-center justify-between gap-2">
                  <Badge variant="secondary">Schedule</Badge>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Remove schedule ${index + 1}`}
                    onClick={() =>
                      set("triggers", draft.triggers.filter((_, item) => item !== index))
                    }
                  >
                    <Trash2 />
                  </Button>
                </div>
                <ScheduleEditor
                  id={`team-trigger-${index}`}
                  value={{ cron: trigger.cron, timezone: trigger.timezone }}
                  onChange={(next) =>
                    set(
                      "triggers",
                      draft.triggers.map((item, position) =>
                        position === index
                          ? { ...item, cron: next.cron, timezone: next.timezone || undefined }
                          : item,
                      ),
                    )
                  }
                />
                <Field
                  label="Task"
                  optional
                  htmlFor={`team-trigger-task-${index}`}
                  hint="What the team is asked to do each time this schedule fires. Leave empty for the team goal."
                >
                  <Textarea
                    id={`team-trigger-task-${index}`}
                    className="min-h-[72px]"
                    value={trigger.task ?? ""}
                    onChange={(event) =>
                      set(
                        "triggers",
                        draft.triggers.map((item, position) =>
                          position === index
                            ? { ...item, task: event.target.value || undefined }
                            : item,
                        ),
                      )
                    }
                    placeholder="e.g. Write this week's summary and say what needs attention."
                  />
                </Field>
              </div>
            ))}
            <div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() =>
                  set("triggers", [
                    ...draft.triggers,
                    { type: "schedule", cron: "0 9 * * 1-5", timezone: browserTimeZone() },
                  ])
                }
              >
                <Plus /> Schedule
              </Button>
            </div>
          </FormSection>

          <FormSection id="skills" active={active} go={go} description="Skills every agent in the team can use, on top of its own.">
            {sectionIssues("skills")}
            <LoadedChoices what="skills" query={skills}>
              <SkillPicker
                skills={skills.data ?? []}
                value={draft.skills}
                onChange={(next) => set("skills", next)}
                empty={
                  <>
                    No skills yet.{" "}
                    <Link href="/skills" className="text-primary hover:underline">
                      Create one
                    </Link>{" "}
                    to share it here.
                  </>
                }
              />
            </LoadedChoices>
          </FormSection>

          <FormSection
            id="connections"
            active={active}
            go={go}
            description="Connections and worker variables the team's runs get, in addition to each agent's own."
          >
            {sectionIssues("connections")}
            <div className="space-y-2">
              <p className="text-sm font-medium">Connections</p>
              <LoadedChoices what="connections" query={connections}>
                <CheckList
                  options={(connections.data ?? []).map((connection) => ({
                    id: connection.id,
                    title: connection.name,
                    description: brandName(connection.connectorSlug),
                  }))}
                  value={draft.connectionIds}
                  onChange={(next) => set("connectionIds", next)}
                  empty={
                    <>
                      No connections yet.{" "}
                      <Link href="/connections" className="text-primary hover:underline">
                        Add one
                      </Link>
                      .
                    </>
                  }
                />
              </LoadedChoices>
            </div>
            {draft.mode === "native" ? (
              <div className="space-y-2">
                <CheckboxField
                  title="Give helper agents their own connectors"
                  description="Each helper uses the connections bound on its own agent, with tools named by alias (for example kubernetes_prod_pods_list). Bind shared connections on the agents with unique aliases; team connections above stay shared by every helper. When this is off, a team with a helper that binds connectors is refused."
                  checked={draft.nativeSubagentConnections}
                  onChange={(event) => set("nativeSubagentConnections", event.target.checked)}
                />
                {draft.nativeSubagentConnections ? (
                  <Callout tone="warning" title="Do not rely on this to keep a helper away from a connection">
                    It was not verified with the OpenCode version in the worker images. Any agent in the team may be
                    able to use every connection bound in it. Put agents that must stay apart in a team that
                    runs as “{TEAM_MODE_WORDS.pipeline.title}”.{" "}
                    <DocLink doc="guide/agent-teams#helper-connectors-in-a-native-team" />
                  </Callout>
                ) : null}
              </div>
            ) : null}
            <div className="space-y-2">
              <p className="text-sm font-medium">Worker variables</p>
              <LoadedChoices what="variable sets" query={envMappings}>
                <CheckList
                  options={(envMappings.data ?? []).map((mapping) => ({ id: mapping.id, title: mapping.name }))}
                  value={draft.envMappingIds}
                  onChange={(next) => set("envMappingIds", next)}
                  empty={
                    <>
                      No variable sets yet.{" "}
                      <Link href="/environments" className="text-primary hover:underline">
                        Add one
                      </Link>
                      .
                    </>
                  }
                />
              </LoadedChoices>
            </div>
          </FormSection>

          <FormSection id="worker" active={active} go={go} description="Where the team's runs execute and how long they may take.">
            {sectionIssues("worker")}
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="Worker setup" htmlFor="team-worker" optional>
                <Select id="team-worker" value={draft.workerProfileId} onChange={(event) => set("workerProfileId", event.target.value)}>
                  <option value="">Any matching worker</option>
                  {(workerProfiles.data ?? [])
                    .filter((item) => item.enabled || item.id === draft.workerProfileId)
                    .map((item) => (
                      <option key={item.id} value={item.id}>
                        {item.name} ({brandName(item.harnessKind)}, {item.target})
                      </option>
                    ))}
                </Select>
              </Field>
              <Field label="Harness" htmlFor="team-harness" optional hint="Default for runs; a run can choose another.">
                <Select id="team-harness" value={draft.harness} onChange={(event) => set("harness", event.target.value)}>
                  <option value="">Each agent&apos;s own</option>
                  {harnessOptions.map((item) => (
                    <option key={item.kind} value={item.kind}>
                      {item.name}
                    </option>
                  ))}
                  {draft.harness && !harnessOptions.some((item) => item.kind === draft.harness) ? (
                    <option value={draft.harness}>{draft.harness}</option>
                  ) : null}
                </Select>
              </Field>
              <Field
                label="Timeout (seconds)"
                htmlFor="team-timeout"
                optional
                hint="Per step, up to 86,400 (24 hours). Empty uses each agent's limit."
                error={numberError("timeout")}
              >
                <Input
                  id="team-timeout"
                  type="number"
                  inputMode="numeric"
                  min={TEAM_LIMITS.timeoutSeconds.min}
                  max={TEAM_LIMITS.timeoutSeconds.max}
                  value={draft.timeout}
                  onChange={(event) => set("timeout", event.target.value)}
                />
              </Field>
              <Field
                label="Team autonomy"
                htmlFor="team-autonomy"
                hint="Follow each agent's own level, or make one level apply to every step and native subagent."
                className="sm:col-span-2"
              >
                <Select
                  id="team-autonomy"
                  value={draft.autonomyMode}
                  onChange={(event) => set("autonomyMode", event.target.value as Draft["autonomyMode"])}
                >
                  <option value="follow_primary">Follow each agent&apos;s level</option>
                  <option value="fixed">Fixed for this team</option>
                </Select>
              </Field>
              {draft.autonomyMode === "fixed" ? (
                <>
                  <Field
                    label="Autonomy level"
                    htmlFor="team-autonomy-level"
                    hint="A policy less strict than a step agent's own (a higher level, or an approval mode that asks less) requires manage access to that agent."
                  >
                    <Select
                      id="team-autonomy-level"
                      value={draft.autonomyLevel}
                      onChange={(event) => set("autonomyLevel", event.target.value)}
                    >
                      {AUTONOMY_LEVELS.map((level) => (
                        <option key={level.level} value={level.level}>
                          Level {level.level} — {level.name}
                        </option>
                      ))}
                    </Select>
                  </Field>
                  <Field
                    label="Approval mode"
                    htmlFor="team-autonomy-approval"
                    hint="If an agent is made stricter later, its steps run with the agent's own policy until the team is saved again by someone who can manage it."
                  >
                    <Select
                      id="team-autonomy-approval"
                      value={draft.autonomyApproval === "writes" ? "always" : draft.autonomyApproval}
                      onChange={(event) => set("autonomyApproval", event.target.value as Draft["autonomyApproval"])}
                    >
                      <option value="agent">Each agent&apos;s own mode</option>
                      {APPROVAL_MODE_CHOICES.map((choice) => (
                        <option key={choice.value} value={choice.value}>
                          {choice.label}
                        </option>
                      ))}
                    </Select>
                  </Field>
                </>
              ) : null}
            </div>
            <CheckboxField
              title="Start the worker automatically"
              description="Launches the chosen setup before the first step. Its allowlist must include the team's agents."
              checked={draft.autoLaunch}
              disabled={!draft.workerProfileId}
              onChange={(event) => set("autoLaunch", event.target.checked)}
            />
          </FormSection>

          {/* Kept mounted while other sections are open, so access edits survive until Save. */}
          {access.available ? (
            <FormSection
              id="access-control"
              active={active}
              go={go}
              keepMounted
              description="Who can see, run and change this team. Saved together with the team."
            >
              <ResourceAccessFields
                ref={accessRef}
                resource="agent_teams"
                resourceId={team?.id}
                onDirtyChange={setAccessDirty}
              />
            </FormSection>
          ) : null}
        </div>
      </div>

      {/* Phones and tablets: Save stays within thumb reach. */}
      <div className="fixed inset-x-0 bottom-14 z-30 border-t bg-background/95 p-3 backdrop-blur lg:hidden">
        <div className="flex items-center justify-between gap-3">
          <Button asChild variant="ghost">
            <Link href={cancelHref}>Cancel</Link>
          </Button>
          <Button onClick={() => void submit()} loading={submitting} size="lg">
            {submitLabel}
          </Button>
        </div>
      </div>
    </div>
    </SectionOrderContext.Provider>
  );
}
