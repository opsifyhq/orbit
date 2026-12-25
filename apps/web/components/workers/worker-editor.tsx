"use client";

import { useEffect, useRef, useState, type ReactNode } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ChevronLeft } from "lucide-react";
import { toast } from "sonner";

import {
  OrganizationVisibilityNote,
  useAccessControlAvailable,
  withoutAccessStep,
} from "@/components/access-control-available";
import { ResourceAccessFields, type ResourceAccessHandle } from "@/components/resource-access-fields";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { useConfirm } from "@/components/ui/confirm";
import { PageHeader } from "@/components/ui/page-header";
import {
  SectionCard,
  SectionPills,
  SectionRail,
  sectionNeighbours,
  type NavSection,
} from "@/components/ui/section-nav";
import { Status } from "@/components/ui/status";
import { api } from "@/lib/api";
import { ApiError } from "@/lib/api-error";
import { partialAgents } from "@/lib/agent-list";
import { saveThenAccess } from "@/lib/resource-save";
import { launchWorkerProfile, stopWorkerLaunch } from "@/lib/launcher";
import {
  queryKeys,
  unwrap,
  useAllAgents,
  useConnections,
  useEnvMappings,
  useHarnesses,
  useMeta,
  useWorkerProfileEnvMappings,
  useWorkerProfiles,
} from "@/lib/queries";
import type { WorkerLaunch, WorkerProfile } from "@/lib/types";
import { workerSetupName } from "@/lib/add-worker";
import { brandName } from "@/lib/presentation";
import { cn } from "@/lib/utils";
import { useUnsavedChanges } from "@/lib/use-unsaved-changes";
import { errorMessage } from "@orbit/api-client";

import {
  SECTION_DESCRIPTIONS,
  SECTION_ORDER,
  SECTION_TITLES,
  isSectionId,
  sectionSummaries,
  type SectionId,
} from "./editor-sections";
import { EnvironmentFields } from "./environment-section";
import { RelaunchOnSaveDialog } from "./launch-dialogs";
import { AuthSecretField } from "./model-section";
import { PermissionGroups } from "./permissions-section";
import { ResourceFields } from "./resources-section";
import { BasicsFields, ImageFields, VersionFields } from "./runtime-section";
import { AgentScopeFields } from "./scope-section";
import { FormGroup, isActive } from "./shared";
import { fieldForServerIssue, FIELD_SECTION, type ProfileField } from "@/lib/worker-profile-validation";
import { DEFAULT_WORKER_FORM, buildProfileBody, restartFieldsChanged, valuesFromProfile } from "@/lib/worker-form";
import { useWorkerForm, validateWorkerForm } from "./worker-form";

/** What to open the editor on. `profile: null` creates a new profile. */
export type EditorTarget = {
  profile: WorkerProfile | null;
  /** Pre-fill for a new profile (from the Work wizard). */
  harness?: string;
  target?: string;
  /** A reusable mapping to tick when editing (from Environments, Attach). */
  attachMappingId?: string;
  /** The section to open on. */
  section?: SectionId;
};

/**
 * The profile editor. It takes the whole page, one section at a time (the Agent Studio
 * pattern): a section nav that doubles as the summary, Save always in view, Back and Next
 * between sections, and the section in the URL hash. The browser's Back button closes it.
 */
export function WorkerEditor({
  editor,
  launches,
  onClose,
  onCreated,
}: {
  editor: EditorTarget;
  launches: WorkerLaunch[];
  onClose: () => void;
  onCreated: (profile: WorkerProfile) => void;
}) {
  const accessRef = useRef<ResourceAccessHandle>(null);
  // A new setup whose access was refused exists all the same: from then on this edits it.
  const [created, setCreated] = useState<WorkerProfile | null>(null);
  const editing = editor.profile ?? created;
  const attachMappingId = editor.attachMappingId ?? null;
  const queryClient = useQueryClient();
  const newHarness = editor.harness ?? DEFAULT_WORKER_FORM.harness;
  const otherProfiles = useWorkerProfiles();
  const takenNames = (otherProfiles.data ?? []).map((profile) => profile.name);
  // A profile stored in a state that cannot be saved (an older one with "Selected agents"
  // and none picked) shows its problems as soon as it opens, so it can be fixed.
  const [attempted, setAttempted] = useState(
    () => (editing ? validateWorkerForm(valuesFromProfile(editing)).length > 0 : false),
  );
  const { form, issues, setServerErrors } = useWorkerForm(() =>
    editing
      ? valuesFromProfile(editing)
      : {
          ...DEFAULT_WORKER_FORM,
          // Named after the harness ("OpenCode worker"), never after the button that opened
          // the form. Without a harness the name waits for one.
          name: newHarness ? workerSetupName(brandName(newHarness), takenNames) : DEFAULT_WORKER_FORM.name,
          harness: newHarness,
          target: editor.target ?? DEFAULT_WORKER_FORM.target,
        },
    attempted,
  );
  const { values } = form;
  const [accessDirty, setAccessDirty] = useState(false);
  const [confirmRelaunch, setConfirmRelaunch] = useState(false);
  const confirm = useConfirm();

  const agents = useAllAgents({ status: "current" });
  const connections = useConnections();
  const harnesses = useHarnesses();
  const meta = useMeta();
  const platformVersion = meta.data?.version;
  const envMappingLibrary = useEnvMappings();
  const profileEnvMappings = useWorkerProfileEnvMappings(editing?.id);
  // Seed the checkbox state once. Refetches return the same mappings, and re-seeding
  // would throw away any unsaved ticks the user has made in the meantime.
  const envMappingsSeeded = useRef(false);
  // The attached mappings as stored, once loaded: the baseline for the unsaved-changes guard.
  const [storedEnvMappingIds, setStoredEnvMappingIds] = useState<string[] | null>(null);

  useEffect(() => {
    if (!editing || !profileEnvMappings.data || envMappingsSeeded.current) return;
    envMappingsSeeded.current = true;
    const attached = profileEnvMappings.data.map((mapping) => mapping.id);
    setStoredEnvMappingIds(attached);
    form.set({
      envMappingIds:
        attachMappingId && !attached.includes(attachMappingId) ? [...attached, attachMappingId] : attached,
    });
    // form.set merges with a functional update, so it is safe to leave out; the data is the trigger.
  }, [editing, profileEnvMappings.data, attachMappingId]);

  // Saving while an attached-mapping read failed would send a form with no ids and
  // detach every mapping. Wait for a successful read before allowing a save.
  // Seeding the attached mappings after they load is not an edit; ticking one afterwards
  // (or arriving with one pre-ticked from Environments) is.
  const { envMappingIds, ...guardedValues } = values;
  const dirty = useUnsavedChanges({
    values: guardedValues,
    envMappingsChanged: !sameIds(envMappingIds, storedEnvMappingIds ?? (editing ? envMappingIds : [])),
    accessDirty,
  });

  const envMappingsLoading = Boolean(editing) && profileEnvMappings.isLoading;
  const envMappingsFailed = Boolean(editing) && profileEnvMappings.isError;
  const envMappingsBlocked = envMappingsLoading || envMappingsFailed;
  const envMappingsReason = envMappingsLoading
    ? "Attached variable sets are still loading."
    : envMappingsFailed
      ? `Attached variable sets could not be loaded: ${errorMessage(profileEnvMappings.error)}. Saving is disabled so they are not detached.`
      : null;

  const activeProfileLaunches = launches.filter(
    (item) => editing && item.profileId === editing.id && isActive(item),
  );
  const needsRelaunch =
    activeProfileLaunches.length > 0 && restartFieldsChanged(editing, values, storedEnvMappingIds);

  // One section is on screen at a time. The URL hash remembers which, so a reload or a
  // shared link opens the same section. Opening the editor adds one history entry, so the
  // browser's Back button closes it instead of leaving the page.
  const [active, setActive] = useState<SectionId>(editor.section ?? (attachMappingId ? "environment" : "runtime"));
  const [focusRequest, setFocusRequest] = useState(0);
  // Team and private access are licensed. Without the license the section would hold one
  // sentence, so it is not a step; one line by the save button says who can see the setup.
  const access = useAccessControlAvailable();
  const accessNote = !access.loading && !access.available;
  const order = withoutAccessStep(SECTION_ORDER, "sharing", access.available);
  useEffect(() => {
    if (accessNote && active === "sharing") setActive(SECTION_ORDER[0]);
  }, [accessNote, active]);
  const pushed = useRef(false);
  // Read by listeners registered once, so they see the current values.
  const dirtyRef = useRef(dirty);
  dirtyRef.current = dirty;
  const activeRef = useRef(active);
  activeRef.current = active;
  const leaving = useRef(false);

  async function askToDiscard() {
    return confirm({
      title: "Leave without saving?",
      description: "Your changes to this setup have not been saved and will be lost.",
      confirmLabel: "Discard changes",
      cancelLabel: "Keep editing",
      destructive: true,
    });
  }

  useEffect(() => {
    if (!pushed.current) {
      pushed.current = true;
      window.history.pushState(null, "", `#${active}`);
    }
    const sync = () => {
      const fromHash = window.location.hash.replace(/^#/, "");
      if (isSectionId(fromHash)) {
        if (leaving.current) {
          // A hash typed into the address bar left a second editor entry behind this one.
          // Going back again could leave the page, so drop the hash and close here.
          window.history.replaceState(null, "", window.location.pathname + window.location.search);
          onClose();
          return;
        }
        setActive(fromHash);
        return;
      }
      if (leaving.current || !dirtyRef.current) {
        onClose();
        return;
      }
      // Browser Back on a changed form: put the editor's entry back, then ask.
      window.history.pushState(null, "", `#${activeRef.current}`);
      void askToDiscard().then((leave) => {
        if (!leave) return;
        leaving.current = true;
        window.history.back();
      });
    };
    window.addEventListener("hashchange", sync);
    window.addEventListener("popstate", sync);
    return () => {
      window.removeEventListener("hashchange", sync);
      window.removeEventListener("popstate", sync);
    };
    // Registered once for the life of the editor.
  }, []);

  /** Close through history so the editor's entry does not linger behind the list. */
  function leave() {
    leaving.current = true;
    if (isSectionId(window.location.hash.replace(/^#/, ""))) window.history.back();
    else onClose();
  }

  /** Cancel and the back link: ask first when there is something to lose. */
  async function close() {
    if (dirty && !(await askToDiscard())) return;
    leave();
  }

  useEffect(() => {
    if (!focusRequest) return;
    const node = document.getElementById(`section-${active}`);
    node?.scrollIntoView({ block: "start" });
    // After a failed save the field to fix comes first; otherwise the section's first control.
    const target =
      node?.querySelector<HTMLElement>('[aria-invalid="true"]') ??
      node?.querySelector<HTMLElement>("input:not([type=hidden]), textarea, select");
    target?.focus({ preventScroll: true });
    if (target?.getAttribute("aria-invalid") === "true") target.scrollIntoView({ block: "center" });
  }, [focusRequest, active]);

  useEffect(() => {
    if (!attachMappingId) return;
    const timer = window.setTimeout(() => {
      document.getElementById("wp-reusable-mappings")?.scrollIntoView({ block: "center" });
    }, 300);
    return () => window.clearTimeout(timer);
  }, [attachMappingId]);

  function goToSection(id: SectionId) {
    setActive(id);
    setFocusRequest((count) => count + 1);
    window.history.replaceState(null, "", `#${id}`);
  }

  const save = useMutation({
    mutationFn: async (applyNow: boolean) => {
      const body = buildProfileBody(values, editing);
      const { item: profile, accessSaved } = await saveThenAccess<WorkerProfile>(
        async () =>
          editing
            ? unwrap(
                await api.PATCH("/api/v1/worker-profiles/{profile_id}", {
                  params: { path: { profile_id: editing.id } },
                  body,
                }),
              )
            : unwrap(await api.POST("/api/v1/worker-profiles", { body })),
        accessRef.current,
      );
      // The profile is saved by now. A relaunch that fails is its own problem, reported
      // as such, never as a failed save.
      let relaunchError: string | null = null;
      if (applyNow) {
        try {
          for (const item of activeProfileLaunches) {
            await stopWorkerLaunch(item.id);
          }
          await launchWorkerProfile(profile.id);
        } catch (error) {
          relaunchError = errorMessage(error);
        }
      }
      return { profile, accessSaved, relaunchError };
    },
    onSuccess: ({ profile, accessSaved, relaunchError }, applyNow) => {
      if (relaunchError) {
        toast.error("Setup saved, but the worker was not relaunched", {
          description: `${relaunchError.replace(/[.\s]+$/, "")}. Launch the setup again once that is fixed.`,
          duration: 12_000,
        });
      } else if (!accessSaved) {
        toast.warning(`${editing ? "Setup saved" : "Setup created"}, but access could not be updated`);
      } else if (applyNow) {
        toast.success("Setup saved and worker relaunched");
      } else {
        toast.success(
          editing ? "Setup saved" : "Setup created",
          needsRelaunch ? { description: "Relaunch the worker to apply the new configuration." } : undefined,
        );
      }
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerProfiles });
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches });
      void queryClient.invalidateQueries({ queryKey: ["worker-profile-env-mappings"] });
      if (!accessSaved) {
        // Stay with the choice, so saving again is all it takes.
        if (!editing) setCreated(profile);
        goToSection("sharing");
        return;
      }
      leave();
      if (!editor.profile) onCreated(profile);
    },
    onError: (error) => {
      // A validation failure names its fields: show each message on its field and open the
      // first section with one, instead of a toast that is gone before it is read.
      const details = error instanceof ApiError && error.status === 422 ? (error.details ?? []) : [];
      const placed: Partial<Record<ProfileField, string>> = {};
      const unplaced: string[] = [];
      for (const detail of details) {
        const field = fieldForServerIssue(detail);
        // Field errors capitalise their first letter, which would rewrite a quoted name.
        const message = /^[A-Za-z]/.test(detail.message) ? detail.message : `Not accepted: ${detail.message}`;
        if (field && !placed[field]) placed[field] = message;
        else if (!field) unplaced.push(detail.message);
      }
      const fields = Object.keys(placed) as ProfileField[];
      if (!fields.length) {
        toast.error(errorMessage(error));
        return;
      }
      setServerErrors(placed);
      const first = SECTION_ORDER.find((id) => fields.some((field) => FIELD_SECTION[field] === id));
      if (first) goToSection(first);
      // Anything the form cannot place on a field still has to be read somewhere.
      if (unplaced.length) toast.error("The worker setup was not saved", { description: unplaced.join(" ") });
    },
  });
  const summaries = sectionSummaries(values, Boolean(editing));
  // A value still missing on an untouched form is not an error yet: it counts once a save
  // was attempted. A malformed value counts as soon as it is typed.
  const shownIssues = issues.filter((issue) => issue.live || attempted);
  // The rail and the steps list the sections this setup has, with what each holds.
  const navSections: NavSection<SectionId>[] = order.map((id) => ({
    id,
    title: SECTION_TITLES[id],
    value: summaries[id].value,
    missing: summaries[id].missing,
    problems: shownIssues.filter((issue) => issue.section === id).length,
  }));
  /** The section on screen: a titled card that ends with Back and Next. */
  const section = (id: SectionId, children: ReactNode, keepMounted = false) => (
    <SectionCard
      id={id}
      active={active}
      title={SECTION_TITLES[id]}
      description={SECTION_DESCRIPTIONS[id]}
      onGo={goToSection}
      keepMounted={keepMounted}
      {...sectionNeighbours(order, SECTION_TITLES, id)}
    >
      {children}
      {accessNote && order[order.length - 1] === id ? <OrganizationVisibilityNote className="lg:hidden" /> : null}
    </SectionCard>
  );

  async function requestSave() {
    if (nothingToSave || save.isPending) return;
    if (envMappingsBlocked) {
      toast.error(envMappingsReason ?? "Attached variable sets are unavailable.");
      return;
    }
    if (issues.length) {
      // Open the first section with a problem rather than leaving a dead button.
      setAttempted(true);
      const first = SECTION_ORDER.find((id) => issues.some((issue) => issue.section === id));
      if (first) goToSection(first);
      return;
    }
    // Known before anything is saved: a setup must not exist with other access than was chosen.
    const accessProblem = accessRef.current?.problem();
    if (accessProblem) {
      toast.error(accessProblem);
      goToSection("sharing");
      return;
    }
    if (needsRelaunch) {
      setConfirmRelaunch(true);
      return;
    }
    save.mutate(false);
  }

  // Cmd/Ctrl+S saves from anywhere in the editor.
  const requestSaveRef = useRef(requestSave);
  requestSaveRef.current = requestSave;
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && !event.altKey && event.key.toLowerCase() === "s") {
        event.preventDefault();
        void requestSaveRef.current();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const saveLabel = editing ? "Save changes" : "Create setup";
  // Nothing to save on an untouched existing profile; a new one can be created as it stands.
  const nothingToSave = Boolean(editing) && !dirty;
  const saveNote =
    shownIssues.length > 0
      ? `${shownIssues.length} ${shownIssues.length === 1 ? "issue needs" : "issues need"} fixing.`
      : nothingToSave
        ? "No changes to save."
        : editing
          ? "Unsaved changes."
          : null;
  const saveButton = (className?: string) => (
    <Button
      onClick={() => void requestSave()}
      loading={save.isPending}
      disabled={envMappingsBlocked || nothingToSave}
      title={envMappingsReason ?? undefined}
      size="lg"
      className={className}
    >
      {saveLabel}
    </Button>
  );
  const runningCount = activeProfileLaunches.length;

  return (
    <div className="pb-24 lg:pb-0">
      <RelaunchOnSaveDialog
        open={confirmRelaunch}
        onOpenChange={setConfirmRelaunch}
        launchCount={activeProfileLaunches.length}
        onSaveOnly={() => {
          setConfirmRelaunch(false);
          save.mutate(false);
        }}
        onSaveAndRelaunch={() => {
          setConfirmRelaunch(false);
          save.mutate(true);
        }}
      />

      <div data-full-editor className="mb-5 space-y-3">
        <Button type="button" variant="ghost" size="sm" className="-ml-2" onClick={() => void close()}>
          <ChevronLeft /> Workers
        </Button>
        <PageHeader
          title={editing ? `Edit ${editing.name}` : "New worker setup"}
          description="A worker loads this setup at startup: what it runs, which agents it claims and what it may use."
          meta={
            editing ? (
              <>
                {runningCount ? (
                  <Status meta={{ label: `${runningCount} running`, tone: "success", shape: "orbiting" }} />
                ) : null}
                {editing.enabled ? null : <Badge variant="outline">Disabled</Badge>}
              </>
            ) : undefined
          }
        />
      </div>

      <SectionPills
        label="Worker setup sections"
        sections={navSections}
        active={active}
        onGo={goToSection}
        className="mb-4"
      />

      <div className="grid gap-6 lg:grid-cols-[15rem_minmax(0,1fr)] lg:items-start">
        {/* Desktop: section nav with the live summary, and Save in view. */}
        <aside className="hidden lg:sticky lg:top-6 lg:block">
          <SectionRail label="Worker setup sections" sections={navSections} active={active} onGo={goToSection} />
          <div className="mt-4 space-y-2 border-t pt-4">
            {saveNote ? (
              <p
                className={cn("text-[13px]", shownIssues.length ? "text-destructive" : "text-muted-foreground")}
                role="status"
              >
                {saveNote}
              </p>
            ) : null}
            {saveButton("w-full")}
            <Button variant="ghost" className="w-full" onClick={() => void close()}>
              Cancel
            </Button>
            {accessNote ? <OrganizationVisibilityNote /> : null}
          </div>
        </aside>

        <div className="min-w-0 max-w-3xl space-y-5">
          {envMappingsReason ? (
            <Callout tone={envMappingsFailed ? "danger" : "neutral"} title="Variable sets are not ready">
              {envMappingsReason}
            </Callout>
          ) : null}
          {created ? (
            <Callout tone="warning" title="The setup was created without the access you chose">
              Everyone in the organization may see it until the access is saved. Your choice is still here: save again.
            </Callout>
          ) : null}
          {needsRelaunch ? (
            <Callout tone="warning" title="A running worker will not pick these changes up yet">
              {runningCount} {runningCount === 1 ? "launch is" : "launches are"} running on this setup.
              Saving asks whether to relaunch {runningCount === 1 ? "it" : "them"}.
            </Callout>
          ) : null}

          {attempted && issues.length > 0 ? (
            <Callout tone="danger" title="Fix these before saving">
              <ul className="mt-1 space-y-1">
                {issues.map((issue) => (
                  <li key={`${issue.section}-${issue.field ?? ""}-${issue.message}`}>
                    <button
                      type="button"
                      onClick={() => goToSection(issue.section)}
                      className="text-left underline decoration-destructive/40 underline-offset-2 hover:decoration-destructive"
                    >
                      <span className="font-medium text-foreground">
                        {SECTION_TITLES[issue.section]}
                        {issue.field && FIELD_LABELS[issue.field] ? `, ${FIELD_LABELS[issue.field]}` : ""}:
                      </span>{" "}
                      {issue.message}
                    </button>
                  </li>
                ))}
              </ul>
            </Callout>
          ) : null}

          {section(
            "runtime",
            <>
              <BasicsFields
                form={form}
                harnesses={harnesses.isSuccess ? harnesses.data : undefined}
                takenNames={editing ? undefined : takenNames}
              />
              <ImageFields form={form} />
              <VersionFields form={form} platformVersion={platformVersion} />
              <AuthSecretField form={form} />
            </>,
          )}

          {section(
            "scope",
            <FormGroup
              title="Agents"
              description="Which agents this worker may claim. It can only claim agents that are visible to the organization or owned by this setup's team; who can see the setup does not change that."
            >
              <AgentScopeFields form={form} agents={agents.data?.items ?? []} partial={partialAgents(agents.data)} />
            </FormGroup>,
          )}

          {section("permissions", <PermissionGroups form={form} />)}

          {section(
            "environment",
            <EnvironmentFields
              form={form}
              connections={connections.data ?? []}
              library={envMappingLibrary.data}
              libraryLoading={envMappingLibrary.isLoading}
            />,
          )}

          {section("resources", <ResourceFields form={form} />)}

          {/* Kept mounted while hidden: Save reads the pending access edits from it. */}
          {access.available
            ? section(
                "sharing",
                <ResourceAccessFields
                  ref={accessRef}
                  resource="worker_profiles"
                  resourceId={editor.profile?.id}
                  onDirtyChange={setAccessDirty}
                />,
                true,
              )
            : null}
        </div>
      </div>

      {/* Phone and tablet: Save pinned above the 56px tab bar. */}
      <div className="fixed inset-x-0 bottom-14 z-30 border-t bg-background/95 p-3 backdrop-blur lg:hidden">
        <div className="flex items-center justify-between gap-3">
          <Button variant="ghost" onClick={() => void close()}>
            Cancel
          </Button>
          {saveNote ? (
            <p
              className={cn(
                "min-w-0 flex-1 text-right text-[13px] leading-tight",
                shownIssues.length ? "text-destructive" : "text-muted-foreground",
              )}
            >
              {saveNote}
            </p>
          ) : null}
          {saveButton("shrink-0")}
        </div>
      </div>
    </div>
  );
}

/** How the error summary names a field, so each line says where to look. */
const FIELD_LABELS: Partial<Record<ProfileField, string>> = {
  name: "Name",
  harness: "Harness",
  target: "Target",
  driver: "Execution driver",
  image: "Image",
  tag: "Tag",
  authSecret: "Harness auth secret",
  cpuRequest: "CPU request",
  cpuLimit: "CPU limit",
  memoryRequest: "Memory request",
  memoryLimit: "Memory limit",
  workspaceSize: "Workspace size",
  agents: "Agents",
};

function sameIds(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((id) => b.includes(id));
}
