"use client";

export const dynamic = "force-dynamic";

import { randomId } from "@/lib/browser";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Bot, CalendarClock, Play, Plus, Server, Sparkles, Workflow } from "lucide-react";
import { toast } from "sonner";
import { changeKeys, isReviewRequired, proposeAgentChange } from "@/lib/changes";

import { RoleGate, useCan } from "@/components/role-gate";
import { ActionNotice } from "@/components/action-notice";
import { ConcurrencyNotice, useWorkerReadiness } from "@/components/worker-readiness";
import { useConfirm } from "@/components/ui/confirm";
import { ScheduleEditor, type ScheduleValue } from "@/components/schedule-editor";
import { GuidedComposer } from "@/components/composer/guided-composer";
import { Badge } from "@/components/ui/badge";
import { WhoPicker } from "@/components/work/who-picker";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card, CardContent } from "@/components/ui/card";
import { Disclosure } from "@/components/ui/disclosure";
import { LoadError } from "@/components/ui/load-error";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { PageHeader } from "@/components/ui/page-header";
import { Segmented } from "@/components/ui/segmented";

import { StatusGlyph } from "@/components/ui/status";
import { Textarea } from "@/components/ui/textarea";
import { CheckboxField } from "@/components/ui/checkbox";
import { Select } from "@/components/ui/select";
import {
  queryKeys,
  unwrap,
  useAgent,
  useAllAgents,
  useAgentTeams,
  useConnections,
  useDefaultHarness,
  useHarnesses,
  useOutputs,
  useWorkerProfiles,
  useWorkers,
} from "@/lib/queries";
import { api } from "@/lib/api";
import { eventsLabel, kindLabel } from "@/lib/output-meta";
import { issueSources, showsRepositoryField } from "@/lib/code-host";
import { useCodeHost } from "@/lib/use-code-host";
import { startWorkerFor } from "@/lib/start-worker";
import {
  concurrencyRefusal,
  type StartRefusal,
  effectiveHarness as runHarnessFor,
  liveWorkerCount,
  noWorkerSentence,
  noWorkerTitle,
  workerOnlineSentence,
} from "@/lib/worker-readiness";
import { saveDefaultHarness } from "@/lib/default-harness";
import type { AgentDefinitionBody } from "@/lib/agent-body";
import { errorMessage } from "@orbit/api-client";
import { partialAgents } from "@/lib/agent-list";
import { ownerOnlySentence } from "@/lib/role-can";
import { requestKeyFor, type RequestKey } from "@/lib/issue-reader";
import { cn, plural, titleCase } from "@/lib/utils";
import { autonomyInShort, brandName } from "@/lib/presentation";
import { browserTimeZone, cronError, describeSchedule } from "@/lib/schedule";

/** Where the unfinished form is kept while the browser tab is open. */
const WORK_DRAFT_KEY = "orbit.work.draft";

type WhoType = "agent" | "team";
type When = "manual" | "schedule";
type SectionId = "who" | "what" | "when" | "where" | "then";

const SECTION_ORDER: SectionId[] = ["who", "what", "when", "where", "then"];
/** Folded under "More options": each has a default that suits most work. */
const OPTION_IDS: readonly SectionId[] = ["when", "where", "then"];
const SECTION_TITLES: Record<SectionId, string> = {
  who: "Who does the work?",
  what: "What should be done?",
  when: "When should it start, and does it repeat?",
  where: "Where should it run?",
  then: "What happens after?",
};
const isSectionId = (value: string): value is SectionId => (SECTION_ORDER as string[]).includes(value);

interface Issue {
  section: SectionId;
  message: string;
}

/** One question of the form. The id is what `#who` … `#then` in the address lead to. */
function FormSection({ id, main, children }: { id: SectionId; /** Shown in the form itself. */ main?: boolean; children: ReactNode }) {
  const Heading = OPTION_IDS.includes(id) && !main ? "h3" : "h2";
  return (
    <section id={`section-${id}`} aria-labelledby={`section-${id}-title`} className="scroll-mt-20 space-y-4">
      <Heading id={`section-${id}-title`} className="text-[15px] font-semibold leading-6">
        {SECTION_TITLES[id]}
      </Heading>
      {children}
    </section>
  );
}

/**
 * Start work: who and what on one screen (#966). When, where and what follows have defaults
 * and sit under "More options", which says what they are set to; a choice there that stops
 * the work is said outside it.
 */
const WORK_DESCRIPTION =
  "Choose who does it and say what should be done. More options has the schedule, the place it runs and what happens after.";

/** A role that cannot start an execution reads why, and never fills in the form (#950 U7). */
export default function WorkPage() {
  const can = useCan("executions:create");
  if (can.allowed) return <WorkComposer />;
  return (
    <div className="space-y-6">
      <PageHeader title="Start work" description={WORK_DESCRIPTION} />
      <RoleGate permission="executions:create" action="start work">
        {null}
      </RoleGate>
    </div>
  );
}

function WorkComposer() {
  const router = useRouter();
  // Start work reaches into agents, schedules and worker setups. Each part shows only
  // to a role that can use it.
  const canWriteAgents = useCan("agents:write");
  const canChangeSettings = useCan("settings:write");
  const [when, setWhen] = useState<When>("manual");
  const [schedule, setSchedule] = useState<ScheduleValue>(() => ({ cron: "0 9 * * 1-5", timezone: undefined }));
  const [where, setWhere] = useState<"auto" | "local" | "docker" | "kubernetes">("auto");
  const [harness, setHarness] = useState("");
  const [whoType, setWhoType] = useState<WhoType>("agent");
  const [who, setWho] = useState("");
  const [name, setName] = useState("");
  const [task, setTask] = useState("");
  const [repository, setRepository] = useState("");

  const [optionsOpen, setOptionsOpen] = useState(false);
  // "Use it for every agent without its own", next to a harness that had to be chosen.
  const [makeDefault, setMakeDefault] = useState(false);

  // What is typed here survives leaving the page: the draft is kept in this browser tab as
  // it changes and put back on return, whether the detour was Agent Studio, a notification
  // or any other page. It is cleared once the work has started.
  const [restored, setRestored] = useState(false);
  const started = useRef(false);
  // The request key of the last start and what it was for. It is kept with the draft: after
  // a reload before the answer, the same form gets the run that exists, not a second one.
  const request = useRef<RequestKey | null>(null);
  useEffect(() => {
    const raw = sessionStorage.getItem(WORK_DRAFT_KEY);
    let draftTeam = false;
    sessionStorage.removeItem("orbit.work.creating");
    if (raw) {
      try {
        const draft = JSON.parse(raw) as Record<string, unknown>;
        if (draft.when === "manual" || draft.when === "schedule") setWhen(draft.when);
        if (draft.schedule && typeof draft.schedule === "object") setSchedule(draft.schedule as ScheduleValue);
        if (draft.where === "auto" || draft.where === "local" || draft.where === "docker" || draft.where === "kubernetes") setWhere(draft.where);
        if (typeof draft.harness === "string") setHarness(draft.harness);
        if (draft.whoType === "agent" || draft.whoType === "team") setWhoType(draft.whoType);
        if (typeof draft.who === "string") setWho(draft.who);
        draftTeam = draft.whoType === "team";
        if (typeof draft.name === "string") setName(draft.name);
        if (typeof draft.task === "string") setTask(draft.task);
        if (typeof draft.repository === "string") setRepository(draft.repository);
        const sent = draft.request as { key?: unknown; of?: unknown } | undefined;
        if (typeof sent?.key === "string" && typeof sent.of === "string") request.current = { key: sent.key, of: sent.of };
      } catch {
        // A malformed draft must not block starting work.
        sessionStorage.removeItem(WORK_DRAFT_KEY);
      }
    }
    // Coming back from Agent or Team Studio with something new: it is the one to run.
    const params = new URLSearchParams(window.location.search);
    const createdAgent = params.get("createdAgent");
    const createdTeam = params.get("createdTeam");
    if (createdAgent) {
      setWhoType("agent");
      setWho(createdAgent);
    } else if (createdTeam) {
      setWhoType("team");
      setWho(createdTeam);
    }
    // From Schedules: this one is to repeat. 
    if (params.get("when") === "schedule") {
      setWhen("schedule");
      setWhoType("agent");
      // A schedule is for one agent: a team kept in the draft is not one.
      if (draftTeam) setWho("");
    }
    setRestored(true);
  }, []);

  // Keep the draft as it changes. Not before the restore above, or the first render
  // would overwrite a saved draft with an empty one.
  useEffect(() => {
    if (!restored || started.current) return;
    // Nothing typed and nobody chosen: there is nothing to keep.
    if (!task.trim() && !name.trim() && !repository.trim() && !who) {
      sessionStorage.removeItem(WORK_DRAFT_KEY);
      return;
    }
    sessionStorage.setItem(
      WORK_DRAFT_KEY,
      JSON.stringify({ when, schedule, where, harness, whoType, who, name, task, repository, request: request.current }),
    );
  }, [restored, when, schedule, where, harness, whoType, who, name, task, repository]);

  /** The work started: the draft has done its job. */
  function clearWorkDraft() {
    started.current = true;
    sessionStorage.removeItem(WORK_DRAFT_KEY);
  }

  /** Before a link away from this page: make sure the newest state is what comes back. */
  function saveWorkDraft() {
    sessionStorage.setItem(
      WORK_DRAFT_KEY,
      JSON.stringify({ when, schedule, where, harness, whoType, who, name, task, repository, request: request.current }),
    );
  }

  function applyGuidedDraft(resource: "agent" | "skill" | "team", rendered: Record<string, unknown>) {
    saveWorkDraft();
    window.sessionStorage.setItem(`orbit:composer:${resource}`, JSON.stringify(rendered));
    setGuidedOpen(false);
    if (resource === "team") router.push("/agent-teams/new?composer=1&returnTo=work");
    else if (resource === "agent") router.push("/agents/new?composer=1&returnTo=work");
  }

  // New schedules start in the viewer's own time zone (set after mount: the server
  // render cannot know it).
  useEffect(() => {
    const zone = browserTimeZone();
    setSchedule((current) => (current.timezone ? current : { ...current, timezone: zone === "UTC" ? undefined : zone }));
  }, []);

  // Drafts can be run by hand, so they are offered too (marked as drafts).
  const agents = useAllAgents({ status: "current" });
  const teams = useAgentTeams();
  const harnesses = useHarnesses();
  const workerProfiles = useWorkerProfiles();
  const workers = useWorkers();
  const outputs = useOutputs();

  const queryClient = useQueryClient();
  const [creating, setCreating] = useState(false);
  const readiness = useWorkerReadiness();
  // The agent's limit refused the last try; shown until the next one or another agent.
  const [limit, setLimit] = useState<(StartRefusal & { agentId: string }) | null>(null);
  const [guidedOpen, setGuidedOpen] = useState(false);
  const confirm = useConfirm();
  // Whether something was typed into Guided setup since it opened: closing it then asks first.
  const guidedTyped = useRef(false);
  const guidedAsking = useRef(false);
  async function closeGuided(next: boolean) {
    if (next) {
      guidedTyped.current = false;
      setGuidedOpen(true);
      return;
    }
    if (guidedTyped.current) {
      // The question is open already (a click on it also reaches this dialog): one is enough.
      if (guidedAsking.current) return;
      guidedAsking.current = true;
      const discard = await confirm({
        title: "Close guided setup?",
        description: "What you typed in guided setup is not saved and will be lost.",
        confirmLabel: "Close and discard",
        cancelLabel: "Keep writing",
        destructive: true,
      });
      guidedAsking.current = false;
      if (!discard) return;
    }
    guidedTyped.current = false;
    setGuidedOpen(false);
  }
  // A start that failed for a reason the person has to act on stays on the page.
  const [failure, setFailure] = useState<string | null>(null);
  /** The key of this start: the last one again, until what is being started changes. */
  function requestKey(): string {
    const of = JSON.stringify([who, task, name, repository, harness, where]);
    request.current = requestKeyFor(request.current, of, randomId);
    saveWorkDraft();
    return request.current.key;
  }
  useEffect(() => {
    setLimit(null);
  }, [who]);
  // The notice sits above the sections; bring it into view from wherever the button was.
  const limitRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (limit || failure) limitRef.current?.scrollIntoView({ block: "center" });
  }, [limit, failure]);

  /**
   * "On a schedule" adds a schedule trigger (cron, time zone and this task) to the agent
   * by saving a new version, the same thing Agent Studio does, so it shows up and can be
   * edited or removed there.
   */
  async function createSchedule() {
    const detail = unwrap(
      await api.GET("/api/v1/agents/{agent_id}", { params: { path: { agent_id: who } } }),
    );
    const trigger = {
      type: "schedule" as const,
      cron: schedule.cron.trim(),
      ...(schedule.timezone ? { timezone: schedule.timezone } : {}),
      task: task.trim(),
    };
    const definition: AgentDefinitionBody = {
      apiVersion: "orbit.io/v1",
      kind: "Agent",
      metadata: {
        name: detail.name,
        description: detail.description,
        labels: (detail.labels ?? {}) as Record<string, string>,
      },
      spec: {
        ...detail.spec,
        triggers: [...(detail.spec.triggers ?? []), trigger],
      },
    };
    try {
      unwrap(
        await api.PATCH("/api/v1/agents/{agent_id}", {
          params: { path: { agent_id: who } },
          // Read-then-write of the whole definition: refuse to clobber an edit made in between.
          body: {
            definition,
            expectedVersion: detail.currentVersion,
          },
        }),
      );
    } catch (error) {
      if (!isReviewRequired(error)) throw error;
      // The organization reviews agent changes: the schedule becomes a proposal.
      const proposal = await proposeAgentChange(who, {
        definition,
        baseVersion: detail.currentVersion,
        reason: `Add a schedule (${trigger.cron}) from Start work`,
      });
      void queryClient.invalidateQueries({ queryKey: changeKeys.lists });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      clearWorkDraft();
      toast.success("Schedule submitted for review");
      router.push(`/changes/${proposal.id}`);
      return;
    }
    void queryClient.invalidateQueries({ queryKey: queryKeys.agent(who) });
    void queryClient.invalidateQueries({ queryKey: queryKeys.agents() });
    clearWorkDraft();
    toast.success("Schedule created");
    router.push(`/agents/${who}`);
  }

  async function createWork() {
    if (issues.length) {
      setShowIssues(true);
      // Each section lists what it still needs; nothing to add in a passing message.
      go(issues[0].section);
      return;
    }
    setCreating(true);
    setLimit(null);
    setFailure(null);
    try {
      if (asksHarness && chosenHarness && (scheduled || makeDefault) && canChangeSettings.allowed) {
        await saveDefaultHarness(chosenHarness);
        void queryClient.invalidateQueries({ queryKey: ["harness-settings"] });
      }
      if (scheduled) {
        await createSchedule();
        return;
      }
      const key = requestKey();
      if (whoType === "agent") {
        const result = unwrap(
          await api.POST("/api/v1/agents/{agent_id}/executions", {
            params: { path: { agent_id: who } },
            body: {
              task: task.trim(),
              payload: repository.trim() ? { repository: repository.trim() } : {},
              harness: chosenHarness || undefined,
              // "Anywhere" leaves the agent's own placement in charge.
              placement: where === "auto" ? undefined : where,
              name: name.trim() || undefined,
              idempotencyKey: key,
            },
            // Same key on a retry or a double click: the API returns the first run.
            headers: { "idempotency-key": key },
          }),
        );
        clearWorkDraft();
        // The API says which harness the run got; the form's own answer is the fallback.
        const effectiveHarness =
          result.harnessKind ||
          runHarnessFor({ chosen: chosenHarness, agentHarness: selectedAgent?.harness, defaultHarness });

        // A worker for this harness is already online: it will pick the work up, and
        // starting another would only add an error about the launcher.
        // Decide on loaded data only: "not fetched yet" is not "no worker", and acting
        // on it would create a profile and launch a worker beside one that is online.
        const liveWorkers = workers.data ?? (await workers.refetch()).data;
        const profiles = workerProfiles.data ?? (await workerProfiles.refetch()).data;
        if (!liveWorkers || !profiles || !effectiveHarness) {
          toast.warning("The work is queued. ORBIT could not check for workers, so none was started.");
          router.push(`/executions/${result.id}`);
          return;
        }
        // Only a worker whose setup takes this agent's runs counts. Null: one is online,
        // but its setup cannot be read, so starting another is not decided here.
        let takers = liveWorkerCount(liveWorkers, effectiveHarness, where, { agentId: who, setups: profiles });
        if (takers === null) {
          // The setups read earlier may be older than the worker: read them once more.
          const fresh = await workerProfiles.refetch();
          takers = liveWorkerCount(liveWorkers, effectiveHarness, where, {
            agentId: who,
            setups: fresh.isError ? undefined : fresh.data,
          });
        }
        if (takers === null) {
          // Only someone who could have had a worker started reads that none was.
          if (canChangeSettings.allowed) {
            toast.warning("The work is queued. ORBIT could not check whether an online worker takes this agent, so none was started.");
          }
          router.push(`/executions/${result.id}`);
          return;
        }
        if (takers) {
          router.push(`/executions/${result.id}`);
          return;
        }

        // Creating and launching a worker setup is for roles that can change settings.
        // Anyone else leaves the work queued; the run's page says who can start a worker.
        if (!canChangeSettings.allowed) {
          router.push(`/executions/${result.id}`);
          return;
        }
        await startWorkerFor({ harness: effectiveHarness, agentId: who, placement: where, profiles, launcher: readiness.launcher, launcherTarget: readiness.launcherTarget });
        router.push(`/executions/${result.id}`);
      } else {
        const { startTeamRun } = await import("@/lib/teams");
        const result = await startTeamRun(
          who,
          task.trim(),
          repository.trim() || undefined,
          false,
          harness || undefined,
          key,
        );
        clearWorkDraft();
        toast.success("Team run started");
        router.push(`/agent-teams/runs/${result.run.id}`);
      }
    } catch (error) {
      // The agent's limit stays on the page with the run that is in the way.
      const refusal = whoType === "agent" ? concurrencyRefusal(error) : null;
      if (refusal) {
        setLimit({ ...refusal, agentId: who });
      } else setFailure(errorMessage(error));
    } finally {
      setCreating(false);
    }
  }

  const { defaultHarness, known: defaultHarnessKnown } = useDefaultHarness();
  const canCreateWho = whoType === "agent" ? canWriteAgents.allowed : canChangeSettings.allowed;
  const selectedAgent = agents.data?.items.find((a) => a.id === who);
  const selectedTeam = teams.data?.find((t) => t.id === who);
  // General work first: the repository is asked only of an agent, or a team with an agent,
  // that has a GitHub or GitLab connection. Undefined while that is not known.
  const codeHost = useCodeHost(
    whoType === "agent" ? { agentId: selectedAgent?.id } : { team: selectedTeam },
  );
  // A field that holds a value (a restored draft) stays on screen, so nothing unseen is sent.
  const showRepository = showsRepositoryField(repository, codeHost);
  // An issue can only be read through a connection of that kind.
  const connections = useConnections().data;
  const issueEntries = issueSources(connections);
  const hasCluster = connections?.some((c) => c.connectorSlug === "kubernetes");
  const visibleOutputs = (outputs.data ?? []).filter((output) => {
    if (!output.enabled) return false;
    if (whoType === "team") return output.teamId === who;
    const agentIds = output.agentIds?.length
      ? output.agentIds
      : output.agentId
        ? [output.agentId]
        : [];
    return !output.teamId && (!agentIds.length || agentIds.includes(who));
  });
  // Harness is chosen per run: with none on the agent and no installation default, the API
  // would refuse the run. The only one that can run it now is picked without asking.
  const noStoredHarness =
    whoType === "agent" && Boolean(selectedAgent) && !selectedAgent?.harness && defaultHarnessKnown && !defaultHarness;
  const onlyHarness = noStoredHarness ? (readiness.onlyHarness(where, who) ?? "") : "";
  const chosenHarness = harness || onlyHarness;
  const scheduled = when === "schedule" && whoType === "agent";
  // A schedule is saved on the agent, so it must be one this person may change.
  const canSchedule = useCan("agents:write", useAgent(scheduled ? who : "").data?.canManage);
  // Asked in the form itself when the run depends on the answer. A schedule has nobody to
  // ask later, so its harness has to become the default.
  const asksHarness = noStoredHarness && (scheduled ? canChangeSettings.allowed : !onlyHarness);
  // The harness this run would use: the one picked here, else the agent's, else the default.
  // A team run picks per step, so only an explicit choice is checked for it.
  const checkHarness =
    whoType === "agent" && selectedAgent
      ? (runHarnessFor({ chosen: chosenHarness, agentHarness: selectedAgent.harness, defaultHarness }) ?? "")
      : harness;
  // A team run carries no placement: each step follows its own agent's.
  const placement = whoType === "agent" ? where : "auto";
  const workerStep = readiness.nextStep(checkHarness || null, placement, whoType === "agent" ? who : null);
  const harnessProfiles = (workerProfiles.data ?? []).filter((p) => p.harnessKind === checkHarness);
  // A worker only takes runs placed on its own target (or placed anywhere). Null while
  // the worker list is not loaded: then nothing is said about workers.
  // For an agent, only workers whose setup takes that agent's runs; a team picks per step.
  const scopeAgentId = whoType === "agent" && selectedAgent ? selectedAgent.id : null;
  const liveForHarness = liveWorkerCount(workers.data, checkHarness, placement, {
    agentId: scopeAgentId,
    setups: readiness.setups,
  });
  /** "Worker online" or "No worker online" under a harness choice, for this placement. */
  const workerNote = (kind: string | null | undefined) => {
    const note = kind ? readiness.note(kind, placement, scopeAgentId) : null;
    if (!note) return null;
    return (
      <span className="mt-0.5 flex items-center gap-1.5">
        <StatusGlyph shape={note === "Worker online" ? "solid" : "ring"} tone={note === "Worker online" ? "success" : "warning"} />
        {note}
      </span>
    );
  };
  const agentOptions = (agents.data?.items ?? []).filter(
    (agent) => agent.status === "active" || agent.status === "draft",
  );
  // Some may be looked at only: they are listed, but cannot be chosen.
  const listed = whoType === "agent" ? agentOptions : (teams.data ?? []);
  const mine = listed.filter((option) => option.canUse);
  const lockedNote =
    listed.length > mine.length
      ? `You may look at the greyed ${whoType === "agent" ? "agents" : "agent teams"}, not start work with them. Ask their owner, a lead of their team, an Owner or an Admin.`
      : null;
  // One agent or team to choose from: it is chosen.
  const onlyChoice =
    mine.length === 1 && (whoType === "team" || (agents.data && !agents.data.nextCursor)) ? mine[0].id : "";
  useEffect(() => {
    if (restored && onlyChoice) setWho((current) => current || onlyChoice);
  }, [restored, onlyChoice]);
  // A harness stored on an (older) agent is its default, not a lock: the run's harness wins.
  const agentHarness = whoType === "agent" ? selectedAgent?.harness ?? null : null;
  const scheduleHarness = selectedAgent?.harness || defaultHarness || (asksHarness ? chosenHarness : "");
  const scheduleProblem = scheduled ? cronError(schedule.cron, schedule.timezone) : null;

  const whoName = (whoType === "agent" ? selectedAgent?.name : selectedTeam?.name) ?? null;

  // ------------------------------------------------------------------ validation
  const issues: Issue[] = [];
  if (!who) issues.push({ section: "who", message: `Choose the ${whoType === "agent" ? "agent" : "team"} that does the work.` });
  // A draft can name one whose access changed since.
  else if ((whoType === "agent" ? selectedAgent : selectedTeam)?.canUse === false)
    issues.push({ section: "who", message: ownerOnlySentence(`start work with ${whoName}`, "use") });
  if (!task.trim()) issues.push({ section: "what", message: "Describe the task." });
  if (scheduleProblem) issues.push({ section: "when", message: scheduleProblem });
  if (scheduled && canSchedule.notMine)
    issues.push({ section: "when", message: canSchedule.reason("add a schedule to this agent") });
  if (scheduled && noStoredHarness && !canChangeSettings.allowed)
    issues.push({
      section: "when",
      message:
        "This agent has no harness and no default is set. A schedule runs on the agent's harness or the default. Ask an Owner to set a default harness in Settings.",
    });
  if (asksHarness && !chosenHarness) issues.push({ section: "who", message: "Choose the harness it runs on." });
  const [showIssues, setShowIssues] = useState(false);
  /** Problems in a folded section: they are said outside it, also before Start is pressed. */
  const optionIssues = issues.filter((issue) => OPTION_IDS.includes(issue.section) && !(issue.section === "when" && scheduled));

  // ------------------------------------------------------------------ sections
  const [target, setTarget] = useState<{ id: SectionId; count: number } | null>(null);
  useEffect(() => {
    const sync = () => {
      const fromHash = window.location.hash.replace(/^#/, "");
      if (!isSectionId(fromHash) || fromHash === "who") return;
      if (OPTION_IDS.includes(fromHash)) setOptionsOpen(true);
      setTarget((current) => ({ id: fromHash, count: (current?.count ?? 0) + 1 }));
    };
    sync();
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
  }, []);
  useEffect(() => {
    if (!target) return;
    const node = document.getElementById(`section-${target.id}`);
    node?.scrollIntoView({ block: "start" });
    node
      ?.querySelector<HTMLElement>("[role=radio][aria-checked=true], input:not([type=hidden]), textarea, select")
      ?.focus({ preventScroll: true });
  }, [target]);
  function go(id: SectionId, onSchedule = scheduled) {
    if (OPTION_IDS.includes(id) && !(id === "when" && onSchedule)) setOptionsOpen(true);
    setTarget((current) => ({ id, count: (current?.count ?? 0) + 1 }));
    window.history.replaceState(null, "", `#${id}`);
  }

  // ------------------------------------------------------------------ summaries
  const scheduleSummary = useMemo(() => describeSchedule(schedule.cron, schedule.timezone), [schedule]);
  const optionsSummary = [
    scheduled ? scheduleSummary : "Now, once",
    scheduled
      ? `any free worker${scheduleHarness ? ` with ${brandName(scheduleHarness)}` : ""}`
      : whoType === "team"
        ? chosenHarness && `with ${brandName(chosenHarness)}`
        : `${where === "auto" ? "anywhere" : `on ${where === "local" ? "this host" : titleCase(where)}`}${chosenHarness ? ` with ${brandName(chosenHarness)}` : ""}`,
    visibleOutputs.length ? plural(visibleOutputs.length, "notification") : "no notifications",
  ]
    .filter(Boolean)
    .join(", ");

  const sectionIssues = (id: SectionId) =>
    showIssues && issues.some((issue) => issue.section === id) ? (
      <Callout tone="danger" title="Fix before starting">
        <ul className="list-disc space-y-0.5 pl-4">
          {issues
            .filter((issue) => issue.section === id)
            .map((issue) => (
              <li key={issue.message}>{issue.message}</li>
            ))}
        </ul>
      </Callout>
    ) : null;

  const actionLabel = scheduled ? "Create schedule" : "Start work";
  const actionIcon = scheduled ? <CalendarClock /> : <Play />;
  const actionHint = scheduled
    ? "Adds the schedule to the agent as a new version. Nothing runs until it next fires."
    : "Starts an execution and opens its live timeline.";

  // A choice that is made is part of the form; one that is not sits under More options.
  const whenSection = (
    <FormSection id="when" main={scheduled}>
      {sectionIssues("when")}
      <div role="radiogroup" aria-label="When" className="choice-grid">
        <ChoiceCard
          selected={when === "manual"}
          onSelect={() => {
            setWhen("manual");
            go("when", false);
          }}
          title="Now"
          description="Runs once, as soon as you start it"
          icon={<Play />}
        />
        <ChoiceCard
          selected={when === "schedule"}
          onSelect={() => {
            setWhen("schedule");
            go("when", true);
          }}
          // This step saves a schedule as an agent trigger. A team's schedules are its own
          // triggers, edited in Team Studio, so the note below links there instead.
          // A schedule is saved on the agent, so it needs a role that can edit agents.
          disabled={whoType === "team" || !canWriteAgents.allowed}
          title="On a schedule"
          description={
            whoType === "team"
              ? "Team schedules are set in Team Studio"
              : canWriteAgents.allowed
                ? "Repeats, for example every weekday morning"
                : canWriteAgents.reason("add a schedule to an agent")
          }
          icon={<CalendarClock />}
        />
      </div>
      {whoType === "team" ? (
        <p className="text-[13px] text-muted-foreground">
          To run a team on a schedule, add one under Triggers in{" "}
          {who && canChangeSettings.allowed ? (
            <Link href={`/agent-teams/${who}/edit#triggers`} onClick={saveWorkDraft} className="font-medium text-primary underline-offset-4 hover:underline">
              the team&apos;s Team Studio
            </Link>
          ) : (
            "the team's Team Studio"
          )}
          .
        </p>
      ) : null}
      {scheduled ? (
        <>
          <ScheduleEditor id="work-schedule" value={schedule} onChange={setSchedule} />
          {canSchedule.notMine ? (
            <Callout
              tone="warning"
              title={`You cannot add a schedule to ${selectedAgent?.name ?? "this agent"}`}
              action={
                selectedAgent?.canUse ? (
                  <Button asChild size="sm" variant="outline">
                    <Link href={`/agents/${who}/edit#triggers`} onClick={saveWorkDraft}>
                      Propose it
                    </Link>
                  </Button>
                ) : undefined
              }
            >
              {canSchedule.reason("change this agent")} Choose another agent
              {selectedAgent?.canUse ? ", or propose the schedule in Agent Studio." : "."}
            </Callout>
          ) : (
            <Callout
              tone={selectedAgent?.status === "draft" ? "warning" : "info"}
              title={selectedAgent ? `This adds a schedule to ${selectedAgent.name}` : "This adds a schedule to the agent you choose"}
            >
              The agent gets the task every time the schedule fires, until you remove the schedule
              in Agent Studio.
              {selectedAgent?.status === "draft" ? " This agent is still a draft: schedules only fire once it is activated." : ""}
            </Callout>
          )}
        </>
      ) : null}
    </FormSection>
  );

  return (
    <div className="space-y-6 pb-28 lg:pb-0">
      <PageHeader
        title="Start work"
        actions={
          hasCluster || issueEntries.github || issueEntries.gitlab ? (
            <>
              {hasCluster ? (
                <Button asChild variant="outline"><Link href="/work/kubernetes">Check namespace access</Link></Button>
              ) : null}
              {issueEntries.github ? (
                <Button asChild variant="outline"><Link href="/work/github">Read a GitHub issue</Link></Button>
              ) : null}
              {issueEntries.gitlab ? (
                <Button asChild variant="outline"><Link href="/work/gitlab">Read a GitLab issue</Link></Button>
              ) : null}
            </>
          ) : undefined
        }
        description={scheduled ? "Choose who does it, say what should be done, and set when it repeats." : WORK_DESCRIPTION}
      />

      {limit && limit.agentId === who && selectedAgent ? (
        <div ref={limitRef} className="scroll-mt-4">
          <ConcurrencyNotice agentId={who} agentName={selectedAgent.name} refusal={limit} />
        </div>
      ) : null}

      {failure ? (
        <div ref={limit ? undefined : limitRef} className="scroll-mt-4">
          <ActionNotice
            title={scheduled ? "The schedule was not created" : "The work was not started"}
            onDismiss={() => setFailure(null)}
            onRetry={() => void createWork()}
            retrying={creating}
          >
            {failure}
          </ActionNotice>
        </div>
      ) : null}

      <div className="max-w-3xl space-y-5">
        <Card>
          <CardContent className="space-y-7 pt-5 sm:pt-5">
          <FormSection id="who">
            {sectionIssues("who")}
            <Segmented
              label="Executor type"
              value={whoType}
              onChange={(value) => {
                setWhoType(value);
                setWho("");
                if (value === "team" && when === "schedule") setWhen("manual");
              }}
              options={[
                { value: "agent", label: <><Bot className="h-3.5 w-3.5" /> One agent</> },
                { value: "team", label: <><Workflow className="h-3.5 w-3.5" /> An agent team</> },
              ]}
            />
            <div className="flex flex-wrap items-center justify-between gap-2">
              {canCreateWho ? null : (
                <p className="min-w-0 text-[13px] text-muted-foreground">
                  {whoType === "agent"
                    ? canWriteAgents.reason("create agents")
                    : canChangeSettings.reason("create agent teams")}
                </p>
              )}
              {canCreateWho ? (
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-[13px] text-muted-foreground">Choose one below, or create a new one:</span>
                  {canWriteAgents.allowed ? (
                    <Button type="button" size="sm" variant="outline" onClick={() => void closeGuided(true)}>
                      <Sparkles /> Guided setup
                    </Button>
                  ) : null}
                  <Button asChild size="sm" variant="outline">
                    <Link
                      href={whoType === "agent" ? "/agents/new?form=1&returnTo=work" : "/agent-teams/new?returnTo=work"}
                      onClick={saveWorkDraft}
                    >
                      <Plus /> {whoType === "agent" ? "Set everything myself" : "New team"}
                    </Link>
                  </Button>
                </div>
              ) : null}
            </div>
            {whoType === "agent" ? (
              agents.isLoading ? (
                <div className="grid gap-2 sm:grid-cols-2" aria-busy="true">
                  <Skeleton className="h-16 rounded-lg" />
                  <Skeleton className="h-16 rounded-lg" />
                </div>
              ) : agents.isLoadingError ? (
                <LoadError title="Agents could not be loaded" query={agents} />
              ) : agentOptions.length ? (
                <WhoPicker
                  key="agent"
                  label="Agent"
                  plural="agents"
                  value={who}
                  onChange={setWho}
                  options={agentOptions.map((agent) => ({
                    id: agent.id,
                    name: agent.name,
                    about: agent.description?.trim(),
                    detail: `${agent.harness ? `${brandName(agent.harness)} by default` : "Any harness"}, ${autonomyInShort(agent.autonomyLevel)}`,
                    trailing: agent.status === "draft" ? <Badge variant="secondary">Draft</Badge> : undefined,
                    locked: !agent.canUse,
                  }))}
                  note={[lockedNote, partialAgents(agents.data)].filter(Boolean).join(" ")}
                />
              ) : (
                <p className="text-sm text-muted-foreground">
                  There are no agents to run yet.
                  {canWriteAgents.allowed ? " Guided setup makes one in a few steps." : null}
                </p>
              )
            ) : teams.isLoading ? (
              <div className="grid gap-2 sm:grid-cols-2" aria-busy="true">
                <Skeleton className="h-16 rounded-lg" />
                <Skeleton className="h-16 rounded-lg" />
              </div>
            ) : teams.isLoadingError ? (
              <LoadError title="Agent teams could not be loaded" query={teams} />
            ) : (teams.data ?? []).length ? (
              <WhoPicker
                key="team"
                label="Agent team"
                plural="agent teams"
                value={who}
                onChange={setWho}
                options={(teams.data ?? []).map((team) => ({
                  id: team.id,
                  name: team.name,
                  detail: `${titleCase(team.definition.mode ?? "pipeline")}, ${plural(team.definition.steps?.length ?? 0, "agent")}`,
                  locked: !team.canUse,
                }))}
                note={lockedNote}
              />
            ) : (
              <p className="text-sm text-muted-foreground">
                There are no agent teams yet.
              </p>
            )}
            {asksHarness ? (
              <div className="space-y-2">
                <Field
                  label="Harness"
                  htmlFor="work-harness"
                  hint={
                    scheduled
                      ? `${selectedAgent?.name} has none of its own, so this one also becomes the default: a schedule runs on it.`
                      : `${selectedAgent?.name} has none of its own and there is no default.`
                  }
                >
                  <Select
                    id="work-harness"
                    value={chosenHarness}
                    aria-invalid={(showIssues && !chosenHarness) || undefined}
                    onChange={(event) => setHarness(event.target.value)}
                  >
                    <option value="">Choose a harness</option>
                    {(harnesses.data ?? [])
                      .filter((h) => h.enabled && h.implementationStatus === "available")
                      .map((h) => (
                        <option key={h.kind} value={h.kind}>
                          {[h.name, h.kind === "mock" ? "for testing" : null, readiness.note(h.kind, where, scopeAgentId)?.toLowerCase()]
                            .filter(Boolean)
                            .join(", ")}
                        </option>
                      ))}
                  </Select>
                </Field>
                {!scheduled && chosenHarness && canChangeSettings.allowed ? (
                  <CheckboxField
                    checked={makeDefault}
                    onChange={(event) => setMakeDefault(event.target.checked)}
                    title={`Use ${brandName(chosenHarness)} for every agent that has no harness of its own`}
                    description="Nobody has to choose one per run then."
                  />
                ) : null}
              </div>
            ) : null}
          </FormSection>

          <FormSection id="what">
            {sectionIssues("what")}
            <Field
              label="Task"
              htmlFor="work-task"
              hint={scheduled ? "Sent to the agent every time the schedule fires." : undefined}
            >
              <Textarea
                id="work-task"
                className="min-h-[120px]"
                value={task}
                onChange={(e) => setTask(e.target.value)}
                placeholder="Describe the outcome you want, as you would to a colleague."
              />
            </Field>
            {scheduled ? null : (
              <div className="grid gap-4 sm:grid-cols-2">
                <Field label="Name" optional htmlFor="work-name" hint="Shown in the executions list instead of the agent name.">
                  <Input id="work-name" value={name} onChange={(e) => setName(e.target.value)} placeholder="For example: Evaluate article X" />
                </Field>
                {showRepository ? (
                  <Field label="Repository" optional htmlFor="work-repo" hint="Checked out into the workspace when the agent has a GitHub or GitLab connector that allows it.">
                    <Input id="work-repo" className="font-mono" value={repository} onChange={(e) => setRepository(e.target.value)} placeholder="For example: owner/repo" />
                  </Field>
                ) : null}
              </div>
            )}
            {!scheduled && repository.trim() && codeHost === false && whoType === "agent" && selectedAgent ? (
              <Callout tone="warning" title="This repository will not be checked out">
                {selectedAgent.name} has no GitHub or GitLab connector, so it starts in an empty
                workspace and cannot reach {repository.trim()}. Add a GitHub or GitLab connector with
                “Check out repository” in Agent Studio first, or clear the field.
              </Callout>
            ) : null}
          </FormSection>
          {scheduled ? whenSection : null}
          </CardContent>
        </Card>

        {/* Said here, not only inside the folded part: these stop the work. */}
        {optionIssues.length ? (
          <Callout
            tone={showIssues ? "danger" : "warning"}
            title={scheduled ? "The schedule cannot be created yet" : "The work cannot start yet"}
            action={
              <Button type="button" size="sm" variant="outline" onClick={() => go(optionIssues[0].section)}>
                {optionIssues[0].section === "when" ? "Change when" : "Change where"}
              </Button>
            }
          >
            {optionIssues.map((issue) => (
              <p key={issue.message}>{issue.message}</p>
            ))}
          </Callout>
        ) : !scheduled && who && checkHarness && liveForHarness === 0 ? (
          <Callout
            tone="warning"
            title={noWorkerTitle(checkHarness, harnesses.data)}
            action={
              canChangeSettings.allowed && readiness.launcher === false ? (
                <Button asChild size="sm" variant="outline">
                  <Link href={workerStep.href} onClick={saveWorkDraft}>{workerStep.label}</Link>
                </Button>
              ) : undefined
            }
          >
            {noWorkerSentence({ canManageWorkers: canChangeSettings.allowed, ask: readiness.ask, startsOne: whoType === "agent", launcher: readiness.launcher })}
          </Callout>
        ) : null}

        <Disclosure
          className="bg-card"
          title="More options"
          summary={optionsSummary}
          wrapSummary
          open={optionsOpen}
          onOpenChange={setOptionsOpen}
        >
          <div className="space-y-7">
          {scheduled ? null : whenSection}

          <FormSection id="where">
            {scheduled ? (
              <Callout tone="info" title="Scheduled runs go to any free worker">
                Each run uses {selectedAgent ? `${selectedAgent.name}'s` : "the agent's"} own harness
                {scheduleHarness ? ` (${brandName(scheduleHarness)})` : ""} or the installation default, and
                starts wherever a matching worker is free. A schedule cannot carry a harness of its own,
                so placement and harness are picked per run only for work you start now.
                {harness ? ` The ${brandName(harness)} harness you picked does not apply to the schedule.` : ""}
              </Callout>
            ) : (
              <>
                {whoType === "team" ? (
                  <p className="text-[13px] text-muted-foreground">
                    Each step runs where the settings of its agent say, or on any matching worker. The placement
                    cannot be chosen for a team run.
                  </p>
                ) : (
                  <div role="radiogroup" aria-label="Placement" className="choice-grid choice-grid-4">
                    {([
                      { value: "auto", label: "Anywhere", desc: "Any worker that matches", icon: <Sparkles /> },
                      { value: "local", label: "Local", desc: "A worker on this host", icon: <Server /> },
                      { value: "docker", label: "Docker", desc: "A Docker worker", icon: <Server /> },
                      { value: "kubernetes", label: "Kubernetes", desc: "A Kubernetes worker", icon: <Server /> },
                    ] as const).map((opt) => (
                      <ChoiceCard
                        key={opt.value}
                        selected={where === opt.value}
                        onSelect={() => setWhere(opt.value)}
                        title={opt.label}
                        description={opt.desc}
                        icon={opt.icon}
                      />
                    ))}
                  </div>
                )}
                {asksHarness ? null : (
                <div className="space-y-1.5">
                  <p className="text-[13px] font-medium">Harness</p>
                  <div role="radiogroup" aria-label="Harness" className="choice-grid">
                    {noStoredHarness ? null : (
                    <ChoiceCard
                      selected={harness === ""}
                      onSelect={() => setHarness("")}
                      title="Agent default"
                      description={
                        <>
                          {agentHarness
                            ? `${selectedAgent?.name}'s default, ${brandName(agentHarness)}`
                            : defaultHarness
                              ? `The agent's own harness, or the installation default (${brandName(defaultHarness)})`
                              : "The harness set on the agent, if it has one"}
                          {workerNote(agentHarness || defaultHarness)}
                        </>
                      }
                    />
                    )}
                    {/* Only harnesses that can run here; planned ones are in the handbook. */}
                    {(harnesses.data ?? [])
                      .filter((h) => (h.enabled && h.implementationStatus === "available") || h.kind === harness)
                      .map((h) => (
                        <ChoiceCard
                          key={h.kind}
                          selected={(noStoredHarness ? chosenHarness : harness) === h.kind}
                          onSelect={() => setHarness(h.kind)}
                          disabled={!h.enabled || h.implementationStatus !== "available"}
                          title={h.name}
                          description={
                            <>
                              {h.kind === "mock"
                                ? "For testing: simulates a run, no model is called"
                                : agentHarness === h.kind
                                  ? "Agent default"
                                  : null}
                              {workerNote(h.kind)}
                            </>
                          }
                        />
                      ))}
                  </div>
                </div>
                )}
                {checkHarness && liveForHarness !== null ? (
                  liveForHarness ? (
                    <p className="flex items-center gap-2 text-[13px] text-muted-foreground">
                      <StatusGlyph shape="solid" tone="success" />
                      {workerOnlineSentence(checkHarness, liveForHarness, harnesses.data)}
                    </p>
                  ) : harnessProfiles.length ? (
                    <div className="space-y-1.5">
                      <p className="text-[13px] font-medium">Worker setups for {brandName(checkHarness)}</p>
                      <ul className="divide-y rounded-lg border bg-card">
                        {harnessProfiles.map((p) => (
                          <li key={p.id} className={cn("flex items-center justify-between gap-3 px-3 py-2 text-sm", !p.enabled && "text-muted-foreground")}>
                            <span className="truncate font-medium">{p.name}</span>
                            <span className="shrink-0 text-[13px] text-muted-foreground">
                              {p.enabled ? "Enabled" : "Disabled"}, {p.target}, {plural(p.agentIds.length, "agent")}
                            </span>
                          </li>
                        ))}
                      </ul>
                    </div>
                  ) : (
                    <Callout
                      tone="warning"
                      title={`No ${brandName(checkHarness)} worker is online, and there is no worker setup for it`}
                      action={
                        canChangeSettings.allowed ? (
                          <Button asChild size="sm" variant="outline">
                            <Link href={`/workers?create=1&harness=${checkHarness}&placement=${placement}`} onClick={saveWorkDraft}>
                              Create setup
                            </Link>
                          </Button>
                        ) : undefined
                      }
                    >
                      {canChangeSettings.allowed && readiness.launcher === false
                        ? "A worker setup sets the image, credentials and resources for this harness, and gives you the command that starts the worker."
                        : canChangeSettings.allowed
                        ? "A worker setup sets the image, credentials and resources for this harness. One is created for you when you start the work, or you can set it up yourself first."
                        : "A worker setup sets the image, credentials and resources for this harness. The work stays queued until a worker connects. Ask an Owner to create a worker setup."}
                    </Callout>
                  )
                ) : null}
              </>
            )}
          </FormSection>

          <FormSection id="then">
            <p className="text-[13px] text-muted-foreground">
              {scheduled
                ? "Each scheduled run stops when its task is done; the schedule fires again at its next time."
                : "This work runs once and then stops."}{" "}
              Whether writes need approval follows the agent&apos;s autonomy level.
            </p>
            <div className="rounded-lg border bg-card p-3">
              <div className="flex items-center justify-between gap-2">
                <p className="text-sm font-medium">Notifications</p>
                <div className="flex items-center gap-3 text-[13px] font-medium">
                  {who && canChangeSettings.allowed ? (
                    <Link
                      href={`/outputs/new?${whoType === "agent" ? "agent" : "team"}=${who}`}
                      // Keep the draft: coming back to Start work restores it.
                      onClick={saveWorkDraft}
                      className="text-primary underline-offset-4 hover:underline"
                    >
                      New notification
                    </Link>
                  ) : null}
                  <Link href="/outputs" onClick={saveWorkDraft} className="text-muted-foreground underline-offset-4 hover:underline">
                    {canChangeSettings.allowed ? "Manage" : "View all"}
                  </Link>
                </div>
              </div>
              {outputs.isLoading ? (
                <p className="mt-1.5 text-[13px] text-muted-foreground">Loading notifications</p>
              ) : visibleOutputs.length ? (
                <ul className="mt-2 divide-y text-[13px]">
                  {visibleOutputs.map((output) => (
                    <li key={output.id} className="flex items-center justify-between gap-3 py-1.5">
                      <span className="truncate font-medium">{output.name}</span>
                      <span className="shrink-0 text-muted-foreground">
                        {kindLabel(output.kind)}: {eventsLabel(output.events).toLowerCase()}
                      </span>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="mt-1.5 text-[13px] text-muted-foreground">
                  {who
                    ? `Nothing is notified when this ${whoType === "agent" ? "agent" : "team"} finishes. ${
                        canChangeSettings.allowed
                          ? "Add a notification to change that."
                          : "Ask an Owner to add a notification."
                      }`
                    : "Choose who does the work to see where results are sent."}
                </p>
              )}
            </div>
          </FormSection>
          </div>
        </Disclosure>

        {/* The action stays in view: above the menu bar on a phone, at the foot of the form otherwise. */}
        <div className="fixed inset-x-0 bottom-14 z-30 border-t bg-background p-3 lg:sticky lg:inset-x-auto lg:bottom-0 lg:px-0">
          <div className="flex items-center justify-between gap-3">
            <p className="min-w-0 text-[13px] text-muted-foreground" aria-live="polite">
              <span className="line-clamp-2 lg:hidden">{[whoName, scheduled ? scheduleSummary : "Now"].filter(Boolean).join(", ")}</span>
              <span className="hidden lg:inline">{actionHint}</span>
            </p>
            <Button size="lg" className="shrink-0" loading={creating} onClick={() => void createWork()}>
              {actionIcon} {actionLabel}
            </Button>
          </div>
        </div>
      </div>

      <Dialog open={guidedOpen} onOpenChange={(next) => void closeGuided(next)}>
        <DialogContent
          className="max-h-[92vh] max-w-3xl overflow-y-auto"
          // Guided setup keeps its own text; note that something was typed, to ask before closing.
          onInputCapture={(event) => {
            const target = event.target as HTMLElement;
            if (target instanceof HTMLTextAreaElement || (target instanceof HTMLInputElement && target.type === "text")) {
              guidedTyped.current = true;
            }
          }}
        >
          <DialogHeader>
            <DialogTitle>Create with guided setup</DialogTitle>
          </DialogHeader>
          <GuidedComposer
            // Team Studio is for a role that can change settings; others are offered an agent only.
            resources={canChangeSettings.allowed ? ["agent", "team"] : ["agent"]}
            initialResource={whoType === "team" ? "team" : "agent"}
            onApply={applyGuidedDraft}
            onCreated={(agentId) => {
              setWhoType("agent");
              setWho(agentId);
              setGuidedOpen(false);
            }}
            compact
          />
        </DialogContent>
      </Dialog>
    </div>
  );
}
