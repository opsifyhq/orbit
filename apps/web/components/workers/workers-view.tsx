"use client";

import { hasPermission } from "@/lib/access";
import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "next/navigation";
import { Plus, SlidersHorizontal } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { ImportPortableButton } from "@/components/import-portable-dialog";
import { useCan } from "@/components/role-gate";
import { Callout } from "@/components/ui/callout";
import { PageHeader } from "@/components/ui/page-header";
import { useMe, useMeta, useWorkerLaunches, useWorkerProfiles, useWorkers } from "@/lib/queries";
import { defaultWorkerTarget } from "@/lib/add-worker";
import type { LaunchView } from "@/lib/run-controls";
import type { WorkerProfile } from "@/lib/types";
import { freshFailedLaunches, launchErrorParts } from "@/lib/worker-launches";

import { AddWorkerDialog } from "./add-worker-dialog";
import { BootstrapDialog } from "./bootstrap-dialog";
import { isSectionId } from "./editor-sections";
import { LaunchesSection } from "./launches-section";
import { LogsDialog } from "./launch-dialogs";
import { LiveWorkersSection } from "./live-workers-section";
import { ProfilesSection } from "./profiles-section";
import { isActive } from "./shared";
import { useWorkerActions } from "./use-worker-actions";
import { WorkerEditor, type EditorTarget } from "./worker-editor";
import { WorkerPages } from "./worker-pages";
import { unresolvedFailures, workersSummary } from "./workers-summary";

/** The Workers page: live workers, profiles and launches, plus the profile editor. */
export function WorkersView() {
  const profiles = useWorkerProfiles();
  const [launchView, setLaunchView] = useState<LaunchView>("history");
  // Every launch, ended ones included: a failure has to be seen from the Active view too.
  const launches = useWorkerLaunches(true);
  const me = useMe();
  // Everyone who can see harnesses reads this page. Creating, editing, launching and
  // stopping need a role that can change settings.
  const canManage = hasPermission(me.data?.permissions, "settings:write");
  const liveWorkers = useWorkers();
  const meta = useMeta();
  const platformVersion = meta.data?.version;
  // Known only once meta has answered: "not loaded yet" must not read as "no launcher".
  // An older API leaves the field out, and then Launch stays as it was.
  const launcher: boolean | undefined = meta.data?.features.workerLauncher;
  const can = useCan("settings:write");
  const [adding, setAdding] = useState(false);
  const [addHarness, setAddHarness] = useState<string | undefined>();
  const searchParams = useSearchParams();
  const [editor, setEditor] = useState<EditorTarget | null>(null);
  const [editorKey, setEditorKey] = useState(0);
  const [bootstrapProfile, showCommandFor] = useState<WorkerProfile | null>(null);
  const [issueNow, setIssueNow] = useState(false);
  function setBootstrapProfile(profile: WorkerProfile | null, now = false) {
    setIssueNow(now);
    showCommandFor(profile);
  }
  const launchList = launches.data ?? [];
  const actions = useWorkerActions(launchList);

  function openEditor(target: EditorTarget) {
    setEditorKey((key) => key + 1);
    setEditor(target);
  }

  // Pre-fill from Work wizard query params.
  const prefilled = useRef(false);
  useEffect(() => {
    if (searchParams.get("create") !== "1" || prefilled.current) return;
    prefilled.current = true;
    // Consume the link so a reload or Back does not reopen the editor.
    window.history.replaceState(null, "", window.location.pathname);
    const harnessParam = searchParams.get("harness");
    const placementParam = searchParams.get("placement");
    openEditor({
      profile: null,
      harness: harnessParam || undefined,
      target: placementParam
        ? placementParam === "kubernetes"
          ? "kubernetes"
          : placementParam === "docker"
            ? "docker"
            : "local"
        : undefined,
    });
  }, [searchParams]);

  // `?add=1` opens Add a worker directly, from the setup checklist. The dialog reads the
  // setups and workers once when it opens, so wait for both.
  const addLinked = useRef(false);
  const listsRead = !profiles.isLoading && !liveWorkers.isLoading;
  useEffect(() => {
    if (searchParams.get("add") !== "1" || addLinked.current || !listsRead) return;
    addLinked.current = true;
    // Consume the link so a reload or Back does not reopen the dialog.
    window.history.replaceState(null, "", window.location.pathname);
    setAddHarness(searchParams.get("harness") ?? undefined);
    setAdding(true);
  }, [searchParams, listsRead]);

  // `?command=<setup>` opens the command of that setup, from a run or the setup checklist.
  const commandLinked = useRef(false);
  useEffect(() => {
    const id = searchParams.get("command");
    if (!id || commandLinked.current || !profiles.data || !canManage) return;
    commandLinked.current = true;
    window.history.replaceState(null, "", window.location.pathname);
    const profile = profiles.data.find((candidate) => candidate.id === id);
    if (profile) setBootstrapProfile(profile);
    else toast.error("That worker setup no longer exists");
  }, [searchParams, profiles.data, canManage]);

  // `?edit=<profile>&attach=<mapping>` opens that profile with the mapping ticked, at the
  // section where it is attached. Used by the Environments page.
  const [deepLinked, setDeepLinked] = useState(false);
  useEffect(() => {
    if (deepLinked || !profiles.data) return;
    const editId = searchParams.get("edit");
    if (!editId) return;
    setDeepLinked(true);
    // Consume the link so a reload or Back does not reopen the dialog.
    window.history.replaceState(null, "", window.location.pathname);
    const profile = profiles.data.find((candidate) => candidate.id === editId);
    if (!profile) {
      toast.error("That worker setup no longer exists");
      return;
    }
    openEditor({ profile, attachMappingId: searchParams.get("attach") || undefined });
  }, [deepLinked, profiles.data, searchParams]);

  // A section hash left by a reload inside the editor means nothing on the list.
  useEffect(() => {
    if (!editor && isSectionId(window.location.hash.replace(/^#/, ""))) {
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
    }
  }, [editor]);

  // Fresh failures that no later successful launch of the same profile has settled.
  const failedLaunches = unresolvedFailures(freshFailedLaunches(launchList), launchList);
  const firstFailure = failedLaunches[0];
  const profileList = profiles.data ?? [];
  const profileNames = new Map(profileList.map((profile) => [profile.id, profile.name]));
  const summary = workersSummary({
    workers: liveWorkers.data,
    profiles: profiles.data,
    failedLaunches,
  });

  // The editor takes the whole page; the dialogs below stay available either way.
  const dialogs = (
    <>
      {canManage ? (
        <AddWorkerDialog
          open={adding}
          onOpenChange={(next) => {
            setAdding(next);
            if (!next) setAddHarness(undefined);
          }}
          initialHarness={addHarness}
          onlineSetups={
            new Set((liveWorkers.data ?? []).flatMap((worker) => (worker.live && worker.profileId ? [worker.profileId] : [])))
          }
          profiles={profileList}
          defaultTarget={defaultWorkerTarget(liveWorkers.data ?? [], profileList, meta.data?.launcherTarget)}
          launcher={launcher}
          onShowCommand={(profile) => setBootstrapProfile(profile, true)}
          onAdvanced={(choice) => openEditor({ profile: null, harness: choice.harness, target: choice.target })}
        />
      ) : null}
      <BootstrapDialog profile={bootstrapProfile} issueNow={issueNow} onClose={() => setBootstrapProfile(null)} />
      <LogsDialog
        open={actions.logsDialog.open}
        onOpenChange={actions.logsDialog.onOpenChange}
        name={actions.logsDialog.launch?.name}
        logs={actions.logsDialog.logs}
        error={actions.logsDialog.error}
        loading={actions.logsDialog.loading}
        onRefresh={actions.logsDialog.refresh}
      />
    </>
  );

  // A link that opens the editor (from Start work or Worker variables) does nothing for a
  // role that cannot save a worker setup.
  if (editor && canManage) {
    return (
      <>
        <WorkerEditor
          key={editorKey}
          editor={editor}
          launches={launchList}
          onClose={() => setEditor(null)}
          onCreated={(profile) => setBootstrapProfile(profile)}
        />
        {dialogs}
      </>
    );
  }

  return (
    <div className="space-y-6">
      <PageHeader
        title="Workers"
        description="A worker is the program that runs an agent's work, and a run waits as Queued until a worker for its harness is online."
        meta={summary.length ? summary : undefined}
        actions={
          canManage ? (
            <div className="flex flex-wrap gap-2">
              <ImportPortableButton />
              <Button variant="outline" onClick={() => openEditor({ profile: null })}>
                <SlidersHorizontal /> Advanced setup
              </Button>
              <Button onClick={() => setAdding(true)}>
                <Plus /> Add a worker
              </Button>
            </div>
          ) : undefined
        }
      />
      <WorkerPages />

      {launcher === false ? (
        <Callout tone="info" title="ORBIT cannot start workers on this installation">
          No worker launcher is set up here, so there is no Launch button.{" "}
          {canManage
            ? "Add a worker, or choose Show command on a worker setup, and run the command on the machine that should do the work."
            : can.loading
              ? ""
              : `Someone starts each worker with a command. ${can.reason("add or start workers")}`}
        </Callout>
      ) : null}

      {actions.launchProblem && canManage
        ? (() => {
            const problem = actions.launchProblem;
            const profile = profileList.find((candidate) => candidate.id === problem.profileId);
            return (
              <Callout
                tone="danger"
                title={`ORBIT could not start ${profile ? `a worker for ${profile.name}` : "the worker"}`}
                action={
                  <>
                    {profile ? (
                      <Button size="sm" variant="outline" onClick={() => setBootstrapProfile(profile)}>
                        Show command
                      </Button>
                    ) : null}
                    <Button size="sm" variant="ghost" onClick={actions.dismissLaunchProblem}>
                      Dismiss
                    </Button>
                  </>
                }
              >
                {problem.launcherMissing
                  ? "The worker launcher did not answer. Start the worker by hand with the command, or check the launcher and launch again."
                  : launchErrorParts(problem.message).summary}
              </Callout>
            );
          })()
        : null}

      {firstFailure ? (
        <Callout
          tone="danger"
          title={
            failedLaunches.length === 1
              ? `${firstFailure.name} failed to launch`
              : `${failedLaunches.length} launches have failed`
          }
          action={
            <>
              <Button
                size="sm"
                variant="outline"
                onClick={() => void actions.openLogs(firstFailure.id, firstFailure.name)}
              >
                Logs
              </Button>
              {launchView === "history" ? null : (
                <Button size="sm" variant="outline" onClick={() => setLaunchView("history")}>
                  Show history
                </Button>
              )}
            </>
          }
        >
          {failedLaunches.length > 1 ? `${firstFailure.name}: ` : ""}
          {firstFailure.error
            ? launchErrorParts(firstFailure.error).summary
            : "The worker did not start. Open its logs for details."}
        </Callout>
      ) : null}

      <ProfilesSection
        profiles={profiles}
        launches={launchList}
        liveWorkers={liveWorkers.data ?? []}
        activityLoading={launches.isPending || liveWorkers.isPending}
        platformVersion={platformVersion}
        launcher={launcher}
        launchPendingFor={(profile) => actions.launch.isPending && actions.launch.variables === profile.id}
        launchPending={actions.launch.isPending}
        relaunchPendingFor={(profile) => actions.relaunch.isPending && actions.relaunch.variables === profile.id}
        onCreate={() => setAdding(true)}
        onLaunch={(profile) => actions.launch.mutate(profile.id)}
        onRelaunch={(profile) => void actions.confirmRelaunchProfile(profile)}
        onBootstrap={(profile) => setBootstrapProfile(profile)}
        onLogs={(item) => void actions.openLogs(item.id, item.name)}
        onStopLaunch={(item) => void actions.confirmStopLaunch(item)}
        stoppingLaunch={(item) => actions.stop.isPending && actions.stop.variables === item.id}
        onEdit={(profile, section) => openEditor({ profile, section })}
        onToggle={(profile) => actions.toggle.mutate({ id: profile.id, enabled: !profile.enabled })}
        onDelete={(profile) => void actions.confirmDeleteProfile(profile)}
      />

      <LaunchesSection
        launches={launches}
        shownOnProfiles={
          new Set(
            launchList
              .filter((item) => isActive(item) && profileNames.has(item.profileId))
              .map((item) => item.id),
          )
        }
        view={launchView}
        onViewChange={setLaunchView}
        permissions={me.data?.permissions}
        isEnding={(item) =>
          (actions.archive.isPending && actions.archive.variables === item.id) ||
          (actions.restore.isPending && actions.restore.variables === item.id) ||
          (actions.removeLaunch.isPending && actions.removeLaunch.variables === item.id)
        }
        onArchive={(item) => actions.archive.mutate(item.id)}
        archivingEnded={actions.archiveEnded.isPending}
        onArchiveEnded={(items) => void actions.confirmArchiveEnded(items)}
        onRestore={(item) => actions.restore.mutate(item.id)}
        onDelete={(item) => void actions.confirmDeleteLaunch(item)}
        isRelaunching={(item) => actions.launch.isPending && actions.launch.variables === item.profileId}
        isStopping={(item) => actions.stop.isPending && actions.stop.variables === item.id}
        onLogs={(item) => void actions.openLogs(item.id, item.name)}
        onStop={(item) => void actions.confirmStopLaunch(item)}
        onRelaunch={(item) => actions.launch.mutate(item.profileId)}
        launcher={launcher}
        onBootstrap={(item) => {
          const profile = profileList.find((candidate) => candidate.id === item.profileId);
          return profile ? () => setBootstrapProfile(profile) : undefined;
        }}
      />

      <LiveWorkersSection workers={liveWorkers} profileNames={profileNames} />

      {dialogs}
    </div>
  );
}
